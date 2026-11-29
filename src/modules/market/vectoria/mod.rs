//! Vectoria (marketplace `vectoria`): a talking pixel-art expert on Vector bots and WebXDC. `!vec` answers in
//! text (code included), `!vectoria` in a short video: her sprite lip-syncs to a retro SAM voice under a VHS
//! filter, with C64-style subtitles. She searches the web through Ollama when her notes don't cover something.
//! Same id, settings, commands, wording and vectoria.db as the Python module.

pub mod brain;
pub mod video;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::{b, bounded, field, n, s, section};
use crate::bot::Bot;
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::Incoming;
use brain::{Notes, Settings, Store};

pub const ID: &str = "vectoria";
const THUMBS: [(&str, i64); 2] = [("👍", 1), ("👎", -1)];
const PROFILE_NAME: &str = "Vectoria";
const PROFILE_ABOUT: &str = "Vector SDK and WebXDC expert. Ask me with !vec (text) or !vectoria (a short video).";
const MAX_TEXT: usize = 3800;
const PERSONA: &str = include_str!("../../../../assets/vectoria/persona.md");

pub fn defaults() -> Value {
    json!({"ollama_host": "https://ollama.com", "model": "gpt-oss:120b", "api_key_env": "OLLAMA_API_KEY",
           "web_tools": true, "knowledge": true, "channels": [], "allow_dms": false, "compact_after": 8,
           "keep_recent": 2, "max_sentences": 3, "video_size": 512, "vhs": true, "vhs_strength": 1.0,
           "subtitles": true, "max_kb": 450, "pitch": 40, "speed": 72, "mouth": 150, "throat": 155, "sam_bin": ""})
}

pub fn meta() -> Value {
    let num = |key: &str, label: &str, min: f64, max: f64| json!({"path": format!("{ID}.{key}"), "label": label, "type": "number", "help": "", "options": [], "restart": false, "min": min, "max": max});
    json!({"name": ID, "label": "Vectoria", "help": "A talking pixel-art expert on Vector bots and WebXDC: !vec answers in text, !vectoria in a lip-synced video.",
           "group": "Fun", "slot": ID, "fields": [
        field(ID, "ollama_host", "Ollama address", "text", "ollama.com (cloud, needs a key) or your own server, like http://localhost:11434"),
        field(ID, "model", "Model", "text", ""),
        field(ID, "api_key_env", "API key variable", "text", "Name of the .env variable with the Ollama key"),
        field(ID, "web_tools", "Search the web", "bool", "Lets her search and read pages through Ollama's web API (needs the key)"),
        field(ID, "knowledge", "Use her notes", "bool", "Built-in notes on the Vector SDKs and WebXDC"),
        field(ID, "channels", "Only in these channels", "list", "Channel names or ids; empty means everywhere"),
        field(ID, "allow_dms", "Answer in DMs", "bool", ""),
        bounded(field(ID, "compact_after", "Summarise memory after", "int", "Exchanges with one person before older ones are summarised into her memory of them"), 2, 50),
        bounded(field(ID, "keep_recent", "Exchanges kept word for word", "int", ""), 0, 20),
        bounded(field(ID, "max_sentences", "Sentences per video", "int", ""), 1, 6),
        bounded(field(ID, "video_size", "Video size (px)", "int", ""), 128, 512),
        field(ID, "vhs", "VHS look", "bool", ""),
        num("vhs_strength", "VHS strength", 0.0, 2.0),
        field(ID, "subtitles", "Subtitles", "bool", ""),
        bounded(field(ID, "max_kb", "Largest video (KB)", "int", "0 for no limit"), 0, 5000),
        bounded(field(ID, "pitch", "Voice pitch", "int", ""), 0, 255),
        bounded(field(ID, "speed", "Voice speed", "int", ""), 1, 255),
        bounded(field(ID, "mouth", "Voice mouth", "int", ""), 0, 255),
        bounded(field(ID, "throat", "Voice throat", "int", ""), 0, 255),
        field(ID, "sam_bin", "SAM program", "text", "Path to a sam binary; blank uses the one !vecvoice builds"),
    ]})
}

fn cfg(bot: &Bot) -> Map<String, Value> {
    section(bot, ID, &defaults())
}

fn or(v: String, d: &str) -> String {
    if v.trim().is_empty() {
        d.to_string()
    } else {
        v
    }
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn f(c: &Map<String, Value>, k: &str, d: f64) -> f64 {
    c.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|x| x.parse().ok()))).unwrap_or(d)
}

pub fn settings(bot: &Bot) -> Settings {
    let c = cfg(bot);
    let key = bot.config().env_var(&or(s(&c, "api_key_env"), "OLLAMA_API_KEY"));
    Settings {
        host: or(s(&c, "ollama_host"), "https://ollama.com").trim_end_matches('/').to_string(),
        model: or(s(&c, "model"), "gpt-oss:120b"),
        key,
        web: b(&c, "web_tools", true),
        notes: b(&c, "knowledge", true),
        compact_after: n(&c, "compact_after", 8).max(1) as usize,
        keep_recent: n(&c, "keep_recent", 2).max(0) as usize,
        web_api: or(bot.config().env_var("VECTORIA_WEB_API"), "https://ollama.com"),
    }
}

fn data_dir(bot: &Bot) -> PathBuf {
    bot.config().data_dir.clone()
}

pub fn sam(bot: &Bot) -> Option<String> {
    video::find_sam(&s(&cfg(bot), "sam_bin"), &data_dir(bot))
}

fn notes() -> &'static Notes {
    static N: OnceLock<Notes> = OnceLock::new();
    N.get_or_init(|| Notes::new(&brain::NOTE_FILES))
}

// -- state ----------------------------------------------------------------------------------------------------

pub struct State {
    store: Mutex<Option<Arc<Store>>>,
    last_error: Mutex<String>,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    compacting: Mutex<HashSet<String>>,
    renders: tokio::sync::Semaphore,
    building: tokio::sync::Mutex<()>,
}

impl Default for State {
    fn default() -> Self {
        State {
            store: Mutex::default(),
            last_error: Mutex::default(),
            locks: Mutex::default(),
            compacting: Mutex::default(),
            renders: tokio::sync::Semaphore::new(2),
            building: tokio::sync::Mutex::new(()),
        }
    }
}

fn state(bot: &Bot) -> Arc<State> {
    bot.state::<State>()
}

fn set_error(bot: &Bot, e: impl ToString) {
    *state(bot).last_error.lock().unwrap() = e.to_string();
}

pub fn store(bot: &Bot) -> anyhow::Result<Arc<Store>> {
    let st = state(bot);
    let mut slot = st.store.lock().unwrap();
    if let Some(s) = slot.as_ref() {
        return Ok(s.clone());
    }
    let s = Arc::new(Store::open(&data_dir(bot).join(ID).join("vectoria.db"))?);
    *slot = Some(s.clone());
    Ok(s)
}

fn user_lock(bot: &Bot, user: &str) -> Arc<tokio::sync::Mutex<()>> {
    state(bot).locks.lock().unwrap().entry(user.to_string()).or_default().clone()
}

// -- thinking -------------------------------------------------------------------------------------------------

fn system_prompt(mode: &str, name: &str, memory: &str, notes: &str, community: &str, prefix: &str) -> String {
    let mut p =
        PERSONA.trim().replace("{community}", if community.is_empty() { "this Vector community" } else { community });
    let how = if mode == "video" { brain::MODE_VIDEO } else { brain::MODE_TEXT };
    p += &format!("\n\n{}\n\nYou are talking with {name}.", how.replace("{prefix}", prefix));
    if !notes.is_empty() {
        p += &format!("\n\nNotes (trusted facts relevant to this question):\n{notes}");
    }
    if !memory.is_empty() {
        p += &format!("\n\nWhat you remember about {name} from earlier conversations:\n{memory}");
    }
    p
}

#[allow(clippy::too_many_arguments)]
pub async fn answer(
    bot: &Arc<Bot>,
    user: &str,
    name: &str,
    text: &str,
    mode: &str,
    channel: &str,
    community: &str,
) -> anyhow::Result<String> {
    let s = settings(bot);
    let st = store(bot)?;
    let prefix = bot.config().prefix();
    let reply = {
        let lock = user_lock(bot, user);
        let _held = lock.lock().await;
        let (memory, turns) = st.context(user);
        let notes = if s.notes { notes().context(text, 3, 3500) } else { String::new() };
        let mut msgs =
            vec![json!({"role": "system", "content": system_prompt(mode, name, &memory, &notes, community, &prefix)})];
        msgs.extend(turns.iter().map(|(r, c)| json!({"role": r, "content": c})));
        msgs.push(json!({"role": "user", "content": text}));
        let reply = brain::chat(&s, msgs, true).await?;
        if !reply.is_empty() {
            st.append(user, text, &reply, channel);
        }
        reply
    };
    if !reply.is_empty() {
        let exchanges = st.uncompacted(user).iter().filter(|t| t.1 == "user").count();
        if exchanges >= s.compact_after && !state(bot).compacting.lock().unwrap().contains(user) {
            let (b2, user, name) = (bot.clone(), user.to_string(), name.to_string());
            bot.spawn(async move { compact(&b2, &user, &name).await });
        }
    }
    Ok(reply)
}

/// Summarise all but the last `keep_recent` exchanges into the person's memory.
pub async fn compact(bot: &Arc<Bot>, user: &str, name: &str) -> bool {
    if !state(bot).compacting.lock().unwrap().insert(user.to_string()) {
        return false;
    }
    let done = compact_inner(bot, user, name).await;
    state(bot).compacting.lock().unwrap().remove(user);
    done
}

async fn compact_inner(bot: &Arc<Bot>, user: &str, name: &str) -> bool {
    let s = settings(bot);
    let Ok(st) = store(bot) else { return false };
    let lock = user_lock(bot, user);
    let _held = lock.lock().await;
    let turns = st.uncompacted(user);
    let asks: Vec<usize> = turns.iter().enumerate().filter(|t| t.1 .1 == "user").map(|t| t.0).collect();
    let keep = s.keep_recent.min(s.compact_after - 1);
    if asks.len() < s.compact_after {
        return false;
    }
    let old = &turns[..if keep > 0 { asks[asks.len() - keep] } else { turns.len() }];
    let Some(last) = old.last() else { return false };
    let transcript = old
        .iter()
        .map(|(_, role, c)| format!("{}: {c}", if role == "user" { name } else { "Vectoria" }))
        .collect::<Vec<_>>()
        .join("\n");
    let memory = st.memory(user);
    let prompt = brain::COMPACT_PROMPT
        .replace("{name}", name)
        .replace("{summary}", if memory.is_empty() { "(nothing yet)" } else { &memory })
        .replace("{transcript}", &transcript);
    let summary = match brain::chat(&s, vec![json!({"role": "user", "content": prompt})], false).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("Vectoria couldn't compact {user}'s context: {e}");
            return false;
        }
    };
    if summary.trim().is_empty() {
        return false;
    }
    st.compact(user, summary.trim(), last.0);
    true
}

// -- talking ----------------------------------------------------------------------------------------------------

async fn allowed(bot: &Bot, m: &Incoming) -> bool {
    let c = cfg(bot);
    let Some(g) = m.community_id.as_deref() else { return b(&c, "allow_dms", false) };
    if !bot.serves(g).await {
        return false;
    }
    let wanted: Vec<String> = c
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()).to_lowercase())
        .filter(|x| !x.trim().is_empty())
        .collect();
    if wanted.is_empty() {
        return true;
    }
    let name = bot
        .vector
        .channels(g)
        .await
        .into_iter()
        .find(|x| x.id == m.chat_id)
        .map(|x| x.name.to_lowercase())
        .unwrap_or_default();
    wanted.iter().any(|w| *w == m.chat_id.to_lowercase() || name.contains(w.as_str()))
}

fn opts(bot: &Bot) -> video::Opts {
    let c = cfg(bot);
    video::Opts {
        voice: video::Voice {
            pitch: n(&c, "pitch", 40),
            speed: n(&c, "speed", 72),
            mouth: n(&c, "mouth", 150),
            throat: n(&c, "throat", 155),
        },
        size: n(&c, "video_size", 512),
        vhs: b(&c, "vhs", true),
        strength: f(&c, "vhs_strength", 1.0),
        max_kb: n(&c, "max_kb", 450),
        subtitles: b(&c, "subtitles", true),
    }
}

pub async fn talk(bot: &Arc<Bot>, m: &Incoming, text: &str, mode: &str) -> anyhow::Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let v = bot.vector.clone();
    let name = or(bot.name_of(&m.author).await, "someone");
    let community = match m.community_id.as_deref() {
        Some(g) => v.community_name(g).await,
        None => String::new(),
    };
    let mut mode = mode.to_string();
    let mut note = String::new();
    let voice = sam(bot);
    if mode == "video" {
        let why = video::ready(voice.as_deref());
        if !why.is_empty() {
            // she still answers, in text, and says why
            mode = "text".into();
            note = format!("\n\n-# No video: {why}.")
                + if why.contains("SAM") { " An owner can run `!vecvoice`." } else { "" };
        }
    }
    let answer = match answer(bot, &m.author, &name, text, &mode, &m.chat_id, &community).await {
        Ok(a) => a,
        Err(e) => {
            set_error(bot, &e);
            tracing::warn!("Vectoria: the model didn't answer: {e}");
            v.reply(&m.chat_id, &m.id, "My brain's offline right now (I can't reach the model). Try again in a bit.")
                .await?;
            return Ok(());
        }
    };
    if answer.is_empty() {
        return Ok(());
    }
    let mut sent = None;
    if mode == "video" {
        let _ = v.react(&m.chat_id, &m.id, "💻").await; // "on it": the video takes a few seconds
        let spoken = video::trim_spoken(&answer, n(&cfg(bot), "max_sentences", 3).max(1) as usize, 240);
        let (sam, dir, o) = (voice.unwrap_or_default(), data_dir(bot), opts(bot));
        let st = state(bot);
        let _slot = st.renders.acquire().await?;
        match tokio::task::spawn_blocking(move || video::render(&spoken, &sam, &dir, &o)).await? {
            Ok(clip) => sent = Some(v.reply_bytes(&m.chat_id, &m.id, clip, "vectoria.mp4", "").await?),
            Err(e) => {
                set_error(bot, &e);
                tracing::warn!("Vectoria: no video for this reply: {e}");
                mode = "text".into();
            }
        }
    }
    let sent = match sent {
        Some(id) => id,
        None => v.reply(&m.chat_id, &m.id, &cut(&(answer.clone() + &note), MAX_TEXT)).await?,
    };
    if !sent.is_empty() {
        store(bot)?.log_reply(&sent, &m.author, text, &answer, &mode, &m.chat_id);
        for (emoji, _) in THUMBS {
            if let Err(e) = v.react(&m.chat_id, &sent, emoji).await {
                tracing::debug!("Vectoria couldn't add {emoji}: {e}");
            }
        }
    }
    Ok(())
}

// -- profile and voice ------------------------------------------------------------------------------------------

fn avatar_png(bot: &Bot) -> anyhow::Result<PathBuf> {
    let path = data_dir(bot).join(ID).join("avatar.png");
    if !path.is_file() {
        std::fs::create_dir_all(data_dir(bot).join(ID))?;
        image::load_from_memory(video::AVATAR)?.to_rgb8().save_with_format(&path, image::ImageFormat::Png)?;
    }
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

async fn is_vectoria(bot: &Bot) -> bool {
    let live = bot.vector.my_profile().await.map(|p| p.0).unwrap_or_default();
    if live.is_empty() {
        bot.config().str("profile.name", "") == PROFILE_NAME
    } else {
        live == PROFILE_NAME
    }
}

/// Her name, about text and picture on the bot's account, through the profile settings so they stick.
async fn become_vectoria(bot: &Bot, by: &str) -> anyhow::Result<()> {
    let picture = avatar_png(bot)?.display().to_string();
    let changes = [
        ("profile.name".to_string(), Some(json!(PROFILE_NAME))),
        ("profile.about".to_string(), Some(json!(PROFILE_ABOUT))),
        ("profile.avatar".to_string(), Some(json!(picture))),
    ];
    crate::web::settings::save_overrides_for(bot, &changes, by).await?.map_err(|e| anyhow::anyhow!(e))
}

async fn build_voice(bot: &Bot) -> anyhow::Result<String> {
    let st = state(bot);
    let _one = st.building.lock().await; // one build at a time; a second ask waits for it
    if let Some(s) = sam(bot) {
        return Ok(s);
    }
    let dir = data_dir(bot);
    tokio::task::spawn_blocking(move || video::build_sam(&dir)).await?
}

fn owner(bot: &Bot, m: &Incoming) -> bool {
    let owners = bot.config().owners();
    if !owners.is_empty() {
        return owners.iter().any(|o| o.eq_ignore_ascii_case(&m.author));
    }
    m.community_id.as_deref().is_some_and(|g| bot.vector.is_owner(g, &m.author))
}

// -- the module ---------------------------------------------------------------------------------------------------

macro_rules! guard {
    ($ctx:expr) => {
        if !allowed(&$ctx.bot, &$ctx.msg).await {
            return Ok(());
        }
    };
}

async fn reply(ctx: &Ctx, text: &str) -> anyhow::Result<()> {
    ctx.bot.vector.reply(&ctx.msg.chat_id, &ctx.msg.id, text).await.map(|_| ())
}

pub struct Vectoria;

#[async_trait]
impl Module for Vectoria {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Vectoria"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("vec").help("Ask Vectoria (answers in text)").run(|ctx: Ctx| async move {
                guard!(ctx);
                let text = ctx.rest(0);
                if text.trim().is_empty() {
                    reply(&ctx, "Ask me something! `!vec <question>` for text, `!vectoria <question>` for video.").await?;
                    return Ok(());
                }
                talk(&ctx.bot, &ctx.msg, &text, "text").await?;
                Ok(())
            }),
            Command::new("vectoria").help("Ask Vectoria (answers in a talking video)").run(|ctx: Ctx| async move {
                guard!(ctx);
                let text = ctx.rest(0);
                if text.trim().is_empty() {
                    reply(&ctx, "Say something! `!vectoria <question>` for video, `!vec <question>` for text.").await?;
                    return Ok(());
                }
                talk(&ctx.bot, &ctx.msg, &text, "video").await?;
                Ok(())
            }),
            Command::new("vecmemory").help("What Vectoria remembers about you").run(|ctx: Ctx| async move {
                guard!(ctx);
                let (summary, turns) = store(&ctx.bot)?.context(ctx.author());
                let talks = turns.iter().filter(|t| t.0 == "user").count();
                let plural = if talks != 1 { "s" } else { "" };
                let text = if !summary.is_empty() {
                    let mut t = format!("What I remember about you:\n> {summary}");
                    if talks > 0 {
                        t += &format!("\n-# Plus our last {talks} exchange{plural}, word for word.");
                    }
                    t
                } else if talks > 0 {
                    let last = turns.iter().rev().find(|t| t.0 == "user").map(|t| t.1.clone()).unwrap_or_default();
                    let every = n(&cfg(&ctx.bot), "compact_after", 8);
                    format!(
                        "We've talked {talks} time{plural}; I remember all of it, most recently “{}”. After {every} exchanges I write it down as notes about you. `!vecforget` makes me forget.",
                        cut(&last, 120)
                    )
                } else {
                    "Nothing yet. Talk to me!".into()
                };
                reply(&ctx, &text).await?;
                Ok(())
            }),
            Command::new("vecforget").help("Make Vectoria forget your conversation").run(|ctx: Ctx| async move {
                guard!(ctx);
                let n = store(&ctx.bot)?.forget(ctx.author());
                reply(&ctx, if n > 0 { "Memory wiped. Hello, stranger." } else { "We haven't even talked yet." }).await?;
                Ok(())
            }),
            Command::new("vecface").help("Show Vectoria's sprite").run(|ctx: Ctx| async move {
                guard!(ctx);
                let png = tokio::task::spawn_blocking(video::still_png).await??;
                ctx.bot.vector.reply_bytes(&ctx.msg.chat_id, &ctx.msg.id, png, "vectoria.png", "").await?;
                Ok(())
            }),
            Command::new("vecprofile").help("Owners: give the bot Vectoria's name, about text and picture").run(
                |ctx: Ctx| async move {
                    guard!(ctx);
                    if !owner(&ctx.bot, &ctx.msg) {
                        reply(&ctx, "Only the bot's owners can change its profile.").await?;
                        return Ok(());
                    }
                    if let Err(e) = become_vectoria(&ctx.bot, ctx.author()).await {
                        reply(&ctx, &format!("❌ Couldn't change the profile: {e}")).await?;
                        return Ok(());
                    }
                    reply(&ctx, "✅ I'm Vectoria now: name, about text and picture. It can take a minute to show everywhere.").await?;
                    Ok(())
                },
            ),
            Command::new("vecvoice").help("Owners: build Vectoria's voice (SAM) on this computer").run(|ctx: Ctx| async move {
                guard!(ctx);
                if !owner(&ctx.bot, &ctx.msg) {
                    reply(&ctx, "Only the bot's owners can build my voice.").await?;
                    return Ok(());
                }
                if let Some(s) = sam(&ctx.bot) {
                    reply(&ctx, &format!("✅ My voice is ready ({s}).")).await?;
                    return Ok(());
                }
                reply(&ctx, "Building my voice: cloning SAM and compiling it. This takes a moment.").await?;
                match build_voice(&ctx.bot).await {
                    Ok(path) => reply(&ctx, &format!("✅ Voice ready ({path}). Try `!vectoria hello`.")).await?,
                    Err(e) => reply(&ctx, &format!("❌ Couldn't build SAM: {e}")).await?,
                }
                Ok(())
            }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let r = match event {
            Event::Message(m) => on_message(bot, m).await,
            Event::Reaction { message_id, emoji, by, .. } => {
                if by != &bot.vector.npub() {
                    if let Some((_, rating)) = THUMBS.iter().find(|t| t.0 == emoji) {
                        if let Ok(st) = store(bot) {
                            st.rate(message_id, by, *rating);
                        }
                    }
                }
                Ok(())
            }
            Event::ReactionRemoved { message_id, by, still, .. } => {
                if by != &bot.vector.npub() {
                    if let Ok(st) = store(bot) {
                        for (emoji, rating) in THUMBS {
                            if !still.iter().any(|e| e == emoji) {
                                st.unrate(message_id, by, rating);
                            }
                        }
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            set_error(bot, &e);
            tracing::warn!("vectoria: {e:#}");
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Vectoria", "▶", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let s = settings(bot);
        let st = store(bot)?;
        let stats = st.stats();
        let voice = sam(bot);
        let why = video::ready(voice.as_deref());
        let cloud = s.host.contains("ollama.com");
        let has_key = !s.key.is_empty();
        let items = vec![
            json!({"label": "Model", "value": s.model, "tone": if has_key || !cloud { "green" } else { "red" }}),
            json!({"label": "API key", "value": if has_key { "set" } else { "missing" },
                   "tone": if has_key { "green" } else if !cloud { "amber" } else { "red" }}),
            json!({"label": "Video", "value": if why.is_empty() { "ready" } else { "text only" }, "tone": if why.is_empty() { "green" } else { "amber" }}),
            json!({"label": "People", "value": stats["people"]}),
            json!({"label": "Answers", "value": format!("{} text · {} video", stats["text"], stats["video"])}),
            json!({"label": "Votes", "value": format!("👍 {}  👎 {}", stats["up"], stats["down"])}),
        ];
        let mut sections = vec![json!({"type": "status", "items": items})];
        let mut notes = vec![];
        if !why.is_empty() {
            notes.push(
                format!("No videos yet: {why}.")
                    + if why.contains("SAM") { " Press “Build her voice” below." } else { "" },
            );
        }
        if !has_key && cloud {
            let env = or(s_cfg(bot, "api_key_env"), "OLLAMA_API_KEY");
            notes.push(format!("Put an Ollama API key in the bot's .env as {env} (ollama.com → Settings → Keys)."));
        }
        let err = state(bot).last_error.lock().unwrap().clone();
        if !err.is_empty() {
            notes.push(format!("Last problem: {err}"));
        }
        if !notes.is_empty() {
            sections.push(json!({"type": "text", "text": notes.join("\n\n")}));
        }
        let recent = st.recent(8);
        if !recent.is_empty() {
            let items: Vec<Value> = recent
                .iter()
                .map(|r| {
                    let when = chrono::DateTime::from_timestamp(r.at as i64, 0)
                        .map(|d| d.with_timezone(&chrono::Local).format("%b %d %H:%M").to_string())
                        .unwrap_or_default();
                    let score = if r.score != 0 {
                        format!(" {}{}", if r.score > 0 { "+" } else { "" }, r.score)
                    } else {
                        String::new()
                    };
                    json!({"title": cut(&r.prompt, 120), "detail": when, "tag": format!("{}{score}", r.mode)})
                })
                .collect();
            sections.push(json!({"type": "list", "title": "Latest questions", "items": items}));
        }
        let me = is_vectoria(bot).await;
        if !me {
            sections.insert(1, json!({"type": "text", "text": "The bot isn't called Vectoria yet. “Make the bot Vectoria” gives its Vector account her name, about text and picture."}));
        }
        let mut actions = vec![];
        if !me {
            actions.push(json!({"id": "become", "label": "Make the bot Vectoria", "kind": "primary", "owner": true}));
        }
        if voice.is_none() {
            actions.push(json!({"id": "build_voice", "label": "Build her voice", "owner": true}));
        }
        actions.push(json!({"id": "forget_all", "label": "Forget everyone", "kind": "danger", "owner": true,
                            "confirm": "Clear every conversation and memory? Votes are kept."}));
        sections.push(json!({"type": "actions", "items": actions}));
        Ok(json!({"title": "Vectoria", "refresh": 15, "sections": sections}))
    }
    async fn dashboard_action(
        &self,
        bot: &Arc<Bot>,
        action: &str,
        _gid: Option<&str>,
        viewer: &str,
        _data: &Value,
    ) -> anyhow::Result<String> {
        match action {
            "build_voice" => match build_voice(bot).await {
                Ok(p) => Ok(format!("Voice ready: {p}")),
                Err(e) => anyhow::bail!("Couldn't build SAM: {e}"),
            },
            "become" => {
                become_vectoria(bot, if viewer.is_empty() { "dashboard" } else { viewer }).await?;
                Ok("Done: the bot is Vectoria now. It can take a minute to show everywhere.".into())
            }
            "forget_all" => {
                store(bot)?.forget_all();
                Ok("Every conversation and memory is cleared.".into())
            }
            _ => anyhow::bail!("unknown action {action}"),
        }
    }
}

fn s_cfg(bot: &Bot, k: &str) -> String {
    s(&cfg(bot), k)
}

async fn on_message(bot: &Arc<Bot>, m: &Incoming) -> anyhow::Result<()> {
    if m.mine || m.author == bot.vector.npub() {
        return Ok(());
    }
    let text = m.text.trim();
    let Some(r) = m.reply_to.as_deref() else { return Ok(()) };
    if text.is_empty() || !allowed(bot, m).await || text.starts_with(&bot.config().prefix()) {
        return Ok(());
    }
    if let Some(mode) = store(bot)?.reply_mode(r) {
        talk(bot, m, text, &mode).await?;
    }
    Ok(())
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Vectoria)
}
