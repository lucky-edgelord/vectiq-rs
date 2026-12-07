//! Kitsune (marketplace `kitsune`): the Fox Mafia's anime fox-girl. `!kit` answers in text, `!kitsune` in a short
//! lip-synced video with subtitles (NovelAI voice, ffmpeg). Per-person memory with compaction, 👍/👎 votes,
//! mood reactions, chat channels, and an owner button that gives the bot her name and picture.
//! From lucky-edgelord/Kitsune; same id, settings, commands, wording and kitsune.db as the Python module.

pub mod store;
pub mod video;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::{b, bounded, choices, field, n, s, section};
use crate::bot::Bot;
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::Incoming;
use store::Store;
use video::{Bank, FRAMES, MOODS};

pub const ID: &str = "kitsune";
pub const DEFAULT_SPRITES: &str =
    "https://raw.githubusercontent.com/lucky-edgelord/vectiq-marketplace/main/modules/media/kitsune/sprites/";
const THUMBS: [(&str, i64); 2] = [("👍", 1), ("👎", -1)];
const PROFILE_NAME: &str = "Kitsune";
const PROFILE_ABOUT: &str =
    "🦊 The Fox Mafia's anime fox-girl. Talk to me with !kit (text) or !kitsune (a short video).";
const MAX_TEXT: usize = 3800;
const TEXT_STYLE: &str =
    "How you answer now: your reply is posted as a chat message, so talk the way you would in a chat: a few \
sentences, at most about 100 words unless they ask for more. Light markdown is fine. No stage directions and \
no *actions*. Stay in character.";
const PERSONA: &str = include_str!("../../../../assets/kitsune-persona.md");
const AVATAR: &[u8] = include_bytes!("../../../../assets/kitsune-avatar.webp");
/// NovelAI TTS (moved here from api.novelai.net on 2026-11-20).
const NOVELAI: &str = "https://text.novelai.net";

const COMPACT_PROMPT: &str = "You maintain Kitsune's long-term memory of one person she chats with.
Rewrite the memory below so it also covers the new conversation. Keep: the person's name and how they like to be
addressed, facts about them, their tastes (anime, manga, genres, characters), opinions, running jokes, promises
and recommendations Kitsune made, and anything unresolved. Drop small talk. Write in third person about \"{name}\",
as short notes, at most {words} words. Reply with the memory only.

Current memory:
{summary}

New conversation:
{transcript}";

pub fn defaults() -> Value {
    json!({"ollama_host": "https://ollama.com", "model": "gpt-oss:120b", "api_key_env": "OLLAMA_API_KEY",
           "novelai_token_env": "NOVELAI_TOKEN", "voice": "Aurae", "sprites_url": DEFAULT_SPRITES, "channels": [],
           "chat_channels": [], "chat_mode": "video", "allow_dms": false, "react_mood": true, "emotion": "keywords",
           "compact_after": 8, "keep_recent": 2, "video_size": 512, "subtitles": true, "lipsync": "smooth"})
}

pub fn meta() -> Value {
    let private = |mut f: Value| {
        f["private"] = json!(true);
        f
    };
    json!({"name": ID, "label": "Kitsune", "help": "The Fox Mafia's anime fox-girl: !kit chats in text, !kitsune answers in a lip-synced talking video with subtitles.",
           "group": "Fun", "slot": ID, "fields": [
        field(ID, "ollama_host", "Ollama address", "text", "ollama.com (cloud, needs a key) or your own server, like http://localhost:11434"),
        field(ID, "model", "Model", "text", ""),
        private(field(ID, "api_key_env", "Ollama key variable", "text", "Name of the .env variable with the Ollama key")),
        private(field(ID, "novelai_token_env", "NovelAI token variable", "text", "Name of the .env variable with the NovelAI token (her voice)")),
        field(ID, "voice", "NovelAI voice", "text", "The voice seed. Her usual voice is Aurae."),
        field(ID, "sprites_url", "Sprite host", "text", "Where her 20 sprite frames are downloaded from, once. A folder path on the bot's computer works too (mood/frame.webp)."),
        field(ID, "channels", "Only in these channels", "list", "Names or ids. Leave empty for every channel."),
        field(ID, "chat_channels", "Chat in these channels", "list", "She answers every message here, no command needed (replies included)."),
        choices(field(ID, "chat_mode", "Answer there with", "enum", ""), &["video", "text"]),
        field(ID, "allow_dms", "Answer in DMs", "bool", ""),
        field(ID, "react_mood", "React with her mood", "bool", "Her mood as an emoji on the message she's answering."),
        choices(field(ID, "emotion", "How she picks a mood", "enum", "keywords: no download. distilbert: the original model (needs transformers and torch installed)."), &["keywords", "distilbert"]),
        bounded(field(ID, "compact_after", "Summarise memory after", "int", ""), 2, 50),
        bounded(field(ID, "keep_recent", "Exchanges kept word for word", "int", ""), 0, 20),
        bounded(field(ID, "video_size", "Video size (px)", "int", ""), 128, 512),
        field(ID, "subtitles", "Subtitles", "bool", ""),
        choices(field(ID, "lipsync", "Lip-sync", "enum", "smooth: 24 fps. neku: 16 fps with three mouth levels."), &["smooth", "neku"]),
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

fn env(bot: &Bot, key: &str, default: &str) -> String {
    let name = or(s(&cfg(bot), key), default);
    bot.config().env_var(&name)
}

fn listed(c: &Map<String, Value>, key: &str) -> Vec<String> {
    c.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()).to_lowercase())
        .filter(|x| !x.trim().is_empty())
        .collect()
}

fn data(bot: &Bot) -> PathBuf {
    bot.config().data_dir.join(ID)
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

// -- her moods ----------------------------------------------------------------------------------------------

pub fn mood_emoji(mood: &str) -> &'static str {
    match mood {
        "happy" => "😄",
        "mad" => "😠",
        "sad" => "😢",
        "shy" => "😳",
        _ => "😐",
    }
}

const WORDS: [(&str, &[&str]); 4] = [
    (
        "happy",
        &[
            "haha",
            "hehe",
            "love it",
            "awesome",
            "great",
            "amazing",
            "yay",
            "fun",
            "nice",
            "glad",
            "excited",
            "wonderful",
            "best",
            "congrats",
            "thank",
            "happy",
            "cool",
            "perfect",
            "good one",
            "lol",
        ],
    ),
    (
        "mad",
        &[
            "angry",
            "mad",
            "annoying",
            "annoyed",
            "hate",
            "spoiler",
            "ugh",
            "terrible",
            "worst",
            "stupid",
            "bad take",
            "seriously",
            "don't you dare",
            "furious",
            "grr",
            "rude",
        ],
    ),
    (
        "sad",
        &[
            "sad",
            "sorry",
            "cancelled",
            "canceled",
            "miss",
            "cry",
            "lonely",
            "unfortunately",
            "sigh",
            "ended",
            "heartbroken",
            "tragic",
            "depressing",
            "scared",
            "afraid",
            "worried",
        ],
    ),
    (
        "shy",
        &[
            "blush",
            "flustered",
            "embarrass",
            "stop it",
            "you're too nice",
            "you are too nice",
            "cute",
            "sweet",
            "compliment",
            "shy",
            "flattering",
            "my face",
            "love you",
            "aww",
        ],
    ),
];

/// `word` somewhere in `text` not straight after a letter, digit or underscore.
fn starts_word(text: &str, word: &str) -> bool {
    text.match_indices(word)
        .any(|(i, _)| !text[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

/// The mood with the most feeling words in her reply (neutral when none, or on a tie between moods).
pub fn guess(text: &str) -> &'static str {
    let low = text.to_lowercase();
    let scores: Vec<(&str, usize)> =
        WORDS.iter().map(|(m, ws)| (*m, ws.iter().filter(|w| starts_word(&low, w)).count())).collect();
    let best = scores.iter().map(|s| s.1).max().unwrap_or(0);
    let top: Vec<&str> = scores.iter().filter(|s| s.1 == best).map(|s| s.0).collect();
    if best > 0 && top.len() == 1 {
        top[0]
    } else {
        "neutral"
    }
}

fn parse_mood(v: &str, default: &'static str) -> &'static str {
    let v = v.trim().to_lowercase();
    MOODS.iter().find(|m| **m == v).copied().unwrap_or(default)
}

// -- spoken lines -------------------------------------------------------------------------------------------

/// Sentences: every line break ends one, and so does `.`, `!`, `?` or `…` before a space.
pub fn sentences(text: &str) -> Vec<String> {
    text.trim().split('\n').flat_map(punct_split).filter(|s| !s.is_empty()).collect()
}

/// One line split after `.`, `!`, `?` or `…` followed by spaces (the pieces trimmed).
pub fn punct_split(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?' | '…') && chars.peek().is_some_and(|n| n.is_whitespace()) {
            while chars.peek().is_some_and(|n| n.is_whitespace()) {
                chars.next();
            }
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// A reply as spoken lines: sentences, long ones broken at a comma or space before 80 characters.
pub fn split_lines(text: &str) -> Vec<String> {
    break_lines(sentences(text), 80)
}

/// Sentences as spoken lines: long ones broken at a comma or space before `max` characters.
pub fn break_lines(sentences: Vec<String>, max: usize) -> Vec<String> {
    let mut lines = vec![];
    for sentence in sentences {
        let mut sentence: Vec<char> = sentence.chars().collect();
        while sentence.len() > max {
            let head: String = sentence[..max].iter().collect();
            let find = |pat: &str| head.rfind(pat).map(|b| head[..b].chars().count() as i64).unwrap_or(-1);
            let at = find(", ").max(find(" "));
            let at = if at > (max / 3) as i64 { at as usize } else { max };
            let end = (at + 1).min(sentence.len());
            lines.push(sentence[..end].iter().collect::<String>().trim().to_string());
            sentence = sentence[end..].iter().collect::<String>().trim().chars().collect();
        }
        if !sentence.is_empty() {
            lines.push(sentence.into_iter().collect());
        }
    }
    lines
}

// -- state ----------------------------------------------------------------------------------------------------

pub struct State {
    store: Mutex<Option<Arc<Store>>>,
    bank: Mutex<Option<(PathBuf, u32, Arc<Bank>)>>,
    last_error: Mutex<String>,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    compacting: Mutex<HashSet<String>>,
    slots: tokio::sync::Semaphore,
}

impl Default for State {
    fn default() -> Self {
        State {
            store: Mutex::default(),
            bank: Mutex::default(),
            last_error: Mutex::default(),
            locks: Mutex::default(),
            compacting: Mutex::default(),
            slots: tokio::sync::Semaphore::new(2),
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
    let s = Arc::new(Store::open(&data(bot).join("kitsune.db"))?);
    *slot = Some(s.clone());
    Ok(s)
}

fn user_lock(bot: &Bot, user: &str) -> Arc<tokio::sync::Mutex<()>> {
    state(bot).locks.lock().unwrap().entry(user.to_string()).or_default().clone()
}

/// Her sprites as files in the data folder, fetched once from the sprite host (a folder path works too).
async fn sprite_dir(bot: &Bot) -> anyhow::Result<PathBuf> {
    let root = data(bot).join("sprites");
    let base = or(s(&cfg(bot), "sprites_url"), DEFAULT_SPRITES).trim().to_string();
    let web = base.starts_with("http://") || base.starts_with("https://");
    let mut client = None;
    for mood in MOODS {
        for name in FRAMES {
            let dest = root.join(mood).join(format!("{name}.webp"));
            if std::fs::metadata(&dest).map(|m| m.is_file() && m.len() > 0).unwrap_or(false) {
                continue;
            }
            std::fs::create_dir_all(dest.parent().unwrap_or(&root))?;
            let fail = |e: String| anyhow::anyhow!("couldn't get her sprites from {base} ({mood}/{name}: {e})");
            let bytes = if web {
                if client.is_none() {
                    client = Some(
                        vector_sdk::net::build_http_client(Duration::from_secs(30)).map_err(|e| fail(e.to_string()))?,
                    );
                }
                let r = client
                    .as_ref()
                    .expect("set above")
                    .get(format!("{}/{mood}/{name}.webp", base.trim_end_matches('/')))
                    .header("user-agent", "vectiq-kitsune")
                    .send()
                    .await
                    .map_err(|e| fail(format!("{e}")))?;
                if !r.status().is_success() {
                    return Err(fail(format!("HTTP Error {}", r.status().as_u16())));
                }
                let b = r.bytes().await.map_err(|e| fail(format!("{e}")))?;
                b[..b.len().min(5_000_000)].to_vec()
            } else {
                let folder = PathBuf::from(shell_home(&base));
                std::fs::read(folder.join(mood).join(format!("{name}.webp"))).map_err(|e| fail(e.to_string()))?
            };
            let tmp = dest.with_extension("part");
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(&tmp, &dest)?;
        }
    }
    Ok(root)
}

fn shell_home(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}

/// Her parts, ready: the store, and her sprites at the video size (the first call may download them).
async fn ready(bot: &Bot) -> anyhow::Result<(Arc<Store>, Arc<Bank>)> {
    let st = store(bot)?;
    let dir = sprite_dir(bot).await?;
    let size = (n(&cfg(bot), "video_size", 512).clamp(128, 512) as u32) / 2 * 2;
    let state = state(bot);
    let mut slot = state.bank.lock().unwrap();
    if let Some((d, sz, bank)) = slot.as_ref() {
        if *d == dir && *sz == size {
            return Ok((st, bank.clone()));
        }
    }
    let bank = Arc::new(Bank::new(dir.clone(), size));
    *slot = Some((dir, size, bank.clone()));
    Ok((st, bank))
}

/// Why a video can't be made right now ("" when it can).
pub fn video_problem(bot: &Bot) -> String {
    if !video::which("ffmpeg") || !video::which("ffprobe") {
        return "ffmpeg isn't installed on the bot's computer".into();
    }
    if env(bot, "novelai_token_env", "NOVELAI_TOKEN").is_empty() {
        return "no NovelAI token for her voice".into();
    }
    String::new()
}

// -- the model and her voice ----------------------------------------------------------------------------------

async fn chat(bot: &Bot, messages: Vec<Value>) -> anyhow::Result<String> {
    let c = cfg(bot);
    let host = or(s(&c, "ollama_host"), "https://ollama.com").trim_end_matches('/').to_string();
    let model = or(s(&c, "model"), "gpt-oss:120b");
    let key = env(bot, "api_key_env", "OLLAMA_API_KEY");
    let client = vector_sdk::net::build_http_client(Duration::from_secs(120)).map_err(|e| anyhow::anyhow!(e))?;
    let mut req = client.post(format!("{host}/api/chat")).header("content-type", "application/json");
    if !key.is_empty() {
        req = req.header("authorization", format!("Bearer {key}"));
    }
    let body = json!({"model": model, "messages": messages, "stream": false});
    let r =
        req.body(body.to_string()).send().await.map_err(|e| anyhow::anyhow!("can't reach Ollama at {host}: {e}"))?;
    let code = r.status().as_u16();
    let text = r.text().await.unwrap_or_default();
    if code != 200 {
        anyhow::bail!("Ollama returned {code}: {}", cut(&text, 200));
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok(v["message"]["content"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| s_or_json(&v["message"]["content"]))
        .trim()
        .to_string())
}

fn s_or_json(v: &Value) -> String {
    if v.is_null() {
        String::new()
    } else {
        v.to_string()
    }
}

fn voice_slots() -> &'static tokio::sync::Semaphore {
    static SLOTS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| tokio::sync::Semaphore::new(2)) // NovelAI errors out on bursts of parallel requests
}

/// One spoken line from NovelAI, retried on its busy answers.
async fn synthesize(bot: &Bot, text: &str) -> anyhow::Result<Vec<u8>> {
    let token = env(bot, "novelai_token_env", "NOVELAI_TOKEN");
    if token.is_empty() {
        anyhow::bail!("a NovelAI token is required for speech");
    }
    let api = or(bot.config().env_var("KITSUNE_NOVELAI_URL"), NOVELAI);
    let seed = or(s(&cfg(bot), "voice"), "Aurae");
    let body = json!({"text": cut(text, 1000), "seed": seed, "voice": -1, "opus": false, "version": "v2"});
    let client = vector_sdk::net::build_http_client(Duration::from_secs(120)).map_err(|e| anyhow::anyhow!(e))?;
    let _slot = voice_slots().acquire().await?;
    let mut last = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
        }
        let r = client
            .post(format!("{}/ai/generate-voice", api.trim_end_matches('/')))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                last = format!("can't reach NovelAI: {e}");
                continue;
            }
        };
        let code = r.status().as_u16();
        if code < 400 {
            return Ok(r.bytes().await.map_err(|e| anyhow::anyhow!("can't reach NovelAI: {e}"))?.to_vec());
        }
        last = format!("NovelAI TTS returned {code}: {}", cut(&r.text().await.unwrap_or_default(), 200));
        if ![429, 500, 502, 503, 504].contains(&code) {
            break; // auth or a bad request: retrying won't help
        }
    }
    anyhow::bail!(last)
}

// -- context and memory ---------------------------------------------------------------------------------------

fn system_prompt(user: &str, memory: &str, style: &str) -> String {
    let mut p = if style.is_empty() {
        format!("{}\n\nYou are talking with {user}.", PERSONA.trim())
    } else {
        format!("{}\n\n{style}\n\nYou are talking with {user}.", PERSONA.trim())
    };
    if !memory.is_empty() {
        p += &format!("\n\nWhat you remember about {user} from earlier conversations:\n{memory}");
    }
    p
}

fn compact_after(bot: &Bot) -> usize {
    n(&cfg(bot), "compact_after", 8).max(1) as usize
}

fn keep_recent(bot: &Bot) -> usize {
    (n(&cfg(bot), "keep_recent", 2).max(0) as usize).min(compact_after(bot) - 1)
}

/// One exchange with the model, in order per person. `style` is extra instructions for this one answer.
pub async fn think(
    bot: &Arc<Bot>,
    user: &str,
    name: &str,
    text: &str,
    channel: &str,
    style: &str,
) -> anyhow::Result<String> {
    let st = store(bot)?;
    let reply = {
        let lock = user_lock(bot, user);
        let _held = lock.lock().await;
        let ctx = st.context(user);
        let mut msgs = vec![json!({"role": "system", "content": system_prompt(name, &ctx.summary, style)})];
        msgs.extend(ctx.turns.iter().map(|(r, c)| json!({"role": r, "content": c})));
        msgs.push(json!({"role": "user", "content": text}));
        let reply = chat(bot, msgs).await?;
        if !reply.is_empty() {
            st.append(user, &[("user", text), ("assistant", &reply)], Some(channel));
        }
        reply
    };
    if !reply.is_empty() && st.context(user).exchanges() >= compact_after(bot) {
        let (b2, user, name) = (bot.clone(), user.to_string(), name.to_string());
        bot.spawn(async move { compact(&b2, &user, &name).await });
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
    let Ok(st) = store(bot) else { return false };
    let lock = user_lock(bot, user);
    let _held = lock.lock().await;
    let turns = st.uncompacted(user);
    let users: Vec<usize> = turns.iter().enumerate().filter(|t| t.1 .1 == "user").map(|t| t.0).collect();
    let (after, keep) = (compact_after(bot), keep_recent(bot));
    if users.len() < after {
        return false;
    }
    let at = if keep > 0 { users[users.len() - keep] } else { turns.len() };
    let old = &turns[..at];
    let Some(last) = old.last() else { return false };
    let transcript = old
        .iter()
        .map(|(_, role, c)| format!("{}: {c}", if role == "user" { name } else { "Kitsune" }))
        .collect::<Vec<_>>()
        .join("\n");
    let memory = st.memory(user);
    let prompt = COMPACT_PROMPT
        .replace("{name}", name)
        .replace("{words}", "150")
        .replace("{summary}", if memory.is_empty() { "(nothing yet)" } else { &memory })
        .replace("{transcript}", &transcript);
    let summary = match chat(bot, vec![json!({"role": "user", "content": prompt})]).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("couldn't compact {user}'s context: {e}");
            return false;
        }
    };
    if summary.trim().is_empty() {
        return false;
    }
    let n = st.compact(user, summary.trim(), last.0);
    tracing::info!("compacted {n} messages of {user}'s context into memory");
    true
}

// -- talking --------------------------------------------------------------------------------------------------

fn in_channels(bot_channels: &[(String, String)], chat: &str, wanted: &[String]) -> bool {
    let name = bot_channels.iter().find(|c| c.0 == chat).map(|c| c.1.to_lowercase()).unwrap_or_default();
    wanted.iter().any(|w| *w == chat.to_lowercase() || name.contains(w.as_str()))
}

async fn channel_in(bot: &Bot, m: &Incoming, wanted: &[String]) -> bool {
    let Some(gid) = m.community_id.as_deref() else { return false };
    let chans: Vec<(String, String)> = bot.vector.channels(gid).await.into_iter().map(|c| (c.id, c.name)).collect();
    in_channels(&chans, &m.chat_id, wanted)
}

async fn allowed(bot: &Bot, m: &Incoming) -> bool {
    let c = cfg(bot);
    match m.community_id.as_deref() {
        None => b(&c, "allow_dms", false),
        Some(g) => {
            if !bot.serves(g).await {
                return false;
            }
            let wanted = listed(&c, "channels");
            wanted.is_empty() || channel_in(bot, m, &wanted).await
        }
    }
}

/// Her answer to `m`, in text or video. Replies to it carry on the same way.
pub async fn talk(bot: &Arc<Bot>, m: &Incoming, text: &str, mode: &str) -> anyhow::Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let v = bot.vector.clone();
    let (st, bank) = match ready(bot).await {
        Ok(p) => p,
        Err(e) => {
            set_error(bot, &e);
            tracing::warn!("Kitsune isn't ready: {e}");
            v.reply(&m.chat_id, &m.id, &format!("🦊 I'm not ready yet: {e}.")).await?;
            return Ok(());
        }
    };
    let mut text = text.to_string();
    if let Some(said) = m.reply_to.as_deref().and_then(|r| st.reply_text(r)).filter(|s| !s.is_empty()) {
        text = format!("(Replying to what you said: \"{}\")\n{text}", cut(&said, 300));
    }
    let name = or(bot.name_of(&m.author).await, "someone");
    let mut mode = mode.to_string();
    let mut note = String::new();
    if mode == "video" {
        let why = video_problem(bot);
        if !why.is_empty() {
            // she still answers, in text, and says why
            mode = "text".into();
            note = format!("\n\n-# No video: {why}.");
        }
    }
    let react = b(&cfg(bot), "react_mood", true);
    let on_mood = |mood: &'static str| {
        let v = v.clone();
        let (chat, id) = (m.chat_id.clone(), m.id.clone());
        async move {
            if react {
                if let Err(e) = v.react(&chat, &id, mood_emoji(mood)).await {
                    tracing::debug!("couldn't react: {e}");
                }
            }
        }
    };
    let state = state(bot);
    let result = if mode == "video" {
        let _slot = state.slots.acquire().await?;
        match think(bot, &m.author, &name, &text, &m.chat_id, "").await {
            Ok(answer) => {
                let mood = if answer.is_empty() { "neutral" } else { guess(&answer) };
                let mut clip = None;
                let mut warning = None;
                if !answer.is_empty() {
                    on_mood(mood).await;
                    match speak(bot, &bank, &answer, mood).await {
                        Ok(c) => clip = Some(c),
                        Err(e) => {
                            tracing::warn!("no video for this reply: {e}");
                            warning = Some(e.to_string());
                        }
                    }
                }
                Ok((answer, mood, clip, warning))
            }
            Err(e) => Err(e),
        }
    } else {
        think(bot, &m.author, &name, &text, &m.chat_id, TEXT_STYLE).await.map(|answer| {
            let mood = if answer.is_empty() { "neutral" } else { guess(&answer) };
            (answer, mood, None, None)
        })
    };
    let (answer, mood, clip, warning) = match result {
        Ok(r) => r,
        Err(e) => {
            set_error(bot, &e);
            tracing::warn!("Kitsune: the model didn't answer: {e}");
            v.reply(
                &m.chat_id,
                &m.id,
                "🦊 My brain's offline right now (I can't reach the model). Try again in a bit.",
            )
            .await?;
            return Ok(());
        }
    };
    if answer.is_empty() {
        return Ok(());
    }
    if mode == "text" {
        on_mood(mood).await;
    }
    if let Some(w) = &warning {
        set_error(bot, w);
        note = format!("\n\n-# No video: {}.", cut(w, 160));
    }
    let sent = match clip {
        // the words are in the subtitles, so the video goes alone
        Some(clip) => v.reply_bytes(&m.chat_id, &m.id, clip, "kitsune.mp4", "").await?,
        None => {
            mode = "text".into();
            v.reply(&m.chat_id, &m.id, &cut(&(answer.clone() + &note), MAX_TEXT)).await?
        }
    };
    if !sent.is_empty() {
        st.log_reply(&sent, &m.author, &text, &answer, mood, &m.chat_id);
        st.set_mode(&sent, &mode);
        for (emoji, _) in THUMBS {
            if let Err(e) = v.react(&m.chat_id, &sent, emoji).await {
                tracing::debug!("couldn't add {emoji}: {e}");
            }
        }
    }
    Ok(())
}

/// Voice each line separately, then the lip-synced video with subtitles.
async fn speak(bot: &Arc<Bot>, bank: &Arc<Bank>, text: &str, mood: &'static str) -> anyhow::Result<Vec<u8>> {
    let mut lines = split_lines(text);
    if lines.is_empty() {
        lines = vec![text.to_string()];
    }
    let audios = futures::future::join_all(lines.iter().map(|l| synthesize(bot, l))).await;
    let mut segments = vec![];
    for (line, audio) in lines.into_iter().zip(audios) {
        segments.push((line, audio?));
    }
    let c = cfg(bot);
    let (lipsync, subs) = (or(s(&c, "lipsync"), "smooth"), b(&c, "subtitles", true));
    let bank = bank.clone();
    tokio::task::spawn_blocking(move || video::avatar_video(&bank, &segments, mood, &lipsync, subs)).await?
}

// -- profile ----------------------------------------------------------------------------------------------------

fn avatar_png(bot: &Bot) -> anyhow::Result<PathBuf> {
    let path = data(bot).join("avatar.png");
    if !path.is_file() {
        std::fs::create_dir_all(data(bot))?;
        image::load_from_memory(AVATAR)?.to_rgb8().save_with_format(&path, image::ImageFormat::Png)?;
    }
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

fn is_kitsune(bot: &Bot) -> bool {
    bot.config().str("profile.name", "").trim().to_lowercase() == PROFILE_NAME.to_lowercase()
}

/// Her name, about text and picture on the bot's account, through the profile settings so they stick.
async fn become_kitsune(bot: &Bot, by: &str) -> anyhow::Result<()> {
    let picture = avatar_png(bot)?.display().to_string();
    let changes = [
        ("profile.name".to_string(), Some(json!(PROFILE_NAME))),
        ("profile.about".to_string(), Some(json!(PROFILE_ABOUT))),
        ("profile.avatar".to_string(), Some(json!(picture))),
    ];
    crate::web::settings::save_overrides_for(bot, &changes, by).await?.map_err(|e| anyhow::anyhow!(e))
}

fn owner(bot: &Bot, m: &Incoming) -> bool {
    let owners = bot.config().owners();
    if !owners.is_empty() {
        return owners.iter().any(|o| o.eq_ignore_ascii_case(&m.author));
    }
    m.community_id.as_deref().is_some_and(|g| bot.vector.is_owner(g, &m.author))
}

// -- the module -------------------------------------------------------------------------------------------------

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

pub struct Kitsune;

#[async_trait]
impl Module for Kitsune {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Kitsune"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("kit").help("Talk to Kitsune (she answers in text)").run(|ctx: Ctx| async move {
                guard!(ctx);
                let text = ctx.rest(0);
                if text.trim().is_empty() {
                    reply(
                        &ctx,
                        "🦊 Hm? Say something, kit. `!kit <message>` for text, `!kitsune <message>` for video.",
                    )
                    .await?;
                    return Ok(());
                }
                talk(&ctx.bot, &ctx.msg, &text, "text").await?;
                Ok(())
            }),
            Command::new("kitsune").help("Talk to Kitsune (she answers in a talking video)").run(
                |ctx: Ctx| async move {
                    guard!(ctx);
                    let text = ctx.rest(0);
                    if text.trim().is_empty() {
                        reply(
                            &ctx,
                            "🦊 Hm? Say something, kit. `!kitsune <message>` for video, `!kit <message>` for text.",
                        )
                        .await?;
                        return Ok(());
                    }
                    talk(&ctx.bot, &ctx.msg, &text, "video").await?;
                    Ok(())
                },
            ),
            Command::new("kitmemory").help("What Kitsune remembers about you").run(|ctx: Ctx| async move {
                guard!(ctx);
                let st = match ready(&ctx.bot).await {
                    Ok(p) => p.0,
                    Err(e) => return reply(&ctx, &format!("🦊 I'm not ready yet: {e}.")).await.map_err(Into::into),
                };
                let summary = st.memory(ctx.author());
                if !summary.is_empty() {
                    reply(&ctx, &cut(&format!("🦊 What I remember about you:\n> {summary}"), MAX_TEXT)).await?;
                    return Ok(());
                }
                let n = st.context(ctx.author()).exchanges();
                let text = if n > 0 {
                    format!(
                        "🦊 I've kept our last {n} exchange(s) in mind, but haven't written them into my notes yet."
                    )
                } else {
                    "🦊 Nothing yet, kit. Talk to me!".into()
                };
                reply(&ctx, &text).await?;
                Ok(())
            }),
            Command::new("kitforget").help("Make Kitsune forget you").run(|ctx: Ctx| async move {
                guard!(ctx);
                let st = match ready(&ctx.bot).await {
                    Ok(p) => p.0,
                    Err(e) => return reply(&ctx, &format!("🦊 I'm not ready yet: {e}.")).await.map_err(Into::into),
                };
                let text = if st.forget(ctx.author()) > 0 {
                    "🦊 Forgotten. Who are you again?"
                } else {
                    "🦊 We haven't even talked yet, kit."
                };
                reply(&ctx, text).await?;
                Ok(())
            }),
            Command::new("kitface")
                .help("Show one of Kitsune's expressions: !kitface [happy|mad|neutral|sad|shy]")
                .run(|ctx: Ctx| async move {
                    guard!(ctx);
                    let bank = match ready(&ctx.bot).await {
                        Ok(p) => p.1,
                        Err(e) => return reply(&ctx, &format!("🦊 I'm not ready yet: {e}.")).await.map_err(Into::into),
                    };
                    let mood = parse_mood(ctx.arg(0).unwrap_or("happy"), "happy");
                    let png = tokio::task::spawn_blocking(move || bank.still_png(mood)).await??;
                    ctx.bot
                        .vector
                        .reply_bytes(&ctx.msg.chat_id, &ctx.msg.id, png, &format!("{mood}.png"), &format!("-# {mood}"))
                        .await?;
                    Ok(())
                }),
            Command::new("kitprofile").help("Owners: give the bot Kitsune's name, about text and picture").run(
                |ctx: Ctx| async move {
                    guard!(ctx);
                    if !owner(&ctx.bot, &ctx.msg) {
                        reply(&ctx, "Only the bot's owners can change the bot's profile.").await?;
                        return Ok(());
                    }
                    if let Err(e) = become_kitsune(&ctx.bot, ctx.author()).await {
                        reply(&ctx, &format!("❌ Couldn't change the profile: {e}")).await?;
                        return Ok(());
                    }
                    reply(&ctx, "🦊 Done, I'm Kitsune now. It can take a minute to show everywhere.").await?;
                    Ok(())
                },
            ),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let r = match event {
            Event::Message(m) => on_message(bot, m).await,
            Event::Reaction { message_id, emoji, by, .. } => {
                if let Some(rating) = vote(bot, emoji, by) {
                    if let Ok(st) = store(bot) {
                        st.rate(message_id, by, rating);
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
            tracing::warn!("kitsune: {e:#}");
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Kitsune", "🦊", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let c = cfg(bot);
        let key = env(bot, "api_key_env", "OLLAMA_API_KEY");
        let host = or(s(&c, "ollama_host"), "https://ollama.com");
        let cloud = host.contains("ollama.com");
        let why = video_problem(bot);
        let st = store(bot)?;
        let stats = st.stats();
        let mut items = vec![
            json!({"label": "Model", "value": or(s(&c, "model"), "gpt-oss:120b"), "tone": if !key.is_empty() || !cloud { "green" } else { "red" }}),
            json!({"label": "API key", "value": if key.is_empty() { "missing" } else { "set" },
                   "tone": if !key.is_empty() { "green" } else if !cloud { "amber" } else { "red" }}),
            json!({"label": "Video", "value": if why.is_empty() { "ready" } else { "text only" }, "tone": if why.is_empty() { "green" } else { "amber" }}),
            json!({"label": "People", "value": stats["people"]}),
            json!({"label": "Answers", "value": format!("{} text · {} video", stats["text"], stats["video"])}),
            json!({"label": "Votes", "value": format!("👍 {}  👎 {}", stats["up"], stats["down"])}),
        ];
        items.shrink_to_fit();
        let mut sections = vec![json!({"type": "status", "items": items})];
        let mut notes = vec![];
        if !why.is_empty() {
            notes.push(format!("No videos yet: {why}."));
        }
        if key.is_empty() && cloud {
            notes.push(format!(
                "Put an Ollama API key in the bot's .env as {}.",
                or(s(&c, "api_key_env"), "OLLAMA_API_KEY")
            ));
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
                    let score = if r.score != 0 { format!(" {}{}", if r.score > 0 { "+" } else { "" }, r.score) } else { String::new() };
                    json!({"title": cut(&r.prompt, 120), "detail": when, "tag": format!("{} · {}{score}", r.mode, r.mood)})
                })
                .collect();
            sections.push(json!({"type": "list", "title": "Latest chats", "items": items}));
        }
        let me = is_kitsune(bot);
        if !me {
            sections.insert(1, json!({"type": "text", "text": "The bot isn't called Kitsune yet. “Make the bot Kitsune” gives its Vector account her name, about text and picture."}));
        }
        let mut actions = vec![];
        if !me {
            actions.push(json!({"id": "become", "label": "Make the bot Kitsune", "kind": "primary", "owner": true}));
        }
        actions.push(json!({"id": "forget_all", "label": "Forget everyone", "kind": "danger", "owner": true,
                            "confirm": "Clear every conversation and memory? Votes are kept."}));
        sections.push(json!({"type": "actions", "items": actions}));
        Ok(json!({"title": "Kitsune", "refresh": 15, "sections": sections}))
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
            "become" => {
                become_kitsune(bot, if viewer.is_empty() { "dashboard" } else { viewer }).await?;
                Ok("Done: the bot is Kitsune now. It can take a minute to show everywhere.".into())
            }
            "forget_all" => {
                store(bot)?.forget_all();
                Ok("Every conversation and memory is cleared.".into())
            }
            _ => anyhow::bail!("unknown action {action}"),
        }
    }
}

fn vote(bot: &Bot, emoji: &str, by: &str) -> Option<i64> {
    if by == bot.vector.npub() {
        return None;
    }
    THUMBS.iter().find(|t| t.0 == emoji).map(|t| t.1)
}

async fn on_message(bot: &Arc<Bot>, m: &Incoming) -> anyhow::Result<()> {
    if m.mine || m.author == bot.vector.npub() {
        return Ok(());
    }
    let text = m.text.trim();
    if text.is_empty() || !allowed(bot, m).await || text.starts_with(&bot.config().prefix()) {
        return Ok(());
    }
    if let Some(r) = &m.reply_to {
        // a reply to one of her answers carries on the same way
        if let Some(mode) = store(bot)?.mode(r) {
            return talk(bot, m, text, &mode).await;
        }
    }
    let chat = listed(&cfg(bot), "chat_channels");
    if !chat.is_empty() && channel_in(bot, m, &chat).await {
        let mode = or(s(&cfg(bot), "chat_mode"), "video");
        talk(bot, m, text, &mode).await?;
    }
    Ok(())
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Kitsune)
}
