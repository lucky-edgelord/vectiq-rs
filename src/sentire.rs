//! Running the Sentire moderation bot (VectorPrivacy/Sentire) beside Vectiq (Python `sentire/`): its
//! sentinel.toml written from Vectiq's `sentire:` settings, its own identity, building it, and supervising
//! the process.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

pub const NSEC_ENV: &str = "SENTINEL_NSEC";
pub const REPO: &str = "https://github.com/VectorPrivacy/Sentire";
pub const OFFICIAL_NPUB: &str = "npub1pc5sdve5w6wczjhhnzu4te7ayjujlprm2y4ndx044gzsqx0gq64qytz06y";
pub const GRAVITIES: [&str; 4] = ["note", "minor", "serious", "grave"];
pub const RAID_RESPONSES: [&str; 3] = ["report", "kick", "ban"];

pub fn defaults() -> Value {
    json!({
        "binary": "", "name": "Sentire", "communities": [], "mod_channel": "", "poll_secs": 120,
        "arm": {"warn": false, "delete": false, "kick": false, "ban": false, "raid": false},
        "banned_words": [], "word_gravity": "grave", "blocked_links": [], "link_gravity": "serious",
        "rate": {"enabled": true, "per_secs": 60, "messages": 10, "gravity": "minor"},
        "repetition": {"enabled": true, "times": 4, "gravity": "minor"},
        "mass_tagging": {"enabled": true, "times": 15, "gravity": "serious"},
        "ladder": {"warn_at": 1, "kick_at": 36, "ban_at": 48, "decay_half_life_hours": 168},
        "raid": {"response": "kick", "min_confidence": 75, "tripwire_accounts": 5, "tripwire_secs": 30},
        "vision": {"enabled": false, "provider": "openai", "base_url": "http://127.0.0.1:8080/v1", "model": "llava",
                   "api_key_env": "", "allow_remote": false, "video": true},
        "extra": {}, "config_file": "", "log_lines": 300
    })
}

pub fn deep_merge(base: &Value, over: &Value) -> Value {
    let mut out = base.clone();
    if let (Some(o), Some(v)) = (out.as_object_mut(), over.as_object()) {
        for (k, x) in v {
            let merged = match o.get(k) {
                Some(b) if b.is_object() && x.is_object() => deep_merge(b, x),
                _ => x.clone(),
            };
            o.insert(k.clone(), merged);
        }
    }
    out
}

fn int(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn strings(v: &Value) -> Vec<Value> {
    v.as_array()
        .map(|a| {
            a.iter().map(|x| Value::String(x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))).collect()
        })
        .unwrap_or_default()
}

/// The sentinel.toml contents.
pub fn build(cfg: &Value, communities: &[String], mod_channel: &str) -> Value {
    let c = deep_merge(&defaults(), cfg);
    let mut rules = json!({"window_hours": 168, "window_messages": 4000});
    if c["banned_words"].as_array().is_some_and(|a| !a.is_empty()) {
        rules["words"] =
            json!([{"id": "vectiq-words", "patterns": strings(&c["banned_words"]), "gravity": c["word_gravity"]}]);
    }
    if c["blocked_links"].as_array().is_some_and(|a| !a.is_empty()) {
        let domains: Vec<String> = strings(&c["blocked_links"])
            .iter()
            .map(|d| d.as_str().unwrap_or("").to_lowercase().trim_start_matches(['*', '.']).to_string())
            .collect();
        rules["links"] = json!([{"id": "vectiq-links", "domains": domains, "gravity": c["link_gravity"]}]);
    }
    for rule in ["rate", "repetition", "mass_tagging"] {
        if c[rule]["enabled"].as_bool().unwrap_or(false) {
            rules[rule] = c[rule].clone();
        }
    }
    let lad = &c["ladder"];
    let steps = json!([{"at": int(&lad["warn_at"]), "response": "warn"}, {"at": int(&lad["kick_at"]), "response": "kick"}, {"at": int(&lad["ban_at"]), "response": "ban"}]);
    let v = &c["vision"];
    let comms: Vec<String> = if communities.is_empty() { vec!["*".into()] } else { communities.to_vec() };
    let vision_comms: Vec<String> = if comms == ["*"] { vec![] } else { comms.clone() };
    let mut arm = Map::new();
    for k in ["warn", "delete", "kick", "ban", "raid"] {
        arm.insert(k.into(), json!(c["arm"][k].as_bool().unwrap_or(false)));
    }
    let mut out = json!({
        "bot": {"nsec_env": NSEC_ENV, "communities": comms, "poll_secs": int(&c["poll_secs"]).max(90), "profile": {"name": c["name"]}},
        "arm": arm,
        "rules": rules,
        "ladder": {"decay_half_life_hours": int(&lad["decay_half_life_hours"]), "steps": steps},
        "raid": c["raid"],
        "vision": {"enabled": v["enabled"].as_bool().unwrap_or(false), "provider": v["provider"], "base_url": v["base_url"], "model": v["model"],
                   "api_key_env": v["api_key_env"], "allow_remote": v["allow_remote"].as_bool().unwrap_or(false), "communities": vision_comms,
                   "video": {"enabled": v["video"].as_bool().unwrap_or(true)}},
    });
    if !mod_channel.is_empty() {
        out["bot"]["mod_channel"] = json!(mod_channel);
    }
    if !v["enabled"].as_bool().unwrap_or(false) {
        out["vision"] = json!({"enabled": false});
    }
    deep_merge(&out, &c["extra"])
}

/// Settings Sentire would refuse at start, explained the Vectiq way.
pub fn problems(cfg: &Value) -> Vec<String> {
    let c = deep_merge(&defaults(), cfg);
    let mut out = vec![];
    let l = &c["ladder"];
    let (w, k, b) = (int(&l["warn_at"]), int(&l["kick_at"]), int(&l["ban_at"]));
    if !(0 < w && w < k && k < b) {
        out.push("sentire.ladder: warn_at < kick_at < ban_at, all above 0".to_string());
    }
    if !RAID_RESPONSES.contains(&c["raid"]["response"].as_str().unwrap_or("")) {
        out.push(format!("sentire.raid.response must be one of {}", RAID_RESPONSES.join(", ")));
    }
    for key in ["word_gravity", "link_gravity"] {
        if !GRAVITIES.contains(&c[key].as_str().unwrap_or("")) {
            out.push(format!("sentire.{key} must be one of {}", GRAVITIES.join(", ")));
        }
    }
    if !["openai", "tee"].contains(&c["vision"]["provider"].as_str().unwrap_or("")) {
        out.push("sentire.vision.provider must be openai or tee".into());
    }
    out
}

fn bare(k: &str) -> bool {
    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn key(k: &str) -> String {
    if bare(k) {
        k.into()
    } else {
        serde_json::to_string(k).unwrap_or_default()
    }
}

fn value(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        Value::Array(a) => format!("[{}]", a.iter().map(value).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{ {} }}",
            o.iter().map(|(k, x)| format!("{} = {}", key(k), value(x))).collect::<Vec<_>>().join(", ")
        ),
        Value::Null => "\"\"".into(),
    }
}

fn table_list(v: &Value) -> bool {
    v.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_object))
}

/// A small TOML writer: scalars first, then sub-tables, then arrays of tables.
pub fn dumps(data: &Value, prefix: &str) -> String {
    let Some(o) = data.as_object() else { return String::new() };
    let lines: Vec<String> = o
        .iter()
        .filter(|(_, v)| !(v.is_null() || v.is_object() || table_list(v)))
        .map(|(k, v)| format!("{} = {}", key(k), value(v)))
        .collect();
    let mut out = lines.join("\n") + if lines.is_empty() { "" } else { "\n" };
    for (k, v) in o {
        let name = if prefix.is_empty() { key(k) } else { format!("{prefix}.{}", key(k)) };
        if let Some(inner) = v.as_object() {
            let body = dumps(v, &name);
            let scalars = inner.values().any(|x| !(x.is_object() || table_list(x) || x.is_null()));
            if scalars || inner.is_empty() {
                out += &format!("\n[{name}]\n{body}");
            } else {
                out += &body;
            }
        } else if table_list(v) {
            for item in v.as_array().into_iter().flatten() {
                out += &format!("\n[[{name}]]\n{}", dumps(item, &name));
            }
        }
    }
    out
}

/// Write the file if it changed. True when it did.
pub fn write(path: &Path, data: &Value) -> bool {
    let text = format!(
        "# Written by Vectiq from its `sentire:` settings. Edit those (or the dashboard), not this file.\n\n{}",
        dumps(data, "")
    );
    if std::fs::read_to_string(path).ok().as_deref() == Some(text.as_str()) {
        return false;
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).is_ok()
}

pub fn home(data_dir: &Path) -> PathBuf {
    std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf()).join("sentire")
}

fn executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.is_file() && p.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    p.is_file()
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| executable(p)))
}

pub fn find_binary(configured: &str, data_dir: &Path) -> Option<PathBuf> {
    let own = home(data_dir).join("bin").join("sentinel");
    for cand in [PathBuf::from(configured), own] {
        if !cand.as_os_str().is_empty() && executable(&cand) {
            return Some(cand);
        }
    }
    ["sentinel", "sentire"].iter().find_map(|n| which(n))
}

/// Sentire's own key, made once and kept in data/sentire/identity.env (readable by this user only).
pub fn identity(data_dir: &Path) -> anyhow::Result<String> {
    let path = home(data_dir).join("identity.env");
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Some(n) = text.lines().find_map(|l| l.strip_prefix("SENTINEL_NSEC=")) {
            return Ok(n.trim().to_string());
        }
    }
    let nsec = vector_sdk::VectorBot::generate_nsec().map_err(|e| anyhow::anyhow!("{e}"))?;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    use std::io::Write;
    writeln!(
        o.open(&path)?,
        "# Sentire's Vector identity, made by Vectiq. Back it up: it is the bot's account.\nSENTINEL_NSEC={nsec}"
    )?;
    Ok(nsec)
}

/// Minutes. Clone (or update) Sentire and build it with cargo. Returns the binary's path.
pub async fn install(data_dir: &Path, say: &(dyn Fn(String) + Send + Sync)) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(which("cargo").is_some(), "building Sentire needs Rust: install it from https://rustup.rs, or download a Sentire binary and set sentire.binary");
    let h = home(data_dir);
    let src = h.join("src");
    let run = |args: Vec<String>, cwd: PathBuf| async move {
        let s = tokio::process::Command::new(&args[0]).args(&args[1..]).current_dir(cwd).status().await?;
        anyhow::ensure!(s.success(), "{} failed", args.join(" "));
        anyhow::Ok(())
    };
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if src.join(".git").exists() {
        say("updating Sentire's source…".into());
        run(v(&["git", "fetch", "--depth", "1", "origin", "HEAD"]), src.clone()).await?;
        run(v(&["git", "reset", "--hard", "FETCH_HEAD"]), src.clone()).await?;
    } else {
        say("downloading Sentire's source…".into());
        std::fs::create_dir_all(&h)?;
        run(v(&["git", "clone", "--depth", "1", REPO, &src.to_string_lossy()]), h.clone()).await?;
    }
    say("building Sentire (this takes a few minutes the first time)…".into());
    run(v(&["cargo", "build", "--release", "--no-default-features"]), src.clone()).await?;
    let out = h.join("bin").join("sentinel");
    std::fs::create_dir_all(out.parent().unwrap_or(&h))?;
    std::fs::copy(src.join("target/release/sentinel"), &out)?;
    Ok(out)
}

/// Supervises the Sentire process: keeps its output, restarts it with backoff when it stops.
pub struct Sidecar {
    pub binary: PathBuf,
    pub config: PathBuf,
    env: Vec<(String, String)>,
    pub lines: Mutex<VecDeque<String>>,
    keep: usize,
    pub npub: Mutex<String>,
    started: Mutex<Option<Instant>>,
    pub restarts: Mutex<u32>,
    pub last_error: Mutex<String>,
    pid: Mutex<Option<u32>>,
    stopping: std::sync::atomic::AtomicBool,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Sidecar {
    pub fn new(binary: PathBuf, config: PathBuf, env: Vec<(String, String)>, keep: usize) -> Arc<Sidecar> {
        Arc::new(Sidecar {
            binary,
            config,
            env,
            lines: Mutex::new(VecDeque::new()),
            keep: keep.max(10),
            npub: Mutex::new(String::new()),
            started: Mutex::new(None),
            restarts: Mutex::new(0),
            last_error: Mutex::new(String::new()),
            pid: Mutex::new(None),
            stopping: std::sync::atomic::AtomicBool::new(false),
            task: Mutex::new(None),
        })
    }
    pub fn running(&self) -> bool {
        self.pid.lock().unwrap().is_some()
    }
    pub fn pid(&self) -> Option<u32> {
        *self.pid.lock().unwrap()
    }
    pub fn uptime(&self) -> f64 {
        if self.running() {
            self.started.lock().unwrap().map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0)
        } else {
            0.0
        }
    }
    pub fn log(&self) -> Vec<String> {
        self.lines.lock().unwrap().iter().cloned().collect()
    }

    pub fn say(&self, line: &str) {
        if line.is_empty() {
            return;
        }
        let stamp = chrono::Local::now().format("%H:%M:%S");
        {
            let mut l = self.lines.lock().unwrap();
            l.push_back(format!("{stamp} {line}"));
            while l.len() > self.keep {
                l.pop_front();
            }
        }
        if line.contains("online as") {
            if let Some(n) =
                line.split(|c: char| !c.is_ascii_alphanumeric()).find(|w| w.starts_with("npub1") && w.len() == 63)
            {
                *self.npub.lock().unwrap() = n.to_string();
            }
        }
        if line.starts_with("config refused") || line.contains(" unset ") {
            *self.last_error.lock().unwrap() = line.to_string();
        }
        tracing::info!("sentire: {line}");
    }

    pub fn start(self: &Arc<Self>) {
        let mut task = self.task.lock().unwrap();
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        self.stopping.store(false, std::sync::atomic::Ordering::SeqCst);
        let me = self.clone();
        *task = Some(tokio::spawn(async move { me.run().await }));
    }

    async fn run(self: Arc<Self>) {
        let mut backoff = 5.0f64;
        while !self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            let began = Instant::now();
            let mut cmd = tokio::process::Command::new(&self.binary);
            cmd.arg(&self.config).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null()).kill_on_drop(true);
            cmd.current_dir(self.config.parent().unwrap_or(Path::new(".")));
            for (k, v) in &self.env {
                cmd.env(k, v);
            }
            #[cfg(unix)]
            cmd.process_group(0);
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("couldn't start {}: {e}", self.binary.display());
                    tracing::error!("sentire: {msg}");
                    *self.last_error.lock().unwrap() = msg;
                    return;
                }
            };
            *self.pid.lock().unwrap() = child.id();
            *self.started.lock().unwrap() = Some(began);
            self.say(&format!("[vectiq] started Sentire (pid {})", child.id().unwrap_or(0)));
            let (out, err) = (child.stdout.take(), child.stderr.take());
            let me = self.clone();
            let errs = tokio::spawn(async move {
                if let Some(e) = err {
                    let mut lines = BufReader::new(e).lines();
                    while let Ok(Some(l)) = lines.next_line().await {
                        me.say(l.trim_end());
                    }
                }
            });
            if let Some(o) = out {
                let mut lines = BufReader::new(o).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    self.say(l.trim_end());
                }
            }
            let code = child.wait().await.ok().and_then(|s| s.code());
            let _ = errs.await;
            *self.pid.lock().unwrap() = None;
            if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            *self.restarts.lock().unwrap() += 1;
            if let Some(last) = self.lines.lock().unwrap().back() {
                if last.contains("refused") || last.contains("unset") {
                    *self.last_error.lock().unwrap() = last.clone();
                }
            }
            self.say(&format!(
                "[vectiq] Sentire stopped (exit {}); starting again in {backoff:.0}s",
                code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
            ));
            tokio::time::sleep(Duration::from_secs_f64(backoff)).await;
            backoff = if began.elapsed().as_secs() > 300 { 5.0 } else { (backoff * 2.0).min(300.0) };
        }
    }

    pub async fn stop(&self) {
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(pid) = self.pid() {
            let group = format!("-{pid}");
            let _ = tokio::process::Command::new("kill").args(["-TERM", "--", &group]).status().await;
            for _ in 0..100 {
                if !self.running() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if self.running() {
                let _ = tokio::process::Command::new("kill").args(["-KILL", "--", &group]).status().await;
            }
        }
        let task = self.task.lock().unwrap().take();
        if let Some(t) = task {
            let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
        }
        *self.pid.lock().unwrap() = None;
        self.say("[vectiq] stopped Sentire");
    }

    pub async fn restart(self: &Arc<Self>) {
        self.stop().await;
        self.start();
    }
}

pub fn ago(seconds: f64) -> String {
    let s = seconds as i64;
    if s >= 86400 {
        format!("{}d {}h", s / 86400, s % 86400 / 3600)
    } else if s >= 3600 {
        format!("{}h {}m", s / 3600, s % 3600 / 60)
    } else if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_sentinel_toml() {
        let cfg = json!({"banned_words": ["spam"], "blocked_links": ["*.bad.io"], "arm": {"delete": true}, "extra": {"bot": {"poll_secs": 200}}});
        let t = build(&cfg, &["g1".into()], "mods");
        assert_eq!(t["bot"]["poll_secs"], 200);
        assert_eq!(t["rules"]["links"][0]["domains"][0], "bad.io");
        assert_eq!(t["vision"], json!({"enabled": false}));
        let text = dumps(&t, "");
        assert!(text.contains("[bot]\nnsec_env = \"SENTINEL_NSEC\""), "{text}");
        assert!(text.contains("[[rules.words]]\nid = \"vectiq-words\""), "{text}");
        assert!(text.contains("[bot.profile]\nname = \"Sentire\""), "{text}");
        assert!(problems(&json!({"ladder": {"warn_at": 5, "kick_at": 2}}))
            .iter()
            .any(|p| p.contains("warn_at < kick_at")));
        assert!(problems(&json!({})).is_empty());
        assert_eq!(ago(3700.0), "1h 1m");
    }

    #[tokio::test]
    async fn supervises_a_process() {
        let dir = std::env::temp_dir().join(format!("vq-sent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-sentinel");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"online as npub1pc5sdve5w6wczjhhnzu4te7ayjujlprm2y4ndx044gzsqx0gq64qytz06y\"\nsleep 30\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let sc = Sidecar::new(script, dir.join("sentinel.toml"), vec![], 50);
        sc.start();
        for _ in 0..50 {
            if !sc.npub.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(*sc.npub.lock().unwrap(), OFFICIAL_NPUB);
        assert!(sc.running());
        sc.stop().await;
        assert!(!sc.running());
        assert!(sc.log().last().unwrap().contains("stopped Sentire"));
    }
}
