//! SQLite, with the same schema and `PRAGMA user_version` numbering as Python Vectiq, so either bot can open the
//! other's `vectiq.db`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{params_from_iter, Connection};
use serde_json::{Map, Value};

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

pub type Row = Map<String, Value>;

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

/// Turn JSON-ish values into SQL parameters: `p![gid, uid, 3]`.
#[macro_export]
macro_rules! p {
    ($($x:expr),* $(,)?) => { vec![$($crate::db::to_sql($x)),*] };
}

pub trait IntoSql {
    fn into_sql(self) -> Sql;
}
impl IntoSql for &str {
    fn into_sql(self) -> Sql {
        Sql::Text(self.to_string())
    }
}
impl IntoSql for String {
    fn into_sql(self) -> Sql {
        Sql::Text(self)
    }
}
impl IntoSql for &String {
    fn into_sql(self) -> Sql {
        Sql::Text(self.clone())
    }
}
impl IntoSql for i64 {
    fn into_sql(self) -> Sql {
        Sql::Integer(self)
    }
}
impl IntoSql for i32 {
    fn into_sql(self) -> Sql {
        Sql::Integer(self as i64)
    }
}
impl IntoSql for u64 {
    fn into_sql(self) -> Sql {
        Sql::Integer(self as i64)
    }
}
impl IntoSql for usize {
    fn into_sql(self) -> Sql {
        Sql::Integer(self as i64)
    }
}
impl IntoSql for bool {
    fn into_sql(self) -> Sql {
        Sql::Integer(self as i64)
    }
}
impl IntoSql for f64 {
    fn into_sql(self) -> Sql {
        Sql::Real(self)
    }
}
impl<T: IntoSql> IntoSql for Option<T> {
    fn into_sql(self) -> Sql {
        self.map_or(Sql::Null, IntoSql::into_sql)
    }
}
pub fn to_sql(x: impl IntoSql) -> Sql {
    x.into_sql()
}

fn cell(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
    }
}

impl Db {
    /// Open (creating folders as needed), set the same pragmas as Python Vectiq, and migrate.
    pub async fn open(path: &Path) -> anyhow::Result<Db> {
        let path = path.to_path_buf();
        let conn = tokio::task::spawn_blocking(move || -> anyhow::Result<Connection> {
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            Ok(Connection::open(&path)?)
        })
        .await??;
        Self::setup(conn).await
    }

    pub async fn memory() -> anyhow::Result<Db> {
        Self::setup(Connection::open_in_memory()?).await
    }

    async fn setup(conn: Connection) -> anyhow::Result<Db> {
        for pragma in ["journal_mode=WAL", "foreign_keys=ON", "synchronous=NORMAL", "busy_timeout=5000"] {
            conn.query_row(&format!("PRAGMA {pragma}"), [], |_| Ok(())).or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(()),
                e => Err(e),
            })?;
        }
        let db = Db { conn: Arc::new(Mutex::new(conn)) };
        db.migrate().await?;
        Ok(db)
    }

    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let conn = self.conn.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let mut c = conn.lock().unwrap_or_else(|p| p.into_inner());
            f(&mut c)
        })
        .await??)
    }

    /// Run synchronous code on the connection while holding it, e.g. a transaction nothing else can interleave with.
    pub async fn with_conn<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        self.run(f).await
    }

    /// Apply each migration newer than `PRAGMA user_version`, each in its own transaction.
    pub async fn migrate(&self) -> anyhow::Result<usize> {
        self.run(|c| {
            let current: usize = c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
            for (i, script) in MIGRATIONS.iter().enumerate() {
                let version = i + 1;
                if version <= current {
                    continue;
                }
                c.execute_batch(&format!("BEGIN;\n{script}\nPRAGMA user_version = {version};\nCOMMIT;"))?;
            }
            Ok(MIGRATIONS.len())
        })
        .await
    }

    pub async fn version(&self) -> anyhow::Result<i64> {
        self.run(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0))).await
    }

    /// Run a statement; returns the number of rows changed.
    pub async fn execute(&self, sql: &str, params: Vec<Sql>) -> anyhow::Result<usize> {
        let sql = sql.to_string();
        self.run(move |c| c.execute(&sql, params_from_iter(params))).await
    }

    /// Run an INSERT; returns the new row id.
    pub async fn insert(&self, sql: &str, params: Vec<Sql>) -> anyhow::Result<i64> {
        let sql = sql.to_string();
        self.run(move |c| {
            c.execute(&sql, params_from_iter(params))?;
            Ok(c.last_insert_rowid())
        })
        .await
    }

    pub async fn all(&self, sql: &str, params: Vec<Sql>) -> anyhow::Result<Vec<Row>> {
        let sql = sql.to_string();
        self.run(move |c| {
            let mut stmt = c.prepare(&sql)?;
            let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
            let rows = stmt.query_map(params_from_iter(params), |r| {
                let mut row = Map::new();
                for (i, n) in names.iter().enumerate() {
                    row.insert(n.clone(), cell(r.get_ref(i)?));
                }
                Ok(row)
            })?;
            rows.collect()
        })
        .await
    }

    pub async fn one(&self, sql: &str, params: Vec<Sql>) -> anyhow::Result<Option<Row>> {
        Ok(self.all(sql, params).await?.into_iter().next())
    }

    /// The first column of the first row, or `default`.
    pub async fn scalar(&self, sql: &str, params: Vec<Sql>, default: Value) -> anyhow::Result<Value> {
        Ok(self
            .one(sql, params)
            .await?
            .and_then(|r| r.into_iter().next().map(|(_, v)| v))
            .filter(|v| !v.is_null())
            .unwrap_or(default))
    }

    /// Run several statements atomically.
    pub async fn batch(&self, script: &str) -> anyhow::Result<()> {
        let script = script.to_string();
        self.run(move |c| c.execute_batch(&script)).await
    }

    /// Replace the whole database with the one in `src`, in place, while it stays open. Refuses a newer schema.
    pub async fn restore_from(&self, src: &Path) -> anyhow::Result<()> {
        let schema: i64 = Connection::open(src)?.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(schema as usize <= MIGRATIONS.len(), "that restore point is from a newer version of Vectiq");
        let src = src.to_path_buf();
        self.with_conn(move |c| c.restore(rusqlite::MAIN_DB, &src, None::<fn(rusqlite::backup::Progress)>)).await
    }

    /// Copy the whole database to `dest` while it stays in use (SQLite's online backup).
    pub async fn snapshot(&self, dest: &Path) -> anyhow::Result<()> {
        let dest = dest.to_path_buf();
        self.run(move |c| {
            let mut out = Connection::open(&dest)?;
            let backup = rusqlite::backup::Backup::new(c, &mut out)?;
            backup.run_to_completion(256, std::time::Duration::from_millis(0), None)
        })
        .await
    }
}

/// Read a column as a string, whatever SQLite stored.
pub fn s(row: &Row, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}

pub fn i(row: &Row, key: &str) -> i64 {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn opt_i(row: &Row, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Null) | None => None,
        _ => Some(i(row, key)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrates_to_the_same_version_as_python() {
        let db = Db::memory().await.unwrap();
        assert_eq!(db.version().await.unwrap() as usize, MIGRATIONS.len());
        assert_eq!(MIGRATIONS.len(), 11);
        // tables from the first and the last migration exist
        for t in ["mod_cases", "guild_settings", "ban_appeals", "onboarding"] {
            let n = db
                .scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?", p![t], Value::from(0))
                .await
                .unwrap();
            assert_eq!(n, Value::from(1), "{t}");
        }
        assert_eq!(db.migrate().await.unwrap(), 11, "migrating again is a no-op");
    }

    #[tokio::test]
    async fn queries_round_trip() {
        let db = Db::memory().await.unwrap();
        db.execute("INSERT INTO guild_settings (guild_id,key,value) VALUES (?,?,?)", p!["g", "k", "\"v\""])
            .await
            .unwrap();
        let row = db.one("SELECT * FROM guild_settings WHERE guild_id=?", p!["g"]).await.unwrap().unwrap();
        assert_eq!(s(&row, "key"), "k");
        assert!(db.one("SELECT * FROM guild_settings WHERE guild_id=?", p!["none"]).await.unwrap().is_none());
        assert_eq!(
            db.scalar("SELECT COUNT(*) FROM guild_settings", p![], Value::from(0)).await.unwrap(),
            Value::from(1)
        );
    }

    #[tokio::test]
    async fn opens_a_file_and_snapshots_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("sub/vectiq.db")).await.unwrap();
        db.execute("INSERT INTO guild_settings (guild_id,key,value) VALUES ('g','k','1')", p![]).await.unwrap();
        let copy = dir.path().join("copy.db");
        db.snapshot(&copy).await.unwrap();
        let again = Db::open(&copy).await.unwrap();
        assert_eq!(
            again.scalar("SELECT value FROM guild_settings", p![], Value::Null).await.unwrap(),
            Value::from("1")
        );
    }
}
