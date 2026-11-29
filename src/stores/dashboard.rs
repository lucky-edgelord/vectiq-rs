//! Dashboard sign-in, sessions, accounts, audit log and access rules (Python `stores/dashboard.py`).
//! Codes, links and session tokens are only stored as SHA-256 hashes, so a copy of the database can't sign
//! in. Passwords use scrypt with the Python bot's parameters, so accounts work in either bot.

use rand::Rng;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::db::{i, s, Db, Row};
use crate::p;
use crate::util::now;

pub fn digest(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

fn eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub const MIN_PASSWORD: usize = 10;
const LOG_N: u8 = 15;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct PasswordError(pub String);

pub fn check_new_password(password: &str, username: &str) -> Result<(), PasswordError> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(PasswordError(format!("Use at least {MIN_PASSWORD} characters.")));
    }
    if password.chars().count() > 256 {
        return Err(PasswordError("That password is too long.".into()));
    }
    if !username.is_empty() && password.to_lowercase() == username.to_lowercase() {
        return Err(PasswordError("The password can't be the username.".into()));
    }
    Ok(())
}

/// `scrypt$n$r$p$salt$hash`, like Python's `hashlib.scrypt`.
pub fn hash_password(password: &str) -> String {
    let salt: [u8; 16] = rand::thread_rng().gen();
    let params = scrypt::Params::new(LOG_N, 8, 1, 32).expect("scrypt parameters");
    let mut dk = [0u8; 32];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut dk).expect("scrypt");
    format!("scrypt${}$8$1${}${}", 1u32 << LOG_N, hex::encode(salt), hex::encode(dk))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let [kind, n, r, p, salt, want] = parts[..] else { return false };
    if kind != "scrypt" {
        return false;
    }
    let (Ok(n), Ok(r), Ok(p), Ok(salt)) = (n.parse::<u64>(), r.parse::<u32>(), p.parse::<u32>(), hex::decode(salt))
    else {
        return false;
    };
    if !n.is_power_of_two() || n < 2 {
        return false;
    }
    let Ok(params) = scrypt::Params::new(n.trailing_zeros() as u8, r, p, want.len() / 2) else { return false };
    let mut dk = vec![0u8; want.len() / 2];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut dk).is_ok() && eq(&hex::encode(dk), want)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub npub: String,
    pub created_at: i64,
    pub expires_at: i64,
}

fn token() -> String {
    use base64::Engine;
    let raw: [u8; 32] = rand::thread_rng().gen();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

#[derive(Clone)]
pub struct Dashboard {
    pub(crate) db: Db,
}

pub const MAX_ATTEMPTS: i64 = 5;
pub const LOCK_AFTER: i64 = 5;
pub const LOCK_SECONDS: i64 = 15 * 60;

static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

impl Dashboard {
    /// A six-digit code and a link token for signing in by Vector DM.
    pub async fn new_login(&self, npub: &str, ttl: i64) -> anyhow::Result<(String, String)> {
        let code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
        let link = token();
        let t = now();
        self.db.execute("DELETE FROM dash_logins WHERE expires_at<? OR (npub=? AND used=0)", p![t, npub]).await?;
        self.db
            .insert(
                "INSERT INTO dash_logins (npub,code_hash,link_hash,expires_at) VALUES (?,?,?,?)",
                p![npub, digest(&format!("{npub}:{code}")), digest(&link), t + ttl],
            )
            .await?;
        Ok((code, link))
    }
    pub async fn recent_logins(&self, npub: &str, window: i64) -> anyhow::Result<i64> {
        Ok(self
            .db
            .scalar(
                "SELECT COUNT(*) FROM dash_logins WHERE npub=? AND expires_at>?",
                p![npub, now() - window],
                Value::from(0),
            )
            .await?
            .as_i64()
            .unwrap_or(0))
    }
    pub async fn redeem_code(&self, npub: &str, code: &str) -> anyhow::Result<bool> {
        let r = self
            .db
            .one("SELECT id, code_hash, attempts FROM dash_logins WHERE npub=? AND used=0 AND expires_at>=? ORDER BY id DESC LIMIT 1", p![npub, now()])
            .await?;
        let Some(r) = r else { return Ok(false) };
        if i(&r, "attempts") >= MAX_ATTEMPTS {
            return Ok(false);
        }
        if eq(&s(&r, "code_hash"), &digest(&format!("{npub}:{}", code.trim()))) {
            self.db.execute("UPDATE dash_logins SET used=1 WHERE id=?", p![i(&r, "id")]).await?;
            return Ok(true);
        }
        self.db.execute("UPDATE dash_logins SET attempts=attempts+1 WHERE id=?", p![i(&r, "id")]).await?;
        Ok(false)
    }
    pub async fn redeem_link(&self, link: &str) -> anyhow::Result<Option<String>> {
        let r = self
            .db
            .one(
                "SELECT id, npub FROM dash_logins WHERE link_hash=? AND used=0 AND expires_at>=?",
                p![digest(link), now()],
            )
            .await?;
        let Some(r) = r else { return Ok(None) };
        self.db.execute("UPDATE dash_logins SET used=1 WHERE id=?", p![i(&r, "id")]).await?;
        Ok(Some(s(&r, "npub")))
    }

    pub async fn new_session(&self, npub: &str, ttl: i64, user_agent: &str) -> anyhow::Result<String> {
        let tok = token();
        let t = now();
        self.db.execute("DELETE FROM dash_sessions WHERE expires_at<?", p![t]).await?;
        let ua: String = user_agent.chars().take(200).collect();
        self.db
            .execute("INSERT INTO dash_sessions (token_hash,npub,created_at,expires_at,last_seen,user_agent) VALUES (?,?,?,?,?,?)", p![digest(&tok), npub, t, t + ttl, t, ua])
            .await?;
        Ok(tok)
    }
    pub async fn session(&self, token: &str) -> anyhow::Result<Option<Session>> {
        if token.is_empty() {
            return Ok(None);
        }
        let t = now();
        let h = digest(token);
        let r = self.db.one("SELECT npub, created_at, expires_at, last_seen FROM dash_sessions WHERE token_hash=? AND expires_at>=?", p![h.clone(), t]).await?;
        let Some(r) = r else { return Ok(None) };
        if t - i(&r, "last_seen") > 60 {
            self.db.execute("UPDATE dash_sessions SET last_seen=? WHERE token_hash=?", p![t, h]).await?;
        }
        Ok(Some(Session { npub: s(&r, "npub"), created_at: i(&r, "created_at"), expires_at: i(&r, "expires_at") }))
    }
    pub async fn end_session(&self, token: &str) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM dash_sessions WHERE token_hash=?", p![digest(token)]).await?;
        Ok(())
    }
    pub async fn end_all_sessions(&self, npub: &str) -> anyhow::Result<usize> {
        self.db.execute("DELETE FROM dash_sessions WHERE npub=?", p![npub]).await
    }

    pub async fn users(&self) -> anyhow::Result<Vec<Row>> {
        self.db.all("SELECT username, npub, created_at, updated_at, created_by, last_login, locked_until FROM dash_users ORDER BY username", p![]).await
    }
    pub async fn user(&self, username: &str) -> anyhow::Result<Option<Row>> {
        self.db.one("SELECT * FROM dash_users WHERE username=?", p![username]).await
    }
    pub async fn users_for(&self, npub: &str) -> anyhow::Result<Vec<String>> {
        Ok(self
            .db
            .all("SELECT username FROM dash_users WHERE npub=? ORDER BY username", p![npub])
            .await?
            .iter()
            .map(|r| s(r, "username"))
            .collect())
    }
    pub async fn create_user(
        &self,
        username: &str,
        npub: &str,
        password: &str,
        created_by: &str,
    ) -> anyhow::Result<()> {
        let ok = (3..=32).contains(&username.len())
            && username.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
        if !ok {
            return Err(
                PasswordError("Usernames are 3–32 letters, numbers, dots, dashes or underscores.".into()).into()
            );
        }
        check_new_password(password, username)?;
        if self.user(username).await?.is_some() {
            return Err(PasswordError("That username is taken.".into()).into());
        }
        let pw = password.to_string();
        let hashed = tokio::task::spawn_blocking(move || hash_password(&pw)).await?;
        let t = now();
        self.db
            .execute(
                "INSERT INTO dash_users (username,npub,pw_hash,created_at,updated_at,created_by) VALUES (?,?,?,?,?,?)",
                p![username, npub, hashed, t, t, created_by],
            )
            .await?;
        Ok(())
    }
    pub async fn set_password(&self, username: &str, password: &str) -> anyhow::Result<()> {
        check_new_password(password, username)?;
        let pw = password.to_string();
        let hashed = tokio::task::spawn_blocking(move || hash_password(&pw)).await?;
        self.db
            .execute(
                "UPDATE dash_users SET pw_hash=?, updated_at=?, failed=0, locked_until=0 WHERE username=?",
                p![hashed, now(), username],
            )
            .await?;
        Ok(())
    }
    pub async fn delete_user(&self, username: &str) -> anyhow::Result<bool> {
        Ok(self.db.execute("DELETE FROM dash_users WHERE username=?", p![username]).await? > 0)
    }
    /// (npub, "") on success, (None, why) otherwise. Takes as long for a missing user as for a wrong password.
    pub async fn check_login(&self, username: &str, password: &str) -> anyhow::Result<(Option<String>, String)> {
        let row = self.user(username).await?;
        let t = now();
        let pw = password.to_string();
        let Some(row) = row else {
            let dummy = DUMMY.get_or_init(|| hash_password("not a real password at all")).clone();
            let _ = tokio::task::spawn_blocking(move || verify_password(&pw, &dummy)).await;
            return Ok((None, "Wrong username or password.".into()));
        };
        let locked = i(&row, "locked_until");
        if locked > t {
            return Ok((None, format!("Too many wrong passwords. Try again in {} min.", ((locked - t) / 60).max(1))));
        }
        let stored = s(&row, "pw_hash");
        let good = tokio::task::spawn_blocking(move || verify_password(&pw, &stored)).await?;
        let name = s(&row, "username");
        if !good {
            let failed = i(&row, "failed") + 1;
            let until = if failed >= LOCK_AFTER { t + LOCK_SECONDS } else { 0 };
            self.db
                .execute(
                    "UPDATE dash_users SET failed=?, locked_until=? WHERE username=?",
                    p![if until > 0 { 0 } else { failed }, until, name],
                )
                .await?;
            return Ok((None, "Wrong username or password.".into()));
        }
        self.db
            .execute("UPDATE dash_users SET failed=0, locked_until=0, last_login=? WHERE username=?", p![t, name])
            .await?;
        Ok((Some(s(&row, "npub")), String::new()))
    }

    pub async fn audit(&self, npub: &str, action: &str, detail: &str, guild_id: &str) -> anyhow::Result<()> {
        let d: String = detail.chars().take(500).collect();
        self.db
            .insert(
                "INSERT INTO dash_audit (at,npub,guild_id,action,detail) VALUES (?,?,?,?,?)",
                p![now(), npub, guild_id, action, d],
            )
            .await?;
        Ok(())
    }
    pub async fn audit_log(&self, guild_id: Option<&str>, limit: i64, offset: i64) -> anyhow::Result<Vec<Row>> {
        match guild_id {
            None => self.db.all("SELECT * FROM dash_audit ORDER BY id DESC LIMIT ? OFFSET ?", p![limit, offset]).await,
            Some(g) => {
                self.db
                    .all(
                        "SELECT * FROM dash_audit WHERE guild_id IN (?, '') ORDER BY id DESC LIMIT ? OFFSET ?",
                        p![g, limit, offset],
                    )
                    .await
            }
        }
    }
    pub async fn audit_count(&self, guild_id: &str) -> anyhow::Result<i64> {
        Ok(self
            .db
            .scalar("SELECT COUNT(*) FROM dash_audit WHERE guild_id IN (?, '')", p![guild_id], Value::from(0))
            .await?
            .as_i64()
            .unwrap_or(0))
    }

    pub async fn access_rules(&self) -> anyhow::Result<std::collections::HashMap<String, Value>> {
        let rows = self.db.all("SELECT guild_id, rules FROM dash_access", p![]).await?;
        Ok(rows
            .iter()
            .map(|r| (s(r, "guild_id"), serde_json::from_str(&s(r, "rules")).unwrap_or(Value::Null)))
            .collect())
    }
    pub async fn set_access_rules(&self, guild_id: &str, rules: &Value, npub: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO dash_access (guild_id,rules,updated_by,updated_at) VALUES (?,?,?,?) ON CONFLICT(guild_id) DO UPDATE SET \
                 rules=excluded.rules, updated_by=excluded.updated_by, updated_at=excluded.updated_at",
                p![guild_id, rules.to_string(), npub, now()],
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_match_python() {
        // made by Python: hashlib.scrypt(b"correct horse battery", salt=bytes(16), n=2**15, r=8, p=1, dklen=32)
        let py = "scrypt$32768$8$1$00000000000000000000000000000000$e3f23af74a745077312da6405266f85fe8e0eb862a560910467d23bb51c0d351";
        assert!(verify_password("correct horse battery", py));
        let h = hash_password("correct horse battery");
        assert!(verify_password("correct horse battery", &h));
        assert!(!verify_password("wrong", &h));
        assert!(check_new_password("short", "").is_err());
        assert!(check_new_password("lucky-edgelord", "Lucky-Edgelord").is_err());
    }
}
