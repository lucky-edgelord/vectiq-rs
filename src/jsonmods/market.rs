//! The Marketplace page's work (Python `jsonmods/manager.py`, `library.py` and `market.py`): browse a marketplace
//! (a GitHub repository with `modules/catalog.json`), check, install, update, remove and export modules.
//!
//! Modules without code are files in `<data>/json-modules`, loaded live. Modules with code can't run here: the
//! marketplace's own code modules are built into this version instead, so "installing" one switches it on.
//! Only raw.githubusercontent.com is contacted, and every file is checked against the catalog's checksum.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::{fmt, FOLDER};
use crate::bot::Bot;

pub const RAW: &str = "https://raw.githubusercontent.com";
const CACHE: Duration = Duration::from_secs(300);
/// The marker of a built-in module "installed" from the marketplace (`source.json`, as Python writes one).
pub const BUILT_IN: &str = "built in";

fn repo_ok(r: &str) -> bool {
    let Some((owner, name)) = r.split_once('/') else { return false };
    let ok = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
    (1..=39).contains(&owner.len())
        && owner.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && owner.chars().all(ok)
        && (1..=100).contains(&name.len())
        && name.chars().all(ok)
}

fn branch_ok(b: &str) -> bool {
    (1..=100).contains(&b.len())
        && b.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && b.chars().all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
        && !b.contains("..")
}

fn file_ok(f: &str) -> bool {
    let Some(stem) = f.strip_suffix(fmt::SUFFIX) else { return false };
    (2..=32).contains(&stem.len())
        && stem.starts_with(|c: char| c.is_ascii_lowercase())
        && stem.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub fn valid_source(repo: &str, branch: &str) -> bool {
    repo_ok(repo) && branch_ok(branch)
}

fn id_ok(s: &str) -> bool {
    (2..=32).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Something a person can fix, said in plain words.
#[derive(Debug)]
pub struct Problem(pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Problem {}

fn problem<T>(msg: impl Into<String>) -> anyhow::Result<T> {
    Err(Problem(msg.into()).into())
}

// -- the marketplace --------------------------------------------------------------------------------------------

/// How files are fetched (tests swap in their own).
pub type Getter =
    Arc<dyn Fn(String, usize) -> futures::future::BoxFuture<'static, anyhow::Result<Vec<u8>>> + Send + Sync>;

pub fn http_getter() -> Getter {
    Arc::new(|url: String, limit: usize| {
        Box::pin(async move {
            let client = vector_sdk::net::build_http_client(Duration::from_secs(20)).map_err(|e| anyhow::anyhow!(e))?;
            let r = client
                .get(url.as_str())
                .header("user-agent", "Vectiq (+https://github.com/lucky-edgelord/vectiq-rs)")
                .send()
                .await
                .map_err(|e| Problem(format!("couldn't reach GitHub ({e})")))?;
            let code = r.status().as_u16();
            if code == 404 {
                return problem("not found");
            }
            if code >= 400 {
                return problem(format!("GitHub answered {code}"));
            }
            let b = r.bytes().await.map_err(|e| Problem(format!("couldn't reach GitHub ({e})")))?;
            if b.len() > limit {
                return problem("the file is too big");
            }
            Ok(b.to_vec())
        })
    })
}

static GETTER: Mutex<Option<Getter>> = Mutex::new(None);
type Cached = Option<(String, Instant, Value)>;
static CATALOG: Mutex<Cached> = Mutex::new(None);

/// Fetch through `g` from now on (tests).
pub fn set_getter(g: Getter) {
    *GETTER.lock().unwrap() = Some(g);
    *CATALOG.lock().unwrap() = None;
}

fn getter() -> Getter {
    GETTER.lock().unwrap().clone().unwrap_or_else(http_getter)
}

pub struct Market {
    pub repo: String,
    pub branch: String,
}

impl Market {
    pub fn of(bot: &Bot) -> anyhow::Result<Market> {
        let c = bot.config();
        let (repo, branch) = (c.str("marketplace.repo", ""), c.str("marketplace.branch", "main"));
        if !valid_source(&repo, &branch) {
            return problem(format!(
                "'{repo}' on '{branch}' isn't a GitHub repository and branch (use owner/name and main)"
            ));
        }
        Ok(Market { repo, branch })
    }

    pub fn url(&self, file: &str) -> String {
        format!("{RAW}/{}/{}/modules/{file}", self.repo, self.branch)
    }

    pub async fn catalog(&self, fresh: bool) -> anyhow::Result<Value> {
        let key = format!("{}@{}", self.repo, self.branch);
        if !fresh {
            if let Some((k, at, v)) = CATALOG.lock().unwrap().as_ref() {
                if *k == key && at.elapsed() < CACHE {
                    return Ok(v.clone());
                }
            }
        }
        let raw = match getter()(self.url("catalog.json"), 5_000_000).await {
            Ok(r) => r,
            Err(e) if e.to_string().contains("not found") => {
                return problem(format!("{} has no module catalog ({e})", self.repo))
            }
            Err(e) => return problem(e.to_string()),
        };
        let text = String::from_utf8_lossy(&raw);
        let Ok(cat) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
            return problem(format!("{}'s modules/catalog.json isn't valid JSON", self.repo));
        };
        if cat["format"] != fmt::CATALOG_FORMAT || !cat["modules"].is_array() {
            return problem(format!(
                "{} has no module catalog (modules/catalog.json with format {})",
                self.repo,
                fmt::CATALOG_FORMAT
            ));
        }
        let entries: Vec<Value> = cat["modules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| {
                id_ok(e["id"].as_str().unwrap_or(""))
                    && file_ok(e["file"].as_str().unwrap_or(""))
                    && e["sha256"].as_str().is_some_and(|s| {
                        s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                    })
            })
            .map(clean_media)
            .collect();
        let mut cat = cat.clone();
        cat["modules"] = json!(entries);
        cat["media"] = json!(self.url(""));
        *CATALOG.lock().unwrap() = Some((key, Instant::now(), cat.clone()));
        Ok(cat)
    }

    /// The module (checked), its exact bytes, and its catalog entry.
    pub async fn download(&self, mid: &str, reserved: &[&str]) -> anyhow::Result<(Value, Vec<u8>, Value)> {
        let cat = self.catalog(false).await?;
        let Some(entry) = cat["modules"].as_array().into_iter().flatten().find(|e| e["id"] == mid).cloned() else {
            return problem(format!("{} has no module {mid}", self.repo));
        };
        let raw = getter()(self.url(entry["file"].as_str().unwrap_or("")), fmt::MAX_FILE_BYTES)
            .await
            .map_err(|e| Problem(e.to_string()))?;
        if fmt::digest(&raw) != entry["sha256"].as_str().unwrap_or("") {
            *CATALOG.lock().unwrap() = None;
            return problem(format!(
                "{} doesn't match the catalog's checksum, so it wasn't used. The marketplace may be mid-update; try again in a minute.",
                entry["name"].as_str().unwrap_or(mid)
            ));
        }
        let checked = fmt::validate(&raw, reserved);
        let Some(m) = checked.module else {
            return problem(format!("{mid} isn't a valid module: {}", checked.errors.join("; ")));
        };
        if m["id"] != mid {
            return problem(format!("the file listed as {mid} is really {}", m["id"].as_str().unwrap_or("")));
        }
        Ok((m, raw, entry))
    }

    /// A module's plugin, from next to its file in the marketplace, checked against the module's checksum.
    pub async fn plugin(&self, m: &Value) -> anyhow::Result<Vec<u8>> {
        let file = m["wasm"]["file"].as_str().unwrap_or("");
        if file.is_empty() {
            return problem("its plugin file isn't named (wasm.file)");
        }
        let bytes =
            getter()(self.url(file), fmt::MAX_WASM_BYTES).await.map_err(|e| Problem(format!("its plugin: {e}")))?;
        if fmt::digest(&bytes) != m["wasm"]["sha256"].as_str().unwrap_or("") {
            return problem("its plugin doesn't match the module's checksum, so it wasn't used");
        }
        Ok(bytes)
    }
}

/// A pasted module's plugin (base64 in wasm.data), checked against its checksum.
pub fn inline_plugin(m: &Value) -> anyhow::Result<Option<Vec<u8>>> {
    use base64::Engine;
    let Some(data) = m["wasm"]["data"].as_str() else { return Ok(None) };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| Problem("wasm.data isn't base64".into()))?;
    if fmt::digest(&bytes) != m["wasm"]["sha256"].as_str().unwrap_or("") {
        return problem("its plugin doesn't match wasm.sha256, so it wasn't used");
    }
    Ok(Some(bytes))
}

fn media_ok(v: &Value) -> bool {
    let Some(p) = v.as_str() else { return false };
    let Some(rest) = p.strip_prefix("media/") else { return false };
    let ext_ok = [".png", ".jpg", ".jpeg", ".webp", ".gif"].iter().any(|e| rest.to_lowercase().ends_with(e));
    ext_ok
        && rest.len() <= 125
        && rest.starts_with(|c: char| c.is_ascii_alphanumeric() || "_-".contains(c))
        && rest.chars().all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
        && !p.contains("..")
        && !p.contains("//")
}

fn emoji_ok(v: &Value) -> bool {
    let Some(s) = v.as_str().map(str::trim) else { return false };
    (1..=8).contains(&s.chars().count())
        && !s.chars().any(|c| c.is_ascii_alphanumeric() || "<>/\\\"'&".contains(c) || c.is_whitespace())
}

/// Keep only pictures that live in the marketplace itself (`media/...`).
fn clean_media(e: &Value) -> Value {
    let mut e = e.clone();
    let icon = e["icon"].clone();
    e["icon"] = if media_ok(&icon) || emoji_ok(&icon) { icon } else { json!("") };
    let images: Vec<Value> = e["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| media_ok(&i["src"]))
        .take(6)
        .map(|i| json!({"src": i["src"], "caption": i["caption"].as_str().unwrap_or("").chars().take(160).collect::<String>()}))
        .collect();
    e["images"] = json!(images);
    e
}

// -- the library: installed JSON modules ------------------------------------------------------------------------

pub struct Library {
    pub dir: PathBuf,
}

impl Library {
    pub fn of(bot: &Bot) -> Library {
        Library { dir: bot.config().data_dir.join(FOLDER) }
    }

    pub fn file(&self, mid: &str) -> PathBuf {
        self.dir.join(format!("{mid}{}", fmt::SUFFIX))
    }

    fn source_file(&self, mid: &str) -> PathBuf {
        self.dir.join(format!("{mid}.source.json"))
    }

    pub fn ids(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(fmt::SUFFIX)).map(String::from))
            .collect();
        out.sort();
        out
    }

    pub fn read(&self, mid: &str, reserved: &[&str]) -> Option<Value> {
        let raw = std::fs::read(self.file(mid)).ok()?;
        fmt::validate(&raw, reserved).module.filter(|m| m["id"] == mid)
    }

    /// Why an installed file can't be used (edited by hand, or Vectiq got stricter).
    pub fn problem(&self, mid: &str, reserved: &[&str]) -> String {
        match std::fs::read(self.file(mid)) {
            Err(e) => e.to_string(),
            Ok(raw) => {
                let c = fmt::validate(&raw, reserved);
                match c.module {
                    None => c.errors.join("; "),
                    Some(m) if m["id"] != mid => format!("the file says its id is {}", m["id"].as_str().unwrap_or("")),
                    Some(_) => String::new(),
                }
            }
        }
    }

    pub fn source(&self, mid: &str) -> Value {
        std::fs::read_to_string(self.source_file(mid))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(json!({}))
    }

    pub fn write_source(&self, mid: &str, source: &str, sha256: &str, release: &str) -> std::io::Result<()> {
        self.write_source_with(mid, source, sha256, release, json!({}))
    }

    /// [`Library::write_source`] plus extra fields (a built-in module keeps its catalog icon).
    pub fn write_source_with(
        &self,
        mid: &str,
        source: &str,
        sha256: &str,
        release: &str,
        extra: Value,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut v = json!({"source": source, "sha256": sha256, "release": release, "installed_at": at});
        for (k, x) in extra.as_object().cloned().unwrap_or_default() {
            v[k] = x;
        }
        std::fs::write(self.source_file(mid), serde_json::to_string_pretty(&v).unwrap_or_default() + "\n")
    }

    pub fn save(&self, module: &Value, source: &str, sha256: &str) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let mid = module["id"].as_str().unwrap_or("");
        let path = self.file(mid);
        let text = fmt::dumps(module);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &text)?;
        std::fs::rename(&tmp, &path)?;
        let sha = if sha256.is_empty() { fmt::digest(text.as_bytes()) } else { sha256.to_string() };
        self.write_source(mid, source, &sha, module["release"].as_str().unwrap_or(""))?;
        Ok(path)
    }

    pub fn remove(&self, mid: &str) {
        let _ = std::fs::remove_file(self.file(mid));
        let _ = std::fs::remove_file(self.source_file(mid));
        let _ = std::fs::remove_dir_all(self.dir.join(".code").join(mid));
        let _ = std::fs::remove_file(self.dir.join(".wasm").join(format!("{mid}.wasm")));
    }
}

// -- the bot's side ------------------------------------------------------------------------------------------------

/// The marketplace's code modules, built into this version: (id, label, help).
pub fn built_in() -> Vec<(String, String, String)> {
    crate::modules::market_meta()
        .into_iter()
        .map(|m| {
            let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
            (s("name"), s("label"), s("help"))
        })
        .collect()
}

fn is_built_in(mid: &str) -> bool {
    built_in().iter().any(|b| b.0 == mid)
}

/// The ids no JSON module may take: every module compiled in.
pub fn reserved() -> Vec<&'static str> {
    crate::modules::all().iter().map(|m| m.id()).filter(|i| !i.is_empty()).collect()
}

fn is_json(bot: &Bot, mid: &str) -> bool {
    !reserved().contains(&mid) && bot.module(mid).is_some()
}

/// What the "Add a module" screen shows before installing: errors, notes, what's in it, what happens.
pub fn check(bot: &Bot, raw: &[u8]) -> Value {
    let res = reserved();
    let c = fmt::validate(raw, &res);
    let mut out = json!({"ok": c.module.is_some() && c.errors.is_empty(), "errors": c.errors, "warnings": c.warnings});
    if let Some(m) = c.module.filter(|_| out["ok"] == true) {
        out["module"] = fmt::summary(&m);
        for (k, v) in fit(bot, &m) {
            out[k] = v;
        }
    }
    out
}

fn fit(bot: &Bot, m: &Value) -> Map<String, Value> {
    let mid = m["id"].as_str().unwrap_or("");
    let runs = fmt::runs(m);
    let blocked = if runs == ["python"] {
        "This module runs Python only, which this version of Vectiq doesn't. Modules with a WebAssembly build run here, and the marketplace's own modules with code are built in: Browse lists them.".to_string()
    } else if runs.contains(&"wasm") && !allow_code(bot) {
        "Modules with code can't be installed until an owner turns on Settings → Marketplace → Allow modules with code."
            .to_string()
    } else {
        String::new()
    };
    let installed = Library::of(bot)
        .read(mid, &reserved())
        .and_then(|x| x["release"].as_str().map(String::from))
        .unwrap_or_default();
    let provides = m["provides"].as_str().unwrap_or("");
    let rivals: Vec<Value> = if provides.is_empty() {
        vec![]
    } else {
        crate::web::settings::module_meta()
            .into_iter()
            .filter(|x| x["slot"] == provides && x["name"] != mid)
            .map(|x| x["label"].clone())
            .collect()
    };
    let mut out = Map::new();
    out.insert("blocked".into(), json!(blocked));
    out.insert("runtime".into(), json!("wasm")); // what this bot runs (the Python bot runs Python)
    out.insert("installed_release".into(), json!(installed));
    out.insert("replaces".into(), json!(rivals));
    out
}

pub fn allow_code(bot: &Bot) -> bool {
    bot.config().bool("marketplace.allow_code", false)
}

/// The installed list: JSON modules, and the built-in ones that were "installed" or are switched on.
pub fn installed(bot: &Bot) -> Vec<Value> {
    let lib = Library::of(bot);
    let res = reserved();
    let c = bot.config().clone();
    let mut out = vec![];
    for mid in lib.ids().into_iter().filter(|i| !res.contains(&i.as_str())) {
        let data = lib.read(&mid, &res);
        let src = lib.source(&mid);
        let on = is_json(bot, &mid) && c.enabled(&mid);
        let d = data.clone().unwrap_or(json!({}));
        let problem = if data.is_none() {
            lib.problem(&mid, &res)
        } else if bot.module(&mid).is_none() {
            super::unloadable(&d, &c.data_dir, allow_code(bot)).unwrap_or_else(|| "it isn't loaded".into())
        } else {
            crate::wasm::plugin::problem_of(&c.data_dir, &mid)
        };
        let mut commands: Vec<Value> =
            d["commands"].as_array().into_iter().flatten().map(|x| x["name"].clone()).collect();
        commands.extend(d["wasm"]["commands"].as_array().into_iter().flatten().map(|x| x["name"].clone()));
        let source = src["source"].as_str().unwrap_or("").to_string();
        out.push(json!({
            "id": mid, "name": d.get("name").cloned().unwrap_or(json!(mid)), "summary": d.get("summary").cloned().unwrap_or(json!("")),
            "release": d.get("release").cloned().unwrap_or(json!("")), "kind": if data.is_some() { fmt::kind(&d) } else { "" },
            "source": source, "sha256": src.get("sha256").cloned().unwrap_or(json!("")), "installed_at": src.get("installed_at").cloned().unwrap_or(json!(0)),
            "on": on, "loaded": on && bot.module(&mid).is_some(), "problem": problem, "runs": fmt::runs(&d),
            "permissions": fmt::permission_lines(&d),
            "skipped": super::loaded().into_iter().find(|x| x["name"] == mid).map(|x| x["skipped"].clone()).unwrap_or(json!([])),
            "commands": commands,
            "settings": d["settings"].as_array().is_some_and(|s| !s.is_empty()),
            "icon": d.get("icon").cloned().unwrap_or(json!("")), "media": media_for(bot, &source),
        }));
    }
    for (mid, label, help) in built_in() {
        let src = lib.source(&mid);
        // our marker, or a Python install of it (its file and source are still there)
        let marked = src["source"] == BUILT_IN || (lib.file(&mid).exists() && src.get("source").is_some());
        let on = c.enabled(&mid);
        if !marked && !on {
            continue;
        }
        let commands: Vec<String> =
            bot.commands().iter().filter(|x| x.module_id == mid).map(|x| x.name.to_string()).collect();
        out.push(json!({
            "id": mid, "name": label, "summary": help, "release": src.get("release").cloned().unwrap_or(json!("")),
            "kind": "data", "source": BUILT_IN, "sha256": "", "installed_at": src.get("installed_at").cloned().unwrap_or(json!(0)),
            "on": on, "loaded": on, "problem": "", "skipped": [], "commands": commands, "settings": true,
            "icon": src.get("icon").cloned().unwrap_or(json!("")), "media": if marked { media_for(bot, &format!("marketplace {}", c.str("marketplace.repo", ""))) } else { String::new() },
        }));
    }
    out
}

/// Where an installed module's pictures are: the modules/ folder of the marketplace it came from.
fn media_for(bot: &Bot, source: &str) -> String {
    let c = bot.config();
    let repo = source.strip_prefix("marketplace ").unwrap_or("");
    let branch =
        if repo == c.str("marketplace.repo", "") { c.str("marketplace.branch", "main") } else { "main".into() };
    if !repo.is_empty() && valid_source(repo, &branch) {
        format!("{RAW}/{repo}/{branch}/modules/")
    } else {
        String::new()
    }
}

/// Installed JSON modules can be saved as a file.
pub fn exportable(bot: &Bot) -> Vec<Value> {
    let lib = Library::of(bot);
    let res = reserved();
    lib.ids()
        .into_iter()
        .filter_map(|mid| lib.read(&mid, &res))
        .map(|m| json!({"id": m["id"], "name": m["name"], "from": "json", "settings": m["settings"].as_array().is_some_and(|s| !s.is_empty())}))
        .collect()
}

pub async fn browse(bot: &Bot, fresh: bool) -> Value {
    let c = bot.config().clone();
    let mut out = json!({"repo": c.get("marketplace.repo"), "branch": c.get("marketplace.branch"), "allow_code": allow_code(bot),
                         "runtime": "wasm", "modules": [], "groups": [], "error": "", "media": ""});
    let cat = match Market::of(bot) {
        Ok(m) => m.catalog(fresh).await,
        Err(e) => Err(e),
    };
    let cat = match cat {
        Ok(c) => c,
        Err(e) => {
            out["error"] = json!(e.to_string());
            return out;
        }
    };
    out["media"] = cat["media"].clone();
    let mine: Vec<Value> = installed(bot);
    let mut groups = std::collections::BTreeSet::new();
    let mut list = vec![];
    for e in cat["modules"].as_array().into_iter().flatten() {
        let mid = e["id"].as_str().unwrap_or("");
        let have = mine.iter().find(|x| x["id"] == mid);
        let mut e = e.clone();
        if is_built_in(mid) {
            // built into this version: nothing is downloaded, "Get" switches it on
            e["kind"] = json!("data");
            e["installed_release"] =
                json!(if have.is_some_and(|h| h["on"] == true) { e["release"].as_str().unwrap_or("") } else { "" });
            e["update"] = json!(false);
            e["blocked"] = json!(false);
        } else {
            let taken = reserved().contains(&mid);
            e["installed_release"] = have.map(|h| h["release"].clone()).unwrap_or(json!(""));
            e["update"] = json!(have.is_some_and(|h| h["sha256"] != e["sha256"]));
            // a catalog says which builds a module has; one from before WebAssembly builds has Python only
            let wasm = e["runs"].as_array().is_some_and(|r| r.iter().any(|x| x == "wasm"));
            e["blocked"] = json!(taken || (e["kind"] == "code" && (!wasm || !allow_code(bot))));
            e["runs_here"] = json!(e["kind"] != "code" || wasm);
        }
        groups.insert(e["group"].as_str().unwrap_or("Other").to_string());
        list.push(e);
    }
    out["modules"] = json!(list);
    out["groups"] = json!(groups.into_iter().collect::<Vec<_>>());
    out
}

/// A marketplace module, downloaded and checked but not installed.
pub async fn preview(bot: &Bot, mid: &str) -> anyhow::Result<Value> {
    let market = Market::of(bot)?;
    if is_built_in(mid) {
        let cat = market.catalog(false).await?;
        let Some(e) = cat["modules"].as_array().into_iter().flatten().find(|e| e["id"] == mid).cloned() else {
            return problem(format!("{} has no module {mid}", market.repo));
        };
        let mut s = e.clone();
        for (k, d) in [
            ("description", json!("")),
            ("author", json!("")),
            ("license", json!("")),
            ("homepage", json!("")),
            ("tags", json!([])),
            ("provides", json!("")),
            ("icon", json!("")),
            ("images", json!([])),
            ("summary", json!("")),
        ] {
            if s.get(k).is_none() {
                s[k] = d;
            }
        }
        s["kind"] = json!("data");
        s["commands"] =
            json!(bot.commands().iter().filter(|x| x.module_id == mid).map(|x| x.name.to_string()).collect::<Vec<_>>());
        s["autoresponders"] = json!(0);
        s["timers"] = json!(0);
        s["settings"] = json!(crate::modules::market_meta()
            .into_iter()
            .find(|m| m["name"] == mid)
            .map(|m| m["fields"].as_array().into_iter().flatten().map(|f| f["label"].clone()).collect::<Vec<_>>())
            .unwrap_or_default());
        s["files"] = json!([]);
        s["packages"] = json!([]);
        let on = bot.config().enabled(mid);
        return Ok(json!({"ok": true, "errors": [], "module": s, "blocked": "", "replaces": [], "runtime": "wasm",
                         "installed_release": if on { e["release"].clone() } else { json!("") },
                         "warnings": ["Built into this version of Vectiq: nothing is downloaded, and installing switches it on."]}));
    }
    let (_, raw, _) = market.download(mid, &reserved()).await?;
    Ok(check(bot, &raw))
}

/// Switch a module on or off the way the Settings page does (its rivals for the same job switch off).
async fn switch(bot: &Bot, mid: &str, on: bool, by: &str) -> anyhow::Result<()> {
    let mut changes = Map::new();
    changes.insert(format!("modules.{mid}"), json!(on));
    if on {
        crate::web::settings::with_rivals(&mut changes);
    }
    let list: Vec<(String, Option<Value>)> = changes.into_iter().map(|(k, v)| (k, Some(v))).collect();
    crate::web::settings::save_overrides_for(bot, &list, by).await?.map_err(|e| Problem(e).into())
}

/// Load (or reload) an installed JSON module into the running bot.
fn load_live(bot: &Bot, m: &Value) -> anyhow::Result<()> {
    let mid = m["id"].as_str().unwrap_or("").to_string();
    let taken: Vec<String> = bot
        .commands()
        .iter()
        .filter(|c| c.module_id != mid)
        .flat_map(|c| std::iter::once(c.name.to_string()).chain(c.aliases.iter().map(|a| a.to_string())))
        .collect();
    let data_dir = bot.config().data_dir.clone();
    let (module, skipped, _) = super::build(m, &data_dir, &taken, allow_code(bot)).map_err(Problem)?;
    super::remember(&mid, super::meta_of(m, &skipped));
    bot.add_module(module);
    Ok(())
}

/// Install or update a checked module and load it. Returns {"id", "name", "release", "message"}.
pub async fn install(
    bot: &Bot,
    m: Value,
    source: &str,
    sha256: &str,
    on: Option<bool>,
    by: &str,
    plugin: Option<Vec<u8>>,
) -> anyhow::Result<Value> {
    let f = fit(bot, &m);
    if let Some(b) = f["blocked"].as_str().filter(|b| !b.is_empty()) {
        return problem(b);
    }
    let mid = m["id"].as_str().unwrap_or("").to_string();
    let (name, release) =
        (m["name"].as_str().unwrap_or(&mid).to_string(), m["release"].as_str().unwrap_or("").to_string());
    let was_on = is_json(bot, &mid) && bot.config().enabled(&mid);
    let lib = Library::of(bot);
    let mut m = m;
    if m.get("wasm").is_some_and(Value::is_object) {
        let bytes = match plugin {
            Some(b) => b,
            None => match inline_plugin(&m)? {
                Some(b) => b,
                None => return problem("its plugin wasn't included (wasm.data) and it isn't from a marketplace"),
            },
        };
        // try it before keeping it: a file that isn't a component this bot runs is refused here, not at the next start
        if let Err(e) = crate::wasm::load(&m, &bytes, &bot.config().data_dir, None) {
            return problem(e.to_string());
        }
        let path = super::wasm_path(&bot.config().data_dir, &mid);
        std::fs::create_dir_all(path.parent().expect("a folder"))?;
        std::fs::write(&path, &bytes)?;
        if let Some(w) = m["wasm"].as_object_mut() {
            w.remove("data"); // kept as the file now
            w.insert("file".into(), json!(format!("{mid}.wasm")));
        }
    }
    lib.save(&m, source, sha256)?;
    load_live(bot, &m)?;
    let verb = if f["installed_release"].as_str().is_some_and(|r| !r.is_empty()) { "Updated" } else { "Installed" };
    let on = on.unwrap_or(fmt::kind(&m) == "data"); // code never switches itself on
    let message = if was_on {
        bot.changed.notify_one();
        format!("{verb} {name} {release} and reloaded it.")
    } else if on {
        switch(bot, &mid, true, by).await?;
        format!("{verb} {name} {release} and switched it on.")
    } else {
        format!("{verb} {name} {release}. It's off: switch it on when you're ready.")
    };
    tracing::info!("{} {mid} ({source}) by {by}", verb.to_lowercase());
    Ok(json!({"id": mid, "name": name, "release": release, "message": message}))
}

pub async fn install_text(bot: &Bot, raw: &[u8], source: &str, on: Option<bool>, by: &str) -> anyhow::Result<Value> {
    let c = fmt::validate(raw, &reserved());
    match c.module.filter(|_| c.errors.is_empty()) {
        Some(m) => install(bot, m, source, "", on, by, None).await,
        None => problem(format!("That isn't a module Vectiq can use: {}", c.errors.join("; "))),
    }
}

pub async fn install_from_market(bot: &Bot, mid: &str, on: Option<bool>, by: &str) -> anyhow::Result<Value> {
    let market = Market::of(bot)?;
    if is_built_in(mid) {
        let cat = market.catalog(false).await?;
        let e = cat["modules"].as_array().into_iter().flatten().find(|e| e["id"] == mid).cloned().unwrap_or(json!({}));
        let (name, release) = (
            built_in().into_iter().find(|b| b.0 == mid).map(|b| b.1).unwrap_or_else(|| mid.to_string()),
            e["release"].as_str().unwrap_or("").to_string(),
        );
        Library::of(bot).write_source_with(mid, BUILT_IN, "", &release, json!({"icon": e["icon"]}))?;
        let message = if on == Some(false) {
            format!("Installed {name} {release}. It's off: switch it on when you're ready.")
        } else {
            switch(bot, mid, true, by).await?;
            format!("Installed {name} {release} and switched it on. It's built into this version of Vectiq.")
        };
        tracing::info!("installed {mid} (built in) by {by}");
        return Ok(json!({"id": mid, "name": name, "release": release, "message": message}));
    }
    let (m, raw, _) = market.download(mid, &reserved()).await?;
    let blocked = fit(bot, &m)["blocked"].as_str().unwrap_or("").to_string();
    if !blocked.is_empty() {
        return problem(blocked);
    }
    let plugin = if m.get("wasm").is_some_and(Value::is_object) { Some(market.plugin(&m).await?) } else { None };
    install(bot, m, &format!("marketplace {}", market.repo), &fmt::digest(&raw), on, by, plugin).await
}

pub async fn remove(bot: &Bot, mid: &str, by: &str) -> anyhow::Result<String> {
    let lib = Library::of(bot);
    if let Some((_, label, _)) = built_in().into_iter().find(|b| b.0 == mid) {
        if bot.config().enabled(mid) {
            switch(bot, mid, false, by).await?;
        }
        lib.remove(mid); // our marker, and Python's copy of the module if it installed one
        return Ok(format!("Removed {label}. Its settings are kept in case you add it again."));
    }
    if !lib.file(mid).exists() {
        return problem(format!("No JSON module called {mid} is installed."));
    }
    let label =
        lib.read(mid, &reserved()).and_then(|m| m["name"].as_str().map(String::from)).unwrap_or(mid.to_string());
    if is_json(bot, mid) && bot.config().enabled(mid) {
        switch(bot, mid, false, by).await?;
    }
    lib.remove(mid);
    bot.drop_module(mid);
    crate::wasm::plugin::forget(&bot.config().data_dir, mid); // its timers stop; its stored data stays, like its settings
    super::forget(mid);
    // forget its on/off switch, or the config would name a module that no longer exists; its settings stay
    crate::web::settings::save_overrides_for(bot, &[(format!("modules.{mid}"), None)], by).await?.map_err(Problem)?;
    tracing::info!("removed {mid} by {by}");
    Ok(format!("Removed {label}. Its settings are kept in case you add it again."))
}

/// A module as a JSON module file. `with_settings` makes the current values the defaults (secrets never).
pub fn export(bot: &Bot, name: &str, with_settings: bool) -> anyhow::Result<Value> {
    if let Some((_, label, _)) = built_in().into_iter().find(|b| b.0 == name) {
        return problem(format!("{label} is built into Vectiq, so there's nothing to export."));
    }
    if reserved().contains(&name) {
        let label = bot.module(name).map(|m| m.title().to_string()).unwrap_or(name.to_string());
        return problem(format!("{label} is built into Vectiq, so there's nothing to export."));
    }
    let lib = Library::of(bot);
    if !lib.file(name).exists() {
        return problem(format!("There's no module called {name}."));
    }
    let Some(mut data) = lib.read(name, &reserved()) else {
        return problem(format!("{name}'s file can't be read: {}", lib.problem(name, &reserved())));
    };
    if with_settings {
        let current = bot.config().get(name).cloned().unwrap_or(json!({}));
        if let Some(sets) = data["settings"].as_array_mut() {
            for s in sets {
                let key = s["key"].as_str().unwrap_or("").to_string();
                if let Some(v) = current.get(&key) {
                    if !fmt::private(&key, Some(s)) {
                        s["default"] = v.clone();
                    }
                }
            }
        }
    }
    // a plugin travels inside the file, so the export installs anywhere on its own
    if data.get("wasm").is_some_and(Value::is_object) {
        use base64::Engine;
        let path = super::wasm_path(&bot.config().data_dir, name);
        let bytes = std::fs::read(&path).map_err(|e| Problem(format!("{name}'s plugin file can't be read: {e}")))?;
        if let Some(w) = data["wasm"].as_object_mut() {
            w.remove("file");
            w.insert("data".into(), json!(base64::engine::general_purpose::STANDARD.encode(bytes)));
        }
    }
    let text = fmt::dumps(&data);
    let c = fmt::validate_sized(text.as_bytes(), &reserved(), fmt::MAX_FILE_BYTES + fmt::MAX_WASM_BYTES * 4 / 3 + 1000);
    match c.module.filter(|_| c.errors.is_empty()) {
        Some(m) => Ok(m),
        None => problem(format!("{name} can't be exported as it is: {}", c.errors.join("; "))),
    }
}
