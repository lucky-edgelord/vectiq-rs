//! Activity counts, onboarding progress, role menus, verification challenges and the gate
//! (verified members, one-time links, device marks) — Python `stores/misc.py` and `stores/gate.py`.

use base64::Engine;
use hmac::{Hmac, Mac};
use rand::{Rng, RngCore};
use serde_json::Value;
use sha2::Sha256;

use crate::db::{i, s, Db, Row};
use crate::p;
use crate::util::now;

const DAY: i64 = 86400;

#[derive(Clone)]
pub struct Activity {
    pub(crate) db: Db,
}

impl Activity {
    pub fn today() -> String {
        let days = now().div_euclid(DAY);
        civil_date(days)
    }
    pub async fn bump(&self, gid: &str, channel: &str, messages: i64, joins: i64, leaves: i64) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO activity (guild_id,day,channel_id,messages,joins,leaves) VALUES (?,?,?,?,?,?) \
                 ON CONFLICT(guild_id,day,channel_id) DO UPDATE SET messages=messages+excluded.messages, \
                 joins=joins+excluded.joins, leaves=leaves+excluded.leaves",
                p![gid, Self::today(), channel, messages, joins, leaves],
            )
            .await?;
        Ok(())
    }
    pub async fn daily(&self, gid: &str, days: i64) -> anyhow::Result<Vec<Row>> {
        self.db
            .all(
                "SELECT day, SUM(messages) m, SUM(joins) j, SUM(leaves) l FROM activity WHERE guild_id=? GROUP BY day ORDER BY day DESC LIMIT ?",
                p![gid, days],
            )
            .await
    }
    pub async fn top_channels(&self, gid: &str, limit: i64) -> anyhow::Result<Vec<Row>> {
        self.db
            .all(
                "SELECT channel_id, SUM(messages) m FROM activity WHERE guild_id=? AND channel_id!='' GROUP BY channel_id ORDER BY m DESC LIMIT ?",
                p![gid, limit],
            )
            .await
    }
}

/// Days since 1970-01-01 -> `YYYY-MM-DD` (UTC), without a date crate.
pub fn civil_date(days: i64) -> String {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

/// Where each new member is in onboarding.
#[derive(Clone)]
pub struct Onboarding {
    pub(crate) db: Db,
}

pub const STEPS: [&str; 4] = ["verified_at", "rules_at", "picked_at", "tutorial_at"];

impl Onboarding {
    pub async fn start(&self, gid: &str, uid: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO onboarding (guild_id,user_id,started_at) VALUES (?,?,?)",
                p![gid, uid, now()],
            )
            .await?;
        Ok(())
    }
    /// Record a step (once). False if there is no onboarding in progress or it was already marked.
    pub async fn mark(&self, gid: &str, uid: &str, step: &str) -> anyhow::Result<bool> {
        anyhow::ensure!(STEPS.contains(&step), "unknown onboarding step {step}");
        let sql = format!(
            "UPDATE onboarding SET {step}=? WHERE guild_id=? AND user_id=? AND {step} IS NULL AND completed_at IS NULL"
        );
        Ok(self.db.execute(&sql, p![now(), gid, uid]).await? > 0)
    }
    pub async fn get(&self, gid: &str, uid: &str) -> anyhow::Result<Option<Row>> {
        self.db.one("SELECT * FROM onboarding WHERE guild_id=? AND user_id=?", p![gid, uid]).await
    }
    pub async fn complete(&self, gid: &str, uid: &str) -> anyhow::Result<bool> {
        Ok(self
            .db
            .execute(
                "UPDATE onboarding SET completed_at=? WHERE guild_id=? AND user_id=? AND completed_at IS NULL",
                p![now(), gid, uid],
            )
            .await?
            > 0)
    }
    pub async fn counts(&self, gid: &str) -> anyhow::Result<(i64, i64)> {
        let r = self
            .db
            .one("SELECT COUNT(*) n, COUNT(completed_at) done FROM onboarding WHERE guild_id=?", p![gid])
            .await?;
        Ok(r.map_or((0, 0), |r| (i(&r, "n"), i(&r, "done"))))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoleMenu {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: String,
    pub message_id: String,
    pub title: String,
}

fn menu(r: &Row) -> RoleMenu {
    RoleMenu {
        id: i(r, "id"),
        guild_id: s(r, "guild_id"),
        channel_id: s(r, "channel_id"),
        message_id: s(r, "message_id"),
        title: s(r, "title"),
    }
}

#[derive(Clone)]
pub struct RoleMenus {
    pub(crate) db: Db,
}

impl RoleMenus {
    pub async fn create(&self, gid: &str, channel: &str, message: &str, title: &str) -> anyhow::Result<RoleMenu> {
        let id = self
            .db
            .insert(
                "INSERT INTO role_menus (guild_id,channel_id,message_id,title) VALUES (?,?,?,?)",
                p![gid, channel, message, title],
            )
            .await?;
        Ok(RoleMenu {
            id,
            guild_id: gid.into(),
            channel_id: channel.into(),
            message_id: message.into(),
            title: title.into(),
        })
    }
    pub async fn add_option(&self, menu_id: i64, emoji: &str, role_id: &str, label: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO role_menu_options (menu_id,emoji,role_id,label) VALUES (?,?,?,?) \
                 ON CONFLICT(menu_id,emoji) DO UPDATE SET role_id=excluded.role_id, label=excluded.label",
                p![menu_id, emoji, role_id, label],
            )
            .await?;
        Ok(())
    }
    /// (emoji, role id, label), in the order they were added.
    pub async fn options(&self, menu_id: i64) -> anyhow::Result<Vec<(String, String, String)>> {
        Ok(self
            .db
            .all("SELECT emoji, role_id, label FROM role_menu_options WHERE menu_id=? ORDER BY rowid", p![menu_id])
            .await?
            .iter()
            .map(|r| (s(r, "emoji"), s(r, "role_id"), s(r, "label")))
            .collect())
    }
    pub async fn by_message(&self, message_id: &str) -> anyhow::Result<Option<RoleMenu>> {
        Ok(self.db.one("SELECT * FROM role_menus WHERE message_id=?", p![message_id]).await?.as_ref().map(menu))
    }
    pub async fn role_for(&self, message_id: &str, emoji: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .db
            .one(
                "SELECT o.role_id FROM role_menu_options o JOIN role_menus m ON m.id=o.menu_id WHERE m.message_id=? AND o.emoji=?",
                p![message_id, emoji],
            )
            .await?
            .map(|r| s(&r, "role_id")))
    }
    pub async fn menus(&self, gid: &str) -> anyhow::Result<Vec<RoleMenu>> {
        Ok(self
            .db
            .all("SELECT * FROM role_menus WHERE guild_id=? ORDER BY id", p![gid])
            .await?
            .iter()
            .map(menu)
            .collect())
    }
    pub async fn delete(&self, gid: &str, id: i64) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM role_menus WHERE guild_id=? AND id=?", p![gid, id]).await? > 0)
    }
}

/// Pending question challenges.
#[derive(Clone)]
pub struct Challenges {
    pub(crate) db: Db,
}

#[derive(Debug, PartialEq)]
pub enum Attempt {
    Ok,
    Wrong,
    Locked,
    None,
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Challenges {
    pub fn make_question() -> (String, String) {
        let mut rng = rand::thread_rng();
        let (a, b) = (rng.gen_range(2..=12), rng.gen_range(2..=12));
        (format!("What is {a} + {b}?"), (a + b).to_string())
    }
    pub async fn start(&self, gid: &str, uid: &str) -> anyhow::Result<String> {
        let (q, a) = Self::make_question();
        self.db
            .execute(
                "INSERT INTO verifications (guild_id,user_id,question,answer,created_at) VALUES (?,?,?,?,?) \
                 ON CONFLICT(guild_id,user_id) DO UPDATE SET question=excluded.question, answer=excluded.answer, attempts=0, created_at=excluded.created_at",
                p![gid, uid, q.clone(), a, now()],
            )
            .await?;
        Ok(q)
    }
    pub async fn pending(&self, gid: &str, uid: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .db
            .one("SELECT question FROM verifications WHERE guild_id=? AND user_id=?", p![gid, uid])
            .await?
            .map(|r| s(&r, "question")))
    }
    pub async fn attempt(&self, gid: &str, uid: &str, given: &str, max_attempts: i64) -> anyhow::Result<Attempt> {
        let Some(r) = self
            .db
            .one("SELECT answer, attempts FROM verifications WHERE guild_id=? AND user_id=?", p![gid, uid])
            .await?
        else {
            return Ok(Attempt::None);
        };
        let tries = i(&r, "attempts");
        if tries >= max_attempts {
            return Ok(Attempt::Locked);
        }
        if same(&s(&r, "answer"), given.trim()) {
            self.clear(gid, uid).await?;
            return Ok(Attempt::Ok);
        }
        self.db
            .execute("UPDATE verifications SET attempts=attempts+1 WHERE guild_id=? AND user_id=?", p![gid, uid])
            .await?;
        Ok(if tries + 1 >= max_attempts { Attempt::Locked } else { Attempt::Wrong })
    }
    pub async fn clear(&self, gid: &str, uid: &str) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM verifications WHERE guild_id=? AND user_id=?", p![gid, uid]).await?;
        Ok(())
    }
}

/// Verified members, one-time links and device marks.
#[derive(Clone)]
pub struct Gate {
    pub(crate) db: Db,
}

/// Bound and normalise the browser's fingerprint before hashing (an untrusted anti-abuse signal).
pub fn canonical_fingerprint(raw: &str) -> Option<String> {
    if raw.len() > 4096 {
        return None;
    }
    let v: Value = serde_json::from_str(raw).ok()?;
    let a = v.as_array()?;
    if a.len() != 11 || a[0] != "v1" || a[1].as_str().is_none_or(str::is_empty) {
        return None;
    }
    if a.iter().any(|x| x.as_str().is_none_or(|s| s.len() > 512 || s.chars().any(|c| (c as u32) < 32))) {
        return None;
    }
    serde_json::to_string(&v).ok()
}

impl Gate {
    /// A random secret kept in the database (the same row as the Python bot), so hashes can't be reversed.
    pub async fn key(&self) -> anyhow::Result<Vec<u8>> {
        let q = "SELECT value FROM guild_settings WHERE guild_id='*' AND key='gate:hash_key'";
        if self.db.one(q, p![]).await?.is_none() {
            let mut b = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut b);
            self.db
                .execute(
                    "INSERT OR IGNORE INTO guild_settings (guild_id,key,value) VALUES ('*','gate:hash_key',?)",
                    p![Value::from(hex::encode(b)).to_string()],
                )
                .await?;
        }
        let r = self.db.one(q, p![]).await?.ok_or_else(|| anyhow::anyhow!("no gate key"))?;
        let v: Value = serde_json::from_str(&s(&r, "value"))?;
        Ok(hex::decode(v.as_str().unwrap_or_default())?)
    }
    pub async fn device_hashes(
        &self,
        gid: &str,
        ip: Option<&str>,
        cookie: Option<&str>,
        fingerprint: Option<&str>,
    ) -> anyhow::Result<Vec<String>> {
        let key = self.key().await?;
        let mut out: Vec<String> = [
            fingerprint.map(|f| format!("fingerprint:{f}")),
            cookie.map(|c| format!("cookie:{c}")),
            ip.map(|i| format!("ip:{i}")),
        ]
        .into_iter()
        .flatten()
        .map(|part| {
            let mut m = Hmac::<Sha256>::new_from_slice(&key).expect("any key length");
            m.update(format!("{gid}|{part}").as_bytes());
            hex::encode(m.finalize().into_bytes())
        })
        .collect();
        out.sort();
        out.dedup();
        Ok(out)
    }
    pub async fn is_verified(&self, gid: &str, uid: &str) -> anyhow::Result<bool> {
        Ok(self.db.one("SELECT 1 FROM verified_members WHERE guild_id=? AND user_id=?", p![gid, uid]).await?.is_some())
    }
    pub async fn is_adult(&self, gid: &str, uid: &str) -> anyhow::Result<bool> {
        Ok(self
            .db
            .one("SELECT is_adult FROM verified_members WHERE guild_id=? AND user_id=?", p![gid, uid])
            .await?
            .is_some_and(|r| i(&r, "is_adult") != 0))
    }
    pub async fn mark_verified(&self, gid: &str, uid: &str, method: &str, is_adult: bool) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO verified_members (guild_id,user_id,verified_at,is_adult,method) VALUES (?,?,?,?,?) \
                 ON CONFLICT(guild_id,user_id) DO UPDATE SET verified_at=excluded.verified_at, is_adult=MAX(is_adult, excluded.is_adult), method=excluded.method",
                p![gid, uid, now(), is_adult, method],
            )
            .await?;
        Ok(())
    }
    /// Record the verification unless any device hash was used in the last `days`. False on a duplicate.
    /// One transaction, so two tabs can't both get through.
    pub async fn try_mark_device_verified(
        &self,
        gid: &str,
        uid: &str,
        hashes: &[String],
        days: i64,
        is_adult: bool,
    ) -> anyhow::Result<bool> {
        let (gid, uid, hashes, t) = (gid.to_string(), uid.to_string(), hashes.to_vec(), now());
        self.db
            .with_conn(move |c| {
                let tx = c.transaction()?;
                tx.execute("DELETE FROM verify_marks WHERE at <= ?", [t - days * DAY])?;
                for h in &hashes {
                    let seen: bool = tx
                        .query_row("SELECT 1 FROM verify_marks WHERE guild_id=? AND hash=?", [&gid, h], |_| Ok(true))
                        .or_else(|e| if matches!(e, rusqlite::Error::QueryReturnedNoRows) { Ok(false) } else { Err(e) })?;
                    if seen {
                        return Ok(false);
                    }
                }
                for h in &hashes {
                    tx.execute("INSERT OR REPLACE INTO verify_marks (guild_id,hash,at) VALUES (?,?,?)", rusqlite::params![gid, h, t])?;
                }
                tx.execute(
                    "INSERT INTO verified_members (guild_id,user_id,verified_at,is_adult,method) VALUES (?,?,?,?,'captcha') \
                     ON CONFLICT(guild_id,user_id) DO UPDATE SET verified_at=excluded.verified_at, is_adult=MAX(is_adult, excluded.is_adult), method=excluded.method",
                    rusqlite::params![gid, uid, t, is_adult as i64],
                )?;
                tx.commit()?;
                Ok(true)
            })
            .await
    }
    pub async fn unverify(&self, gid: &str, uid: &str) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM verified_members WHERE guild_id=? AND user_id=?", p![gid, uid]).await? > 0)
    }
    pub async fn reset(&self, gid: &str) -> anyhow::Result<()> {
        for t in ["verified_members", "verify_links", "verify_marks"] {
            self.db.execute(&format!("DELETE FROM {t} WHERE guild_id=?"), p![gid]).await?;
        }
        Ok(())
    }
    pub async fn count(&self, gid: &str) -> anyhow::Result<i64> {
        Ok(self
            .db
            .scalar("SELECT COUNT(*) FROM verified_members WHERE guild_id=?", p![gid], 0.into())
            .await?
            .as_i64()
            .unwrap_or(0))
    }
    pub async fn prune(&self, mark_days: i64, link_minutes: i64) -> anyhow::Result<()> {
        let t = now();
        self.db.execute("DELETE FROM verify_marks WHERE at <= ?", p![t - mark_days * DAY]).await?;
        self.db
            .execute("DELETE FROM verify_links WHERE created_at <= ?", p![t - (link_minutes * 60).max(3600)])
            .await?;
        Ok(())
    }
    /// A fresh one-time link replaces the member's older ones.
    pub async fn new_link(&self, gid: &str, uid: &str, channel: &str) -> anyhow::Result<String> {
        let mut b = [0u8; 24];
        rand::thread_rng().fill_bytes(&mut b);
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        self.db.execute("DELETE FROM verify_links WHERE guild_id=? AND user_id=?", p![gid, uid]).await?;
        self.db
            .execute(
                "INSERT INTO verify_links (token,guild_id,user_id,channel_id,created_at) VALUES (?,?,?,?,?)",
                p![token.clone(), gid, uid, channel, now()],
            )
            .await?;
        Ok(token)
    }
    /// The link, or None if missing or expired (a used one comes back with used=1).
    pub async fn link(&self, token: &str, minutes: i64) -> anyhow::Result<Option<Row>> {
        Ok(self
            .db
            .one("SELECT * FROM verify_links WHERE token=?", p![token])
            .await?
            .filter(|r| i(r, "created_at") >= now() - minutes * 60))
    }
    pub async fn set_age(&self, token: &str, age: i64) -> anyhow::Result<()> {
        self.db.execute("UPDATE verify_links SET age=? WHERE token=? AND used=0", p![age, token]).await?;
        Ok(())
    }
    pub async fn claim(&self, token: &str) -> anyhow::Result<bool> {
        Ok(self.db.execute("UPDATE verify_links SET used=1 WHERE token=? AND used=0", p![token]).await? > 0)
    }
    pub async fn release(&self, token: &str) -> anyhow::Result<()> {
        self.db.execute("UPDATE verify_links SET used=0 WHERE token=?", p![token]).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(20000), "2024-10-04");
        assert_eq!(civil_date(11016), "2000-02-29");
    }

    #[test]
    fn fingerprints_are_bounded() {
        let good = serde_json::to_string(&vec!["v1"; 11]).unwrap();
        assert!(canonical_fingerprint(&good).is_some());
        assert!(canonical_fingerprint("[\"v2\"]").is_none());
        assert!(canonical_fingerprint("not json").is_none());
    }

    #[tokio::test]
    async fn the_gate_onboarding_and_challenges() {
        let db = Db::memory().await.unwrap();
        let g = Gate { db: db.clone() };
        let k1 = g.key().await.unwrap();
        assert_eq!(k1, g.key().await.unwrap(), "the key is kept");
        let h = g.device_hashes("g", Some("1.2.3.4"), None, None).await.unwrap();
        assert_eq!(h.len(), 1);
        assert!(g.try_mark_device_verified("g", "u1", &h, 30, true).await.unwrap());
        assert!(!g.try_mark_device_verified("g", "u2", &h, 30, false).await.unwrap(), "same device, second account");
        assert!(g.is_verified("g", "u1").await.unwrap() && g.is_adult("g", "u1").await.unwrap());
        assert!(!g.is_verified("g", "u2").await.unwrap());
        let t = g.new_link("g", "u3", "c").await.unwrap();
        assert_eq!(t.len(), 32);
        assert!(g.link(&t, 10).await.unwrap().is_some());
        assert!(g.claim(&t).await.unwrap() && !g.claim(&t).await.unwrap());
        g.reset("g").await.unwrap();
        assert_eq!(g.count("g").await.unwrap(), 0);

        let c = Challenges { db: db.clone() };
        assert_eq!(c.attempt("g", "u", "4", 3).await.unwrap(), Attempt::None);
        c.start("g", "u").await.unwrap();
        assert_eq!(c.attempt("g", "u", "999", 2).await.unwrap(), Attempt::Wrong);
        assert_eq!(c.attempt("g", "u", "999", 2).await.unwrap(), Attempt::Locked);

        let o = Onboarding { db: db.clone() };
        o.start("g", "u").await.unwrap();
        assert!(o.mark("g", "u", "rules_at").await.unwrap() && !o.mark("g", "u", "rules_at").await.unwrap());
        assert!(o.mark("g", "u", "dropped_tables").await.is_err());
        assert!(o.complete("g", "u").await.unwrap());
        assert_eq!(o.counts("g").await.unwrap(), (1, 1));

        let m = RoleMenus { db: db.clone() };
        let menu = m.create("g", "c", "msg", "Pick").await.unwrap();
        m.add_option(menu.id, "🎮", "r1", "Gamer").await.unwrap();
        assert_eq!(m.role_for("msg", "🎮").await.unwrap().as_deref(), Some("r1"));
        assert!(m.delete("g", menu.id).await.unwrap());

        let a = Activity { db };
        a.bump("g", "", 0, 1, 0).await.unwrap();
        a.bump("g", "", 0, 1, 0).await.unwrap();
        assert_eq!(i(&a.daily("g", 7).await.unwrap()[0], "j"), 2);
    }
}
