//! Anime reactions (marketplace `reactions`): the bot drops a reaction picture when a message hits one of your
//! trigger words, or (general mode) mentions the mood of a category. The pictures are plain files: from a folder
//! on the bot's computer, or downloaded once from a static file host and cached.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rand::seq::SliceRandom;
use rand::Rng;
use regex::Regex;
use serde_json::{json, Map, Value};

use super::{b, bounded, choices, field, n, s, section};
use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{card_with_file, Command, Ctx, Event, Module};
use crate::vector::Incoming;

pub const ID: &str = "reactions";
const IMAGE_EXT: [&str; 5] = ["gif", "png", "jpg", "jpeg", "webp"];
pub const DEFAULT_BASE: &str =
    "https://raw.githubusercontent.com/lucky-edgelord/vectiq-marketplace/main/modules/media/reactions/pictures/";
pub const DEFAULT_RULES: &str = "happy: yay, hooray, good news\nsad: rip, f in chat\nyes: sounds good, will do\nno: absolutely not, nope\ndance: let's party\n";

/// category -> picture names on the host
pub static CATALOG: LazyLock<std::collections::BTreeMap<String, Vec<String>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../../assets/reactions-catalog.json")).expect("catalog"));

pub fn categories() -> Vec<String> {
    CATALOG.keys().cloned().collect()
}

fn emoji(c: &str) -> &'static str {
    match c {
        "angry" => "😠",
        "calm-down" => "😌",
        "confused" => "😕",
        "dance" => "💃",
        "embarrassed-nervous" => "😅",
        "happy" => "😄",
        "lunch-break-time" => "🍱",
        "misc" => "✨",
        "no" => "🙅",
        "pre-exercise" => "💪",
        "sad" => "😢",
        "smug" => "😏",
        "surprised" => "😲",
        "thinking" => "🤔",
        "yes" => "👍",
        _ => "😺",
    }
}

fn related(c: &str) -> &'static [&'static str] {
    match c {
        "angry" => &["angry", "mad", "furious", "annoyed", "rage", "pissed", "irritated", "grr", "pout", "hate this"],
        "calm-down" => &["calm down", "relax", "chill", "just kidding", "jk", "joking", "kidding", "it's a joke"],
        "confused" => &[
            "confused",
            "confusing",
            "huh",
            "what?",
            "i don't get it",
            "dont get it",
            "no idea",
            "shrug",
            "what do you mean",
            "wdym",
            "idk",
        ],
        "dance" => {
            &["dance", "dancing", "party", "celebrate", "celebration", "let's go", "lets go", "boogie", "groove"]
        }
        "embarrassed-nervous" => &[
            "embarrassed",
            "nervous",
            "awkward",
            "blush",
            "blushing",
            "sweating",
            "shy",
            "oops",
            "my bad",
            "cringe",
            "anxious",
            "yikes",
        ],
        "happy" => &[
            "happy",
            "yay",
            "hooray",
            "awesome",
            "great news",
            "love it",
            "so good",
            "cute",
            "aww",
            "wonderful",
            "congrats",
            "congratulations",
            "excited",
        ],
        "lunch-break-time" => &[
            "lunch",
            "break time",
            "snack",
            "dinner",
            "hungry",
            "food",
            "coffee break",
            "eating",
            "donut",
            "donuts",
            "brb food",
            "time to eat",
        ],
        "misc" => &["secret", "shh", "shhh", "psst", "sus", "peek", "flex", "pathetic", "tell me more"],
        "no" => &["no", "nope", "nah", "never", "no way", "hell no", "absolutely not", "denied", "stop", "don't"],
        "pre-exercise" => &[
            "good luck",
            "gl",
            "you got this",
            "you can do it",
            "go for it",
            "workout",
            "exercise",
            "gym",
            "wish me luck",
            "fighting",
        ],
        "sad" => &[
            "sad",
            "cry",
            "crying",
            "tears",
            "depressed",
            "unhappy",
            "miss you",
            "heartbroken",
            "sob",
            "rip",
            "bad day",
            "lonely",
        ],
        "smug" => &[
            "smug",
            "told you so",
            "i told you",
            "called it",
            "easy",
            "too easy",
            "gotcha",
            "easy win",
            "heh",
            "as expected",
            "obviously",
        ],
        "surprised" => &[
            "surprised",
            "shocked",
            "wow",
            "omg",
            "no way",
            "what the",
            "wtf",
            "unbelievable",
            "whoa",
            "can't believe",
            "cant believe",
            "oh my god",
        ],
        "thinking" => &[
            "thinking",
            "hmm",
            "hmmm",
            "let me think",
            "i wonder",
            "pondering",
            "interesting",
            "thoughts?",
            "good question",
            "let's see",
            "maybe",
        ],
        "yes" => &[
            "yes",
            "yep",
            "yeah",
            "sure",
            "okay",
            "ok",
            "of course",
            "agreed",
            "thumbs up",
            "sounds good",
            "deal",
            "roger",
            "will do",
            "affirmative",
        ],
        _ => &[],
    }
}

pub fn defaults() -> Value {
    json!({"mode": "both", "triggers": DEFAULT_RULES.trim_end(), "chance": 30, "category_chance": 15, "categories": [], "whole_words": true,
           "cooldown": 20, "max_length": 400, "channels": [], "allow_dms": false, "reply": true, "source": "auto", "header_text": "",
           "images_dir": "", "base_url": DEFAULT_BASE, "max_mb": 1})
}

pub fn meta() -> Value {
    let mut base = field(
        ID,
        "base_url",
        "Picture host",
        "text",
        "Where the pictures are downloaded from, as <host>/<category>/<picture>. Default: this marketplace.",
    );
    base["private"] = json!(true);
    json!({"name": ID, "label": "Anime reactions", "help": "Drops an anime reaction picture when someone says your trigger words, or mentions a mood. You set the words, the chance and the mode.",
           "group": "Fun", "slot": ID, "fields": [
        choices(field(ID, "mode", "Trigger mode", "enum", "words: only your trigger lines. category: mentioning a mood is enough. both: your words first, then the mood."), &["both", "words", "category"]),
        field(ID, "triggers", "Trigger words", "longtext", "One line per category: “happy: yay, good news”. Add @chance to a line (“sad@80: rip”). Use “any” for a random category. A line starting with # is off."),
        bounded(field(ID, "chance", "Chance for your words (%)", "int", ""), 0, 100),
        bounded(field(ID, "category_chance", "Chance for the general mode (%)", "int", ""), 0, 100),
        field(ID, "categories", "Categories allowed", "list", "Leave empty for all 15. Limits the general mode and random picks."),
        field(ID, "whole_words", "Match whole words only", "bool", "Off: “yay” also fires inside “yayyy”."),
        bounded(field(ID, "cooldown", "Cooldown per channel (seconds)", "int", ""), 0, 3600),
        bounded(field(ID, "max_length", "Ignore messages longer than", "int", ""), 20, 4000),
        field(ID, "channels", "Only in these channels", "list", ""),
        field(ID, "allow_dms", "Also in DMs", "bool", ""),
        field(ID, "reply", "Reply to the message", "bool", ""),
        choices(field(ID, "source", "Pictures from", "enum", "auto: your folder when the category has pictures there, else download. local: only your folder. online: only download."), &["auto", "local", "online"]),
        field(ID, "header_text", "Text under the header", "text", "Optional line in the embed under the category title. {user} is the person's name."),
        field(ID, "images_dir", "Picture folder", "text", "Folders named like the categories, each with pictures. Blank: data/reactions/images"),
        base,
        {"path": format!("{ID}.max_mb"), "label": "Largest picture (MB)", "type": "number", "help": "", "options": [], "restart": false, "min": 0.5, "max": 50},
    ]})
}

// -- the rules (engine.py) --------------------------------------------------------------------------------

pub fn norm(text: &str) -> String {
    text.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A phrase to look for in normalised text (lowercase, single spaces), as a whole word or anywhere.
#[derive(Clone, Debug)]
struct Phrase {
    text: String,
    whole: bool,
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Phrase {
    fn is_match(&self, text: &str) -> bool {
        text.match_indices(&self.text).any(|(i, m)| {
            !self.whole
                || (!text[..i].chars().next_back().is_some_and(word_char)
                    && !text[i + m.len()..].chars().next().is_some_and(word_char))
        })
    }
}

fn phrase_re(phrase: &str, whole: bool) -> Option<Phrase> {
    let p = norm(phrase);
    (!p.is_empty()).then_some(Phrase { text: p, whole })
}

fn found(p: &Phrase, text: &str) -> Option<String> {
    p.is_match(text).then(|| p.text.clone())
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub category: String,
    pub phrases: Vec<String>,
    pub chance: Option<f64>,
    patterns: Vec<Phrase>,
}

/// A category from what someone typed: exact, without dashes, or a unique prefix.
pub fn resolve_category(name: &str) -> Option<String> {
    let n = norm(name).replace([' ', '_'], "-");
    if matches!(n.as_str(), "any" | "random" | "*") {
        return Some("any".into());
    }
    if CATALOG.contains_key(&n) {
        return Some(n);
    }
    let flat = n.replace('-', "");
    let all = categories();
    let mut hits: Vec<&String> = all.iter().filter(|c| c.replace('-', "") == flat).collect();
    if hits.is_empty() {
        hits = all.iter().filter(|c| c.starts_with(&n)).collect();
    }
    (hits.len() == 1).then(|| hits[0].clone())
}

fn split_phrases(t: &str) -> Vec<String> {
    t.split([',', ';', '\n']).map(norm).filter(|p| !p.is_empty()).collect()
}

/// Rules, and a problem per bad line (a bad line is skipped, the others still work).
pub fn parse_rules(text: &str, whole: bool) -> (Vec<Rule>, Vec<String>) {
    static CHANCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*([^@]+?)\s*@\s*(\d+(?:\.\d+)?)\s*%?\s*$").unwrap());
    let (mut rules, mut problems) = (vec![], vec![]);
    for (i, raw) in text.lines().enumerate() {
        let no = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((head, tail)) = line.split_once(':').filter(|(_, t)| !t.trim().is_empty()) else {
            problems.push(format!("line {no}: expected “category: word, phrase”"));
            continue;
        };
        let (mut head, mut chance) = (head.to_string(), None);
        if let Some(c) = CHANCE.captures(&head.clone()) {
            head = c[1].to_string();
            chance = c[2].parse::<f64>().ok().map(|x| x.min(100.0));
        }
        let Some(category) = resolve_category(&head) else {
            problems.push(format!("line {no}: no category called “{}”", head.trim()));
            continue;
        };
        let phrases = split_phrases(tail);
        let patterns = phrases.iter().filter_map(|p| phrase_re(p, whole)).collect();
        rules.push(Rule { category, phrases, chance, patterns });
    }
    (rules, problems)
}

fn strip_chance(head: &str) -> &str {
    head.split('@').next().unwrap_or(head)
}

/// The rules text with `phrase` added under `category` (a new line when the category has none).
pub fn add_phrase(text: &str, category: &str, phrase: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    for l in lines.iter_mut() {
        if let Some((head, tail)) = l.clone().split_once(':') {
            if !l.trim().starts_with('#') && resolve_category(strip_chance(head)).as_deref() == Some(category) {
                let have: Vec<String> = tail.split([',', ';']).map(norm).collect();
                if !have.contains(&norm(phrase)) {
                    *l = format!("{}, {}", l.trim_end().trim_end_matches(','), norm(phrase));
                }
                return lines.join("\n");
            }
        }
    }
    lines.push(format!("{category}: {}", norm(phrase)));
    lines.join("\n")
}

pub fn remove_phrase(text: &str, category: &str, phrase: &str) -> (String, bool) {
    let mut done = false;
    let mut out = vec![];
    for raw in text.lines() {
        let mut line = raw.to_string();
        if let Some((head, tail)) = raw.split_once(':') {
            if !raw.trim().starts_with('#') && resolve_category(strip_chance(head)).as_deref() == Some(category) {
                let items: Vec<&str> = tail.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()).collect();
                let keep: Vec<&str> = items.iter().copied().filter(|p| norm(p) != norm(phrase)).collect();
                if keep.len() != items.len() {
                    done = true;
                }
                if keep.is_empty() {
                    continue;
                }
                line = format!("{head}: {}", keep.join(", "));
            }
        }
        out.push(line);
    }
    (out.join("\n"), done)
}

#[derive(Debug, PartialEq)]
pub struct Pick {
    pub category: String,
    pub why: String,
    pub source: &'static str,
    pub chance: f64,
}

pub struct Matcher {
    pub mode: String,
    pub chance: f64,
    pub category_chance: f64,
    pub allowed: BTreeSet<String>,
    pub rules: Vec<Rule>,
    pub problems: Vec<String>,
    related: Vec<(String, Vec<Phrase>)>,
}

impl Matcher {
    pub fn new(rules: &str, mode: &str, cats: &[String], whole: bool, chance: f64, category_chance: f64) -> Matcher {
        let mode = if ["words", "category", "both"].contains(&mode) { mode } else { "both" }.to_string();
        let mut allowed: BTreeSet<String> =
            cats.iter().filter_map(|c| resolve_category(c)).filter(|c| c != "any").collect();
        if allowed.is_empty() {
            allowed = categories().into_iter().collect();
        }
        let (rules, problems) = parse_rules(rules, whole);
        let related = categories()
            .into_iter()
            .map(|c| {
                let words: Vec<String> =
                    std::iter::once(c.replace('-', " ")).chain(related(&c).iter().map(|w| w.to_string())).collect();
                let pats = words.iter().filter_map(|w| phrase_re(w, whole)).collect();
                (c, pats)
            })
            .collect();
        Matcher { mode, chance, category_chance, allowed, rules, problems, related }
    }

    /// Everything the message would trigger, before any dice are thrown.
    pub fn candidates(&self, text: &str) -> Vec<(String, String, &'static str, f64)> {
        let text = norm(text);
        let mut out = vec![];
        if text.is_empty() {
            return out;
        }
        if self.mode != "category" {
            for r in &self.rules {
                if let Some(i) = r.patterns.iter().position(|p| p.is_match(&text)) {
                    out.push((r.category.clone(), r.phrases[i].clone(), "words", r.chance.unwrap_or(self.chance)));
                }
            }
        }
        if self.mode != "words" {
            for (cat, pats) in &self.related {
                if !self.allowed.contains(cat) {
                    continue;
                }
                if let Some(w) = pats.iter().find_map(|p| found(p, &text)) {
                    out.push((cat.clone(), w, "category", self.category_chance));
                }
            }
        }
        out
    }

    /// One reaction (or None). Your own words beat the general mode; each candidate gets its own roll.
    pub fn pick(&self, text: &str, rng: &mut impl Rng) -> Option<Pick> {
        let mut c = self.candidates(text);
        c.sort_by_key(|x| x.2 != "words");
        for (cat, why, source, chance) in c {
            let cat = if cat == "any" {
                let all: Vec<&String> = self.allowed.iter().collect();
                all.choose(rng).map(|s| s.to_string()).unwrap_or(cat)
            } else if !self.allowed.contains(&cat) && source == "category" {
                continue;
            } else {
                cat
            };
            if chance >= 100.0 || rng.gen::<f64>() * 100.0 < chance {
                return Some(Pick { category: cat, why, source, chance });
            }
        }
        None
    }
}

/// A picture of the category that wasn't used lately.
pub fn choose_file(pool: &[String], recent: &[String]) -> Option<String> {
    let fresh: Vec<&String> = pool.iter().filter(|n| !recent.contains(n)).collect();
    let from: Vec<&String> = if fresh.is_empty() { pool.iter().collect() } else { fresh };
    from.choose(&mut rand::thread_rng()).map(|s| s.to_string())
}

fn pct(x: f64) -> String {
    if x.fract() == 0.0 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

// -- the module -------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct State {
    last_in: Mutex<HashMap<String, Instant>>,
    recent: Mutex<HashMap<String, Vec<String>>>,
    sent: std::sync::atomic::AtomicU64,
    last: Mutex<String>,
    last_error: Mutex<String>,
    matcher: Mutex<Option<(String, Arc<Matcher>)>>,
}

fn cfg(bot: &Bot) -> Map<String, Value> {
    section(bot, ID, &defaults())
}

fn list(c: &Map<String, Value>, k: &str) -> Vec<String> {
    c.get(k).and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

/// The rules for the current settings, made once per change of them.
pub fn matcher(bot: &Bot) -> Arc<Matcher> {
    let c = cfg(bot);
    let key = ["triggers", "mode", "categories", "whole_words", "chance", "category_chance"]
        .map(|k| c.get(k).cloned().unwrap_or(Value::Null).to_string())
        .join("|");
    let st = bot.state::<State>();
    if let Some((k, m)) = st.matcher.lock().unwrap().as_ref() {
        if *k == key {
            return m.clone();
        }
    }
    let f = |k: &str, d: f64| c.get(k).and_then(Value::as_f64).unwrap_or(d);
    let m = Arc::new(Matcher::new(
        &s(&c, "triggers"),
        &s(&c, "mode"),
        &list(&c, "categories"),
        b(&c, "whole_words", true),
        f("chance", 30.0),
        f("category_chance", 15.0),
    ));
    for p in &m.problems {
        tracing::warn!("Reactions: {p}");
    }
    *st.matcher.lock().unwrap() = Some((key, m.clone()));
    m
}

fn data_dir(bot: &Bot) -> PathBuf {
    bot.config().data_dir.join("reactions")
}

fn folder(bot: &Bot) -> PathBuf {
    let custom = s(&cfg(bot), "images_dir").trim().to_string();
    if custom.is_empty() {
        data_dir(bot).join("images")
    } else {
        PathBuf::from(shellexpand(&custom))
    }
}

fn shellexpand(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}

fn local_files(bot: &Bot, category: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(folder(bot).join(category))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().is_some_and(|e| IMAGE_EXT.contains(&e.to_string_lossy().to_lowercase().as_str()))
        })
        .collect();
    v.sort();
    v
}

fn quote(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20")
}

/// The picture on disk, downloaded once into the cache.
async fn fetch(bot: &Bot, category: &str, name: &str, limit: usize) -> anyhow::Result<PathBuf> {
    let dest = data_dir(bot).join("cache").join(category).join(name);
    if std::fs::metadata(&dest).is_ok_and(|m| m.len() > 0) {
        return Ok(dest);
    }
    let base = Some(s(&cfg(bot), "base_url")).filter(|x| !x.is_empty()).unwrap_or_else(|| DEFAULT_BASE.into());
    let url = format!("{}/{}/{}", base.trim_end_matches('/'), quote(category), quote(name));
    let client = vector_sdk::net::build_http_client(Duration::from_secs(20)).map_err(|e| anyhow::anyhow!(e))?;
    let r = client
        .get(url.as_str())
        .header("user-agent", "vectiq-reactions")
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    if !r.status().is_success() {
        anyhow::bail!("HTTP {}", r.status().as_u16());
    }
    let data = r.bytes().await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    if data.len() > limit {
        anyhow::bail!("{name} is bigger than {} MB", limit / 1048576);
    }
    std::fs::create_dir_all(dest.parent().unwrap_or(&dest))?;
    let tmp = dest.with_extension(format!(
        "{}.part",
        dest.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default()
    ));
    std::fs::write(&tmp, &data)?;
    std::fs::rename(&tmp, &dest)?;
    Ok(dest)
}

async fn picture(bot: &Bot, category: &str) -> Option<PathBuf> {
    let st = bot.state::<State>();
    let c = cfg(bot);
    let recent = st.recent.lock().unwrap().get(category).cloned().unwrap_or_default();
    let local = local_files(bot, category);
    let source = Some(s(&c, "source")).filter(|x| !x.is_empty()).unwrap_or_else(|| "auto".into());
    let limit = (c.get("max_mb").and_then(Value::as_f64).unwrap_or(8.0) * 1024.0 * 1024.0) as usize;
    let path = if !local.is_empty() && source != "online" {
        let names: Vec<String> =
            local.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string()).collect();
        let pick = choose_file(&names, &recent)?;
        local.into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == pick))?
    } else if source == "local" {
        return None;
    } else {
        let pool = CATALOG.get(category).cloned().unwrap_or_default();
        let mut tried = recent.clone();
        let mut got = None;
        for _ in 0..3 {
            let pick = choose_file(&pool, &tried)?;
            match fetch(bot, category, &pick, limit).await {
                Ok(p) if std::fs::metadata(&p).map(|m| m.len() as usize <= limit).unwrap_or(false) => {
                    got = Some(p);
                    break;
                }
                Ok(_) => tried.push(pick),
                Err(e) => {
                    *st.last_error.lock().unwrap() = format!("{category}/{pick}: {e}");
                    tracing::warn!("Reactions: couldn't get {category}/{pick}: {e}");
                    tried.push(pick);
                }
            }
        }
        got?
    };
    let mut r = st.recent.lock().unwrap();
    let list = r.entry(category.to_string()).or_default();
    list.push(path.file_name().unwrap_or_default().to_string_lossy().to_string());
    let len = list.len();
    if len > 6 {
        list.drain(..len - 6);
    }
    Some(path)
}

/// A card: the category as the header, the picture, a footer underneath.
async fn deliver(bot: &Bot, m: &Incoming, category: &str, note: &str) -> bool {
    let Some(path) = picture(bot, category).await else { return false };
    let c = cfg(bot);
    let name = bot.name_of(&m.author).await;
    let name = if name.is_empty() { "someone".into() } else { name };
    let title = format!(
        "{} {}",
        emoji(category),
        category
            .replace('-', " ")
            .split(' ')
            .map(|w| {
                let mut ch = w.chars();
                ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut card = Embed::new(title).description(s(&c, "header_text").replace("{user}", &name));
    let footer: Vec<&str> = ["Anime reactions", note].into_iter().filter(|p| !p.is_empty()).collect();
    card = card.footer(footer.join(" · "));
    let Ok(bytes) = std::fs::read(&path) else { return false };
    let file = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    match card_with_file(bot.vector.as_ref(), &m.chat_id, &card, bytes, &file).await {
        Ok(_) => {
            let st = bot.state::<State>();
            st.sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            *st.last.lock().unwrap() = format!("{category} ({file})");
            true
        }
        Err(e) => {
            *bot.state::<State>().last_error.lock().unwrap() = e.to_string();
            false
        }
    }
}

async fn allowed(bot: &Bot, m: &Incoming) -> bool {
    let c = cfg(bot);
    let Some(gid) = m.community_id.as_deref() else { return b(&c, "allow_dms", false) };
    if !bot.serves(gid).await {
        return false;
    }
    let wanted: Vec<String> =
        list(&c, "channels").iter().map(|x| x.to_lowercase()).filter(|x| !x.trim().is_empty()).collect();
    if wanted.is_empty() {
        return true;
    }
    let name = bot
        .vector
        .channels(gid)
        .await
        .into_iter()
        .find(|x| x.id == m.chat_id)
        .map(|x| x.name.to_lowercase())
        .unwrap_or_default();
    wanted.iter().any(|w| *w == m.chat_id.to_lowercase() || name.contains(w.as_str()))
}

fn owner(ctx: &Ctx) -> bool {
    let owners = ctx.bot.config().owners();
    if !owners.is_empty() {
        return owners.iter().any(|o| o.eq_ignore_ascii_case(ctx.author()));
    }
    ctx.guild().is_some_and(|g| ctx.bot.vector.is_owner(g, ctx.author()))
}

async fn edit_rules(ctx: &Ctx, change: impl FnOnce(&str) -> (String, bool)) -> anyhow::Result<()> {
    if !owner(ctx) {
        ctx.send("Only the bot's owners can change the triggers.").await?;
        return Ok(());
    }
    let text = s(&cfg(&ctx.bot), "triggers");
    let (new, ok) = change(&text);
    if !ok {
        ctx.send("Nothing to change there.").await?;
        return Ok(());
    }
    match crate::web::settings::save_overrides_for(
        &ctx.bot,
        &[(format!("{ID}.triggers"), Some(json!(new)))],
        ctx.author(),
    )
    .await?
    {
        Ok(()) => ctx.send("✅ Saved.").await?,
        Err(e) => ctx.send(format!("❌ {e}")).await?,
    };
    Ok(())
}

pub struct Reactions;

#[async_trait]
impl Module for Reactions {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Reactions"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("react").help("Post a reaction picture: !react [category]").run(|ctx: Ctx| async move {
                if !allowed(&ctx.bot, &ctx.msg).await {
                    return Ok(());
                }
                let asked = ctx.rest(0);
                let cat = if asked.is_empty() { Some("any".to_string()) } else { resolve_category(&asked) };
                let Some(mut cat) = cat else {
                    ctx.send(format!("Categories: {}", categories().join(", "))).await?;
                    return Ok(());
                };
                if cat == "any" {
                    cat = categories().choose(&mut rand::thread_rng()).cloned().unwrap_or_default();
                }
                let who = ctx.bot.name_of(ctx.author()).await;
                if !deliver(&ctx.bot, &ctx.msg, &cat, &format!("asked for by {who}")).await {
                    let err = ctx.bot.state::<State>().last_error.lock().unwrap().clone();
                    let err = if err.is_empty() { "Check the picture settings.".to_string() } else { err };
                    ctx.send(format!("I couldn't get a {cat} picture. {err}")).await?;
                }
                Ok(())
            }),
            Command::new("reactions").help("Show the reaction categories and the trigger settings").run(
                |ctx: Ctx| async move {
                    if !allowed(&ctx.bot, &ctx.msg).await {
                        return Ok(());
                    }
                    let c = cfg(&ctx.bot);
                    let m = matcher(&ctx.bot);
                    let mut lines = vec![
                        format!(
                            "**Reactions** — mode {}, words {}%, categories {}%, cooldown {}s",
                            m.mode,
                            pct(m.chance),
                            pct(m.category_chance),
                            n(&c, "cooldown", 20)
                        ),
                        format!("Categories: {}", m.allowed.iter().cloned().collect::<Vec<_>>().join(", ")),
                    ];
                    for r in m.rules.iter().take(12) {
                        let at = r.chance.map(|x| format!(" @{}%", pct(x))).unwrap_or_default();
                        lines.push(format!("• {}{at}: {}", r.category, r.phrases.join(", ")));
                    }
                    ctx.send(lines.join("\n").chars().take(3800).collect::<String>()).await?;
                    Ok(())
                },
            ),
            Command::new("reactadd").help("Owners: !reactadd <category> <word or phrase>").run(|ctx: Ctx| async move {
                let cat = ctx.arg(0).and_then(resolve_category);
                let phrase = ctx.rest(1);
                let Some(cat) = cat.filter(|_| !phrase.trim().is_empty()) else {
                    ctx.send(format!("Use `!reactadd happy good news`. Categories: {}", categories().join(", ")))
                        .await?;
                    return Ok(());
                };
                edit_rules(&ctx, |t| (add_phrase(t, &cat, &phrase), true)).await?;
                Ok(())
            }),
            Command::new("reactremove").help("Owners: !reactremove <category> <word or phrase>").run(
                |ctx: Ctx| async move {
                    let cat = ctx.arg(0).and_then(resolve_category);
                    let phrase = ctx.rest(1);
                    let Some(cat) = cat.filter(|_| !phrase.trim().is_empty()) else {
                        ctx.send("Use `!reactremove happy good news`.").await?;
                        return Ok(());
                    };
                    edit_rules(&ctx, |t| remove_phrase(t, &cat, &phrase)).await?;
                    Ok(())
                },
            ),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        if m.mine || m.author == bot.vector.npub() {
            return;
        }
        let text = m.text.trim();
        if text.is_empty() || !allowed(bot, m).await || text.starts_with(&bot.config().prefix()) {
            return;
        }
        let c = cfg(bot);
        if text.chars().count() as i64 > n(&c, "max_length", 400) {
            return;
        }
        let st = bot.state::<State>();
        let cooldown = Duration::from_secs_f64(c.get("cooldown").and_then(Value::as_f64).unwrap_or(20.0).max(0.0));
        if st.last_in.lock().unwrap().get(&m.chat_id).is_some_and(|t| t.elapsed() < cooldown) {
            return;
        }
        let Some(pick) = matcher(bot).pick(text, &mut rand::thread_rng()) else { return };
        st.last_in.lock().unwrap().insert(m.chat_id.clone(), Instant::now());
        let note = if pick.source == "words" {
            format!("“{}” · {}% chance", pick.why, pct(pick.chance))
        } else {
            format!("mood: {} · {}% chance", pick.why, pct(pick.chance))
        };
        if !deliver(bot, m, &pick.category, &note).await {
            st.last_in.lock().unwrap().remove(&m.chat_id);
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Reactions", "😺", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let m = matcher(bot);
        let st = bot.state::<State>();
        let have: usize = categories().iter().map(|c| local_files(bot, c).len()).sum();
        let last = st.last.lock().unwrap().clone();
        let mut sections = vec![json!({"type": "status", "items": [
            {"label": "Mode", "value": m.mode},
            {"label": "Chance", "value": format!("{}% words · {}% categories", pct(m.chance), pct(m.category_chance))},
            {"label": "Pictures", "value": if have > 0 { format!("{have} on this computer") } else { "online, cached when used".into() }, "tone": "green"},
            {"label": "Sent", "value": st.sent.load(std::sync::atomic::Ordering::Relaxed)},
            {"label": "Last", "value": if last.is_empty() { "—".to_string() } else { last }}]})];
        let mut notes = m.problems.clone();
        let err = st.last_error.lock().unwrap().clone();
        if !err.is_empty() {
            notes.push(format!("Last problem: {err}"));
        }
        if !notes.is_empty() {
            sections.push(json!({"type": "text", "text": notes.join("\n")}));
        }
        sections.push(json!({"type": "list", "title": "Trigger words", "items": m.rules.iter().map(|r| json!({
            "title": r.category, "detail": r.phrases.join(", ").chars().take(160).collect::<String>(),
            "tag": format!("{}%", pct(r.chance.unwrap_or(m.chance)))})).collect::<Vec<_>>()}));
        Ok(json!({"title": "Anime reactions", "refresh": 30, "sections": sections}))
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Reactions)
}
