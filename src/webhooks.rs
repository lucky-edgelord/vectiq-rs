//! The webhook store shared with the Python SDK's `vector.ext.webhooks` (`<data_dir>/webhooks.db` or
//! `$WEBHOOKS_DB`): tokens are stored hashed and shown once, at creation.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq)]
pub struct Webhook {
    pub id: String,
    pub name: String,
    pub channel_id: String,
    pub community_id: Option<String>,
    pub created_by: Option<String>,
    pub created_at: i64,
}

pub struct Store {
    db: Mutex<Connection>,
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

const COLS: &str = "id, name, channel_id, community_id, created_by, created_at";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Webhook> {
    Ok(Webhook {
        id: r.get(0)?,
        name: r.get(1)?,
        channel_id: r.get(2)?,
        community_id: r.get(3)?,
        created_by: r.get(4)?,
        created_at: r.get(5)?,
    })
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS webhooks (
                id TEXT PRIMARY KEY, token_hash TEXT NOT NULL, name TEXT NOT NULL, channel_id TEXT NOT NULL,
                community_id TEXT, created_by TEXT, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS messages (
                message_id TEXT PRIMARY KEY, webhook_id TEXT NOT NULL, channel_id TEXT NOT NULL);",
        )?;
        Ok(Store { db: Mutex::new(db) })
    }

    /// Make a webhook; returns it with its secret token (only available now).
    pub fn create(
        &self,
        name: &str,
        channel_id: &str,
        community_id: Option<&str>,
        by: Option<&str>,
    ) -> anyhow::Result<(Webhook, String)> {
        use base64::Engine;
        use rand::Rng;
        // 19 digits, so tools expecting Discord-shaped ids accept it
        let id = (rand::thread_rng().gen_range(0..10u64.pow(18)) + 10u64.pow(18)).to_string();
        let mut raw = [0u8; 48];
        rand::thread_rng().fill(&mut raw[..]);
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        let name: String = name.chars().take(80).collect();
        let name = if name.is_empty() { "webhook".to_string() } else { name };
        let now = crate::util::now();
        self.db.lock().unwrap().execute(
            "INSERT INTO webhooks VALUES (?,?,?,?,?,?,?)",
            params![id, hash(&token), name, channel_id, community_id, by, now],
        )?;
        let w = Webhook {
            id,
            name,
            channel_id: channel_id.into(),
            community_id: community_id.map(String::from),
            created_by: by.map(String::from),
            created_at: now,
        };
        Ok((w, token))
    }

    pub fn verify(&self, id: &str, token: &str) -> Option<Webhook> {
        let db = self.db.lock().unwrap();
        let (w, h): (Webhook, String) = db
            .query_row(&format!("SELECT {COLS}, token_hash FROM webhooks WHERE id=?"), [id], |r| {
                Ok((row(r)?, r.get(6)?))
            })
            .optional()
            .ok()??;
        // constant-time compare of the hashes
        let (a, b) = (h.as_bytes(), hash(token).into_bytes());
        (a.len() == b.len() && a.iter().zip(&b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0).then_some(w)
    }

    pub fn get(&self, id: &str) -> Option<Webhook> {
        self.db
            .lock()
            .unwrap()
            .query_row(&format!("SELECT {COLS} FROM webhooks WHERE id=?"), [id], row)
            .optional()
            .ok()?
    }

    pub fn list(&self, channel_id: Option<&str>, community_id: Option<&str>) -> Vec<Webhook> {
        let db = self.db.lock().unwrap();
        let mut q = format!("SELECT {COLS} FROM webhooks");
        let mut cond = vec![];
        let mut args: Vec<String> = vec![];
        if let Some(c) = channel_id {
            cond.push("channel_id=?");
            args.push(c.into());
        }
        if let Some(c) = community_id {
            cond.push("community_id=?");
            args.push(c.into());
        }
        if !cond.is_empty() {
            q += &format!(" WHERE {}", cond.join(" AND "));
        }
        q += " ORDER BY created_at";
        let Ok(mut st) = db.prepare(&q) else { return vec![] };
        st.query_map(rusqlite::params_from_iter(args.iter()), row).map(|it| it.flatten().collect()).unwrap_or_default()
    }

    pub fn delete(&self, id: &str) -> bool {
        let db = self.db.lock().unwrap();
        let n = db.execute("DELETE FROM webhooks WHERE id=?", [id]).unwrap_or(0);
        let _ = db.execute("DELETE FROM messages WHERE webhook_id=?", [id]);
        n > 0
    }

    pub fn add_message(&self, message_id: &str, webhook_id: &str, channel_id: &str) {
        let _ = self
            .db
            .lock()
            .unwrap()
            .execute("INSERT OR REPLACE INTO messages VALUES (?,?,?)", params![message_id, webhook_id, channel_id]);
    }

    pub fn message_channel(&self, message_id: &str, webhook_id: &str) -> Option<String> {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT channel_id FROM messages WHERE message_id=? AND webhook_id=?",
                [message_id, webhook_id],
                |r| r.get(0),
            )
            .optional()
            .ok()?
    }
}

impl Store {
    pub fn rename(&self, id: &str, name: &str) {
        let name: String = name.chars().take(80).collect();
        let _ = self.db.lock().unwrap().execute("UPDATE webhooks SET name=? WHERE id=?", params![name, id]);
    }

    pub fn drop_message(&self, message_id: &str) {
        let _ = self.db.lock().unwrap().execute("DELETE FROM messages WHERE message_id=?", [message_id]);
    }
}

pub fn url(base: &str, id: &str, token: &str) -> String {
    format!("{}/api/webhooks/{id}/{token}", base.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn create_verify_delete() {
        let p = std::env::temp_dir().join(format!("vq-wh-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let s = super::Store::open(&p).unwrap();
        let (w, token) = s.create("ci", "ch1", Some("g1"), None).unwrap();
        assert_eq!(w.id.len(), 19);
        assert!(s.verify(&w.id, &token).is_some());
        assert!(s.verify(&w.id, "nope").is_none());
        assert_eq!(s.list(Some("ch1"), None).len(), 1);
        assert!(s.delete(&w.id));
        assert!(s.get(&w.id).is_none());
    }
}
