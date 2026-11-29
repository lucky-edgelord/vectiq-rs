//! Sentire as a module: Vectiq runs the Sentire moderation bot beside itself and manages it (Python
//! `cogs/sentire.py`). `sentire_official` invites the one VectorPrivacy runs instead.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::sentire::{self as s, ago, Sidecar};
use crate::vector::perm;

#[derive(Default)]
pub struct State {
    sidecar: Mutex<Option<Arc<Sidecar>>>,
    note: Mutex<String>,
    building: std::sync::atomic::AtomicBool,
    notes: Mutex<Vec<String>>,
}

fn cfg(bot: &Bot) -> Value {
    s::deep_merge(&s::defaults(), &bot.config().get("sentire").cloned().unwrap_or(Value::Null))
}

fn sidecar(bot: &Bot) -> Option<Arc<Sidecar>> {
    bot.state::<State>().sidecar.lock().unwrap().clone()
}

/// The bits a Sentire role needs: Manage Messages to delete, Kick and Ban to carry out its ladder.
pub fn role_bits(delete: bool, kick: bool, ban: bool) -> u64 {
    (if delete { perm::MANAGE_MESSAGES } else { 0 })
        | (if kick { perm::KICK } else { 0 })
        | (if ban { perm::BAN } else { 0 })
}

fn bits(bot: &Bot) -> u64 {
    let c = cfg(bot);
    let a = |k: &str| c["arm"][k].as_bool().unwrap_or(false);
    role_bits(
        a("delete") || a("warn"),
        a("kick") || a("raid"),
        a("ban") || (a("raid") && c["raid"]["response"] == "ban"),
    )
}

/// Create or update the role and make sure the member has it. Returns what happened.
pub async fn apply_role(bot: &Bot, gid: &str, npub: &str, name: &str, bits: u64) -> anyhow::Result<String> {
    anyhow::ensure!(bot.vector.members(gid).await.iter().any(|m| m == npub), "it hasn't joined this community yet");
    let existing = bot.vector.roles(gid).await.into_iter().find(|r| r.name == name);
    let (role, what) = match existing {
        Some(r) => {
            if bot.vector.role_permissions(gid, &r.id).await != Some(bits) {
                bot.vector.set_role_permissions(gid, &r.id, bits).await?;
            }
            (r, format!("updated the **{name}** role"))
        }
        None => {
            let r = bot.vector.create_role(gid, name).await?;
            bot.vector.set_role_permissions(gid, &r.id, bits).await?;
            (r, format!("made the **{name}** role"))
        }
    };
    if !bot.vector.member_roles(gid, npub).await.contains(&role.id) {
        bot.vector.add_role(gid, npub, &role.id).await?;
    }
    Ok(what)
}

/// Invite `npub`; once it has joined (checked every 10 s for 10 minutes), give it the role.
pub async fn invite_and_grant(bot: &Arc<Bot>, gid: &str, npub: &str, name: &str, bits: u64) -> anyhow::Result<()> {
    if !bot.vector.members(gid).await.iter().any(|m| m == npub) {
        bot.vector.invite(gid, npub).await?;
    }
    let (bot, gid, npub, name) = (bot.clone(), gid.to_string(), npub.to_string(), name.to_string());
    tokio::spawn(async move {
        for _ in 0..60 {
            if bot.vector.members(&gid).await.contains(&npub) {
                match apply_role(&bot, &gid, &npub, &name, bits).await {
                    Ok(w) => tracing::info!("sentire: {w} in {gid}"),
                    Err(e) => tracing::warn!("sentire: couldn't give it a role in {gid}: {e:#}"),
                }
                return;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
        tracing::warn!("sentire: it didn't join {gid} in time; give it the {name} role by hand");
    });
    Ok(())
}

/// Community ids for sentinel.toml: the configured ones, or every community Vectiq serves.
async fn communities(bot: &Bot) -> Vec<String> {
    let wanted: Vec<String> = cfg(bot)["communities"]
        .as_array()
        .map(|a| {
            a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()).to_lowercase()).collect()
        })
        .unwrap_or_default();
    let mut out = vec![];
    for g in bot.vector.communities().await {
        if !bot.serves(&g).await {
            continue;
        }
        if wanted.is_empty()
            || wanted.contains(&g.to_lowercase())
            || wanted.contains(&bot.vector.community_name(&g).await.to_lowercase())
        {
            out.push(g);
        }
    }
    if out.is_empty() {
        vec!["*".into()]
    } else {
        out
    }
}

async fn mod_channel(bot: &Bot) -> String {
    let c = cfg(bot);
    let own = c["mod_channel"].as_str().unwrap_or("").to_string();
    let reference = if own.is_empty() { bot.config().str("moderation.log_channel", "") } else { own };
    if reference.is_empty() {
        return String::new();
    }
    for g in bot.vector.communities().await {
        if let Some(ch) = bot.find_channel(&g, &reference).await {
            return ch.name;
        }
    }
    reference
}

fn config_path(bot: &Bot) -> PathBuf {
    let own = cfg(bot)["config_file"].as_str().unwrap_or("").to_string();
    if own.is_empty() {
        s::home(&bot.config().data_dir).join("sentinel.toml")
    } else {
        PathBuf::from(own)
    }
}

async fn write_config(bot: &Bot) -> bool {
    let c = cfg(bot);
    if !c["config_file"].as_str().unwrap_or("").is_empty() {
        return false;
    }
    let data = s::build(&c, &communities(bot).await, &mod_channel(bot).await);
    s::write(&config_path(bot), &data)
}

pub async fn boot(bot: &Bot) {
    if sidecar(bot).is_some_and(|sc| sc.running()) {
        return;
    }
    let c = cfg(bot);
    let data_dir = bot.config().data_dir.clone();
    let note = |t: String| *bot.state::<State>().note.lock().unwrap() = t;
    let Some(binary) = s::find_binary(c["binary"].as_str().unwrap_or(""), &data_dir) else {
        note("Sentire isn't installed yet. Run `!sentire install` as an owner (needs plugins.allow_install), or put a `sentinel` binary on the PATH.".into());
        tracing::warn!("sentire: not installed");
        return;
    };
    let bad = s::problems(&c);
    if !bad.is_empty() {
        note(bad.join("; "));
        tracing::error!("sentire: settings refused: {}", bad.join("; "));
        return;
    }
    let nsec = match s::identity(&data_dir) {
        Ok(n) => n,
        Err(e) => {
            note(format!("couldn't make Sentire's identity: {e}"));
            return;
        }
    };
    write_config(bot).await;
    let env = vec![(s::NSEC_ENV.to_string(), nsec), ("HOME".into(), s::home(&data_dir).to_string_lossy().to_string())];
    let sc = Sidecar::new(binary, config_path(bot), env, c["log_lines"].as_u64().unwrap_or(300) as usize);
    sc.start();
    *bot.state::<State>().sidecar.lock().unwrap() = Some(sc);
    note(String::new());
}

/// For chat and the dashboard.
pub async fn status(bot: &Bot) -> Value {
    let sc = sidecar(bot);
    let c = cfg(bot);
    let st = bot.state::<State>();
    let err = sc
        .as_ref()
        .map(|s| s.last_error.lock().unwrap().clone())
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| st.note.lock().unwrap().clone());
    let armed: Vec<String> = c["arm"]
        .as_object()
        .map(|a| a.iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k.clone()).collect())
        .unwrap_or_default();
    json!({
        "running": sc.as_ref().is_some_and(|s| s.running()),
        "npub": sc.as_ref().map(|s| s.npub.lock().unwrap().clone()).unwrap_or_default(),
        "pid": sc.as_ref().and_then(|s| s.pid()),
        "uptime": sc.as_ref().map(|s| s.uptime()).unwrap_or(0.0),
        "restarts": sc.as_ref().map(|s| *s.restarts.lock().unwrap()).unwrap_or(0),
        "error": err,
        "building": st.building.load(std::sync::atomic::Ordering::SeqCst),
        "binary": s::find_binary(c["binary"].as_str().unwrap_or(""), &bot.config().data_dir).map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
        "config": config_path(bot).to_string_lossy(),
        "own_config": !c["config_file"].as_str().unwrap_or("").is_empty(),
        "armed": armed,
        "communities": communities(bot).await,
        "vision": c["vision"]["enabled"].as_bool().unwrap_or(false),
        "log": sc.as_ref().map(|s| s.log()).unwrap_or_else(|| st.notes.lock().unwrap().clone()),
    })
}

/// Invite this Sentire into `gid` and give it a role with what its armed actions need.
pub async fn invite(bot: &Arc<Bot>, gid: &str) -> anyhow::Result<String> {
    let npub = sidecar(bot).map(|s| s.npub.lock().unwrap().clone()).unwrap_or_default();
    anyhow::ensure!(!npub.is_empty(), "Sentire isn't running yet, so I don't know its Vector ID");
    let name = cfg(bot)["name"].as_str().unwrap_or("Sentire").to_string();
    invite_and_grant(bot, gid, &npub, &name, bits(bot)).await?;
    let configured = cfg(bot)["communities"].as_array().is_some_and(|a| !a.is_empty());
    if configured && !communities(bot).await.contains(&gid.to_string()) && write_config(bot).await {
        if let Some(sc) = sidecar(bot) {
            sc.restart().await;
        }
    }
    Ok(npub)
}

pub async fn restart(bot: &Bot) {
    match sidecar(bot) {
        None => boot(bot).await,
        Some(sc) => {
            write_config(bot).await;
            sc.restart().await;
        }
    }
}

/// Build Sentire, then (re)start it. `say` gets progress lines.
pub async fn install(bot: &Bot, say: Arc<dyn Fn(String) + Send + Sync>) -> anyhow::Result<PathBuf> {
    let st = bot.state::<State>();
    anyhow::ensure!(!st.building.swap(true, std::sync::atomic::Ordering::SeqCst), "a build is already running");
    let dir = bot.config().data_dir.clone();
    let out = s::install(&dir, &*say).await;
    st.building.store(false, std::sync::atomic::Ordering::SeqCst);
    let out = out?;
    let old = st.sidecar.lock().unwrap().take();
    if let Some(sc) = old {
        sc.stop().await;
    }
    boot(bot).await;
    Ok(out)
}

pub struct Sentire;

#[async_trait]
impl Module for Sentire {
    fn id(&self) -> &'static str {
        "sentire"
    }
    fn title(&self) -> &'static str {
        "Sentire"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("sentire")
            .guild_only()
            .perm(perm::MANAGE_COMMUNITY)
            .help("Is Sentire running, and what is it allowed to do?")
            .run(|ctx: Ctx| async move {
                let st = status(&ctx.bot).await;
                let running = st["running"].as_bool().unwrap_or(false);
                let state = if running { "🟢 running" } else if st["building"].as_bool().unwrap_or(false) { "🛠️ building" } else { "🔴 not running" };
                let mut first = format!("**State:** {state}");
                if running {
                    first += &format!(" for {}", ago(st["uptime"].as_f64().unwrap_or(0.0)));
                }
                if st["restarts"].as_u64().unwrap_or(0) > 0 {
                    first += &format!(" · {} restarts", st["restarts"]);
                }
                let mut lines = vec![first];
                if let Some(n) = st["npub"].as_str().filter(|n| !n.is_empty()) {
                    lines.push(format!("**Vector ID:** `{n}`"));
                }
                let armed: Vec<&str> = st["armed"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                lines.push(format!("**Armed:** {}", if armed.is_empty() { "nothing (it only watches and reports)".to_string() } else { armed.join(", ") }));
                lines.push(format!("**Pictures:** {}", if st["vision"].as_bool().unwrap_or(false) { "checked by a vision model" } else { "not checked" }));
                let comms: Vec<&str> = st["communities"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                let g = ctx.gid()?;
                let here = comms.contains(&g.as_str()) || comms == ["*"];
                lines.push(format!("**This community:** {}", if here { "watched" } else { "not watched" }));
                if let Some(e) = st["error"].as_str().filter(|e| !e.is_empty()) {
                    lines.push(format!("⚠️ {e}"));
                }
                lines.push("\n`sentire invite` · `sentire log` · `sentire restart` · settings on the dashboard".into());
                ctx.embed(&Embed::new("Sentire").description(lines.join("\n"))).await?;
                Ok(())
            })
            .sub(Command::new("invite").help("Invite Sentire into this community and give it a role for what it's armed to do.").run(|ctx: Ctx| async move {
                match invite(&ctx.bot, &ctx.gid()?).await {
                    Ok(npub) => {
                        let name = cfg(&ctx.bot)["name"].as_str().unwrap_or("Sentire").to_string();
                        ctx.send(ok(format!(
                            "Invited Sentire (`{}…`). When it joins I'll give it the **{name}** role. Check its permissions under community settings.",
                            npub.chars().take(20).collect::<String>()
                        )))
                        .await?
                    }
                    Err(e) => ctx.send(fail(e.to_string())).await?,
                };
                Ok(())
            }))
            .sub(Command::new("log").alias("logs").usage("[lines=15]").help("The last lines Sentire printed.").run(|ctx: Ctx| async move {
                let n = if ctx.arg(0).is_some() { ctx.int(0, "lines")? } else { 15 }.clamp(1, 40) as usize;
                let st = status(&ctx.bot).await;
                let all: Vec<String> = st["log"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                let tail = all[all.len().saturating_sub(n)..].join("\n");
                let text = if tail.is_empty() { "nothing yet".to_string() } else { tail };
                let cut: String = text.chars().rev().take(1800).collect::<Vec<_>>().into_iter().rev().collect();
                ctx.send(format!("```\n{cut}\n```")).await?;
                Ok(())
            }))
            .sub(Command::new("restart").owner().help("Start Sentire again.").run(|ctx: Ctx| async move {
                restart(&ctx.bot).await;
                if sidecar(&ctx.bot).is_some() {
                    ctx.send(ok("Restarting Sentire.")).await?;
                } else {
                    let note = ctx.bot.state::<State>().note.lock().unwrap().clone();
                    ctx.send(fail(note)).await?;
                }
                Ok(())
            }))
            .sub(Command::new("install").alias("update").owner().help("Download and build Sentire with cargo (needs plugins.allow_install).").run(|ctx: Ctx| async move {
                if !ctx.bot.config().bool("plugins.allow_install", false) {
                    ctx.send(fail("Building from chat is off. Set plugins.allow_install: true, or put a Sentire `sentinel` binary on the bot's computer.")).await?;
                    return Ok(());
                }
                ctx.send("🛠️ Building Sentire. This takes a few minutes the first time…").await?;
                let started = std::time::Instant::now();
                let (v, chat) = (ctx.bot.vector.clone(), ctx.msg.chat_id.clone());
                let say: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |m: String| {
                    let (v, chat) = (v.clone(), chat.clone());
                    tokio::spawn(async move {
                        let _ = v.send(&chat, &format!("… {m}")).await;
                    });
                });
                match install(&ctx.bot, say).await {
                    Ok(p) => ctx.send(ok(format!("Sentire built in {} ({}) and started.", ago(started.elapsed().as_secs_f64()), p.display()))).await?,
                    Err(e) => {
                        let msg = e.to_string();
                        let tail: String = msg.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
                        ctx.send(fail(format!("Build failed: {tail}"))).await?
                    }
                };
                Ok(())
            }))]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Event::Ready = event {
            boot(bot).await;
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Sentire", "⛨", "community", false))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let st = status(bot).await;
        let b = |k: &str| st[k].as_bool().unwrap_or(false);
        let (state, tone) = if b("running") {
            (format!("Running · {}", ago(st["uptime"].as_f64().unwrap_or(0.0))), "green")
        } else if b("building") {
            ("Building…".to_string(), "yellow")
        } else {
            ("Not running".to_string(), "red")
        };
        let comms: Vec<&str> =
            st["communities"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let here = gid.is_some_and(|g| comms.contains(&g) || comms == ["*"]);
        let npub = st["npub"].as_str().unwrap_or("").to_string();
        let joined = match gid {
            Some(g) if !npub.is_empty() => bot.vector.members(g).await.contains(&npub),
            _ => false,
        };
        let armed: Vec<&str> =
            st["armed"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let mut items = vec![
            json!({"label": "Sentire", "value": state, "tone": tone}),
            json!({"label": "In this community", "value": if joined { "Joined" } else { "Not joined" }, "tone": if joined { "green" } else { "yellow" }}),
            json!({"label": "Watching here", "value": if here { "Yes" } else { "No" }, "tone": if here { "green" } else { "yellow" }}),
            json!({"label": "Armed", "value": if armed.is_empty() { "Nothing: watches and reports".to_string() } else { armed.join(", ") },
                   "tone": if armed.is_empty() { "" } else { "green" }}),
            json!({"label": "Pictures", "value": if b("vision") { "Vision model" } else { "Not checked" }}),
            json!({"label": "Restarts", "value": st["restarts"]}),
        ];
        if !npub.is_empty() {
            items.push(json!({"label": "Vector ID", "value": npub, "mono": true}));
        }
        let mut sections = vec![json!({"type": "status", "items": items})];
        if let Some(e) = st["error"].as_str().filter(|e| !e.is_empty()) {
            sections.push(json!({"type": "text", "tone": "warn", "text": e}));
        }
        let mut actions = vec![];
        if b("running") && !joined {
            actions.push(json!({"id": "invite", "label": "Invite Sentire here", "kind": "primary",
                "confirm": "Vectiq invites Sentire into this community and gives it a role for what it's armed to do."}));
        }
        actions.push(json!({"id": "restart", "label": "Restart", "owner": true}));
        if !b("building") {
            let has_binary = st["binary"].as_str().is_some_and(|x| !x.is_empty());
            actions.push(json!({"id": "install", "label": if has_binary { "Update Sentire" } else { "Install Sentire" }, "owner": true,
                "confirm": "Downloads Sentire's source and builds it with cargo. Takes a few minutes the first time."}));
        }
        sections.push(json!({"type": "actions", "items": actions}));
        let mut text = "Sentire's rules, ladder, raid response and vision model are under Settings → Sentire. Changes restart it with the new sentinel.toml.".to_string();
        if b("own_config") {
            text += &format!("\nUsing your own file: {}", st["config"].as_str().unwrap_or(""));
        }
        sections.push(json!({"type": "text", "title": "Settings", "text": text}));
        let lines: Vec<Value> = st["log"].as_array().cloned().unwrap_or_default();
        let tail = lines[lines.len().saturating_sub(200)..].to_vec();
        sections.push(json!({"type": "log", "title": "Sentire's log", "lines": tail}));
        Ok(
            json!({"title": "Sentire", "subtitle": "The Sentire moderation bot, run and supervised by Vectiq.", "refresh": 5, "sections": sections}),
        )
    }
    async fn dashboard_action(
        &self,
        bot: &Arc<Bot>,
        action: &str,
        gid: Option<&str>,
        _viewer: &str,
        _data: &Value,
    ) -> anyhow::Result<String> {
        match action {
            "invite" => {
                let g = gid.ok_or_else(|| anyhow::anyhow!("Pick a community first."))?;
                invite(bot, g).await?;
                Ok("Invited. I'll give it its role when it joins.".into())
            }
            "restart" => {
                restart(bot).await;
                Ok("Restarting Sentire.".into())
            }
            "install" => {
                anyhow::ensure!(
                    bot.config().bool("plugins.allow_install", false),
                    "Building from the dashboard is off. Run `vectiq --install-sentire` on the bot's computer, or turn on Settings → Plugins → install from chat."
                );
                let (b2, b3) = (bot.clone(), bot.clone());
                let say: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |m: String| log_note(&b2, &m));
                bot.spawn(async move {
                    if let Err(e) = install(&b3, say).await {
                        log_note(&b3, &format!("build failed: {e}"));
                    }
                });
                Ok("Building Sentire. Follow along in the log.".into())
            }
            _ => anyhow::bail!("unknown action"),
        }
    }
}

/// A line in Sentire's log on the dashboard, from Vectiq.
fn log_note(bot: &Bot, text: &str) {
    match sidecar(bot) {
        Some(sc) => sc.say(&format!("[vectiq] {text}")),
        None => {
            let at = chrono::Local::now().format("%H:%M:%S");
            bot.state::<State>().notes.lock().unwrap().push(format!("{at} [vectiq] {text}"));
            tracing::info!("sentire: {text}");
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Sentire)
}
