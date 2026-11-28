//! Scheduled events, RSVPs and which reminders went out (Python `stores/events.py`).

use chrono::{DateTime, Utc};

use rusqlite::types::Value as Sql;

use crate::db::{i, s, Db, Row};
use crate::p;
use crate::util::now;
use crate::when::at;

pub const RSVP: [&str; 3] = ["going", "maybe", "no"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: String,
    pub message_id: Option<String>,
    pub image_message_id: Option<String>,
    pub footer_message_id: Option<String>,
    pub creator_id: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub image_path: String,
    pub starts_at: i64,
    pub ends_at: i64,
    pub tz: String,
    pub repeat: String,
    pub remind: Vec<i64>,
    pub capacity: i64,
    pub role_id: String,
    pub status: String,
    pub created_at: i64,
}

impl Event {
    pub fn start(&self) -> DateTime<Utc> {
        at(self.starts_at)
    }
    pub fn end(&self) -> DateTime<Utc> {
        at(self.ends_at)
    }
    pub fn open(&self) -> bool {
        self.status == "scheduled" || self.status == "live"
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attendees {
    /// in RSVP order, capped at capacity
    pub going: Vec<String>,
    /// said "going" after it was full
    pub waitlist: Vec<String>,
    pub maybe: Vec<String>,
    pub no: Vec<String>,
}

impl Attendees {
    pub fn status_of(&self, uid: &str) -> Option<&'static str> {
        let u = uid.to_string();
        if self.going.contains(&u) {
            Some("going")
        } else if self.waitlist.contains(&u) {
            Some("waitlist")
        } else if self.maybe.contains(&u) {
            Some("maybe")
        } else if self.no.contains(&u) {
            Some("no")
        } else {
            None
        }
    }
}

fn opt(r: &Row, k: &str) -> Option<String> {
    Some(s(r, k)).filter(|v| !v.is_empty())
}

fn event(r: &Row) -> Event {
    Event {
        id: i(r, "id"),
        guild_id: s(r, "guild_id"),
        channel_id: s(r, "channel_id"),
        message_id: opt(r, "message_id"),
        image_message_id: opt(r, "image_message_id"),
        footer_message_id: opt(r, "footer_message_id"),
        creator_id: s(r, "creator_id"),
        title: s(r, "title"),
        description: s(r, "description"),
        location: s(r, "location"),
        image_path: s(r, "image_path"),
        starts_at: i(r, "starts_at"),
        ends_at: i(r, "ends_at"),
        tz: s(r, "tz"),
        repeat: s(r, "repeat"),
        remind: serde_json::from_str(&s(r, "remind")).unwrap_or_default(),
        capacity: i(r, "capacity"),
        role_id: s(r, "role_id"),
        status: s(r, "status"),
        created_at: i(r, "created_at"),
    }
}

/// Reminders as stored: unique, largest first.
pub fn remind_json(m: &[i64]) -> String {
    let mut v: Vec<i64> = m.to_vec();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.dedup();
    serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())
}

/// One column change for [`Events::update`].
pub enum Change {
    Text(&'static str, String),
    Int(&'static str, i64),
    /// set a nullable column to NULL or a value
    Opt(&'static str, Option<String>),
    Remind(Vec<i64>),
}

#[derive(Clone)]
pub struct Events {
    pub(crate) db: Db,
}

pub struct NewEvent<'a> {
    pub guild_id: &'a str,
    pub channel_id: &'a str,
    pub creator_id: &'a str,
    pub title: &'a str,
    pub starts_at: i64,
    pub ends_at: i64,
    pub tz: &'a str,
    pub description: &'a str,
    pub location: &'a str,
    pub repeat: &'a str,
    pub remind: Vec<i64>,
    pub capacity: i64,
    pub role_id: &'a str,
}

impl Events {
    pub async fn create(&self, e: NewEvent<'_>) -> anyhow::Result<Event> {
        let id = self
            .db
            .insert(
                "INSERT INTO events (guild_id,channel_id,creator_id,title,description,location,image_path,starts_at,\
                 ends_at,tz,repeat,remind,capacity,role_id,created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                p![
                    e.guild_id,
                    e.channel_id,
                    e.creator_id,
                    e.title,
                    e.description,
                    e.location,
                    "",
                    e.starts_at,
                    e.ends_at,
                    e.tz,
                    e.repeat,
                    remind_json(&e.remind),
                    e.capacity,
                    e.role_id,
                    now()
                ],
            )
            .await?;
        self.get(id).await?.ok_or_else(|| anyhow::anyhow!("event vanished"))
    }
    pub async fn get(&self, id: i64) -> anyhow::Result<Option<Event>> {
        Ok(self.db.one("SELECT * FROM events WHERE id=?", p![id]).await?.as_ref().map(event))
    }
    pub async fn by_message(&self, mid: &str) -> anyhow::Result<Option<Event>> {
        Ok(self
            .db
            .one("SELECT * FROM events WHERE message_id=? OR footer_message_id=?", p![mid, mid])
            .await?
            .as_ref()
            .map(event))
    }
    pub async fn update(&self, id: i64, changes: Vec<Change>) -> anyhow::Result<Event> {
        if !changes.is_empty() {
            let mut cols = vec![];
            let mut params: Vec<Sql> = vec![];
            for c in changes {
                match c {
                    Change::Text(k, v) => {
                        cols.push(format!("{k}=?"));
                        params.extend(p![v]);
                    }
                    Change::Int(k, v) => {
                        cols.push(format!("{k}=?"));
                        params.extend(p![v]);
                    }
                    Change::Opt(k, v) => {
                        cols.push(format!("{k}=?"));
                        params.extend(p![v]);
                    }
                    Change::Remind(v) => {
                        cols.push("remind=?".into());
                        params.extend(p![remind_json(&v)]);
                    }
                }
            }
            params.extend(p![id]);
            self.db.execute(&format!("UPDATE events SET {} WHERE id=?", cols.join(", ")), params).await?;
        }
        self.get(id).await?.ok_or_else(|| anyhow::anyhow!("no event #{id}"))
    }
    pub async fn delete(&self, id: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM events WHERE id=?", p![id]).await? > 0)
    }
    pub async fn upcoming(&self, gid: &str, limit: i64) -> anyhow::Result<Vec<Event>> {
        let rows = self
            .db
            .all(
                "SELECT * FROM events WHERE guild_id=? AND status IN ('scheduled','live') ORDER BY starts_at LIMIT ?",
                p![gid, limit],
            )
            .await?;
        Ok(rows.iter().map(event).collect())
    }
    /// Events touching [start, end), plus every open repeating event (the caller expands those).
    pub async fn between(&self, gid: &str, start: i64, end: i64) -> anyhow::Result<Vec<Event>> {
        let rows = self
            .db
            .all(
                "SELECT * FROM events WHERE guild_id=? AND status!='cancelled' AND \
                 ((starts_at<? AND ends_at>=?) OR (repeat!='none' AND status IN ('scheduled','live') AND starts_at<?)) \
                 ORDER BY starts_at",
                p![gid, end, start, end],
            )
            .await?;
        Ok(rows.iter().map(event).collect())
    }
    pub async fn recent(&self, gid: &str, limit: i64) -> anyhow::Result<Vec<Event>> {
        let rows = self
            .db
            .all("SELECT * FROM events WHERE guild_id=? AND status IN ('ended','cancelled') ORDER BY starts_at DESC LIMIT ?", p![gid, limit])
            .await?;
        Ok(rows.iter().map(event).collect())
    }
    pub async fn open_events(&self) -> anyhow::Result<Vec<Event>> {
        Ok(self
            .db
            .all("SELECT * FROM events WHERE status IN ('scheduled','live') ORDER BY starts_at", p![])
            .await?
            .iter()
            .map(event)
            .collect())
    }

    /// Set someone's answer; None clears it. Changing going -> going keeps their place in line.
    pub async fn rsvp(&self, id: i64, uid: &str, status: Option<&str>) -> anyhow::Result<()> {
        match status {
            None => {
                self.db.execute("DELETE FROM event_rsvps WHERE event_id=? AND user_id=?", p![id, uid]).await?;
            }
            Some(st) => {
                anyhow::ensure!(RSVP.contains(&st), "RSVP must be one of going, maybe, no");
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                self.db
                    .execute(
                        "INSERT INTO event_rsvps (event_id,user_id,status,at) VALUES (?,?,?,?) ON CONFLICT(event_id,user_id) \
                         DO UPDATE SET at=CASE WHEN status=excluded.status THEN at ELSE excluded.at END, status=excluded.status",
                        p![id, uid, st, t],
                    )
                    .await?;
            }
        }
        Ok(())
    }
    pub async fn attendees(&self, e: &Event) -> anyhow::Result<Attendees> {
        let rows = self
            .db
            .all("SELECT user_id, status FROM event_rsvps WHERE event_id=? ORDER BY at, rowid", p![e.id])
            .await?;
        let of = |st: &str| rows.iter().filter(|r| s(r, "status") == st).map(|r| s(r, "user_id")).collect::<Vec<_>>();
        let going = of("going");
        let cap = if e.capacity > 0 { e.capacity as usize } else { going.len() };
        let cut = cap.min(going.len());
        Ok(Attendees {
            going: going[..cut].to_vec(),
            waitlist: going[cut..].to_vec(),
            maybe: of("maybe"),
            no: of("no"),
        })
    }
    pub async fn clear_rsvps(&self, id: i64) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM event_rsvps WHERE event_id=?", p![id]).await?;
        Ok(())
    }
    /// event id -> (going, maybe, no)
    pub async fn counts(&self, ids: &[i64]) -> anyhow::Result<std::collections::HashMap<i64, [i64; 3]>> {
        let mut out: std::collections::HashMap<i64, [i64; 3]> = ids.iter().map(|i| (*i, [0; 3])).collect();
        if ids.is_empty() {
            return Ok(out);
        }
        let marks = vec!["?"; ids.len()].join(",");
        let params: Vec<Sql> = ids.iter().flat_map(|i| p![*i]).collect();
        let sql = format!("SELECT event_id, status, COUNT(*) AS n FROM event_rsvps WHERE event_id IN ({marks}) GROUP BY event_id, status");
        for r in self.db.all(&sql, params).await? {
            if let (Some(c), Some(k)) =
                (out.get_mut(&i(&r, "event_id")), RSVP.iter().position(|x| *x == s(&r, "status")))
            {
                c[k] = i(&r, "n");
            }
        }
        Ok(out)
    }
    /// True the first time only, so a reminder is never sent twice (even across restarts).
    pub async fn mark_reminded(&self, id: i64, starts_at: i64, minutes: i64) -> anyhow::Result<bool> {
        Ok(self
            .db
            .execute(
                "INSERT OR IGNORE INTO event_reminders (event_id,starts_at,minutes) VALUES (?,?,?)",
                p![id, starts_at, minutes],
            )
            .await?
            > 0)
    }
}
