//! kitsune.db, the same file and tables as the Python module: per-person turns, rolling memory summaries,
//! her logged replies, the 👍/👎 votes on them, and which mode (text or video) each answer was.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS turns (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user TEXT NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL,
    channel TEXT, at REAL NOT NULL, compacted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS turns_by_user ON turns (user, compacted, id);
CREATE TABLE IF NOT EXISTS memories (
    user TEXT PRIMARY KEY, summary TEXT NOT NULL, turns_compacted INTEGER NOT NULL DEFAULT 0, updated_at REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS replies (
    message_id TEXT PRIMARY KEY, user TEXT NOT NULL, channel TEXT, prompt TEXT NOT NULL, reply TEXT NOT NULL,
    mood TEXT, at REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS feedback (
    message_id TEXT NOT NULL, rater TEXT NOT NULL, rating INTEGER NOT NULL, at REAL NOT NULL,
    PRIMARY KEY (message_id, rater)
);
CREATE TABLE IF NOT EXISTS reply_modes (message_id TEXT PRIMARY KEY, mode TEXT NOT NULL);
";

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// What the model sees for one person: their memory summary and their uncompacted turns.
pub struct Context {
    pub summary: String,
    pub turns: Vec<(String, String)>,
}

impl Context {
    pub fn exchanges(&self) -> usize {
        self.turns.iter().filter(|t| t.0 == "user").count()
    }
}

#[derive(Debug, PartialEq)]
pub struct Recent {
    pub prompt: String,
    pub mood: String,
    pub at: f64,
    pub mode: String,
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

    pub fn context(&self, user: &str) -> Context {
        let db = self.db();
        let summary = db
            .query_row("SELECT summary FROM memories WHERE user=?", [user], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default();
        let turns = db
            .prepare("SELECT role, content FROM turns WHERE user=? AND compacted=0 ORDER BY id")
            .and_then(|mut q| q.query_map([user], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        Context { summary, turns }
    }

    pub fn append(&self, user: &str, messages: &[(&str, &str)], channel: Option<&str>) {
        let t = now();
        let db = self.db();
        for (role, content) in messages {
            let _ = db.execute(
                "INSERT INTO turns (user, role, content, channel, at) VALUES (?,?,?,?,?)",
                params![user, role, content, channel, t],
            );
        }
    }

    /// (id, role, content) of the turns not yet folded into the memory.
    pub fn uncompacted(&self, user: &str) -> Vec<(i64, String, String)> {
        self.db()
            .prepare("SELECT id, role, content FROM turns WHERE user=? AND compacted=0 ORDER BY id")
            .and_then(|mut q| q.query_map([user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
            .unwrap_or_default()
    }

    /// Store the new summary and mark turns up to `up_to` as compacted. Returns how many were.
    pub fn compact(&self, user: &str, summary: &str, up_to: i64) -> usize {
        let db = self.db();
        let n = db
            .execute("UPDATE turns SET compacted=1 WHERE user=? AND compacted=0 AND id<=?", params![user, up_to])
            .unwrap_or(0);
        let _ = db.execute(
            "INSERT INTO memories (user, summary, turns_compacted, updated_at) VALUES (?,?,?,?) \
             ON CONFLICT(user) DO UPDATE SET summary=excluded.summary, \
             turns_compacted=memories.turns_compacted+excluded.turns_compacted, updated_at=excluded.updated_at",
            params![user, summary, n as i64, now()],
        );
        n
    }

    pub fn memory(&self, user: &str) -> String {
        self.context(user).summary
    }

    /// Clear someone's context and memory (their reply and vote logs are kept).
    pub fn forget(&self, user: &str) -> usize {
        let db = self.db();
        db.execute("DELETE FROM turns WHERE user=?", [user]).unwrap_or(0)
            + db.execute("DELETE FROM memories WHERE user=?", [user]).unwrap_or(0)
    }

    pub fn forget_all(&self) {
        let _ = self.db().execute_batch("DELETE FROM turns; DELETE FROM memories;");
    }

    pub fn log_reply(&self, message_id: &str, user: &str, prompt: &str, reply: &str, mood: &str, channel: &str) {
        let _ = self.db().execute(
            "INSERT OR REPLACE INTO replies VALUES (?,?,?,?,?,?,?)",
            params![message_id, user, channel, prompt, reply, mood, now()],
        );
    }

    /// What she said in a logged reply (for when someone replies to it).
    pub fn reply_text(&self, message_id: &str) -> Option<String> {
        self.db()
            .query_row("SELECT reply FROM replies WHERE message_id=?", [message_id], |r| r.get(0))
            .optional()
            .ok()?
    }

    /// A 👍 (+1) or 👎 (-1), only on her logged replies; a rater's latest vote wins.
    pub fn rate(&self, message_id: &str, rater: &str, rating: i64) -> bool {
        let db = self.db();
        let known = db.query_row("SELECT 1 FROM replies WHERE message_id=?", [message_id], |_| Ok(())).optional();
        if !matches!(known, Ok(Some(()))) {
            return false;
        }
        db.execute("INSERT OR REPLACE INTO feedback VALUES (?,?,?,?)", params![message_id, rater, rating, now()])
            .is_ok()
    }

    pub fn unrate(&self, message_id: &str, rater: &str, rating: i64) {
        let _ = self.db().execute(
            "DELETE FROM feedback WHERE message_id=? AND rater=? AND rating=?",
            params![message_id, rater, rating],
        );
    }

    pub fn set_mode(&self, message_id: &str, mode: &str) {
        let _ = self.db().execute("INSERT OR REPLACE INTO reply_modes VALUES (?, ?)", params![message_id, mode]);
    }

    pub fn mode(&self, message_id: &str) -> Option<String> {
        self.db()
            .query_row("SELECT mode FROM reply_modes WHERE message_id=?", [message_id], |r| r.get(0))
            .optional()
            .ok()?
    }

    pub fn stats(&self) -> Value {
        let db = self.db();
        let one = |q: &str| db.query_row(q, [], |r| r.get::<_, Option<i64>>(0)).ok().flatten().unwrap_or(0);
        json!({
            "people": one("SELECT COUNT(DISTINCT user) FROM turns"),
            "text": one("SELECT COUNT(*) FROM reply_modes WHERE mode='text'"),
            "video": one("SELECT COUNT(*) FROM reply_modes WHERE mode='video'"),
            "up": one("SELECT COUNT(*) FROM feedback WHERE rating>0"),
            "down": one("SELECT COUNT(*) FROM feedback WHERE rating<0"),
        })
    }

    pub fn recent(&self, n: usize) -> Vec<Recent> {
        self.db()
            .prepare(
                "SELECT r.prompt, r.mood, r.at, m.mode, COALESCE((SELECT SUM(rating) FROM feedback f \
                 WHERE f.message_id=r.message_id), 0) FROM replies r JOIN reply_modes m USING (message_id) \
                 ORDER BY r.at DESC LIMIT ?",
            )
            .and_then(|mut q| {
                q.query_map([n as i64], |r| {
                    Ok(Recent {
                        prompt: r.get(0)?,
                        mood: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        at: r.get(2)?,
                        mode: r.get(3)?,
                        score: r.get(4)?,
                    })
                })?
                .collect()
            })
            .unwrap_or_default()
    }
}
