//! What a plugin can ask of the bot (`interface host` in wit/plugin.wit), with its permissions checked on each call.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use wasmtime::component::ResourceTable;
use wasmtime::StoreLimits;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use super::vectiq::plugin::host::Host;
use super::vectiq::plugin::types::{self, Channel, HttpRequest, HttpResponse, Role};
use crate::bot::Bot;
use crate::embed::Embed;

/// The most a plugin may keep in its store.
pub const STORAGE_LIMIT: i64 = 10_000_000;
const HTTP_LIMIT: usize = 5_000_000;
static PLAIN_HTTP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests only: let plugins reach plain-http servers on this computer (127.0.0.1), for a stand-in web service.
pub fn allow_local_http_for_tests(on: bool) {
    PLAIN_HTTP.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// What the manifest's `permissions` allow.
#[derive(Clone, Debug, Default)]
pub struct Perms {
    pub http: Vec<String>,
    pub storage: bool,
    pub members: bool,
    pub dm: bool,
    pub roles: bool,
    pub moderate: Vec<String>,
    pub secrets: Vec<String>,
}

impl Perms {
    pub fn of(wasm: &Value) -> Perms {
        let p = &wasm["permissions"];
        let list = |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        let events: Vec<String> = list(&wasm["events"]);
        Perms {
            http: list(&p["http"]),
            storage: p["storage"] == true,
            members: p["members"] == true || events.iter().any(|e| e == "members"),
            dm: p["dm"] == true,
            roles: p["roles"] == true,
            moderate: list(&p["moderate"]),
            secrets: list(&p["secrets"]),
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        let host = host.to_lowercase();
        self.http.iter().any(|h| match h.strip_prefix("*.") {
            Some(base) => host == base || host.ends_with(&format!(".{base}")),
            None => host == *h,
        })
    }
}

fn denied<T>(what: &str) -> wasmtime::Result<Result<T, String>> {
    Ok(Err(format!("not allowed: this plugin didn't ask for permission to {what}")))
}

/// A plugin's own key-value store: `<data>/plugins/<id>.db`.
pub struct Kv {
    db: Mutex<Connection>,
}

impl Kv {
    pub fn open(path: &Path) -> rusqlite::Result<Kv> {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let db = Connection::open(path)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value BLOB NOT NULL)")?;
        Ok(Kv { db: Mutex::new(db) })
    }
    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.db().query_row("SELECT value FROM kv WHERE key=?", [key], |r| r.get(0)).optional().ok().flatten()
    }
    pub fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
        let db = self.db();
        let used: i64 = db
            .query_row("SELECT COALESCE(SUM(LENGTH(key) + LENGTH(value)), 0) FROM kv WHERE key<>?", [key], |r| r.get(0))
            .unwrap_or(0);
        if used + (key.len() + value.len()) as i64 > STORAGE_LIMIT {
            return Err("its storage is full (10 MB)".into());
        }
        db.execute("INSERT OR REPLACE INTO kv VALUES (?, ?)", params![key, value])
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    pub fn delete(&self, key: &str) {
        let _ = self.db().execute("DELETE FROM kv WHERE key=?", [key]);
    }
    pub fn keys(&self, prefix: &str) -> Vec<String> {
        let pattern = format!("{}%", prefix.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        self.db()
            .prepare("SELECT key FROM kv WHERE key LIKE ? ESCAPE '\\' ORDER BY key LIMIT 10000")
            .and_then(|mut q| q.query_map([pattern], |r| r.get(0))?.collect())
            .unwrap_or_default()
    }
}

/// Everything a plugin's instance carries.
pub struct HostState {
    pub id: String,
    pub perms: Perms,
    /// Set for the length of each call into the plugin.
    pub bot: Option<Arc<Bot>>,
    pub kv: Option<Arc<Kv>>,
    pub started: Instant,
    pub limits: StoreLimits,
    wasi: WasiCtx,
    table: ResourceTable,
}

impl HostState {
    pub fn new(id: &str, perms: Perms, data_dir: &Path) -> HostState {
        let kv = perms.storage.then(|| Kv::open(&store_path(data_dir, id)).ok().map(Arc::new)).flatten();
        HostState {
            id: id.to_string(),
            perms,
            bot: None,
            kv,
            started: Instant::now(),
            limits: wasmtime::StoreLimitsBuilder::new()
                .memory_size(super::MEMORY_LIMIT)
                .instances(64)
                .tables(64)
                .build(),
            // nothing inherited: no files, no environment, no sockets; stdout and stderr go nowhere
            wasi: WasiCtx::builder().build(),
            table: ResourceTable::new(),
        }
    }

    fn bot(&self) -> wasmtime::Result<Arc<Bot>> {
        self.bot.clone().ok_or_else(|| wasmtime::format_err!("the plugin called the bot outside a call"))
    }
}

pub fn store_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("plugins").join(format!("{id}.db"))
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl types::Host for HostState {}

fn r<T>(v: anyhow::Result<T>) -> wasmtime::Result<Result<T, String>> {
    Ok(v.map_err(|e| format!("{e:#}")))
}

/// An embed card from the plugin's JSON (the Python plugin API's embed fields).
pub fn card(v: &Value) -> Embed {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let mut e = Embed::new(s("title")).description(s("description"));
    for f in v["fields"].as_array().into_iter().flatten() {
        e = e.field(f["name"].as_str().unwrap_or(""), f["value"].as_str().unwrap_or(""), f["inline"] == true);
    }
    if !s("footer").is_empty() {
        e = e.footer(s("footer"));
    }
    if !s("url").is_empty() {
        e = e.url(s("url"));
    }
    if !s("image").is_empty() {
        e = e.image(s("image"));
    }
    if let Some(t) = v["timestamp"].as_i64() {
        e = e.timestamp(t);
    }
    e
}

impl Host for HostState {
    async fn send(&mut self, chat_id: String, text: String) -> wasmtime::Result<Result<String, String>> {
        let bot = self.bot()?;
        r(bot.vector.send(&chat_id, &cut(&text)).await)
    }

    async fn reply(
        &mut self,
        chat_id: String,
        message_id: String,
        text: String,
    ) -> wasmtime::Result<Result<String, String>> {
        let bot = self.bot()?;
        r(bot.vector.reply(&chat_id, &message_id, &cut(&text)).await)
    }

    async fn send_card(&mut self, chat_id: String, card_json: String) -> wasmtime::Result<Result<String, String>> {
        let bot = self.bot()?;
        let Ok(v) = serde_json::from_str::<Value>(&card_json) else { return Ok(Err("the card isn't JSON".into())) };
        r(bot.vector.send(&chat_id, &card(&v).to_markdown()).await)
    }

    async fn send_file(
        &mut self,
        chat_id: String,
        reply_to: Option<String>,
        data: Vec<u8>,
        filename: String,
        caption: String,
    ) -> wasmtime::Result<Result<String, String>> {
        let bot = self.bot()?;
        if data.len() > 50_000_000 {
            return Ok(Err("the file is bigger than 50 MB".into()));
        }
        let name: String =
            filename.chars().filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).take(100).collect();
        let name = if name.is_empty() { "file".to_string() } else { name };
        match reply_to {
            Some(id) => r(bot.vector.reply_bytes(&chat_id, &id, data, &name, &caption).await),
            None => r(bot.vector.send_bytes(&chat_id, data, &name, &caption).await),
        }
    }

    async fn react(
        &mut self,
        chat_id: String,
        message_id: String,
        emoji: String,
    ) -> wasmtime::Result<Result<(), String>> {
        let bot = self.bot()?;
        r(bot.vector.react(&chat_id, &message_id, &emoji).await)
    }

    async fn edit(
        &mut self,
        chat_id: String,
        message_id: String,
        text: String,
    ) -> wasmtime::Result<Result<(), String>> {
        let bot = self.bot()?;
        r(bot.vector.edit(&chat_id, &message_id, &cut(&text)).await)
    }

    async fn dm(&mut self, npub: String, text: String) -> wasmtime::Result<Result<String, String>> {
        if !self.perms.dm {
            return denied("send direct messages");
        }
        let bot = self.bot()?;
        r(bot.vector.dm(&npub, &cut(&text)).await)
    }

    async fn name_of(&mut self, npub: String) -> wasmtime::Result<String> {
        Ok(self.bot()?.name_of(&npub).await)
    }

    async fn community_name(&mut self, community_id: String) -> wasmtime::Result<String> {
        Ok(self.bot()?.vector.community_name(&community_id).await)
    }

    async fn channels(&mut self, community_id: String) -> wasmtime::Result<Vec<Channel>> {
        let bot = self.bot()?;
        Ok(bot.vector.channels(&community_id).await.into_iter().map(|c| Channel { id: c.id, name: c.name }).collect())
    }

    async fn members(&mut self, community_id: String) -> wasmtime::Result<Result<Vec<String>, String>> {
        if !self.perms.members {
            return denied("see who is in a community");
        }
        Ok(Ok(self.bot()?.vector.members(&community_id).await))
    }

    async fn roles(&mut self, community_id: String) -> wasmtime::Result<Vec<Role>> {
        let bot = self.bot()?;
        Ok(bot.vector.roles(&community_id).await.into_iter().map(|x| Role { id: x.id, name: x.name }).collect())
    }

    async fn member_roles(&mut self, community_id: String, npub: String) -> wasmtime::Result<Vec<String>> {
        Ok(self.bot()?.vector.member_roles(&community_id, &npub).await)
    }

    async fn can(&mut self, community_id: String, npub: String, perms: u64) -> wasmtime::Result<bool> {
        let bot = self.bot()?;
        Ok(bot.config().is_owner(&npub) || bot.vector.can(&community_id, &npub, perms))
    }

    async fn is_owner(&mut self, npub: String) -> wasmtime::Result<bool> {
        Ok(self.bot()?.config().is_owner(&npub))
    }

    async fn me(&mut self) -> wasmtime::Result<String> {
        Ok(self.bot()?.vector.npub())
    }

    async fn delete_message(&mut self, chat_id: String, message_id: String) -> wasmtime::Result<Result<(), String>> {
        if !self.perms.moderate.iter().any(|m| m == "delete") {
            return denied("delete messages");
        }
        let bot = self.bot()?;
        r(bot.vector.delete(&chat_id, &message_id).await)
    }

    async fn moderate(
        &mut self,
        action: String,
        community_id: String,
        npub: String,
        reason: String,
        minutes: u32,
    ) -> wasmtime::Result<Result<String, String>> {
        let need = match action.as_str() {
            "kick" => "kick",
            "ban" | "unban" => "ban",
            "timeout" | "untimeout" => "timeout",
            _ => return Ok(Err(format!("unknown action {action}: kick, ban, unban, timeout or untimeout"))),
        };
        if !self.perms.moderate.iter().any(|m| m == need) {
            return denied(&format!("{need} people"));
        }
        let bot = self.bot()?;
        let g = community_id.as_str();
        if action != "unban" && action != "untimeout" {
            // the bot's own checks: never its owners, the community's owner or its moderators, nor itself
            if bot.config().is_owner(&npub)
                || bot.vector.is_owner(g, &npub)
                || bot.vector.can(g, &npub, crate::vector::perm::MANAGE_MESSAGES)
                || npub == bot.vector.npub()
            {
                return Ok(Err("they're exempt: owners and moderators can't be moderated by a plugin".into()));
            }
        }
        let v = &bot.vector;
        let done = match action.as_str() {
            "kick" => v.kick(g, &npub).await,
            "ban" => v.ban(g, &npub).await,
            "unban" => v.unban(g, &npub).await,
            "timeout" if minutes == 0 => return Ok(Err("a timeout needs minutes above 0".into())),
            "timeout" => v.timeout(g, &npub, minutes as u64 * 60).await,
            _ => v.untimeout(g, &npub).await,
        };
        if let Err(e) = done {
            return Ok(Err(format!("{e:#}")));
        }
        let label =
            format!("{}: {}", self.id, if reason.trim().is_empty() { "no reason given" } else { reason.trim() });
        let expires = (action == "timeout").then(|| chrono::Utc::now().timestamp() + minutes as i64 * 60);
        let me = bot.vector.npub();
        let case = if bot.on("moderation") {
            crate::modules::moderation::record(&bot, g, &npub, &me, &action, &label, expires).await.ok().map(|c| c.id)
        } else {
            bot.stores.cases.add(g, &npub, &me, &action, &label, expires).await.ok().map(|c| c.id)
        };
        Ok(Ok(case.map(|id| format!("case {id}")).unwrap_or_else(|| "done".into())))
    }

    async fn set_role(
        &mut self,
        community_id: String,
        npub: String,
        role_id: String,
        give: bool,
    ) -> wasmtime::Result<Result<(), String>> {
        if !self.perms.roles {
            return denied("give and take roles");
        }
        let bot = self.bot()?;
        if give {
            r(bot.vector.add_role(&community_id, &npub, &role_id).await)
        } else {
            r(bot.vector.remove_role(&community_id, &npub, &role_id).await)
        }
    }

    async fn settings(&mut self) -> wasmtime::Result<String> {
        let bot = self.bot()?;
        let id = self.id.clone();
        Ok(plugin::settings(&bot, &id).to_string())
    }

    async fn prefix(&mut self) -> wasmtime::Result<String> {
        Ok(self.bot()?.config().prefix())
    }

    async fn store_get(&mut self, key: String) -> wasmtime::Result<Option<Vec<u8>>> {
        Ok(self.kv.as_ref().and_then(|k| k.get(&key)))
    }

    async fn store_set(&mut self, key: String, value: Vec<u8>) -> wasmtime::Result<Result<(), String>> {
        match &self.kv {
            None if !self.perms.storage => denied("keep data"),
            None => Ok(Err("its storage couldn't be opened".into())),
            Some(kv) if key.len() > 512 => {
                let _ = kv;
                Ok(Err("keys are at most 512 bytes".into()))
            }
            Some(kv) => Ok(kv.set(&key, &value)),
        }
    }

    async fn store_delete(&mut self, key: String) -> wasmtime::Result<()> {
        if let Some(kv) = &self.kv {
            kv.delete(&key);
        }
        Ok(())
    }

    async fn store_keys(&mut self, prefix: String) -> wasmtime::Result<Vec<String>> {
        Ok(self.kv.as_ref().map(|k| k.keys(&prefix)).unwrap_or_default())
    }

    async fn secret(&mut self, name: String) -> wasmtime::Result<Option<String>> {
        if !self.perms.secrets.contains(&name) {
            return Ok(None);
        }
        let v = self.bot()?.config().env_var(&name);
        Ok((!v.is_empty()).then_some(v))
    }

    async fn http(&mut self, req: HttpRequest) -> wasmtime::Result<Result<HttpResponse, String>> {
        let Ok(url) = url::Url::parse(&req.url) else { return Ok(Err(format!("'{}' isn't a web address", req.url))) };
        let host = url.host_str().unwrap_or("").to_string();
        let local_test = PLAIN_HTTP.load(std::sync::atomic::Ordering::SeqCst) && host == "127.0.0.1";
        if url.scheme() != "https" && !local_test {
            return Ok(Err("only https:// addresses can be reached".into()));
        }
        if !self.perms.host_allowed(&host) && !local_test {
            return denied(&format!("reach {host}"));
        }
        let method = match req.method.to_uppercase().as_str() {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "PATCH" => reqwest::Method::PATCH,
            "DELETE" => reqwest::Method::DELETE,
            m => return Ok(Err(format!("{m} isn't a method plugins can use"))),
        };
        if req.body.len() > HTTP_LIMIT {
            return Ok(Err("the request body is bigger than 5 MB".into()));
        }
        let client = match vector_sdk::net::build_http_client(std::time::Duration::from_secs(20)) {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        let mut q = client.request(method, url.as_str()).header("user-agent", format!("Vectiq plugin {}", self.id));
        for (k, v) in &req.headers {
            q = q.header(k.as_str(), v.as_str());
        }
        let resp = match q.body(req.body).send().await {
            Ok(r) => r,
            Err(e) => return Ok(Err(format!("couldn't reach {host}: {e}"))),
        };
        let landed = resp.url().host_str().unwrap_or("").to_string();
        if landed != host && !self.perms.host_allowed(&landed) {
            return Ok(Err(format!("{host} redirected to {landed}, which this plugin may not reach")));
        }
        let status = resp.status().as_u16();
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
            .collect();
        let mut body = vec![];
        let mut resp = resp;
        loop {
            match resp.chunk().await {
                Ok(Some(c)) => {
                    body.extend_from_slice(&c);
                    if body.len() > HTTP_LIMIT {
                        return Ok(Err("the answer is bigger than 5 MB".into()));
                    }
                }
                Ok(None) => break,
                Err(e) => return Ok(Err(format!("couldn't read {host}'s answer: {e}"))),
            }
        }
        Ok(Ok(HttpResponse { status, headers, body }))
    }

    async fn log(&mut self, level: String, text: String) -> wasmtime::Result<()> {
        let text: String = text.chars().take(2000).collect();
        let id = &self.id;
        match level.as_str() {
            "error" => tracing::error!("plugin {id}: {text}"),
            "warn" => tracing::warn!("plugin {id}: {text}"),
            "debug" => tracing::debug!("plugin {id}: {text}"),
            _ => tracing::info!("plugin {id}: {text}"),
        }
        Ok(())
    }
}

fn cut(text: &str) -> String {
    text.chars().take(8000).collect()
}

use super::plugin;
