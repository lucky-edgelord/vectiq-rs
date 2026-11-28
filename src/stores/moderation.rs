//! Moderation cases, ban appeals and softbans (`mod_cases`, `ban_appeals`, `ban_appeal_votes`, `softbans`).

use crate::db::{i, opt_i, s, Db, Row};
use crate::p;
use crate::util::now;

#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub id: i64,
    pub guild_id: String,
    pub user_id: String,
    pub moderator: String,
    pub action: String,
    pub reason: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub active: bool,
}

fn case(r: &Row) -> Case {
    Case {
        id: i(r, "id"),
        guild_id: s(r, "guild_id"),
        user_id: s(r, "user_id"),
        moderator: s(r, "moderator"),
        action: s(r, "action"),
        reason: s(r, "reason"),
        created_at: i(r, "created_at"),
        expires_at: opt_i(r, "expires_at"),
        active: i(r, "active") != 0,
    }
}

#[derive(Clone)]
pub struct Cases {
    pub(crate) db: Db,
}

impl Cases {
    pub async fn add(
        &self,
        gid: &str,
        uid: &str,
        moderator: &str,
        action: &str,
        reason: &str,
        expires_at: Option<i64>,
    ) -> anyhow::Result<Case> {
        let t = now();
        let id = self
            .db
            .insert(
                "INSERT INTO mod_cases (guild_id,user_id,moderator,action,reason,created_at,expires_at) VALUES (?,?,?,?,?,?,?)",
                p![gid, uid, moderator, action, reason, t, expires_at],
            )
            .await?;
        Ok(Case {
            id,
            guild_id: gid.into(),
            user_id: uid.into(),
            moderator: moderator.into(),
            action: action.into(),
            reason: reason.into(),
            created_at: t,
            expires_at,
            active: true,
        })
    }

    pub async fn get(&self, gid: &str, id: i64) -> anyhow::Result<Option<Case>> {
        Ok(self.db.one("SELECT * FROM mod_cases WHERE guild_id=? AND id=?", p![gid, id]).await?.as_ref().map(case))
    }

    pub async fn for_user(
        &self,
        gid: &str,
        uid: &str,
        action: Option<&str>,
        active_only: bool,
    ) -> anyhow::Result<Vec<Case>> {
        let mut sql = "SELECT * FROM mod_cases WHERE guild_id=? AND user_id=?".to_string();
        let mut args = p![gid, uid];
        if let Some(a) = action {
            sql += " AND action=?";
            args.push(crate::db::to_sql(a));
        }
        if active_only {
            sql += " AND active=1";
        }
        Ok(self.db.all(&(sql + " ORDER BY id DESC"), args).await?.iter().map(case).collect())
    }

    pub async fn warnings(&self, gid: &str, uid: &str) -> anyhow::Result<Vec<Case>> {
        self.for_user(gid, uid, Some("warn"), true).await
    }

    pub async fn deactivate(&self, gid: &str, id: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("UPDATE mod_cases SET active=0 WHERE guild_id=? AND id=? AND active=1", p![gid, id]).await?
            > 0)
    }

    pub async fn clear_warnings(&self, gid: &str, uid: &str) -> anyhow::Result<usize> {
        self.db
            .execute(
                "UPDATE mod_cases SET active=0 WHERE guild_id=? AND user_id=? AND action='warn' AND active=1",
                p![gid, uid],
            )
            .await
    }

    pub async fn due_expiries(&self, at: i64) -> anyhow::Result<Vec<Case>> {
        Ok(self
            .db
            .all("SELECT * FROM mod_cases WHERE active=1 AND expires_at IS NOT NULL AND expires_at<=?", p![at])
            .await?
            .iter()
            .map(case)
            .collect())
    }

    pub async fn recent(&self, gid: &str, limit: i64, action: Option<&str>, offset: i64) -> anyhow::Result<Vec<Case>> {
        let rows = match action {
            Some(a) => {
                self.db
                    .all(
                        "SELECT * FROM mod_cases WHERE guild_id=? AND action=? ORDER BY id DESC LIMIT ? OFFSET ?",
                        p![gid, a, limit, offset],
                    )
                    .await?
            }
            None => {
                self.db
                    .all(
                        "SELECT * FROM mod_cases WHERE guild_id=? ORDER BY id DESC LIMIT ? OFFSET ?",
                        p![gid, limit, offset],
                    )
                    .await?
            }
        };
        Ok(rows.iter().map(case).collect())
    }

    pub async fn count(&self, gid: &str, action: Option<&str>) -> anyhow::Result<i64> {
        let v = match action {
            Some(a) => {
                self.db
                    .scalar("SELECT COUNT(*) FROM mod_cases WHERE guild_id=? AND action=?", p![gid, a], 0.into())
                    .await?
            }
            None => self.db.scalar("SELECT COUNT(*) FROM mod_cases WHERE guild_id=?", p![gid], 0.into()).await?,
        };
        Ok(v.as_i64().unwrap_or(0))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Appeal {
    pub id: i64,
    pub guild_id: String,
    pub user_id: String,
    pub text: String,
    /// drafting | pending | approved | denied | cancelled
    pub status: String,
    pub channel_id: String,
    pub message_id: String,
    pub created_at: i64,
    pub decided_at: Option<i64>,
}

fn appeal(r: &Row) -> Appeal {
    Appeal {
        id: i(r, "id"),
        guild_id: s(r, "guild_id"),
        user_id: s(r, "user_id"),
        text: s(r, "text"),
        status: s(r, "status"),
        channel_id: s(r, "channel_id"),
        message_id: s(r, "message_id"),
        created_at: i(r, "created_at"),
        decided_at: opt_i(r, "decided_at"),
    }
}

#[derive(Clone)]
pub struct Appeals {
    pub(crate) db: Db,
}

impl Appeals {
    /// Begin a draft. An older unfinished draft of theirs is cancelled.
    pub async fn start(&self, gid: &str, uid: &str) -> anyhow::Result<Appeal> {
        self.db
            .execute("UPDATE ban_appeals SET status='cancelled' WHERE user_id=? AND status='drafting'", p![uid])
            .await?;
        let t = now();
        let id = self
            .db
            .insert(
                "INSERT INTO ban_appeals (guild_id,user_id,status,created_at) VALUES (?,?,'drafting',?)",
                p![gid, uid, t],
            )
            .await?;
        Ok(Appeal {
            id,
            guild_id: gid.into(),
            user_id: uid.into(),
            text: String::new(),
            status: "drafting".into(),
            channel_id: String::new(),
            message_id: String::new(),
            created_at: t,
            decided_at: None,
        })
    }
    pub async fn get(&self, id: i64) -> anyhow::Result<Option<Appeal>> {
        Ok(self.db.one("SELECT * FROM ban_appeals WHERE id=?", p![id]).await?.as_ref().map(appeal))
    }
    pub async fn draft_of(&self, uid: &str) -> anyhow::Result<Option<Appeal>> {
        Ok(self
            .db
            .one("SELECT * FROM ban_appeals WHERE user_id=? AND status='drafting' ORDER BY id DESC LIMIT 1", p![uid])
            .await?
            .as_ref()
            .map(appeal))
    }
    pub async fn by_message(&self, mid: &str) -> anyhow::Result<Option<Appeal>> {
        Ok(self
            .db
            .one("SELECT * FROM ban_appeals WHERE message_id=? AND status='pending'", p![mid])
            .await?
            .as_ref()
            .map(appeal))
    }
    pub async fn latest(&self, gid: &str, uid: &str, statuses: &[&str]) -> anyhow::Result<Option<Appeal>> {
        let marks = vec!["?"; statuses.len()].join(",");
        let mut args = p![gid, uid];
        args.extend(statuses.iter().map(|s| crate::db::to_sql(*s)));
        let sql = format!(
            "SELECT * FROM ban_appeals WHERE guild_id=? AND user_id=? AND status IN ({marks}) ORDER BY id DESC LIMIT 1"
        );
        Ok(self.db.one(&sql, args).await?.as_ref().map(appeal))
    }
    pub async fn pending(&self, gid: &str) -> anyhow::Result<Vec<Appeal>> {
        Ok(self
            .db
            .all("SELECT * FROM ban_appeals WHERE guild_id=? AND status='pending' ORDER BY id", p![gid])
            .await?
            .iter()
            .map(appeal)
            .collect())
    }
    pub async fn save_draft(&self, id: i64, text: &str) -> anyhow::Result<()> {
        self.db.execute("UPDATE ban_appeals SET text=? WHERE id=? AND status='drafting'", p![text, id]).await?;
        Ok(())
    }
    pub async fn submit(&self, id: i64, text: &str, channel_id: &str, message_id: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "UPDATE ban_appeals SET text=?, status='pending', channel_id=?, message_id=? WHERE id=?",
                p![text, channel_id, message_id, id],
            )
            .await?;
        Ok(())
    }
    /// Record (or change) one moderator's vote. Returns (approvals, denials).
    pub async fn vote(&self, id: i64, voter: &str, approve: bool) -> anyhow::Result<(i64, i64)> {
        self.db
            .execute(
                "INSERT INTO ban_appeal_votes (appeal_id,voter_id,approve,at) VALUES (?,?,?,?) \
                 ON CONFLICT(appeal_id,voter_id) DO UPDATE SET approve=excluded.approve, at=excluded.at",
                p![id, voter, approve, now()],
            )
            .await?;
        self.tally(id).await
    }
    pub async fn tally(&self, id: i64) -> anyhow::Result<(i64, i64)> {
        let rows = self
            .db
            .all("SELECT approve, COUNT(*) AS n FROM ban_appeal_votes WHERE appeal_id=? GROUP BY approve", p![id])
            .await?;
        let (mut yes, mut no) = (0, 0);
        for r in rows {
            if i(&r, "approve") == 1 {
                yes = i(&r, "n");
            } else {
                no = i(&r, "n");
            }
        }
        Ok((yes, no))
    }
    /// Close a pending appeal. False when someone else's vote already did.
    pub async fn decide(&self, id: i64, status: &str) -> anyhow::Result<bool> {
        Ok(self
            .db
            .execute(
                "UPDATE ban_appeals SET status=?, decided_at=? WHERE id=? AND status='pending'",
                p![status, now(), id],
            )
            .await?
            > 0)
    }
    pub async fn cancel(&self, id: i64) -> anyhow::Result<()> {
        self.db.execute("UPDATE ban_appeals SET status='cancelled' WHERE id=? AND status='drafting'", p![id]).await?;
        Ok(())
    }
}

/// Softbans: kept in the database, kicked on sight (`softbans`).
#[derive(Clone)]
pub struct Softbans {
    pub(crate) db: Db,
}

impl Softbans {
    pub async fn add(&self, gid: &str, uid: &str, reason: &str, by: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO softbans (guild_id,user_id,reason,by_id,kicks,banned_at) VALUES (?,?,?,?,0,?) \
                 ON CONFLICT(guild_id,user_id) DO UPDATE SET reason=excluded.reason, by_id=excluded.by_id",
                p![gid, uid, reason, by, now()],
            )
            .await?;
        Ok(())
    }
    pub async fn is_softbanned(&self, gid: &str, uid: &str) -> anyhow::Result<bool> {
        Ok(self.db.one("SELECT 1 FROM softbans WHERE guild_id=? AND user_id=?", p![gid, uid]).await?.is_some())
    }
    /// Count a kick-on-sight and return the total.
    pub async fn add_kick(&self, gid: &str, uid: &str) -> anyhow::Result<i64> {
        self.db.execute("UPDATE softbans SET kicks=kicks+1 WHERE guild_id=? AND user_id=?", p![gid, uid]).await?;
        Ok(self
            .db
            .one("SELECT kicks FROM softbans WHERE guild_id=? AND user_id=?", p![gid, uid])
            .await?
            .map_or(0, |r| i(&r, "kicks")))
    }
    pub async fn remove(&self, gid: &str, uid: &str) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM softbans WHERE guild_id=? AND user_id=?", p![gid, uid]).await? > 0)
    }
    pub async fn all(&self, gid: &str) -> anyhow::Result<Vec<Row>> {
        self.db.all("SELECT * FROM softbans WHERE guild_id=? ORDER BY banned_at DESC", p![gid]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cases_appeals_softbans() {
        let db = Db::memory().await.unwrap();
        let c = Cases { db: db.clone() };
        let w = c.add("g", "u", "m", "warn", "spam", None).await.unwrap();
        c.add("g", "u", "m", "tempban", "", Some(10)).await.unwrap();
        assert_eq!(c.warnings("g", "u").await.unwrap().len(), 1);
        assert_eq!(c.due_expiries(11).await.unwrap().len(), 1);
        assert_eq!(c.count("g", None).await.unwrap(), 2);
        assert_eq!(c.recent("g", 1, None, 1).await.unwrap()[0].id, w.id);
        assert!(c.deactivate("g", w.id).await.unwrap());
        assert!(!c.deactivate("g", w.id).await.unwrap());

        let a = Appeals { db: db.clone() };
        let ap = a.start("g", "u").await.unwrap();
        assert_eq!(a.draft_of("u").await.unwrap().unwrap().id, ap.id);
        a.submit(ap.id, "please", "c", "m1").await.unwrap();
        assert_eq!(a.vote(ap.id, "mod1", true).await.unwrap(), (1, 0));
        assert_eq!(a.vote(ap.id, "mod1", false).await.unwrap(), (0, 1), "a changed vote counts once");
        assert!(a.decide(ap.id, "denied").await.unwrap());
        assert!(!a.decide(ap.id, "approved").await.unwrap());
        assert_eq!(a.latest("g", "u", &["denied"]).await.unwrap().unwrap().id, ap.id);

        let sb = Softbans { db };
        sb.add("g", "u", "r", "m").await.unwrap();
        assert!(sb.is_softbanned("g", "u").await.unwrap());
        assert_eq!(sb.add_kick("g", "u").await.unwrap(), 1);
        assert!(sb.remove("g", "u").await.unwrap());
        assert!(!sb.is_softbanned("g", "u").await.unwrap());
    }
}
