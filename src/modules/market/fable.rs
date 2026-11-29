//! Fable (marketplace `fable`) as a Mudae-style gacha: roll characters, react to claim them, collect, trade, steal,
//! merge. Fable's own rules (github.com/ker0olos/fable, MIT): 1-5 stars with the odds 50/30/15/4/1, stealing by
//! rating, five characters of one rating merging into one of the next. The characters were collected from AniList
//! when the module was built; nothing here calls an API except to download the pictures.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rand::seq::SliceRandom;
use rand::Rng;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::{b, bounded, field, s, section};
use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{card_with_file, Command, Ctx, Event, Module};

pub const ID: &str = "fable";
const CONFIRM: &str = "✅";
const MAX_PICTURE: usize = 900_000;
pub const ODDS: [(i64, u32); 5] = [(1, 50), (2, 30), (3, 15), (4, 4), (5, 1)];
const STEAL_BASE: [i64; 6] = [0, 50, 25, 15, 3, 1];
pub const VALUE: [i64; 6] = [0, 10, 25, 60, 150, 400];
const MERGE_COST: usize = 5;
const SHOP: [(&str, i64, &str); 4] = [
    ("reset", 150, "A fresh set of rolls right now"),
    ("guarantee3", 300, "Your next roll is 3★ or better"),
    ("guarantee4", 900, "Your next roll is 4★ or better"),
    ("guarantee5", 2500, "Your next roll is a 5★"),
];

pub fn defaults() -> Value {
    json!({"rolls_per_hour": 10, "claim_cooldown_hours": 3, "claim_window_seconds": 30, "wish_priority_seconds": 10, "claim_emoji": "💖",
           "channels": [], "skip_owned": false, "allow_trading": true, "allow_stealing": true, "steal_cost": 50, "steal_cooldown_hours": 24,
           "allow_merging": true, "allow_shop": true, "daily_coins": 100, "page_size": 10})
}

fn number(key: &str, label: &str, help: &str, min: f64, max: f64) -> Value {
    json!({"path": format!("{ID}.{key}"), "label": label, "type": "number", "help": help, "options": [], "restart": false, "min": min, "max": max})
}

pub fn meta() -> Value {
    json!({"name": ID, "label": "Fable", "help": "A Mudae-style character gacha: !roll anime characters, react to claim them, then collect, wish, trade, steal and merge.",
           "group": "Fun", "slot": ID, "fields": [
        bounded(field(ID, "rolls_per_hour", "Rolls per hour", "int", "How many !roll each person gets per hour"), 1, 100),
        number("claim_cooldown_hours", "Hours between claims", "Each person can claim one character per this many hours", 0.0, 48.0),
        bounded(field(ID, "claim_window_seconds", "Seconds to claim a roll", "int", "How long a rolled character can be claimed"), 5, 600),
        bounded(field(ID, "wish_priority_seconds", "Wish priority (seconds)", "int", "People who wished for a character get this long to claim it first"), 0, 120),
        field(ID, "claim_emoji", "Claim emoji", "text", "React with this to claim"),
        field(ID, "channels", "Play only in these channels", "list", "Channel names or ids. Empty means everywhere."),
        field(ID, "skip_owned", "Avoid characters that are already owned", "bool", "Rolls pick unowned characters when there are any"),
        field(ID, "allow_trading", "Allow !givechar and !trade", "bool", ""),
        field(ID, "allow_stealing", "Allow !steal", "bool", ""),
        bounded(field(ID, "steal_cost", "Coins per steal attempt", "int", ""), 0, 10000),
        number("steal_cooldown_hours", "Hours between steal attempts", "", 0.0, 720.0),
        field(ID, "allow_merging", "Allow !merge", "bool", ""),
        field(ID, "allow_shop", "Allow !fshop", "bool", ""),
        bounded(field(ID, "daily_coins", "Coins from !fdaily (only when Vectiq's economy is off)", "int", ""), 0, 100000),
        bounded(field(ID, "page_size", "Characters per !harem page", "int", ""), 3, 25),
    ]})
}

// -- engine.py --------------------------------------------------------------------------------------------

pub fn stars(n: i64) -> String {
    "★".repeat(n.clamp(0, 5) as usize) + &"☆".repeat((5 - n.clamp(0, 5)) as usize)
}

fn star_run(n: i64) -> String {
    "★".repeat(n.clamp(0, 5) as usize)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Char {
    pub id: i64,
    pub name: String,
    pub series: String,
    pub pic: String,
    pub stars: i64,
}

pub fn norm(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

pub struct Catalog {
    pub host: String,
    pub chars: Vec<Char>,
    pub by_id: HashMap<i64, Char>,
    pub by_stars: HashMap<i64, Vec<Char>>,
    index: Vec<(String, String, Char)>,
}

pub static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| Catalog::from_json(include_str!("../../../assets/fable-characters.json")));

impl Catalog {
    pub fn from_json(text: &str) -> Catalog {
        let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        let chars: Vec<Char> = v["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                Some(Char {
                    id: r[0].as_i64()?,
                    name: r[1].as_str()?.into(),
                    series: r[2].as_str()?.into(),
                    pic: r[3].as_str()?.into(),
                    stars: r[4].as_i64()?,
                })
            })
            .collect();
        let mut by_stars: HashMap<i64, Vec<Char>> = ODDS.iter().map(|(s, _)| (*s, vec![])).collect();
        for c in &chars {
            by_stars.entry(c.stars).or_default().push(c.clone());
        }
        let index = chars.iter().map(|c| (norm(&c.name), norm(&c.series), c.clone())).collect();
        Catalog {
            host: v["host"].as_str().unwrap_or("").into(),
            by_id: chars.iter().map(|c| (c.id, c.clone())).collect(),
            chars,
            by_stars,
            index,
        }
    }

    pub fn url(&self, c: &Char) -> String {
        format!("{}{}", self.host, c.pic)
    }

    /// Characters matching `query`: exact name first, then names starting with it, then every word found.
    pub fn find(&self, query: &str, limit: usize) -> Vec<Char> {
        let q = norm(query);
        if q.is_empty() {
            return vec![];
        }
        let words: Vec<&str> = q.split(' ').collect();
        let mut scored: Vec<(u8, i64, &str, &Char)> = vec![];
        for (name, series, c) in &self.index {
            let parts: Vec<&str> = name.split(' ').collect();
            let both = format!("{name} {series}");
            let score = if *name == q {
                0
            } else if name.starts_with(&q) {
                1
            } else if words.iter().all(|w| parts.contains(w) || name.contains(w)) {
                2
            } else if words.iter().all(|w| both.contains(w)) {
                3
            } else {
                continue;
            };
            scored.push((score, -c.stars, name, c));
        }
        scored.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        scored.into_iter().take(limit).map(|t| t.3.clone()).collect()
    }

    /// A rating by the pull odds; `at_least` is a guarantee.
    pub fn roll_stars(&self, rng: &mut impl Rng, at_least: i64) -> i64 {
        let options: Vec<(i64, u32)> = ODDS.iter().copied().filter(|(s, _)| *s >= at_least).collect();
        let total: u32 = options.iter().map(|o| o.1).sum();
        let mut x = rng.gen_range(0..total.max(1));
        for (s, w) in &options {
            if x < *w {
                return *s;
            }
            x -= w;
        }
        options.last().map(|o| o.0).unwrap_or(1)
    }

    /// A random character of that rating, not one in `taken` unless every one is.
    pub fn pick(&self, rng: &mut impl Rng, stars: i64, taken: Option<&HashSet<i64>>) -> Option<Char> {
        let pool = self.by_stars.get(&stars)?;
        let free: Vec<&Char> = pool.iter().filter(|c| taken.is_none_or(|t| !t.contains(&c.id))).collect();
        if free.is_empty() {
            pool.choose(rng).cloned()
        } else {
            free.choose(rng).map(|c| (*c).clone())
        }
    }
}

/// Percent: the rating's base chance, plus a bonus when the owner hasn't been around, at most 90.
pub fn steal_chance(stars: i64, inactive_days: f64) -> i64 {
    let base = STEAL_BASE.get(stars as usize).copied().unwrap_or(0);
    let bonus = if inactive_days > 30.0 {
        90
    } else if inactive_days >= 14.0 {
        50
    } else if inactive_days >= 7.0 {
        25
    } else {
        0
    };
    (base + bonus).min(90)
}

/// (is a new allowance window due, seconds until the current one ends).
pub fn window(now: f64, started: f64, hours: f64) -> (bool, f64) {
    let length = hours * 3600.0;
    if started == 0.0 || now - started >= length {
        return (true, 0.0);
    }
    (false, started + length - now)
}

pub fn wait(seconds: f64) -> String {
    let s = seconds.max(0.0) as i64;
    let (h, m) = ((s / 60) / 60, (s / 60) % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {:02}s", s % 60)
    } else {
        format!("{s}s")
    }
}

/// The five characters to give up for a `target`-star one.
pub fn merge_group(owned: &[Char], target: i64, protected: &HashSet<i64>) -> Option<Vec<Char>> {
    if !(2..=5).contains(&target) {
        return None;
    }
    let mut pool: Vec<Char> =
        owned.iter().filter(|c| c.stars == target - 1 && !protected.contains(&c.id)).cloned().collect();
    pool.sort_by(|a, b| a.name.cmp(&b.name));
    (pool.len() >= MERGE_COST).then(|| pool.into_iter().take(MERGE_COST).collect())
}

// -- store.py ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Player {
    pub name: String,
    pub window_start: f64,
    pub rolls_used: i64,
    pub last_claim: f64,
    pub coins: i64,
    pub daily_at: f64,
    pub last_steal: f64,
    pub last_seen: f64,
    pub guarantee: i64,
}

#[derive(Clone, Debug)]
pub struct Roll {
    pub message_id: String,
    pub guild: String,
    pub channel: String,
    pub char_id: i64,
    pub roller: String,
    pub at: f64,
    pub claimed_by: Option<String>,
}

pub struct Store {
    db: Mutex<Connection>,
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Store {
    pub fn open(path: &std::path::Path) -> anyhow::Result<Store> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS players (
                guild TEXT NOT NULL, user TEXT NOT NULL, name TEXT NOT NULL DEFAULT '',
                window_start REAL NOT NULL DEFAULT 0, rolls_used INTEGER NOT NULL DEFAULT 0, bonus_rolls INTEGER NOT NULL DEFAULT 0,
                last_claim REAL NOT NULL DEFAULT 0, coins INTEGER NOT NULL DEFAULT 0, daily_at REAL NOT NULL DEFAULT 0,
                last_steal REAL NOT NULL DEFAULT 0, last_seen REAL NOT NULL DEFAULT 0, guarantee INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (guild, user));
             CREATE TABLE IF NOT EXISTS owned (
                guild TEXT NOT NULL, char_id INTEGER NOT NULL, user TEXT NOT NULL, at REAL NOT NULL, PRIMARY KEY (guild, char_id));
             CREATE INDEX IF NOT EXISTS owned_by_user ON owned (guild, user);
             CREATE TABLE IF NOT EXISTS wishes (guild TEXT NOT NULL, user TEXT NOT NULL, char_id INTEGER NOT NULL, PRIMARY KEY (guild, user, char_id));
             CREATE TABLE IF NOT EXISTS party (guild TEXT NOT NULL, user TEXT NOT NULL, slot INTEGER NOT NULL, char_id INTEGER NOT NULL, PRIMARY KEY (guild, user, slot));
             CREATE TABLE IF NOT EXISTS rolls (
                message_id TEXT PRIMARY KEY, guild TEXT NOT NULL, channel TEXT NOT NULL, char_id INTEGER NOT NULL,
                roller TEXT NOT NULL, at REAL NOT NULL, claimed_by TEXT);
             CREATE TABLE IF NOT EXISTS log (at REAL NOT NULL, guild TEXT NOT NULL, user TEXT NOT NULL, what TEXT NOT NULL, char_id INTEGER);",
        )?;
        Ok(Store { db: Mutex::new(db) })
    }

    pub fn player(&self, guild: &str, user: &str, name: &str) -> Player {
        let db = self.db.lock().unwrap();
        let _ = db.execute("INSERT OR IGNORE INTO players (guild, user) VALUES (?, ?)", [guild, user]);
        if !name.is_empty() {
            let _ = db.execute("UPDATE players SET name=? WHERE guild=? AND user=?", [name, guild, user]);
        }
        db.query_row(
            "SELECT name, window_start, rolls_used, last_claim, coins, daily_at, last_steal, last_seen, guarantee FROM players WHERE guild=? AND user=?",
            [guild, user],
            |r| {
                Ok(Player {
                    name: r.get(0)?,
                    window_start: r.get(1)?,
                    rolls_used: r.get(2)?,
                    last_claim: r.get(3)?,
                    coins: r.get(4)?,
                    daily_at: r.get(5)?,
                    last_steal: r.get(6)?,
                    last_seen: r.get(7)?,
                    guarantee: r.get(8)?,
                })
            },
        )
        .unwrap_or_default()
    }

    /// Set some of a player's numbers: (column, value). Columns come from this file only.
    pub fn update(&self, guild: &str, user: &str, fields: &[(&str, f64)]) {
        const OK: [&str; 8] =
            ["window_start", "rolls_used", "last_claim", "coins", "daily_at", "last_steal", "last_seen", "guarantee"];
        let db = self.db.lock().unwrap();
        for (k, v) in fields.iter().filter(|(k, _)| OK.contains(k)) {
            let ints = ["rolls_used", "coins", "guarantee"].contains(k);
            let r = if ints {
                db.execute(
                    &format!("UPDATE players SET {k}=? WHERE guild=? AND user=?"),
                    params![*v as i64, guild, user],
                )
            } else {
                db.execute(&format!("UPDATE players SET {k}=? WHERE guild=? AND user=?"), params![v, guild, user])
            };
            let _ = r;
        }
    }

    pub fn add_coins(&self, guild: &str, user: &str, n: i64) -> i64 {
        self.player(guild, user, "");
        let _ = self
            .db
            .lock()
            .unwrap()
            .execute("UPDATE players SET coins = MAX(0, coins + ?) WHERE guild=? AND user=?", params![n, guild, user]);
        self.player(guild, user, "").coins
    }

    pub fn owner(&self, guild: &str, char_id: i64) -> Option<String> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT user FROM owned WHERE guild=? AND char_id=?", params![guild, char_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Give a free character to `user`. False if someone already has it.
    pub fn claim(&self, guild: &str, char_id: i64, user: &str) -> bool {
        self.db
            .lock()
            .unwrap()
            .execute("INSERT OR IGNORE INTO owned VALUES (?, ?, ?, ?)", params![guild, char_id, user, now()])
            .map(|n| n == 1)
            .unwrap_or(false)
    }

    pub fn transfer(&self, guild: &str, char_id: i64, to: &str) {
        let db = self.db.lock().unwrap();
        let _ =
            db.execute("UPDATE owned SET user=?, at=? WHERE guild=? AND char_id=?", params![to, now(), guild, char_id]);
        let _ = db.execute("DELETE FROM party WHERE guild=? AND char_id=?", params![guild, char_id]);
    }

    pub fn release(&self, guild: &str, char_id: i64) {
        let db = self.db.lock().unwrap();
        let _ = db.execute("DELETE FROM owned WHERE guild=? AND char_id=?", params![guild, char_id]);
        let _ = db.execute("DELETE FROM party WHERE guild=? AND char_id=?", params![guild, char_id]);
    }

    fn ids(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<i64> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare(sql) else { return vec![] };
        st.query_map(args, |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    pub fn owned_by(&self, guild: &str, user: &str) -> Vec<i64> {
        self.ids("SELECT char_id FROM owned WHERE guild=? AND user=? ORDER BY at", &[&guild, &user])
    }

    pub fn taken(&self, guild: &str) -> HashSet<i64> {
        self.ids("SELECT char_id FROM owned WHERE guild=?", &[&guild]).into_iter().collect()
    }

    pub fn wish(&self, guild: &str, user: &str, char_id: i64, on: bool) {
        let db = self.db.lock().unwrap();
        let _ = if on {
            db.execute("INSERT OR IGNORE INTO wishes VALUES (?, ?, ?)", params![guild, user, char_id])
        } else {
            db.execute("DELETE FROM wishes WHERE guild=? AND user=? AND char_id=?", params![guild, user, char_id])
        };
    }

    pub fn wishes(&self, guild: &str, user: &str) -> Vec<i64> {
        self.ids("SELECT char_id FROM wishes WHERE guild=? AND user=?", &[&guild, &user])
    }

    pub fn wishers(&self, guild: &str, char_id: i64) -> Vec<String> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT user FROM wishes WHERE guild=? AND char_id=?") else { return vec![] };
        st.query_map(params![guild, char_id], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    pub fn set_party(&self, guild: &str, user: &str, slot: i64, char_id: Option<i64>) {
        let db = self.db.lock().unwrap();
        let _ = db.execute("DELETE FROM party WHERE guild=? AND user=? AND slot=?", params![guild, user, slot]);
        if let Some(c) = char_id {
            let _ = db.execute("DELETE FROM party WHERE guild=? AND user=? AND char_id=?", params![guild, user, c]);
            let _ = db.execute("INSERT INTO party VALUES (?, ?, ?, ?)", params![guild, user, slot, c]);
        }
    }

    pub fn party(&self, guild: &str, user: &str) -> HashMap<i64, i64> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT slot, char_id FROM party WHERE guild=? AND user=?") else {
            return HashMap::new();
        };
        st.query_map([guild, user], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    pub fn add_roll(&self, message_id: &str, guild: &str, channel: &str, char_id: i64, roller: &str) {
        let _ = self.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO rolls VALUES (?, ?, ?, ?, ?, ?, NULL)",
            params![message_id, guild, channel, char_id, roller, now()],
        );
    }

    fn one_roll(&self, sql: &str, arg: &str) -> Option<Roll> {
        self.db
            .lock()
            .unwrap()
            .query_row(sql, [arg], |r| {
                Ok(Roll {
                    message_id: r.get(0)?,
                    guild: r.get(1)?,
                    channel: r.get(2)?,
                    char_id: r.get(3)?,
                    roller: r.get(4)?,
                    at: r.get(5)?,
                    claimed_by: r.get(6)?,
                })
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn roll(&self, message_id: &str) -> Option<Roll> {
        self.one_roll(
            "SELECT message_id, guild, channel, char_id, roller, at, claimed_by FROM rolls WHERE message_id=?",
            message_id,
        )
    }

    pub fn latest_roll(&self, channel: &str) -> Option<Roll> {
        self.one_roll("SELECT message_id, guild, channel, char_id, roller, at, claimed_by FROM rolls WHERE channel=? ORDER BY at DESC LIMIT 1", channel)
    }

    /// True if this call took the roll (first one wins).
    pub fn mark_claimed(&self, message_id: &str, user: &str) -> bool {
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE rolls SET claimed_by=? WHERE message_id=? AND claimed_by IS NULL", [user, message_id])
            .map(|n| n == 1)
            .unwrap_or(false)
    }

    pub fn log(&self, guild: &str, user: &str, what: &str, char_id: Option<i64>) {
        let _ = self
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO log VALUES (?, ?, ?, ?, ?)", params![now(), guild, user, what, char_id]);
    }

    pub fn stats(&self, guild: Option<&str>) -> [i64; 4] {
        let db = self.db.lock().unwrap();
        let w = if guild.is_some() { "WHERE guild=?1" } else { "" };
        let one = |sql: String| -> i64 {
            match guild {
                Some(g) => db.query_row(&sql, [g], |r| r.get(0)),
                None => db.query_row(&sql, [], |r| r.get(0)),
            }
            .unwrap_or(0)
        };
        let and = if w.is_empty() { "WHERE" } else { "AND" };
        [
            one(format!("SELECT COUNT(*) FROM players {w}")),
            one(format!("SELECT COUNT(*) FROM owned {w}")),
            one(format!("SELECT COUNT(*) FROM rolls {w}")),
            one(format!("SELECT COUNT(*) FROM log {w} {and} what='claim'")),
        ]
    }

    pub fn recent(&self, n: i64) -> Vec<(f64, String, Option<i64>)> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT at, what, char_id FROM log ORDER BY at DESC LIMIT ?") else {
            return vec![];
        };
        st.query_map([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
    }
}

// -- the module -------------------------------------------------------------------------------------------

type Confirmation = (String, f64, Box<dyn FnOnce() -> futures_like::BoxFut + Send>);

mod futures_like {
    pub type BoxFut = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
}

#[derive(Default)]
pub struct State {
    store: Mutex<Option<Arc<Store>>>,
    pending: Mutex<HashMap<String, Confirmation>>,
    notice: Mutex<HashMap<(String, String), f64>>,
    last_error: Mutex<String>,
}

fn cfg(bot: &Bot) -> Map<String, Value> {
    section(bot, ID, &defaults())
}

fn num(bot: &Bot, k: &str, d: f64) -> f64 {
    cfg(bot).get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|x| x.parse().ok()))).unwrap_or(d)
}

fn flag(bot: &Bot, k: &str) -> bool {
    b(&cfg(bot), k, true)
}

fn claim_emoji(bot: &Bot) -> String {
    Some(s(&cfg(bot), "claim_emoji")).filter(|e| !e.is_empty()).unwrap_or_else(|| "💖".into())
}

pub fn store(bot: &Bot) -> anyhow::Result<Arc<Store>> {
    let st = bot.state::<State>();
    let mut g = st.store.lock().unwrap();
    if let Some(s) = g.as_ref() {
        return Ok(s.clone());
    }
    let s = Arc::new(Store::open(&bot.config().data_dir.join("fable").join("fable.db"))?);
    *g = Some(s.clone());
    Ok(s)
}

async fn allowed(bot: &Bot, gid: Option<&str>, chat: &str) -> bool {
    let Some(gid) = gid else { return false };
    if !bot.serves(gid).await {
        return false;
    }
    let wanted: Vec<String> = cfg(bot)
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|c| c.to_lowercase())
        .filter(|c| !c.trim().is_empty())
        .collect();
    if wanted.is_empty() {
        return true;
    }
    let name = bot
        .vector
        .channels(gid)
        .await
        .into_iter()
        .find(|c| c.id == chat)
        .map(|c| c.name.to_lowercase())
        .unwrap_or_default();
    wanted.iter().any(|w| *w == chat.to_lowercase() || name.contains(w.as_str()))
}

fn ok(t: impl AsRef<str>) -> String {
    format!("✅ {}", t.as_ref())
}
fn no(t: impl AsRef<str>) -> String {
    format!("❌ {}", t.as_ref())
}

fn economy(bot: &Bot) -> bool {
    bot.on("economy")
}

fn sym(bot: &Bot) -> String {
    Some(bot.config().str("economy.currency_symbol", "🪙")).filter(|x| !x.is_empty()).unwrap_or_else(|| "🪙".into())
}

fn money(bot: &Bot, n: i64) -> String {
    format!("{} {}", sym(bot), crate::render::commas(n))
}

async fn balance(bot: &Bot, gid: &str, user: &str) -> anyhow::Result<i64> {
    if economy(bot) {
        let start = bot.config().i64("economy.start_balance", 0);
        return Ok(bot.stores.economy.wallet(gid, user, start).await?.balance);
    }
    Ok(store(bot)?.player(gid, user, "").coins)
}

/// Add (or take) coins: the bot's wallet when the economy is on, Fable's own otherwise. None when short.
async fn change(bot: &Bot, gid: &str, user: &str, n: i64, reason: &str) -> anyhow::Result<Option<i64>> {
    if economy(bot) {
        let start = bot.config().i64("economy.start_balance", 0);
        return Ok(bot.stores.economy.adjust(gid, user, n, &format!("fable:{reason}"), start).await?.ok());
    }
    let st = store(bot)?;
    if st.player(gid, user, "").coins + n < 0 {
        return Ok(None);
    }
    Ok(Some(st.add_coins(gid, user, n)))
}

fn name_of(bot: &Bot, gid: &str, user: &str) -> String {
    store(bot).map(|s| s.player(gid, user, "").name).ok().filter(|n| !n.is_empty()).unwrap_or_else(|| "someone".into())
}

/// The character's picture, downloaded once into the data folder (under 1 MB, or shrunk to be).
async fn picture(bot: &Bot, c: &Char) -> anyhow::Result<(Vec<u8>, String)> {
    let dir: PathBuf = bot.config().data_dir.join("fable").join("images");
    let ext = c.pic.rsplit('.').next().unwrap_or("jpg").to_lowercase();
    for e in [ext.as_str(), "jpg"] {
        let p = dir.join(format!("{}.{e}", c.id));
        if p.is_file() {
            return Ok((std::fs::read(&p)?, p.file_name().unwrap_or_default().to_string_lossy().to_string()));
        }
    }
    let client = vector_sdk::net::build_http_client(Duration::from_secs(25)).map_err(|e| anyhow::anyhow!(e))?;
    let r = client
        .get(CATALOG.url(c))
        .header("user-agent", "vectiq-fable")
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    if !r.status().is_success() {
        anyhow::bail!("HTTP {}", r.status().as_u16());
    }
    let mut data = r.bytes().await.map_err(|e| anyhow::anyhow!("{e:?}"))?.to_vec();
    let mut file = format!("{}.{ext}", c.id);
    if data.len() > MAX_PICTURE {
        let im = image::load_from_memory(&data)?.thumbnail(512, 768).to_rgb8();
        let mut out = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&im)?;
        data = out;
        file = format!("{}.jpg", c.id);
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(&file), &data)?;
    Ok((data, file))
}

/// A card: name, series, stars and extra lines, the picture, then the footer. Returns the ids sent.
async fn send_card(bot: &Bot, chat: &str, c: &Char, lines: &str, footer: &str) -> anyhow::Result<Vec<String>> {
    let body: Vec<String> = [c.series.clone(), format!("**{}**", stars(c.stars)), lines.to_string()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    let foot: Vec<&str> = ["Fable", footer].into_iter().filter(|p| !p.is_empty()).collect();
    let card = Embed::new(&c.name).description(body.join("\n")).footer(foot.join(" · "));
    match picture(bot, c).await {
        Ok((data, file)) => card_with_file(bot.vector.as_ref(), chat, &card, data, &file).await,
        Err(e) => {
            *bot.state::<State>().last_error.lock().unwrap() = format!("{}: {e}", c.name);
            tracing::warn!("Fable: no picture for {}: {e}", c.name);
            Ok(vec![bot.vector.send(chat, &card.to_markdown()).await?])
        }
    }
}

async fn view(ctx: &Ctx, title: &str, body: &str, footer: &str, fields: &[(&str, String, bool)]) -> anyhow::Result<()> {
    let mut e = Embed::new(title).description(body);
    for (n, v, i) in fields {
        e = e.field(*n, if v.is_empty() { "-".into() } else { v.clone() }, *i);
    }
    let foot: Vec<&str> = ["Fable", footer].into_iter().filter(|p| !p.is_empty()).collect();
    ctx.embed(&e.footer(foot.join(" · "))).await?;
    Ok(())
}

/// (player, rolls left, seconds until the allowance renews). Renews hourly, from the first roll.
fn allowance(bot: &Bot, gid: &str, user: &str, name: &str) -> anyhow::Result<(Player, i64, f64)> {
    let st = store(bot)?;
    let mut p = st.player(gid, user, name);
    let (due, left) = window(now(), p.window_start, 1.0);
    if due && p.rolls_used > 0 {
        st.update(gid, user, &[("rolls_used", 0.0), ("window_start", 0.0)]);
        p = st.player(gid, user, "");
    }
    let per = num(bot, "rolls_per_hour", 10.0) as i64;
    Ok((p.clone(), (per - p.rolls_used).max(0), left))
}

async fn me(ctx: &Ctx) -> anyhow::Result<(String, String, String)> {
    let gid = ctx.guild().unwrap_or("").to_string();
    let name = ctx.bot.name_of(ctx.author()).await;
    Ok((gid, ctx.author().to_string(), if name.is_empty() { "someone".into() } else { name }))
}

/// The first person named in `text` (an npub, or nostr:npub), and the text without them.
fn split_mention(text: &str, bot_npub: &str) -> (Option<String>, String) {
    let mut person = None;
    let mut rest = vec![];
    for w in text.split_whitespace() {
        let id = w.trim_start_matches("nostr:").trim_start_matches('@');
        if person.is_none() && id.starts_with("npub1") && id != bot_npub {
            person = Some(id.trim_end_matches(|c: char| !c.is_alphanumeric()).to_string());
            continue;
        }
        if !(w.starts_with("nostr:npub") || w.starts_with("<@")) {
            rest.push(w);
        }
    }
    (person, rest.join(" "))
}

fn mine(bot: &Bot, gid: &str, user: &str, query: &str) -> anyhow::Result<Vec<Char>> {
    let chars: Vec<Char> =
        store(bot)?.owned_by(gid, user).into_iter().filter_map(|i| CATALOG.by_id.get(&i).cloned()).collect();
    let q = norm(query);
    let exact: Vec<Char> = chars.iter().filter(|c| norm(&c.name) == q).cloned().collect();
    Ok(if exact.is_empty() {
        chars.into_iter().filter(|c| !q.is_empty() && norm(&c.name).contains(&q)).collect()
    } else {
        exact
    })
}

async fn confirm(
    ctx: &Ctx,
    title: &str,
    text: &str,
    user: &str,
    run: Box<dyn FnOnce() -> futures_like::BoxFut + Send>,
) -> anyhow::Result<()> {
    let e = Embed::new(title).description(text).footer(format!("Fable · React {CONFIRM} within 45s to confirm"));
    let sent = ctx.send(e.to_markdown()).await?;
    ctx.bot.state::<State>().pending.lock().unwrap().insert(sent.clone(), (user.to_string(), now() + 45.0, run));
    let _ = ctx.bot.vector.react(&ctx.msg.chat_id, &sent, CONFIRM).await;
    Ok(())
}

async fn try_claim(bot: &Bot, chat: &str, roll: &Roll, user: &str, loud: bool) -> anyhow::Result<()> {
    let Some(c) = CATALOG.by_id.get(&roll.char_id).cloned() else { return Ok(()) };
    if roll.claimed_by.is_some() {
        return Ok(());
    }
    let st = store(bot)?;
    let t = now();
    if t - roll.at > num(bot, "claim_window_seconds", 30.0) {
        if loud {
            bot.vector.send(chat, &no("That roll has expired. Roll again!")).await?;
        }
        return Ok(());
    }
    if st.owner(&roll.guild, c.id).is_some() {
        return Ok(());
    }
    let wishers = st.wishers(&roll.guild, c.id);
    let priority = num(bot, "wish_priority_seconds", 10.0);
    if !wishers.is_empty() && !wishers.iter().any(|w| w == user) && t - roll.at < priority {
        if loud {
            bot.vector
                .send(
                    chat,
                    &format!(
                        "⏳ {} is wished by someone, who gets first pick for {}s.",
                        c.name,
                        (priority - (t - roll.at)) as i64 + 1
                    ),
                )
                .await?;
        }
        return Ok(());
    }
    let p = st.player(&roll.guild, user, "");
    let ready_in = p.last_claim + num(bot, "claim_cooldown_hours", 3.0) * 3600.0 - t;
    if ready_in > 0.0 {
        let key = (roll.guild.clone(), user.to_string());
        let tell = {
            let state = bot.state::<State>();
            let mut n = state.notice.lock().unwrap();
            let due = t - n.get(&key).copied().unwrap_or(0.0) > 20.0;
            if due {
                n.insert(key, t);
            }
            due
        };
        if tell {
            let who = if p.name.is_empty() { "You".to_string() } else { p.name.clone() };
            bot.vector.send(chat, &format!("⏳ {who} can claim again in **{}**.", wait(ready_in))).await?;
        }
        return Ok(());
    }
    if !st.mark_claimed(&roll.message_id, user) || !st.claim(&roll.guild, c.id, user) {
        return Ok(());
    }
    st.update(&roll.guild, user, &[("last_claim", t), ("last_seen", t)]);
    st.log(&roll.guild, user, "claim", Some(c.id));
    let who = if p.name.is_empty() { "Someone".to_string() } else { p.name };
    bot.vector
        .send(
            chat,
            &ok(format!(
                "**{who}** claimed **{}** ({}) from {}! {}",
                c.name,
                stars(c.stars),
                c.series,
                claim_emoji(bot)
            )),
        )
        .await?;
    Ok(())
}

macro_rules! here {
    ($ctx:expr) => {
        if !allowed(&$ctx.bot, $ctx.guild(), &$ctx.msg.chat_id).await {
            return Ok(());
        }
    };
}

fn rows(chars: &[Char]) -> String {
    chars.iter().map(|c| format!("{} **{}** · {}", star_run(c.stars), c.name, c.series)).collect::<Vec<_>>().join("\n")
}

pub struct Fable;

#[async_trait]
impl Module for Fable {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Fable"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("roll").alias("w").alias("pull").help("Roll a random character, react to claim it").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, name) = me(&ctx).await?;
                let (p, left, w) = allowance(&ctx.bot, &gid, &user, &name)?;
                if left <= 0 {
                    ctx.send(format!("⏳ No rolls left. They come back in **{}**. `{}fshop` sells a reset.", wait(w), ctx.p())).await?;
                    return Ok(());
                }
                let st = store(&ctx.bot)?;
                let t = now();
                st.update(&gid, &user, &[("rolls_used", (p.rolls_used + 1) as f64), ("window_start", if p.window_start == 0.0 { t } else { p.window_start }), ("last_seen", t)]);
                let at_least = p.guarantee.max(1);
                if p.guarantee > 0 {
                    st.update(&gid, &user, &[("guarantee", 0.0)]);
                }
                let (stars_, c) = {
                    let mut rng = rand::thread_rng();
                    let s = CATALOG.roll_stars(&mut rng, at_least);
                    let taken = b(&cfg(&ctx.bot), "skip_owned", false).then(|| st.taken(&gid));
                    (s, CATALOG.pick(&mut rng, s, taken.as_ref()))
                };
                let Some(c) = c else {
                    ctx.send(no(format!("There are no {stars_}★ characters."))).await?;
                    return Ok(());
                };
                let owner = st.owner(&gid, c.id);
                let win = num(&ctx.bot, "claim_window_seconds", 30.0) as i64;
                let mut wishers: Vec<String> = st.wishers(&gid, c.id).into_iter().filter(|w| Some(w) != owner.as_ref()).map(|w| name_of(&ctx.bot, &gid, &w)).collect();
                wishers.sort();
                wishers.dedup();
                let lines = if wishers.is_empty() { String::new() } else { format!("💫 Wished by {}", wishers.join(", ")) };
                let foot = match &owner {
                    Some(o) => format!("Belongs to {}", name_of(&ctx.bot, &gid, o)),
                    None => format!("{} React here to claim · {win}s · {} roll(s) left", claim_emoji(&ctx.bot), left - 1),
                };
                let ids = send_card(&ctx.bot, &ctx.msg.chat_id, &c, &lines, &foot).await?;
                for id in &ids {
                    st.add_roll(id, &gid, &ctx.msg.chat_id, c.id, &user);
                }
                st.log(&gid, &user, "roll", Some(c.id));
                if owner.is_none() {
                    if let Some(last) = ids.last() {
                        let _ = ctx.bot.vector.react(&ctx.msg.chat_id, last, &claim_emoji(&ctx.bot)).await;
                    }
                }
                Ok(())
            }),
            Command::new("claim").help("Claim the latest roll in this channel").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, name) = me(&ctx).await?;
                let st = store(&ctx.bot)?;
                st.player(&gid, &user, &name);
                match st.latest_roll(&ctx.msg.chat_id).filter(|r| r.guild == gid) {
                    None => {
                        ctx.send(no(format!("Nothing to claim here. `{}roll` first.", ctx.p()))).await?;
                    }
                    Some(r) => try_claim(&ctx.bot, &ctx.msg.chat_id, &r, &user, true).await?,
                }
                Ok(())
            }),
            Command::new("harem").alias("mm").alias("collection").help("Your characters: !harem [@person] [page]").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, name) = me(&ctx).await?;
                let (person, rest) = split_mention(&ctx.rest(0), &ctx.bot.vector.npub());
                let target = person.clone().unwrap_or(user);
                let who = match &person {
                    Some(p) => ctx.bot.name_of(p).await,
                    None => name,
                };
                let page = rest.split_whitespace().last().and_then(|w| w.parse::<usize>().ok()).unwrap_or(1).max(1);
                let mut owned: Vec<Char> = store(&ctx.bot)?.owned_by(&gid, &target).into_iter().filter_map(|i| CATALOG.by_id.get(&i).cloned()).collect();
                if owned.is_empty() {
                    ctx.send(no(format!("{who} has no characters yet. `{}roll` and claim some!", ctx.p()))).await?;
                    return Ok(());
                }
                owned.sort_by(|a, b| (-a.stars, &a.name).cmp(&(-b.stars, &b.name)));
                let size = num(&ctx.bot, "page_size", 10.0).max(1.0) as usize;
                let pages = owned.len().div_ceil(size);
                let page = page.min(pages);
                let more = if page < pages { format!(" · {}harem {} for more", ctx.p(), page + 1) } else { String::new() };
                view(&ctx, &format!("🎴 {who}'s characters ({})", owned.len()), &rows(&owned[(page - 1) * size..(page * size).min(owned.len())]), &format!("Page {page}/{pages}{more}"), &[]).await?;
                Ok(())
            }),
            Command::new("im").alias("character").alias("info").help("Look up a character: !im <name>").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, ..) = me(&ctx).await?;
                let found = CATALOG.find(&ctx.rest(0), 8);
                let Some(c) = found.first().cloned() else {
                    ctx.send(no("I don't know that character.")).await?;
                    return Ok(());
                };
                let foot = match store(&ctx.bot)?.owner(&gid, c.id) {
                    Some(o) => format!("Belongs to {}", name_of(&ctx.bot, &gid, &o)),
                    None => "Nobody has them yet".into(),
                };
                let also = if found.len() > 1 { format!("Also: {}", found[1..found.len().min(5)].iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")) } else { String::new() };
                send_card(&ctx.bot, &ctx.msg.chat_id, &c, &also, &foot).await?;
                Ok(())
            }),
            Command::new("wish").alias("wishlist").help("Wishes: !wish add|remove <name>, !wish").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, name) = me(&ctx).await?;
                let st = store(&ctx.bot)?;
                st.player(&gid, &user, &name);
                let text = ctx.rest(0);
                let (verb, rest) = text.trim().split_once(' ').map(|(a, b)| (a.to_lowercase(), b.to_string())).unwrap_or((text.trim().to_lowercase(), String::new()));
                if ["add", "remove", "del"].contains(&verb.as_str()) && !rest.is_empty() {
                    let Some(c) = CATALOG.find(&rest, 8).into_iter().next() else {
                        ctx.send(no("I don't know that character.")).await?;
                        return Ok(());
                    };
                    let on = verb == "add";
                    st.wish(&gid, &user, c.id, on);
                    let tail = if on { "You get first pick when they show up." } else { "" };
                    ctx.send(ok(format!("{} **{}**. {tail}", if on { "Wishing for" } else { "No longer wishing for" }, c.name))).await?;
                    return Ok(());
                }
                let wishes: Vec<Char> = st.wishes(&gid, &user).into_iter().filter_map(|i| CATALOG.by_id.get(&i).cloned()).collect();
                if wishes.is_empty() {
                    ctx.send(no(format!("No wishes yet. `{}wish add <name>`", ctx.p()))).await?;
                    return Ok(());
                }
                view(&ctx, "💫 Your wishes", &rows(&wishes), &format!("{}wish remove <name>", ctx.p()), &[]).await?;
                Ok(())
            }),
            Command::new("party").help("Your party of five: !party, !party <1-5> <name>, !party clear <1-5>").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, name) = me(&ctx).await?;
                let st = store(&ctx.bot)?;
                st.player(&gid, &user, &name);
                let text = ctx.rest(0);
                let parts: Vec<&str> = text.splitn(2, char::is_whitespace).collect();
                let slot_ok = |x: &str| ["1", "2", "3", "4", "5"].contains(&x.trim());
                if parts.len() > 1 && parts[0].eq_ignore_ascii_case("clear") && slot_ok(parts[1]) {
                    st.set_party(&gid, &user, parts[1].trim().parse().unwrap_or(1), None);
                } else if parts.len() > 1 && slot_ok(parts[0]) {
                    let found = mine(&ctx.bot, &gid, &user, parts[1])?;
                    let Some(c) = found.first() else {
                        ctx.send(no("You don't have a character called that.")).await?;
                        return Ok(());
                    };
                    st.set_party(&gid, &user, parts[0].parse().unwrap_or(1), Some(c.id));
                }
                let slots = st.party(&gid, &user);
                let lines: Vec<String> = (1..=5)
                    .map(|i| match slots.get(&i).and_then(|id| CATALOG.by_id.get(id)) {
                        Some(c) => format!("{i}. {} **{}** · {}", star_run(c.stars), c.name, c.series),
                        None => format!("{i}. —"),
                    })
                    .collect();
                view(&ctx, "⚔️ Your party", &lines.join("\n"), &format!("{}party <1-5> <name>", ctx.p()), &[]).await?;
                Ok(())
            }),
            Command::new("givechar").alias("gift").help("Give a character away: !givechar @person <name>").run(|ctx: Ctx| async move {
                here!(ctx);
                if !flag(&ctx.bot, "allow_trading") {
                    ctx.send(no("Trading is off here.")).await?;
                    return Ok(());
                }
                let (gid, user, _) = me(&ctx).await?;
                let (person, rest) = split_mention(&ctx.rest(0), &ctx.bot.vector.npub());
                let Some(to) = person.filter(|_| !rest.is_empty()) else {
                    ctx.send(no(format!("Use `{}givechar @person <character>`.", ctx.p()))).await?;
                    return Ok(());
                };
                let Some(c) = mine(&ctx.bot, &gid, &user, &rest)?.into_iter().next() else {
                    ctx.send(no("You don't have a character called that.")).await?;
                    return Ok(());
                };
                if to == user {
                    ctx.send(no("That's you!")).await?;
                    return Ok(());
                }
                let st = store(&ctx.bot)?;
                st.player(&gid, &to, &ctx.bot.name_of(&to).await);
                st.transfer(&gid, c.id, &to);
                st.log(&gid, &user, "give", Some(c.id));
                ctx.send(ok(format!("**{}** now belongs to {}. 🎁", c.name, name_of(&ctx.bot, &gid, &to)))).await?;
                Ok(())
            }),
            Command::new("trade").help("Trade: !trade @person <yours> / <theirs>").run(|ctx: Ctx| async move {
                here!(ctx);
                if !flag(&ctx.bot, "allow_trading") {
                    ctx.send(no("Trading is off here.")).await?;
                    return Ok(());
                }
                let (gid, user, name) = me(&ctx).await?;
                let (person, rest) = split_mention(&ctx.rest(0), &ctx.bot.vector.npub());
                let (Some(other), Some((mq, tq))) = (person, rest.split_once('/')) else {
                    ctx.send(no(format!("Use `{}trade @person <your character> / <their character>`.", ctx.p()))).await?;
                    return Ok(());
                };
                let oname = ctx.bot.name_of(&other).await;
                let oname = if oname.is_empty() { "them".to_string() } else { oname };
                store(&ctx.bot)?.player(&gid, &other, &oname);
                let (a, b) = (mine(&ctx.bot, &gid, &user, mq.trim())?, mine(&ctx.bot, &gid, &other, tq.trim())?);
                let (Some(ca), Some(cb)) = (a.into_iter().next(), b.into_iter().next()) else {
                    ctx.send(no("Both of you need to own the characters named.")).await?;
                    return Ok(());
                };
                if other == user {
                    ctx.send(no("Both of you need to own the characters named.")).await?;
                    return Ok(());
                }
                let (bot, chat, g, u, o) = (ctx.bot.clone(), ctx.msg.chat_id.clone(), gid.clone(), user.clone(), other.clone());
                let (ca2, cb2) = (ca.clone(), cb.clone());
                let run: Box<dyn FnOnce() -> futures_like::BoxFut + Send> = Box::new(move || {
                    Box::pin(async move {
                        let Ok(st) = store(&bot) else { return };
                        let msg = if st.owner(&g, ca2.id).as_deref() != Some(&u) || st.owner(&g, cb2.id).as_deref() != Some(&o) {
                            no("The trade fell through: ownership changed.")
                        } else {
                            st.transfer(&g, ca2.id, &o);
                            st.transfer(&g, cb2.id, &u);
                            st.log(&g, &u, "trade", Some(ca2.id));
                            ok(format!("Traded **{}** ↔ **{}**. 🔁", ca2.name, cb2.name))
                        };
                        let _ = bot.vector.send(&chat, &msg).await;
                    })
                });
                let text = format!("{name} offers **{}** ({}) for {oname}'s **{}** ({}). {oname}, do you accept?", ca.name, stars(ca.stars), cb.name, stars(cb.stars));
                confirm(&ctx, "🔁 Trade offer", &text, &other, run).await?;
                Ok(())
            }),
            Command::new("steal").help("Try to steal a character from someone: !steal <name>").run(|ctx: Ctx| async move {
                here!(ctx);
                if !flag(&ctx.bot, "allow_stealing") {
                    ctx.send(no("Stealing is off here.")).await?;
                    return Ok(());
                }
                let (gid, user, uname) = me(&ctx).await?;
                let st = store(&ctx.bot)?;
                let p = st.player(&gid, &user, &uname);
                let Some(c) = CATALOG.find(&ctx.rest(0), 8).into_iter().find(|c| st.owner(&gid, c.id).is_some()) else {
                    ctx.send(no("Nobody owns a character like that.")).await?;
                    return Ok(());
                };
                let owner = st.owner(&gid, c.id).unwrap_or_default();
                if owner == user {
                    ctx.send(no("That one's already yours.")).await?;
                    return Ok(());
                }
                let t = now();
                let cool = p.last_steal + num(&ctx.bot, "steal_cooldown_hours", 24.0) * 3600.0 - t;
                if cool > 0.0 {
                    ctx.send(format!("⏳ You can try stealing again in **{}**.", wait(cool))).await?;
                    return Ok(());
                }
                let cost = num(&ctx.bot, "steal_cost", 50.0) as i64;
                if cost > 0 && change(&ctx.bot, &gid, &user, -cost, "steal").await?.is_none() {
                    let have = balance(&ctx.bot, &gid, &user).await?;
                    ctx.send(no(format!("Stealing costs **{}**; you have {}.", money(&ctx.bot, cost), money(&ctx.bot, have)))).await?;
                    return Ok(());
                }
                let seen = st.player(&gid, &owner, "").last_seen;
                let inactive = if seen > 0.0 { (t - seen) / 86400.0 } else { 30.0 };
                let chance = steal_chance(c.stars, inactive);
                st.update(&gid, &user, &[("last_steal", t), ("last_seen", t)]);
                if rand::thread_rng().gen_range(0..100) < chance {
                    st.transfer(&gid, c.id, &user);
                    st.log(&gid, &user, "steal", Some(c.id));
                    ctx.send(ok(format!("Stolen! (**{chance}%** chance) **{}** is yours now. 🥷", c.name))).await?;
                } else {
                    st.log(&gid, &user, "steal-failed", Some(c.id));
                    ctx.send(no(format!("{} noticed. (**{chance}%** chance) Better luck next time.", name_of(&ctx.bot, &gid, &owner)))).await?;
                }
                Ok(())
            }),
            Command::new("merge").help("Merge five characters into one of a higher rating: !merge <2-5>").run(|ctx: Ctx| async move {
                here!(ctx);
                if !flag(&ctx.bot, "allow_merging") {
                    ctx.send(no("Merging is off here.")).await?;
                    return Ok(());
                }
                let (gid, user, name) = me(&ctx).await?;
                let target: i64 = ctx.arg(0).and_then(|x| x.parse().ok()).unwrap_or(0);
                let st = store(&ctx.bot)?;
                let owned: Vec<Char> = st.owned_by(&gid, &user).into_iter().filter_map(|i| CATALOG.by_id.get(&i).cloned()).collect();
                let protected: HashSet<i64> = st.party(&gid, &user).into_values().collect();
                let Some(group) = merge_group(&owned, target, &protected) else {
                    ctx.send(no(format!("Use `{}merge <2-5>`. It takes five {}★ characters (not in your party) to make one new {target}★.", ctx.p(), (target - 1).max(1)))).await?;
                    return Ok(());
                };
                let free: Vec<Char> = CATALOG.by_stars.get(&target).cloned().unwrap_or_default().into_iter().filter(|c| st.owner(&gid, c.id).is_none()).collect();
                if free.is_empty() {
                    ctx.send(no(format!("Every {target}★ character already has an owner."))).await?;
                    return Ok(());
                }
                let names = group.iter().map(|c| format!("**{}**", c.name)).collect::<Vec<_>>().join(", ");
                let (bot, chat, g, u, n2) = (ctx.bot.clone(), ctx.msg.chat_id.clone(), gid.clone(), user.clone(), name.clone());
                let run: Box<dyn FnOnce() -> futures_like::BoxFut + Send> = Box::new(move || {
                    Box::pin(async move {
                        let Ok(st) = store(&bot) else { return };
                        if group.iter().any(|c| st.owner(&g, c.id).as_deref() != Some(&u)) {
                            let _ = bot.vector.send(&chat, &no("The merge fell through: you no longer own all five.")).await;
                            return;
                        }
                        let still: Vec<Char> = free.iter().filter(|c| st.owner(&g, c.id).is_none()).cloned().collect();
                        let Some(new) = (if still.is_empty() { &free } else { &still }).choose(&mut rand::thread_rng()).cloned() else { return };
                        for c in &group {
                            st.release(&g, c.id);
                        }
                        st.claim(&g, new.id, &u);
                        st.log(&g, &u, "merge", Some(new.id));
                        let from = group.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ");
                        let _ = send_card(&bot, &chat, &new, &format!("Merged from {from}"), &format!("New for {n2}")).await;
                    })
                });
                confirm(&ctx, "🧬 Merge", &format!("Merge {names} into a random **{target}★** character?"), &user, run).await?;
                Ok(())
            }),
            Command::new("divorce").alias("release").help("Release a character for coins: !divorce <name>").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, _) = me(&ctx).await?;
                let q = ctx.rest(0);
                let found = if q.is_empty() { vec![] } else { mine(&ctx.bot, &gid, &user, &q)? };
                let Some(c) = found.into_iter().next() else {
                    ctx.send(no("You don't have a character called that.")).await?;
                    return Ok(());
                };
                let value = VALUE[c.stars.clamp(0, 5) as usize];
                let (bot, chat, g, u, c2) = (ctx.bot.clone(), ctx.msg.chat_id.clone(), gid.clone(), user.clone(), c.clone());
                let run: Box<dyn FnOnce() -> futures_like::BoxFut + Send> = Box::new(move || {
                    Box::pin(async move {
                        let Ok(st) = store(&bot) else { return };
                        if st.owner(&g, c2.id).as_deref() != Some(&u) {
                            return;
                        }
                        st.release(&g, c2.id);
                        let coins = change(&bot, &g, &u, value, "release").await.ok().flatten().unwrap_or(0);
                        st.log(&g, &u, "release", Some(c2.id));
                        let _ = bot.vector.send(&chat, &ok(format!("**{}** is free again. You got **{}** ({} total).", c2.name, money(&bot, value), money(&bot, coins)))).await;
                    })
                });
                confirm(&ctx, "👋 Release", &format!("Release **{}** ({}) for **{}**?", c.name, stars(c.stars), money(&ctx.bot, value)), &user, run).await?;
                Ok(())
            }),
            Command::new("fdaily").alias("fabledaily").help("Daily coins (only when Vectiq's economy is off)").run(|ctx: Ctx| async move {
                here!(ctx);
                if economy(&ctx.bot) {
                    ctx.send(no(format!("Fable uses your wallet: `{0}daily` collects coins, `{0}bal` shows them.", ctx.p()))).await?;
                    return Ok(());
                }
                let (gid, user, name) = me(&ctx).await?;
                let st = store(&ctx.bot)?;
                let p = st.player(&gid, &user, &name);
                let t = now();
                let left = p.daily_at + 20.0 * 3600.0 - t;
                if left > 0.0 {
                    ctx.send(format!("⏳ Come back in **{}** for more.", wait(left))).await?;
                    return Ok(());
                }
                let amount = num(&ctx.bot, "daily_coins", 100.0) as i64;
                let coins = st.add_coins(&gid, &user, amount);
                st.update(&gid, &user, &[("daily_at", t)]);
                ctx.send(ok(format!("You got **{}**. You have {}.", money(&ctx.bot, amount), money(&ctx.bot, coins)))).await?;
                Ok(())
            }),
            Command::new("tu").alias("rolls").alias("status").help("Your rolls, claim and coins").run(|ctx: Ctx| async move {
                here!(ctx);
                let (gid, user, name) = me(&ctx).await?;
                let (p, left, w) = allowance(&ctx.bot, &gid, &user, &name)?;
                let per = num(&ctx.bot, "rolls_per_hour", 10.0) as i64;
                let ready_in = p.last_claim + num(&ctx.bot, "claim_cooldown_hours", 3.0) * 3600.0 - now();
                let renew = if w > 0.0 { format!(" · renew in {}", wait(w)) } else { String::new() };
                let mut fields = vec![
                    ("Rolls", format!("**{left}/{per}**{renew}"), true),
                    ("Claim", if ready_in <= 0.0 { "**ready**".to_string() } else { format!("in **{}**", wait(ready_in)) }, true),
                    ("Wallet", money(&ctx.bot, balance(&ctx.bot, &gid, &user).await?), true),
                    ("Characters", store(&ctx.bot)?.owned_by(&gid, &user).len().to_string(), true),
                ];
                if p.guarantee > 0 {
                    fields.push(("Next roll", format!("**{}★ or better**", p.guarantee), true));
                }
                view(&ctx, &format!("🎴 {name}"), "", &format!("{0}roll · {0}fshop", ctx.p()), &fields).await?;
                Ok(())
            }),
            Command::new("fshop").alias("fableshop").help("See what coins buy").run(|ctx: Ctx| async move {
                here!(ctx);
                if !flag(&ctx.bot, "allow_shop") {
                    ctx.send(no("The shop is closed.")).await?;
                    return Ok(());
                }
                let lines: Vec<String> = SHOP.iter().map(|(k, c, d)| format!("`{k}` · **{}** · {d}", money(&ctx.bot, *c))).collect();
                view(&ctx, "🛒 Fable shop", &lines.join("\n"), &format!("{0}fbuy <item> · coins come from {0}daily", ctx.p()), &[]).await?;
                Ok(())
            }),
            Command::new("fbuy").alias("fablebuy").help("Buy from the shop: !fbuy <item>").run(|ctx: Ctx| async move {
                here!(ctx);
                if !flag(&ctx.bot, "allow_shop") {
                    ctx.send(no("The shop is closed.")).await?;
                    return Ok(());
                }
                let (gid, user, name) = me(&ctx).await?;
                store(&ctx.bot)?.player(&gid, &user, &name);
                let item = ctx.arg(0).unwrap_or("").to_lowercase();
                let Some((_, cost, _)) = SHOP.iter().find(|s| s.0 == item) else {
                    ctx.send(no(format!("No such item. See `{}fshop`.", ctx.p()))).await?;
                    return Ok(());
                };
                let Some(left) = change(&ctx.bot, &gid, &user, -cost, &format!("buy-{item}")).await? else {
                    let have = balance(&ctx.bot, &gid, &user).await?;
                    ctx.send(no(format!("**{item}** costs **{}**; you have {}.", money(&ctx.bot, *cost), money(&ctx.bot, have)))).await?;
                    return Ok(());
                };
                let st = store(&ctx.bot)?;
                if item == "reset" {
                    st.update(&gid, &user, &[("rolls_used", 0.0), ("window_start", 0.0)]);
                } else {
                    st.update(&gid, &user, &[("guarantee", item[item.len() - 1..].parse::<f64>().unwrap_or(0.0))]);
                }
                ctx.send(ok(format!("Bought **{item}** for {}. You have {} left.", money(&ctx.bot, *cost), money(&ctx.bot, left)))).await?;
                Ok(())
            }),
            Command::new("fable").alias("gacha").help("How Fable works").run(|ctx: Ctx| async move {
                here!(ctx);
                let p = ctx.p().to_string();
                let hours = num(&ctx.bot, "claim_cooldown_hours", 3.0);
                let hours = if hours.fract() == 0.0 { format!("{}", hours as i64) } else { format!("{hours}") };
                let body = format!(
                    "Roll a character with `{p}roll`, then react {} (or `{p}claim`) to take it. {} rolls an hour, one claim every {hours}h.",
                    claim_emoji(&ctx.bot),
                    num(&ctx.bot, "rolls_per_hour", 10.0) as i64
                );
                let fields = [
                    ("Collect", format!("`{p}harem` · `{p}im <name>` · `{p}wish add <name>` · `{p}party`"), false),
                    ("Swap", format!("`{p}givechar` · `{p}trade` · `{p}steal` · `{p}merge <2-5>` · `{p}divorce <name>`"), false),
                    ("Coins", format!("`{p}tu` · `{p}fshop` · `{p}fbuy` · your wallet: `{p}bal`, `{p}daily`"), false),
                ];
                view(&ctx, "🎴 Fable", &body, "", &fields).await?;
                Ok(())
            }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Reaction { chat_id, community_id, message_id, emoji, by } = event else { return };
        if *by == bot.vector.npub() {
            return;
        }
        let pend = {
            let state = bot.state::<State>();
            let mut p = state.pending.lock().unwrap();
            match p.get(message_id) {
                Some((u, _, _)) if emoji == CONFIRM && u == by => p.remove(message_id),
                _ => None,
            }
        };
        if let Some((_, expires, run)) = pend {
            if now() <= expires {
                run().await;
            }
            return;
        }
        if *emoji != claim_emoji(bot) {
            return;
        }
        let Ok(st) = store(bot) else { return };
        let Some(roll) = st.roll(message_id) else { return };
        if !allowed(bot, community_id.as_deref().or(Some(&roll.guild)), chat_id).await {
            return;
        }
        st.player(&roll.guild, by, &bot.name_of(by).await);
        if let Err(e) = try_claim(bot, chat_id, &roll, by, false).await {
            tracing::warn!("Fable: {e:#}");
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Fable", "🎴", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let st = store(bot)?;
        let [players, owned, rolls, claims] = st.stats(gid);
        let mut sections = vec![json!({"type": "status", "items": [
            {"label": "Characters", "value": format!("{} in the pool", CATALOG.chars.len())},
            {"label": "Players", "value": players}, {"label": "Owned", "value": owned}, {"label": "Rolls", "value": rolls},
            {"label": "Claims", "value": claims}, {"label": "Rolls an hour", "value": num(bot, "rolls_per_hour", 10.0) as i64}]})];
        let err = bot.state::<State>().last_error.lock().unwrap().clone();
        if !err.is_empty() {
            sections.push(json!({"type": "text", "text": format!("Last problem: {err}")}));
        }
        let rows: Vec<Value> = st
            .recent(10)
            .into_iter()
            .map(|(at, what, cid)| {
                let c = cid.and_then(|i| CATALOG.by_id.get(&i));
                let when = chrono::DateTime::from_timestamp(at as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%b %d %H:%M").to_string()).unwrap_or_default();
                json!({"title": format!("{what}: {}", c.map(|c| c.name.as_str()).unwrap_or("?")), "detail": when, "tag": c.map(|c| star_run(c.stars)).unwrap_or_default()})
            })
            .collect();
        if !rows.is_empty() {
            sections.push(json!({"type": "list", "title": "Latest", "items": rows}));
        }
        Ok(json!({"title": "Fable", "refresh": 20, "sections": sections}))
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Fable)
}
