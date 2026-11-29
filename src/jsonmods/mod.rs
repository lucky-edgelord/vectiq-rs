//! JSON modules (Python `jsonmods/`): a module that is a single `*.module.json` file of commands, autoresponders,
//! timers and settings.
//!
//! Nothing in the file is executed. Each part is data this runtime knows how to act on, and text is filled in from
//! a fixed set of placeholders, so a module from a stranger can only say things, react, and post on a schedule.
//! Installed modules live in `<data>/json-modules/<id>.module.json`, shared with the Python bot. A module with a
//! `code` part runs Python there; here, the marketplace's code modules are built in instead.

pub mod fmt;
pub mod market;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rand::seq::SliceRandom;
use serde_json::{json, Map, Value};

use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::Incoming;

pub const FOLDER: &str = "json-modules";

/// What the dashboard and MCP list about each loaded JSON module: name, label, help, group, slot, and the
/// module's settings as Settings-page fields.
static LOADED: RwLock<Vec<Value>> = RwLock::new(Vec::new());

/// Note a module loaded at runtime (or replace its entry).
pub fn remember(mid: &str, meta: Value) {
    let mut all = LOADED.write().unwrap();
    all.retain(|m| m["name"] != mid);
    all.push(meta);
}

/// Forget a removed module.
pub fn forget(mid: &str) {
    LOADED.write().unwrap().retain(|m| m["name"] != mid);
}

/// What the dashboard lists about a JSON module.
pub fn meta_of(module: &Value, skipped: &[String]) -> Value {
    json!({"name": module["id"], "label": module["name"], "help": module.get("summary").cloned().unwrap_or(json!("")),
           "group": module["group"], "slot": module.get("provides").cloned().unwrap_or(module["id"].clone()), "json": true,
           "fields": fields(module), "skipped": skipped})
}

pub fn loaded() -> Vec<Value> {
    LOADED.read().unwrap().clone()
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/// Replace the known placeholders. Anything else in braces stays exactly as written.
pub fn fill(text: &str, values: &HashMap<&str, String>, settings: &Map<String, Value>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let key = &after[..close];
        let known = ["user", "mention", "args", "channel", "community", "members", "prefix"];
        let replaced = if let Some(k) = key.strip_prefix("settings.").filter(|k| {
            let b = k.as_bytes();
            !b.is_empty()
                && b[0].is_ascii_lowercase()
                && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
        }) {
            settings.get(k).filter(|v| !v.is_null()).map(|v| match v {
                Value::Array(a) => a
                    .iter()
                    .map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))
                    .collect::<Vec<_>>()
                    .join(", "),
                Value::String(s) => s.clone(),
                Value::Bool(b) => {
                    if *b {
                        "True".into()
                    } else {
                        "False".into()
                    }
                }
                other => other.to_string(),
            })
        } else if known.contains(&key) {
            values.get(key).cloned()
        } else {
            None
        };
        match replaced {
            Some(r) => {
                out.push_str(&r);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn squash(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Does `content` match any phrase the way `kind` says?
pub fn heard(kind: &str, phrases: &[String], content: &str) -> bool {
    let text = squash(content);
    phrases.iter().map(|p| squash(p)).filter(|p| !p.is_empty()).any(|p| match kind {
        "contains" => text.contains(&p),
        "exact" => text == p,
        "startswith" => text.starts_with(&p),
        "endswith" => text.ends_with(&p),
        "word" => text.match_indices(&p).any(|(i, m)| {
            let before = text[..i].chars().next_back();
            let after = text[i + m.len()..].chars().next();
            !before.is_some_and(word_char) && !after.is_some_and(word_char)
        }),
        _ => false,
    })
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn alnum(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

pub struct DataModule {
    id: &'static str,
    title: &'static str,
    pub module: Value,
    /// command names another module already has: skipped
    pub skipped: Vec<String>,
    cool: Mutex<HashMap<(String, String), Instant>>,
    turn: Mutex<HashMap<usize, usize>>,
    next: Mutex<HashMap<usize, Instant>>,
    done_day: Mutex<HashMap<usize, (String, String)>>,
    pub posted: Mutex<HashMap<usize, i64>>,
}

impl DataModule {
    pub fn new(module: Value, taken: &[String]) -> Arc<DataModule> {
        let id = leak(module["id"].as_str().unwrap_or("json"));
        let title = leak(module["name"].as_str().unwrap_or(id));
        let mut skipped = vec![];
        let mut kept = vec![];
        for c in module["commands"].as_array().cloned().unwrap_or_default() {
            let names: Vec<String> =
                std::iter::once(c["name"].as_str().unwrap_or("").to_string()).chain(strs(&c["aliases"])).collect();
            match names.iter().find(|n| taken.contains(n)) {
                Some(clash) => skipped.push(format!("{}: !{clash} already belongs to another module", names[0])),
                None => kept.push(c),
            }
        }
        let mut module = module;
        if !kept.is_empty() || module.get("commands").is_some() {
            module["commands"] = json!(kept);
        }
        Arc::new(DataModule {
            id,
            title,
            module,
            skipped,
            cool: Mutex::default(),
            turn: Mutex::default(),
            next: Mutex::default(),
            done_day: Mutex::default(),
            posted: Mutex::default(),
        })
    }

    /// The module's settings: its defaults, then what config.yaml or the dashboard says under `<id>:`.
    pub fn settings(&self, bot: &Bot) -> Map<String, Value> {
        let mut out: Map<String, Value> = self.module["settings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some((s["key"].as_str()?.to_string(), s["default"].clone())))
            .collect();
        if let Some(Value::Object(set)) = bot.config().get(self.id) {
            for (k, v) in set {
                out.insert(k.clone(), v.clone());
            }
        }
        out
    }

    async fn values(
        &self,
        bot: &Bot,
        gid: Option<&str>,
        chat: &str,
        author: &str,
        args: &str,
    ) -> HashMap<&'static str, String> {
        let name = bot.name_of(author).await;
        let mut v = HashMap::new();
        v.insert("user", name.clone());
        v.insert("mention", if author.is_empty() { name } else { crate::util::mention(author) });
        v.insert("args", args.trim().to_string());
        let (mut channel, mut community, mut members) = (String::new(), String::new(), String::new());
        if let Some(g) = gid {
            channel =
                bot.vector.channels(g).await.into_iter().find(|c| c.id == chat).map(|c| c.name).unwrap_or_default();
            community = bot.vector.community_name(g).await;
            members = bot.vector.members(g).await.len().to_string();
        }
        v.insert("channel", channel);
        v.insert("community", community);
        v.insert("members", members);
        v.insert("prefix", bot.config().prefix());
        v
    }

    /// True if `key` is still cooling down; otherwise starts its cooldown.
    fn waiting(&self, key: (String, String), seconds: f64) -> bool {
        if seconds <= 0.0 {
            return false;
        }
        let now = Instant::now();
        let mut cool = self.cool.lock().unwrap();
        if cool.get(&key).is_some_and(|t| *t > now) {
            return true;
        }
        cool.insert(key, now + Duration::from_secs_f64(seconds));
        if cool.len() > 5000 {
            cool.retain(|_, t| *t > now);
        }
        false
    }

    async fn allowed(&self, bot: &Bot, item: &Value, gid: Option<&str>, chat: &str, author: &str) -> bool {
        let roles: Vec<String> = strs(&item["roles"]).iter().map(|r| r.to_lowercase()).collect();
        if !roles.is_empty() {
            let Some(g) = gid else { return false };
            let all = bot.vector.roles(g).await;
            let mine = bot.vector.member_roles(g, author).await;
            let names: Vec<String> =
                mine.iter().filter_map(|id| all.iter().find(|r| &r.id == id)).map(|r| r.name.to_lowercase()).collect();
            if !roles.iter().any(|r| names.contains(r)) {
                return false;
            }
        }
        let chans: Vec<String> =
            strs(&item["channels"]).iter().map(|c| c.to_lowercase().trim_start_matches('#').to_string()).collect();
        if !chans.is_empty() {
            let name = match gid {
                Some(g) => bot
                    .vector
                    .channels(g)
                    .await
                    .into_iter()
                    .find(|c| c.id == chat)
                    .map(|c| c.name.to_lowercase())
                    .unwrap_or_default(),
                None => String::new(),
            };
            let loose = alnum(&name);
            if !chans.contains(&name) && !chans.iter().any(|c| c == chat) && !chans.iter().any(|c| alnum(c) == loose) {
                return false;
            }
        }
        true
    }

    fn choose(&self, item: &Value, index: Option<usize>) -> String {
        let replies = strs(&item["replies"]);
        if replies.is_empty() {
            return String::new();
        }
        if let (Some(i), Some("in_turn")) = (index, item["order"].as_str()) {
            let mut t = self.turn.lock().unwrap();
            let n = t.entry(i).or_insert(0);
            let r = replies[*n % replies.len()].clone();
            *n += 1;
            return r;
        }
        replies.choose(&mut rand::thread_rng()).cloned().unwrap_or_default()
    }

    /// The message an item says: plain, or as a card.
    fn render(
        &self,
        item: &Value,
        text: &str,
        values: &HashMap<&str, String>,
        settings: &Map<String, Value>,
    ) -> String {
        match item.get("card").filter(|c| c.is_object()) {
            Some(card) => {
                let title: String =
                    fill(card["title"].as_str().unwrap_or(""), values, settings).chars().take(256).collect();
                let title = if title.is_empty() { self.title.to_string() } else { title };
                Embed::new(title).description(text).to_markdown()
            }
            None => text.to_string(),
        }
    }

    async fn say(
        &self,
        bot: &Bot,
        to: &str,
        item: &Value,
        values: &HashMap<&str, String>,
        index: Option<usize>,
    ) -> anyhow::Result<()> {
        let settings = self.settings(bot);
        let text: String = fill(&self.choose(item, index), values, &settings).chars().take(4000).collect();
        if text.trim().is_empty() {
            return Ok(());
        }
        bot.vector.send(to, &self.render(item, &text, values, &settings)).await.map(|_| ())
    }

    async fn react(bot: &Bot, msg: &Incoming, item: &Value) {
        for e in strs(&item["react"]) {
            let _ = bot.vector.react(&msg.chat_id, &msg.id, &e).await;
        }
    }

    async fn run_command(self: Arc<Self>, item: Value, ctx: Ctx) -> anyhow::Result<()> {
        let bot = ctx.bot.clone();
        if let Some(g) = ctx.guild() {
            if !bot.serves(g).await {
                return Ok(());
            }
        }
        if !self.allowed(&bot, &item, ctx.guild(), &ctx.msg.chat_id, ctx.author()).await {
            ctx.send("❌ You can't use that here.").await?;
            return Ok(());
        }
        let name = item["name"].as_str().unwrap_or("").to_string();
        if self.waiting((ctx.author().to_string(), name), item["cooldown"].as_f64().unwrap_or(0.0)) {
            return Ok(());
        }
        let args = ctx.rest(0);
        let values = self.values(&bot, ctx.guild(), &ctx.msg.chat_id, ctx.author(), &args).await;
        Self::react(&bot, &ctx.msg, &item).await;
        if item["delete_trigger"].as_bool().unwrap_or(false) {
            let _ = bot.vector.hide(&ctx.msg.chat_id, &ctx.msg.id).await;
        }
        if item.get("replies").is_some() {
            let to =
                if item["dm"].as_bool().unwrap_or(false) { ctx.author().to_string() } else { ctx.msg.chat_id.clone() };
            self.say(&bot, &to, &item, &values, None).await?;
        }
        Ok(())
    }

    async fn on_message(&self, bot: &Bot, msg: &Incoming) -> anyhow::Result<()> {
        let items = self.module["autoresponders"].as_array().cloned().unwrap_or_default();
        let Some(gid) = msg.community_id.as_deref() else { return Ok(()) };
        if items.is_empty() || msg.mine || msg.author == bot.vector.npub() {
            return Ok(());
        }
        if msg.text.trim().is_empty() || msg.text.starts_with(&bot.config().prefix()) || !bot.serves(gid).await {
            return Ok(());
        }
        for (i, item) in items.iter().enumerate() {
            let kind = item["match"].as_str().unwrap_or("contains");
            if !heard(kind, &strs(&item["phrases"]), &msg.text)
                || !self.allowed(bot, item, Some(gid), &msg.chat_id, &msg.author).await
            {
                continue;
            }
            if self.waiting((msg.chat_id.clone(), format!("auto{i}")), item["cooldown"].as_f64().unwrap_or(60.0)) {
                return Ok(());
            }
            Self::react(bot, msg, item).await;
            if item.get("replies").is_some() {
                let values = self.values(bot, Some(gid), &msg.chat_id, &msg.author, "").await;
                self.say(bot, &msg.chat_id, item, &values, None).await?;
            }
            return Ok(());
        }
        Ok(())
    }

    /// Is timer `i` due now?
    fn due(&self, bot: &Bot, i: usize, item: &Value) -> bool {
        let now = Instant::now();
        if let Some(m) = item["every_minutes"].as_f64() {
            let span = Duration::from_secs_f64(m * 60.0);
            let mut next = self.next.lock().unwrap();
            let at = *next.entry(i).or_insert(now + span);
            if now < at {
                return false;
            }
            next.insert(i, now + span);
            return true;
        }
        let settings = self.settings(bot);
        let none = HashMap::new();
        let at = fill(item["at"].as_str().unwrap_or(""), &none, &settings).trim().to_string();
        if !fmt::time_ok(&at) {
            return false;
        }
        let (h, m) = at
            .split_once(':')
            .map(|(h, m)| (h.parse::<i64>().unwrap_or(0), m.parse::<i64>().unwrap_or(0)))
            .unwrap_or((0, 0));
        let tzname = fill(item["timezone"].as_str().unwrap_or("UTC"), &none, &settings).trim().to_string();
        let tz: chrono_tz::Tz = tzname.parse().unwrap_or(chrono_tz::UTC);
        let local = chrono::Utc::now().with_timezone(&tz);
        use chrono::Timelike;
        let today = local.date_naive().to_string();
        let late = local.hour() as i64 * 60 + local.minute() as i64 - (h * 60 + m);
        let when = format!("{at} {tz}");
        let mut done = self.done_day.lock().unwrap();
        if done.get(&i).map(|d| d.1.as_str()) != Some(when.as_str()) {
            // first look since loading, or the time just changed: a time that passed more than two minutes ago
            // waits for tomorrow instead of posting late
            done.insert(i, (if late > 2 { today.clone() } else { String::new() }, when.clone()));
        }
        if late >= 0 && done.get(&i).map(|d| d.0.as_str()) != Some(today.as_str()) {
            done.insert(i, (today, when));
            return true;
        }
        false
    }

    /// Post one timer's message in every served community that has its channel.
    pub async fn post(&self, bot: &Bot, i: usize, item: &Value) -> usize {
        let none = HashMap::new();
        let reference = fill(item["channel"].as_str().unwrap_or(""), &none, &self.settings(bot)).trim().to_string();
        let one = {
            let mut x = item.clone();
            x["replies"] = json!([self.choose(item, Some(i))]);
            x
        };
        let mut sent = 0;
        for g in bot.vector.communities().await {
            if reference.is_empty() || !bot.serves(&g).await {
                continue;
            }
            let Some(ch) = bot.find_channel(&g, &reference).await else { continue };
            let values = self.values(bot, Some(&g), &ch.id, &bot.vector.npub(), "").await;
            match self.say(bot, &ch.id, &one, &values, None).await {
                Ok(()) => sent += 1,
                Err(e) => tracing::warn!("{}: couldn't post in {}: {e}", self.id, ch.name),
            }
        }
        self.posted.lock().unwrap().insert(i, crate::util::now());
        sent
    }
}

pub struct Runner(pub Arc<DataModule>);

#[async_trait]
impl Module for Runner {
    fn id(&self) -> &'static str {
        self.0.id
    }
    fn title(&self) -> &'static str {
        self.0.title
    }
    fn commands(&self) -> Vec<Command> {
        let mut out = vec![];
        for item in self.0.module["commands"].as_array().cloned().unwrap_or_default() {
            let mut c =
                Command::new(leak(item["name"].as_str().unwrap_or(""))).help(leak(item["help"].as_str().unwrap_or("")));
            for a in strs(&item["aliases"]) {
                c = c.alias(leak(&a));
            }
            let me = self.0.clone();
            c = c.run(move |ctx: Ctx| {
                let (me, item) = (me.clone(), item.clone());
                async move {
                    me.run_command(item, ctx).await?;
                    Ok(())
                }
            });
            out.push(c);
        }
        out
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Event::Message(msg) = event {
            if bot.config().enabled(self.0.id) {
                if let Err(e) = self.0.on_message(bot, msg).await {
                    tracing::warn!("{}: {e:#}", self.0.id);
                }
            }
        }
    }
    async fn start(&self, bot: &Arc<Bot>) {
        let timers = self.0.module["timers"].as_array().cloned().unwrap_or_default();
        if timers.is_empty() {
            return;
        }
        let (me, bot) = (self.0.clone(), bot.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if !bot.config().enabled(me.id) {
                    continue;
                }
                for (i, item) in timers.iter().enumerate() {
                    if me.due(&bot, i, item) {
                        me.post(&bot, i, item).await;
                    }
                }
            }
        });
    }
}

/// A JSON module's settings as Settings-page fields (`<id>.<key>`).
pub fn fields(module: &Value) -> Vec<Value> {
    let id = module["id"].as_str().unwrap_or("");
    module["settings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            json!({"path": format!("{id}.{}", s["key"].as_str().unwrap_or("")), "label": s["label"], "type": s["type"], "help": s.get("help").cloned().unwrap_or(json!("")),
                   "options": s.get("options").cloned().unwrap_or(json!([])), "restart": false, "min": s.get("min").cloned().unwrap_or(Value::Null),
                   "max": s.get("max").cloned().unwrap_or(Value::Null), "default": s["default"]})
        })
        .collect()
}

/// Every installed JSON module without code, ready to run. `builtin` are the ids (and command names) taken already.
/// Where an installed module's plugin lives.
pub fn wasm_path(data_dir: &Path, id: &str) -> std::path::PathBuf {
    data_dir.join(FOLDER).join(".wasm").join(format!("{id}.wasm"))
}

/// Why a checked module can't run here, without loading it (None when it can).
pub fn unloadable(module: &Value, data_dir: &Path, allow_code: bool) -> Option<String> {
    let has_wasm = module.get("wasm").is_some_and(Value::is_object);
    if module.get("code").is_some() && !has_wasm {
        return Some("this module runs Python only, which this build doesn't; skipped".into());
    }
    if !has_wasm {
        return None;
    }
    if !allow_code {
        return Some(
            "its plugin runs code, and modules with code are off (Settings → Marketplace → Allow modules with code)"
                .into(),
        );
    }
    let path = wasm_path(data_dir, module["id"].as_str().unwrap_or(""));
    match std::fs::read(&path) {
        Err(_) => Some(format!("its plugin file {} is missing", path.display())),
        Ok(b) if fmt::digest(&b) != module["wasm"]["sha256"].as_str().unwrap_or("") => {
            Some("its plugin file doesn't match its checksum, so it wasn't run".into())
        }
        Ok(_) => None,
    }
}

/// A module ready to run, what it skipped, and the command names it took.
pub type Built = (Arc<dyn Module>, Vec<String>, Vec<String>);

/// A checked module ready to run: its JSON parts, and its WebAssembly plugin if it has one.
/// Returns the module, what was skipped (commands another module has) and the command names it took.
pub fn build(module: &Value, data_dir: &Path, taken: &[String], allow_code: bool) -> Result<Built, String> {
    let id = module["id"].as_str().unwrap_or("");
    let has_wasm = module.get("wasm").is_some_and(Value::is_object);
    if let Some(why) = unloadable(module, data_dir, allow_code) {
        return Err(why);
    }
    let dm = DataModule::new(module.clone(), taken);
    let mut skipped = dm.skipped.clone();
    let mut names: Vec<String> = vec![];
    for c in dm.module["commands"].as_array().into_iter().flatten() {
        names.push(c["name"].as_str().unwrap_or("").to_string());
        names.extend(strs(&c["aliases"]));
    }
    if !has_wasm {
        return Ok((Arc::new(Runner(dm)), skipped, names));
    }
    let path = wasm_path(data_dir, id);
    let bytes = std::fs::read(&path).map_err(|e| format!("its plugin file {} can't be read: {e}", path.display()))?;
    if fmt::digest(&bytes) != module["wasm"]["sha256"].as_str().unwrap_or("") {
        return Err("its plugin file doesn't match its checksum, so it wasn't run".into());
    }
    // its own commands give way to ones another module already has, like a JSON module's do
    let mut m = module.clone();
    if let Some(cmds) = m["wasm"]["commands"].as_array_mut() {
        cmds.retain(|c| {
            let all: Vec<String> =
                std::iter::once(c["name"].as_str().unwrap_or("").to_string()).chain(strs(&c["aliases"])).collect();
            match all.iter().find(|n| taken.contains(n) || names.contains(n)) {
                Some(clash) => {
                    skipped.push(format!("{}: !{clash} already belongs to another module", all[0]));
                    false
                }
                None => {
                    names.extend(all.iter().cloned());
                    true
                }
            }
        });
    }
    let data = Some(Runner(dm));
    let plugin = crate::wasm::load(&m, &bytes, data_dir, data).map_err(|e| e.to_string())?;
    crate::wasm::plugin::keep(&plugin);
    Ok((Arc::new(crate::wasm::PluginModule(plugin)), skipped, names))
}

pub fn load(data_dir: &Path, builtin_ids: &[&str], taken: &[String], allow_code: bool) -> Vec<Arc<dyn Module>> {
    let dir = data_dir.join(FOLDER);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(fmt::SUFFIX))
        .collect();
    files.sort();
    let mut out: Vec<Arc<dyn Module>> = vec![];
    let mut meta = vec![];
    let mut taken = taken.to_vec();
    for path in files {
        let Ok(raw) = std::fs::read(&path) else { continue };
        // a module Python installed that is built into this version (its file carries Python): nothing to load
        let named = serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v["id"].as_str().map(String::from));
        if let Some(id) = named.filter(|i| builtin_ids.contains(&i.as_str())) {
            tracing::info!("{id}: built into this version, so {} isn't needed", path.display());
            continue;
        }
        let checked = fmt::validate(&raw, builtin_ids);
        let Some(module) = checked.module else {
            tracing::warn!("{}: can't use this module: {}", path.display(), checked.errors.join("; "));
            continue;
        };
        let id = module["id"].as_str().unwrap_or("").to_string();
        if !path.file_name().is_some_and(|n| n.to_string_lossy() == format!("{id}{}", fmt::SUFFIX)) {
            tracing::warn!("{}: the file says its id is {id}", path.display());
            continue;
        }
        match build(&module, data_dir, &taken, allow_code) {
            Ok((m, skipped, names)) => {
                taken.extend(names);
                for s in &skipped {
                    tracing::warn!("{id}: {s}");
                }
                meta.push(meta_of(&module, &skipped));
                out.push(m);
            }
            Err(why) => tracing::info!("{id}: {why}"),
        }
    }
    for m in meta {
        let id = m["name"].as_str().unwrap_or("").to_string();
        remember(&id, m);
    }
    out
}

/// [`load`], next to these built-in modules (their ids and command names are taken).
pub fn load_beside(data_dir: &Path, builtin: &[Arc<dyn Module>], allow_code: bool) -> Vec<Arc<dyn Module>> {
    let ids: Vec<&str> = builtin.iter().map(|m| m.id()).filter(|i| !i.is_empty()).collect();
    let mut taken = vec![];
    for m in builtin {
        for c in m.commands() {
            taken.push(c.name.to_string());
            taken.extend(c.aliases.iter().map(|a| a.to_string()));
        }
    }
    load(data_dir, &ids, &taken, allow_code)
}
