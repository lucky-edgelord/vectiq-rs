//! Vectoria's mind: an Ollama model with Ollama's web search and fetch, her notes on the Vector SDKs and
//! WebXDC, and a memory of each person (vectoria.db, the same tables as the Python module).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const MODE_VIDEO: &str =
    "How you answer now: your reply is spoken aloud by a retro synthesizer voice and shown as subtitles in a \
short video, so keep it SHORT: two plain sentences, three at the very most, under about 40 words in total. \
No markdown, no lists, no emoji, no code blocks, no stage directions. Spell out the key idea in words, for \
example say \"call sendUpdate with a payload\" instead of reading code. If someone needs actual code, say \
in a sentence what it does and tell them to ask with {prefix}vec for the snippet as text.";
pub const MODE_TEXT: &str =
    "How you answer now: your reply is posted as a chat message. Be clear and to the point: usually a few \
sentences, at most about 150 words unless they ask for more. Markdown is fine, and put code in fenced code \
blocks, short and correct. No stage directions.";

pub const COMPACT_PROMPT: &str = "You maintain Vectoria's long-term memory of one person she chats with.
Rewrite the memory below so it also covers the new conversation. Keep: the person's name and how they like to be
addressed, what they are building (bots, Mini Apps, languages, SDKs), their skill level, problems they hit and
how they were solved, promises Vectoria made, and anything unresolved. Drop small talk. Write in third person
about \"{name}\", as short notes, at most 150 words. Reply with the memory only.

Current memory:
{summary}

New conversation:
{transcript}";

pub fn tools() -> Value {
    json!([
        {"type": "function", "function": {
            "name": "web_search",
            "description": "Search the web for current information, docs, GitHub repos or API references.",
            "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}}},
        {"type": "function", "function": {
            "name": "web_fetch",
            "description": "Fetch one web page by URL and return its text (use after web_search, or for a given link).",
            "parameters": {"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]}}},
    ])
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// A JSON POST. Errors read like Python's (`<url> returned 500: ...`, `can't reach <url>: ...`).
pub async fn post_json(url: &str, body: &Value, key: &str, secs: u64) -> anyhow::Result<Value> {
    let client = vector_sdk::net::build_http_client(Duration::from_secs(secs)).map_err(|e| anyhow::anyhow!(e))?;
    let mut req = client.post(url).header("content-type", "application/json");
    if !key.is_empty() {
        req = req.header("authorization", format!("Bearer {key}"));
    }
    let r = req.body(body.to_string()).send().await.map_err(|e| anyhow::anyhow!("can't reach {url}: {e}"))?;
    let code = r.status().as_u16();
    let text = r.text().await.map_err(|e| anyhow::anyhow!("can't reach {url}: {e}"))?;
    if code >= 400 {
        anyhow::bail!("{url} returned {code}: {}", cut(&text, 200));
    }
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("can't reach {url}: {e}"))
}

// -- her notes ----------------------------------------------------------------------------------------------

const STOP: &str =
    "a an and are as at be but by can do does for from has have how i if in is it its me my of on or so that the \
their then there this to up use using was we what when where which who why will with you your about would \
could should please tell explain";

fn stem(w: &str) -> String {
    for end in ["ing", "ed", "es", "s"] {
        if w.ends_with(end) && w.len() - end.len() >= 3 {
            return w[..w.len() - end.len()].to_string();
        }
    }
    w.to_string()
}

/// Python's `[A-Z]?[a-z]+|[A-Z]+(?![a-z])|\d+` over one ASCII token.
fn camel(tok: &str) -> Vec<String> {
    let c: Vec<char> = tok.chars().collect();
    let (mut out, mut i) = (vec![], 0);
    let lower = |i: usize| c.get(i).is_some_and(|x| x.is_ascii_lowercase());
    let upper = |i: usize| c.get(i).is_some_and(|x| x.is_ascii_uppercase());
    while i < c.len() {
        if lower(i) || (upper(i) && lower(i + 1)) {
            let start = i;
            i += 1;
            while lower(i) {
                i += 1;
            }
            out.push(c[start..i].iter().collect());
        } else if upper(i) {
            let start = i;
            while upper(i) {
                i += 1;
            }
            if lower(i) {
                i -= 1; // the last capital starts the next word
            }
            out.push(c[start..i].iter().collect());
        } else if c[i].is_ascii_digit() {
            let start = i;
            while c.get(i).is_some_and(|x| x.is_ascii_digit()) {
                i += 1;
            }
            out.push(c[start..i].iter().collect());
        } else {
            i += 1;
        }
    }
    out
}

/// Search words: lowercased, plurals and -ed/-ing dropped, camelCase names also split.
pub fn words(text: &str) -> HashSet<String> {
    let stop: HashSet<&str> = STOP.split_whitespace().collect();
    let mut out = HashSet::new();
    let word = Regex::new(r"[A-Za-z0-9_]+").expect("valid");
    for tok in word.find_iter(text).map(|m| m.as_str()) {
        let low = tok.to_lowercase();
        let mut parts: HashSet<String> = camel(tok).into_iter().map(|p| p.to_lowercase()).collect();
        parts.insert(low.clone());
        parts.extend(low.split('_').map(str::to_string));
        for p in parts {
            if !p.is_empty() && !stop.contains(p.as_str()) && p.chars().count() > 1 {
                out.insert(stem(&p));
            }
        }
    }
    out
}

pub struct Notes {
    chunks: Vec<(String, String, HashSet<String>, HashSet<String>)>,
}

pub const NOTE_FILES: [(&str, &str); 5] = [
    ("kb_vector_miniapps.md", include_str!("../../../../assets/vectoria/kb_vector_miniapps.md")),
    ("kb_vector_platform.md", include_str!("../../../../assets/vectoria/kb_vector_platform.md")),
    ("kb_vector_sdk_py.md", include_str!("../../../../assets/vectoria/kb_vector_sdk_py.md")),
    ("kb_vector_sdk_rust.md", include_str!("../../../../assets/vectoria/kb_vector_sdk_rust.md")),
    ("kb_webxdc.md", include_str!("../../../../assets/vectoria/kb_webxdc.md")),
];

impl Notes {
    pub fn new(files: &[(&str, &str)]) -> Notes {
        let mut chunks = vec![];
        for (_, text) in files {
            // re.split(r"(?m)^# ", text)
            let mut blocks = vec![String::new()];
            for line in text.split_inclusive('\n') {
                if let Some(rest) = line.strip_prefix("# ") {
                    blocks.push(rest.to_string());
                } else {
                    blocks.last_mut().expect("one").push_str(line);
                }
            }
            for block in blocks {
                let block = block.trim();
                let (title, body) = block.split_once('\n').unwrap_or((block, ""));
                if !title.is_empty() {
                    let (title, body) = (title.trim().to_string(), body.trim().to_string());
                    let all = words(&format!("{title} {body}"));
                    let tw = words(&title);
                    chunks.push((title, body, all, tw));
                }
            }
        }
        Notes { chunks }
    }

    /// The best-matching notes for a question (at most `k`, within `max_chars`).
    pub fn context(&self, question: &str, k: usize, max_chars: usize) -> String {
        let q = words(question);
        let mut scored: Vec<(usize, &str, &str)> = self
            .chunks
            .iter()
            .map(|(t, b, w, tw)| (q.intersection(w).count() + 2 * q.intersection(tw).count(), t.as_str(), b.as_str()))
            .collect();
        scored.sort_by_key(|s| std::cmp::Reverse(s.0));
        let (mut out, mut used) = (vec![], 0);
        for (score, title, body) in scored.into_iter().take(k) {
            if score < 2 {
                break;
            }
            let piece = cut(&format!("[{title}]\n{body}"), max_chars.saturating_sub(used));
            if !piece.is_empty() {
                used += piece.chars().count();
                out.push(piece);
            }
        }
        out.join("\n\n")
    }
}

// -- memory -------------------------------------------------------------------------------------------------

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS turns (
    id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL,
    channel TEXT, at REAL NOT NULL, compacted INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS turns_by_user ON turns (user, compacted, id);
CREATE TABLE IF NOT EXISTS memories (user TEXT PRIMARY KEY, summary TEXT NOT NULL, updated_at REAL NOT NULL);
CREATE TABLE IF NOT EXISTS replies (
    message_id TEXT PRIMARY KEY, user TEXT NOT NULL, channel TEXT, prompt TEXT NOT NULL, reply TEXT NOT NULL,
    mode TEXT NOT NULL, at REAL NOT NULL);
CREATE TABLE IF NOT EXISTS feedback (
    message_id TEXT NOT NULL, rater TEXT NOT NULL, rating INTEGER NOT NULL, at REAL NOT NULL,
    PRIMARY KEY (message_id, rater));
";

use crate::modules::market::kitsune::store::now;

#[derive(Debug)]
pub struct Recent {
    pub prompt: String,
    pub mode: String,
    pub at: f64,
    pub score: i64,
}

pub struct Store {
    db: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Store> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let db = Connection::open(path)?;
        db.execute_batch(SCHEMA)?;
        Ok(Store { db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// (memory, uncompacted turns as (role, content)).
    pub fn context(&self, user: &str) -> (String, Vec<(String, String)>) {
        let db = self.db();
        let memo = db
            .query_row("SELECT summary FROM memories WHERE user=?", [user], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default();
        let turns = db
            .prepare("SELECT role, content FROM turns WHERE user=? AND compacted=0 ORDER BY id")
            .and_then(|mut q| q.query_map([user], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        (memo, turns)
    }

    pub fn append(&self, user: &str, question: &str, answer: &str, channel: &str) {
        let (db, t) = (self.db(), now());
        for (role, content) in [("user", question), ("assistant", answer)] {
            let _ = db.execute(
                "INSERT INTO turns (user, role, content, channel, at) VALUES (?,?,?,?,?)",
                params![user, role, content, channel, t],
            );
        }
    }

    pub fn uncompacted(&self, user: &str) -> Vec<(i64, String, String)> {
        self.db()
            .prepare("SELECT id, role, content FROM turns WHERE user=? AND compacted=0 ORDER BY id")
            .and_then(|mut q| q.query_map([user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
            .unwrap_or_default()
    }

    pub fn compact(&self, user: &str, summary: &str, up_to: i64) -> usize {
        let db = self.db();
        let n = db
            .execute("UPDATE turns SET compacted=1 WHERE user=? AND compacted=0 AND id<=?", params![user, up_to])
            .unwrap_or(0);
        let _ = db.execute(
            "INSERT INTO memories VALUES (?,?,?) ON CONFLICT(user) DO UPDATE SET summary=excluded.summary, \
             updated_at=excluded.updated_at",
            params![user, summary, now()],
        );
        n
    }

    pub fn memory(&self, user: &str) -> String {
        self.context(user).0
    }

    pub fn forget(&self, user: &str) -> usize {
        let db = self.db();
        db.execute("DELETE FROM turns WHERE user=?", [user]).unwrap_or(0)
            + db.execute("DELETE FROM memories WHERE user=?", [user]).unwrap_or(0)
    }

    pub fn forget_all(&self) {
        let _ = self.db().execute_batch("DELETE FROM turns; DELETE FROM memories;");
    }

    pub fn log_reply(&self, message_id: &str, user: &str, prompt: &str, reply: &str, mode: &str, channel: &str) {
        let _ = self.db().execute(
            "INSERT OR REPLACE INTO replies VALUES (?,?,?,?,?,?,?)",
            params![message_id, user, channel, prompt, reply, mode, now()],
        );
    }

    pub fn reply_mode(&self, message_id: &str) -> Option<String> {
        self.db()
            .query_row("SELECT mode FROM replies WHERE message_id=?", [message_id], |r| r.get(0))
            .optional()
            .ok()?
    }

    pub fn rate(&self, message_id: &str, rater: &str, rating: i64) -> bool {
        if self.reply_mode(message_id).is_none() {
            return false;
        }
        self.db()
            .execute("INSERT OR REPLACE INTO feedback VALUES (?,?,?,?)", params![message_id, rater, rating, now()])
            .is_ok()
    }

    pub fn unrate(&self, message_id: &str, rater: &str, rating: i64) {
        let _ = self.db().execute(
            "DELETE FROM feedback WHERE message_id=? AND rater=? AND rating=?",
            params![message_id, rater, rating],
        );
    }

    pub fn stats(&self) -> Value {
        let db = self.db();
        let one = |q: &str| db.query_row(q, [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().unwrap_or(0);
        json!({
            "people": one("SELECT COUNT(DISTINCT user) FROM turns"),
            "text": one("SELECT COUNT(*) FROM replies WHERE mode='text'"),
            "video": one("SELECT COUNT(*) FROM replies WHERE mode='video'"),
            "up": one("SELECT COUNT(*) FROM feedback WHERE rating>0"),
            "down": one("SELECT COUNT(*) FROM feedback WHERE rating<0"),
        })
    }

    pub fn recent(&self, n: usize) -> Vec<Recent> {
        self.db()
            .prepare(
                "SELECT r.prompt, r.mode, r.at, COALESCE(SUM(f.rating), 0) FROM replies r LEFT JOIN feedback f \
                 USING (message_id) GROUP BY r.message_id ORDER BY r.at DESC LIMIT ?",
            )
            .and_then(|mut q| {
                q.query_map([n as i64], |r| {
                    Ok(Recent { prompt: r.get(0)?, mode: r.get(1)?, at: r.get(2)?, score: r.get(3)? })
                })?
                .collect()
            })
            .unwrap_or_default()
    }
}

// -- thinking -----------------------------------------------------------------------------------------------

pub struct Settings {
    pub host: String,
    pub model: String,
    pub key: String,
    pub web: bool,
    pub notes: bool,
    pub compact_after: usize,
    pub keep_recent: usize,
    /// Where web_search and web_fetch live (Ollama's hosted web API).
    pub web_api: String,
}

const MAX_TOOL_STEPS: usize = 4;

/// The model, with up to four rounds of web tools; the last round has none, so she answers with what she found.
pub async fn chat(s: &Settings, messages: Vec<Value>, tools: bool) -> anyhow::Result<String> {
    let mut convo = messages;
    let use_tools = tools && s.web && !s.key.is_empty();
    let think = Regex::new(r"(?s)<think>.*?</think>").expect("valid");
    for step in 0..=MAX_TOOL_STEPS {
        let mut body = json!({"model": s.model, "messages": convo, "stream": false});
        let offered = use_tools && step < MAX_TOOL_STEPS;
        if offered {
            body["tools"] = tools_json();
        }
        let msg = post_json(&format!("{}/api/chat", s.host), &body, &s.key, 180).await?["message"].clone();
        let calls = msg["tool_calls"].as_array().cloned().unwrap_or_default();
        if calls.is_empty() || !offered {
            let content = match &msg["content"] {
                Value::String(t) => t.clone(),
                Value::Null => String::new(),
                v => v.to_string(),
            };
            return Ok(think.replace_all(&content, "").trim().to_string());
        }
        convo.push(json!({"role": "assistant", "content": msg.get("content").cloned().unwrap_or(json!("")), "tool_calls": calls}));
        for call in &calls {
            let f = &call["function"];
            let name = f["name"].as_str().unwrap_or("").to_string();
            let content = tool(s, &name, &f["arguments"]).await;
            convo.push(json!({"role": "tool", "tool_name": name, "content": content}));
        }
    }
    Ok(String::new())
}

fn tools_json() -> Value {
    tools()
}

/// Ollama's hosted web_search / web_fetch. Failures go back to the model as text.
pub async fn tool(s: &Settings, name: &str, args: &Value) -> String {
    let args = match args {
        Value::String(t) => serde_json::from_str(if t.is_empty() { "{}" } else { t }).unwrap_or(json!({})),
        Value::Object(_) => args.clone(),
        _ => json!({}),
    };
    let text = |v: &Value| match v {
        Value::String(t) => t.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    let api = s.web_api.trim_end_matches('/');
    match name {
        "web_search" => {
            let body = json!({"query": text(&args["query"]), "max_results": 5});
            match post_json(&format!("{api}/api/web_search"), &body, &s.key, 30).await {
                Ok(d) => {
                    let hits: Vec<String> = d["results"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(5)
                        .map(|h| {
                            format!("{}\n{}\n{}", text(&h["title"]), text(&h["url"]), cut(&text(&h["content"]), 1000))
                        })
                        .collect();
                    if hits.is_empty() {
                        "no results".into()
                    } else {
                        hits.join("\n\n")
                    }
                }
                Err(e) => format!("tool error: {e}"),
            }
        }
        "web_fetch" => {
            match post_json(&format!("{api}/api/web_fetch"), &json!({"url": text(&args["url"])}), &s.key, 30).await {
                Ok(d) => {
                    let page = format!("{}\n{}", text(&d["title"]), cut(&text(&d["content"]), 5000)).trim().to_string();
                    if page.is_empty() {
                        "empty page".into()
                    } else {
                        page
                    }
                }
                Err(e) => format!("tool error: {e}"),
            }
        }
        _ => format!("unknown tool {name}"),
    }
}
