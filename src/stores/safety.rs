//! Tickets and the image guard's blocklist (Python `stores/tickets.py`, `stores/safety.py`).

use serde_json::Value;

use crate::db::{i, opt_i, s, Db, Row};
use crate::p;
use crate::util::now;

#[derive(Clone, Debug, PartialEq)]
pub struct Ticket {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: Option<String>,
    pub user_id: String,
    pub subject: String,
    pub status: String,
    pub claimed_by: Option<String>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

fn opt_s(r: &Row, k: &str) -> Option<String> {
    Some(s(r, k)).filter(|v| !v.is_empty())
}

fn ticket(r: &Row) -> Ticket {
    Ticket {
        id: i(r, "id"),
        guild_id: s(r, "guild_id"),
        channel_id: opt_s(r, "channel_id"),
        user_id: s(r, "user_id"),
        subject: s(r, "subject"),
        status: s(r, "status"),
        claimed_by: opt_s(r, "claimed_by"),
        created_at: i(r, "created_at"),
        closed_at: opt_i(r, "closed_at"),
    }
}

#[derive(Clone)]
pub struct Tickets {
    pub(crate) db: Db,
}

impl Tickets {
    pub async fn open_count(&self, gid: &str, uid: &str) -> anyhow::Result<i64> {
        let v = self
            .db
            .scalar(
                "SELECT COUNT(*) FROM tickets WHERE guild_id=? AND user_id=? AND status='open'",
                p![gid, uid],
                Value::from(0),
            )
            .await?;
        Ok(v.as_i64().unwrap_or(0))
    }
    pub async fn create(&self, gid: &str, uid: &str, subject: &str) -> anyhow::Result<Ticket> {
        let t = now();
        let id = self
            .db
            .insert(
                "INSERT INTO tickets (guild_id,user_id,subject,created_at) VALUES (?,?,?,?)",
                p![gid, uid, subject, t],
            )
            .await?;
        Ok(Ticket {
            id,
            guild_id: gid.into(),
            channel_id: None,
            user_id: uid.into(),
            subject: subject.into(),
            status: "open".into(),
            claimed_by: None,
            created_at: t,
            closed_at: None,
        })
    }
    pub async fn set_channel(&self, id: i64, channel: &str) -> anyhow::Result<()> {
        self.db.execute("UPDATE tickets SET channel_id=? WHERE id=?", p![channel, id]).await?;
        Ok(())
    }
    pub async fn get(&self, id: i64) -> anyhow::Result<Option<Ticket>> {
        Ok(self.db.one("SELECT * FROM tickets WHERE id=?", p![id]).await?.as_ref().map(ticket))
    }
    pub async fn by_channel(&self, channel: &str) -> anyhow::Result<Option<Ticket>> {
        Ok(self.db.one("SELECT * FROM tickets WHERE channel_id=?", p![channel]).await?.as_ref().map(ticket))
    }
    pub async fn claim(&self, id: i64, staff: &str) -> anyhow::Result<bool> {
        let n = self
            .db
            .execute(
                "UPDATE tickets SET claimed_by=? WHERE id=? AND status='open' AND claimed_by IS NULL",
                p![staff, id],
            )
            .await?;
        Ok(n > 0)
    }
    pub async fn close(&self, id: i64, closer: &str) -> anyhow::Result<bool> {
        let n = self
            .db
            .execute(
                "UPDATE tickets SET status='closed', closed_at=?, closed_by=? WHERE id=? AND status='open'",
                p![now(), closer, id],
            )
            .await?;
        Ok(n > 0)
    }
    pub async fn log(&self, id: i64, author: &str, content: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO ticket_messages (ticket_id,author_id,content,sent_at) VALUES (?,?,?,?)",
                p![id, author, content, now()],
            )
            .await?;
        Ok(())
    }
    pub async fn transcript(&self, id: i64) -> anyhow::Result<Vec<Row>> {
        self.db
            .all("SELECT author_id, content, sent_at FROM ticket_messages WHERE ticket_id=? ORDER BY id", p![id])
            .await
    }
    pub async fn recent(&self, gid: &str, status: Option<&str>, limit: i64) -> anyhow::Result<Vec<Ticket>> {
        let rows = match status {
            Some(st) => {
                self.db
                    .all(
                        "SELECT * FROM tickets WHERE guild_id=? AND status=? ORDER BY id DESC LIMIT ?",
                        p![gid, st, limit],
                    )
                    .await?
            }
            None => {
                self.db.all("SELECT * FROM tickets WHERE guild_id=? ORDER BY id DESC LIMIT ?", p![gid, limit]).await?
            }
        };
        Ok(rows.iter().map(ticket).collect())
    }
    pub async fn message_count(&self, id: i64) -> anyhow::Result<i64> {
        Ok(self
            .db
            .scalar("SELECT COUNT(*) FROM ticket_messages WHERE ticket_id=?", p![id], Value::from(0))
            .await?
            .as_i64()
            .unwrap_or(0))
    }
    pub async fn open_tickets(&self, gid: &str) -> anyhow::Result<Vec<Ticket>> {
        Ok(self
            .db
            .all("SELECT * FROM tickets WHERE guild_id=? AND status='open' ORDER BY id", p![gid])
            .await?
            .iter()
            .map(ticket)
            .collect())
    }
}

/// Differing bits between two hex hashes.
pub fn hamming(a: &str, b: &str) -> u32 {
    match (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) {
        (Ok(x), Ok(y)) => (x ^ y).count_ones(),
        _ => u32::MAX,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub id: i64,
    pub note: String,
    pub distance: u32,
}

#[derive(Clone)]
pub struct ImageBlocks {
    pub(crate) db: Db,
}

impl ImageBlocks {
    pub async fn add(&self, gid: &str, hash: &str, note: &str, by: &str) -> anyhow::Result<i64> {
        let note: String = note.chars().take(200).collect();
        self.db
            .execute(
                "INSERT OR IGNORE INTO image_blocks (guild_id,hash,note,by_id,at) VALUES (?,?,?,?,?)",
                p![gid, hash, note, by, now()],
            )
            .await?;
        Ok(self
            .db
            .scalar("SELECT id FROM image_blocks WHERE guild_id=? AND hash=?", p![gid, hash], Value::from(0))
            .await?
            .as_i64()
            .unwrap_or(0))
    }
    pub async fn remove(&self, gid: &str, id: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM image_blocks WHERE guild_id=? AND id=?", p![gid, id]).await? > 0)
    }
    pub async fn list(&self, gid: &str) -> anyhow::Result<Vec<Row>> {
        self.db.all("SELECT * FROM image_blocks WHERE guild_id=? ORDER BY id DESC", p![gid]).await
    }
    /// The closest blocked picture within `distance` differing bits.
    pub async fn matches(&self, gid: &str, hash: &str, distance: u32) -> anyhow::Result<Option<Match>> {
        let mut best: Option<Match> = None;
        for r in self.db.all("SELECT id, hash, note FROM image_blocks WHERE guild_id=?", p![gid]).await? {
            let d = hamming(&s(&r, "hash"), hash);
            if d <= distance && best.as_ref().is_none_or(|b| d < b.distance) {
                best = Some(Match { id: i(&r, "id"), note: s(&r, "note"), distance: d });
            }
        }
        Ok(best)
    }
}

/// Stream and video alert feeds, and the items already announced (Python `NotifyStore`).
#[derive(Clone)]
pub struct Notify {
    pub(crate) db: Db,
}

impl Notify {
    #[allow(clippy::too_many_arguments)]
    pub async fn add(
        &self,
        gid: &str,
        kind: &str,
        source: &str,
        channel: &str,
        message: &str,
        role: &str,
        by: &str,
    ) -> anyhow::Result<i64> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO notify_feeds (guild_id,kind,source,channel_id,message,role,by_id,at) VALUES (?,?,?,?,?,?,?,?)",
                p![gid, kind, source, channel, message, role, by, now()],
            )
            .await?;
        let v = self
            .db
            .scalar(
                "SELECT id FROM notify_feeds WHERE guild_id=? AND kind=? AND source=? AND channel_id=?",
                p![gid, kind, source, channel],
                Value::from(0),
            )
            .await?;
        Ok(v.as_i64().unwrap_or(0))
    }
    pub async fn remove(&self, gid: &str, id: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM notify_feeds WHERE guild_id=? AND id=?", p![gid, id]).await? > 0)
    }
    pub async fn feeds(&self, gid: Option<&str>) -> anyhow::Result<Vec<Row>> {
        match gid {
            None => self.db.all("SELECT * FROM notify_feeds ORDER BY id", p![]).await,
            Some(g) => self.db.all("SELECT * FROM notify_feeds WHERE guild_id=? ORDER BY id", p![g]).await,
        }
    }
    pub async fn seen(&self, key: &str) -> anyhow::Result<std::collections::HashSet<String>> {
        Ok(self
            .db
            .all("SELECT item_id FROM notify_seen WHERE feed_key=?", p![key])
            .await?
            .iter()
            .map(|r| s(r, "item_id"))
            .collect())
    }
    pub async fn mark(&self, key: &str, ids: &[String]) -> anyhow::Result<()> {
        let t = now();
        for id in ids {
            self.db
                .execute("INSERT OR IGNORE INTO notify_seen (feed_key,item_id,at) VALUES (?,?,?)", p![key, id, t])
                .await?;
        }
        Ok(())
    }
    pub async fn prune(&self, days: i64) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM notify_seen WHERE at < ?", p![now() - days * 86400]).await?;
        Ok(())
    }
}
