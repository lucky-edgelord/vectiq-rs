//! Typed access to the tables, mirroring Python Vectiq's `stores/`. Values are JSON in the same columns, so
//! either bot reads what the other wrote.

use serde_json::{Map, Value};

use crate::db::{s, Db};
use crate::p;

pub mod dashboard;
pub mod events;
pub mod fun;
pub mod members;
pub mod moderation;
pub mod safety;

#[derive(Clone)]
pub struct Stores {
    pub settings: Settings,
    pub overrides: Overrides,
    pub cases: moderation::Cases,
    pub appeals: moderation::Appeals,
    pub softbans: moderation::Softbans,
    pub activity: members::Activity,
    pub onboarding: members::Onboarding,
    pub role_menus: members::RoleMenus,
    pub challenges: members::Challenges,
    pub gate: members::Gate,
    pub levels: fun::Levels,
    pub economy: fun::Economy,
    pub giveaways: fun::Giveaways,
    pub tickets: safety::Tickets,
    pub image_blocks: safety::ImageBlocks,
    pub events: events::Events,
    pub notify: safety::Notify,
    pub games: fun::GameStats,
    pub dashboard: dashboard::Dashboard,
}

impl Stores {
    pub fn new(db: Db) -> Stores {
        Stores {
            settings: Settings { db: db.clone() },
            overrides: Overrides { db: db.clone() },
            cases: moderation::Cases { db: db.clone() },
            appeals: moderation::Appeals { db: db.clone() },
            softbans: moderation::Softbans { db: db.clone() },
            activity: members::Activity { db: db.clone() },
            onboarding: members::Onboarding { db: db.clone() },
            role_menus: members::RoleMenus { db: db.clone() },
            challenges: members::Challenges { db: db.clone() },
            gate: members::Gate { db: db.clone() },
            levels: fun::Levels { db: db.clone() },
            economy: fun::Economy { db: db.clone() },
            giveaways: fun::Giveaways { db: db.clone() },
            tickets: safety::Tickets { db: db.clone() },
            image_blocks: safety::ImageBlocks { db: db.clone() },
            events: events::Events { db: db.clone() },
            notify: safety::Notify { db: db.clone() },
            games: fun::GameStats { db: db.clone() },
            dashboard: dashboard::Dashboard { db },
        }
    }
}

/// Per-community settings changed at runtime (`guild_settings`). The global ones use guild id "".
#[derive(Clone)]
pub struct Settings {
    db: Db,
}

impl Settings {
    pub async fn get(&self, guild: &str, key: &str) -> anyhow::Result<Option<Value>> {
        let row = self.db.one("SELECT value FROM guild_settings WHERE guild_id=? AND key=?", p![guild, key]).await?;
        Ok(row.map(|r| serde_json::from_str(&s(&r, "value")).unwrap_or(Value::Null)))
    }
    pub async fn get_or(&self, guild: &str, key: &str, default: Value) -> anyhow::Result<Value> {
        Ok(self.get(guild, key).await?.unwrap_or(default))
    }
    pub async fn set(&self, guild: &str, key: &str, value: &Value) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO guild_settings (guild_id,key,value) VALUES (?,?,?) ON CONFLICT(guild_id,key) DO UPDATE SET value=excluded.value",
                p![guild, key, value.to_string()],
            )
            .await?;
        Ok(())
    }
    pub async fn unset(&self, guild: &str, key: &str) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM guild_settings WHERE guild_id=? AND key=?", p![guild, key]).await?;
        Ok(())
    }
    pub async fn all(&self, guild: &str) -> anyhow::Result<Map<String, Value>> {
        let rows =
            self.db.all("SELECT key, value FROM guild_settings WHERE guild_id=? ORDER BY key", p![guild]).await?;
        Ok(rows.iter().map(|r| (s(r, "key"), serde_json::from_str(&s(r, "value")).unwrap_or(Value::Null))).collect())
    }
}

/// Settings edited on the dashboard (`config_overrides`), layered over config.yaml.
#[derive(Clone)]
pub struct Overrides {
    db: Db,
}

impl Overrides {
    pub async fn all(&self) -> anyhow::Result<Map<String, Value>> {
        let rows = self.db.all("SELECT path, value FROM config_overrides ORDER BY path", p![]).await?;
        Ok(rows.iter().map(|r| (s(r, "path"), serde_json::from_str(&s(r, "value")).unwrap_or(Value::Null))).collect())
    }
    pub async fn set(&self, path: &str, value: &Value, npub: &str) -> anyhow::Result<()> {
        self.db
            .execute(
                "INSERT INTO config_overrides (path,value,updated_by,updated_at) VALUES (?,?,?,?) \
                 ON CONFLICT(path) DO UPDATE SET value=excluded.value, updated_by=excluded.updated_by, updated_at=excluded.updated_at",
                p![path, value.to_string(), npub, crate::embed::chrono_now()],
            )
            .await?;
        Ok(())
    }
    pub async fn clear(&self, path: &str) -> anyhow::Result<()> {
        self.db.execute("DELETE FROM config_overrides WHERE path=?", p![path]).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn settings_round_trip_as_json_like_python() {
        let db = Db::memory().await.unwrap();
        let st = Stores::new(db.clone());
        st.settings.set("g1", "command_limits", &json!({"ping": ["r1"]})).await.unwrap();
        assert_eq!(st.settings.get("g1", "command_limits").await.unwrap(), Some(json!({"ping": ["r1"]})));
        // stored exactly the way Python's json.dumps would leave it readable
        let raw = db.scalar("SELECT value FROM guild_settings", p![], Value::Null).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(raw.as_str().unwrap()).unwrap(), json!({"ping": ["r1"]}));
        assert_eq!(st.settings.all("g1").await.unwrap().len(), 1);
        st.settings.unset("g1", "command_limits").await.unwrap();
        assert_eq!(st.settings.get("g1", "command_limits").await.unwrap(), None);
    }

    #[tokio::test]
    async fn overrides_round_trip() {
        let st = Stores::new(Db::memory().await.unwrap());
        st.overrides.set("updates.notify", &json!(false), "npub1").await.unwrap();
        st.overrides.set("updates.notify", &json!(true), "npub1").await.unwrap();
        assert_eq!(st.overrides.all().await.unwrap()["updates.notify"], json!(true));
    }
}
