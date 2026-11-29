//! The web dashboard (Python `dashboard/server.py`): sign-in by Vector DM or password, then the same JSON API
//! the single-page front end (`assets/dashboard/app.js`, unchanged) calls.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::bot::Bot;

pub mod access;
pub mod community;
pub mod hooks;
pub mod settings;
pub mod structure;
pub mod verify;

use access::{clean_npub, Access};

pub const COOKIE: &str = "vectiq_session";
pub const GENERIC_SENT: &str = "If that account can manage a community here, a sign-in code is on its way in Vector.";

/// An error the front end shows: `{"detail": "..."}` with a status.
#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl ApiError {
    pub fn new(code: u16, msg: impl Into<String>) -> ApiError {
        ApiError(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST), msg.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"detail": self.1}))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("dashboard: {e:#}");
        ApiError::new(500, "Something went wrong on the bot's side.")
    }
}

pub type ApiResult<T = Json<Value>> = Result<T, ApiError>;

pub fn fail<T>(code: u16, msg: impl Into<String>) -> ApiResult<T> {
    Err(ApiError::new(code, msg))
}

/// Sliding-window limiter kept in memory.
pub struct RateLimit {
    limit: usize,
    window: Duration,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimit {
    pub fn new(limit: usize, window_secs: u64) -> RateLimit {
        RateLimit { limit, window: Duration::from_secs(window_secs), hits: Mutex::new(HashMap::new()) }
    }
    pub fn allow(&self, key: &str) -> bool {
        let mut all = self.hits.lock().unwrap();
        let q = all.entry(key.to_string()).or_default();
        while q.front().is_some_and(|t| t.elapsed() > self.window) {
            q.pop_front();
        }
        if q.len() >= self.limit {
            return false;
        }
        q.push_back(Instant::now());
        true
    }
}

pub struct Web {
    pub bot: Arc<Bot>,
    pub access: Access,
    ip_limit: RateLimit,
    verify_limit: RateLimit,
    login_limit: RateLimit,
}

pub type Shared = Arc<Web>;

pub fn cookie(headers: &HeaderMap) -> String {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{COOKIE}=")).map(String::from))
        .unwrap_or_default()
}

/// The JSON object a POST/PUT sent.
pub fn body(bytes: &Bytes) -> ApiResult<serde_json::Map<String, Value>> {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => fail(400, "Send a JSON object."),
        Err(_) => fail(400, "Send JSON."),
    }
}

pub fn text(m: &serde_json::Map<String, Value>, k: &str) -> String {
    match m.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}

impl Web {
    pub fn new(bot: Arc<Bot>) -> Shared {
        Arc::new(Web {
            bot,
            access: Access::default(),
            ip_limit: RateLimit::new(10, 600),
            verify_limit: RateLimit::new(20, 600),
            login_limit: RateLimit::new(20, 600),
        })
    }

    /// The signed-in npub, or 401/403.
    pub async fn current(&self, headers: &HeaderMap) -> ApiResult<String> {
        let Some(s) = self.bot.stores.dashboard.session(&cookie(headers)).await? else {
            return fail(401, "Please sign in.");
        };
        if !self.access.may_sign_in(&self.bot, &s.npub).await {
            return fail(403, "You no longer manage any community this bot serves.");
        }
        Ok(s.npub)
    }

    pub async fn owner(&self, headers: &HeaderMap) -> ApiResult<String> {
        let npub = self.current(headers).await?;
        if !self.access.is_owner(&self.bot, &npub).await {
            return fail(403, "Only bot owners can do that.");
        }
        Ok(npub)
    }

    pub async fn community(&self, gid: &str, npub: &str) -> ApiResult<String> {
        match self.access.guild(&self.bot, npub, gid).await {
            Some(g) => Ok(g),
            None => fail(404, "Community not found, or you don't manage it."),
        }
    }

    pub async fn audit(&self, npub: &str, action: &str, detail: &str, gid: &str) {
        let _ = self.bot.stores.dashboard.audit(npub, action, detail, gid).await;
    }

    pub async fn person(&self, npub: &str) -> Value {
        let name = self.bot.name_of(npub).await;
        let name = if name.is_empty() || name.starts_with("npub1") {
            format!("{}…", npub.chars().take(12).collect::<String>())
        } else {
            name
        };
        json!({"id": npub, "name": name, "avatar": self.bot.vector.avatar_url(npub).await})
    }

    fn secure(&self) -> bool {
        self.bot.config().str("dashboard.base_url", "").starts_with("https://")
    }

    /// The Set-Cookie header for a fresh session, after auditing the sign-in.
    async fn begin(&self, headers: &HeaderMap, npub: &str, how: &str) -> ApiResult<HeaderValue> {
        let days = self.bot.config().i64("dashboard.session_days", 7);
        let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
        let tok = self.bot.stores.dashboard.new_session(npub, days * 86400, ua).await?;
        self.audit(npub, "signed in", how, "").await;
        let secure = if self.secure() { "; Secure" } else { "" };
        Ok(HeaderValue::from_str(&format!(
            "{COOKIE}={tok}; Max-Age={}; Path=/; HttpOnly; SameSite=Strict{secure}",
            days * 86400
        ))
        .unwrap_or(HeaderValue::from_static("")))
    }

    /// DM a sign-in code and link.
    pub async fn send_link(&self, npub: &str) {
        let (minutes, base) = {
            let c = self.bot.config();
            (c.i64("dashboard.code_minutes", 10), c.str("dashboard.base_url", "").trim_end_matches('/').to_string())
        };
        let Ok((code, link)) = self.bot.stores.dashboard.new_login(npub, minutes * 60).await else { return };
        let text = format!(
            "🔐 **Vectiq dashboard sign-in**\nCode: **{code}**\nOr open: {base}/auth/link?t={link}\nIt works once and expires in {minutes} minutes. If you didn't ask for this, ignore it."
        );
        if let Err(e) = self.bot.vector.dm(npub, &text).await {
            tracing::warn!("could not DM a sign-in code to {}: {e:#}", npub.chars().take(12).collect::<String>());
        }
    }
}

fn clear_cookie() -> HeaderValue {
    HeaderValue::from_str(&format!("{COOKIE}=\"\"; Max-Age=0; Path=/")).unwrap_or(HeaderValue::from_static(""))
}

/// The caller's address, put on every request by [`guard`].
#[derive(Clone, Debug)]
pub struct ClientIp(pub String);

fn ip(addr: &ClientIp) -> String {
    addr.0.clone()
}

macro_rules! asset {
    ($path:literal, $mime:literal) => {
        ($mime, include_bytes!(concat!("../../assets/", $path)) as &[u8])
    };
}

fn static_file(name: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match name {
        "app.js" => asset!("dashboard/app.js", "text/javascript; charset=utf-8"),
        "app.css" => asset!("dashboard/app.css", "text/css; charset=utf-8"),
        "icon.svg" => asset!("dashboard/icon.svg", "image/svg+xml"),
        "index.html" => asset!("dashboard/index.html", "text/html; charset=utf-8"),
        _ => return None,
    })
}

fn font_file(name: &str) -> Option<&'static [u8]> {
    crate::render::FONT_FILES.iter().find(|f| f.0 == name).map(|f| f.1)
}

async fn index() -> Response {
    let (mime, bytes) = static_file("index.html").unwrap_or(("text/html", b""));
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache")], bytes).into_response()
}

async fn statics(Path(name): Path<String>) -> Response {
    match static_file(&name) {
        Some((mime, bytes)) if name != "index.html" => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn fonts(Path(name): Path<String>) -> Response {
    match font_file(&name) {
        Some(bytes) => ([(header::CONTENT_TYPE, "font/otf")], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Same-origin JSON only, security headers, and per-area access for community routes.
async fn guard(State(web): State<Shared>, mut req: Request, next: Next) -> Response {
    let who =
        req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_else(|| "?".into());
    req.extensions_mut().insert(ClientIp(who));
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let api = path.starts_with("/api/");
    if api
        && !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS)
        && req.headers().get("x-requested-with").and_then(|v| v.to_str().ok()) != Some("vectiq")
    {
        return (StatusCode::FORBIDDEN, Json(json!({"detail": "Missing X-Requested-With header."}))).into_response();
    }
    if api && path.starts_with("/api/c/") {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() > 3 {
            let gid = parts[3].to_string();
            let rest: Vec<&str> = parts[4..].iter().copied().filter(|p| !p.is_empty()).collect();
            if let Ok(Some(s)) = web.bot.stores.dashboard.session(&cookie(req.headers())).await {
                let lv = web.access.levels(&web.bot, &gid, &s.npub).await;
                if !lv.is_empty() && access::communities(&web.bot).await.contains(&gid) {
                    let (area, write) = access::area_of(method.as_str(), &rest);
                    if !web.access.allows(&web.bot, &gid, &s.npub, area, write).await {
                        let label = access::AREAS.iter().find(|a| Some(a.0) == area).map(|a| a.1).unwrap_or("");
                        let msg = match area {
                            None => {
                                "Only people with full access to this community's dashboard can do that.".to_string()
                            }
                            Some(a) if write && lv.get(a).map(String::as_str) == Some("view") => {
                                format!("You can look at {label} but not change it.")
                            }
                            _ => format!("You don't have access to {label} in this community."),
                        };
                        return (StatusCode::FORBIDDEN, Json(json!({"detail": msg}))).into_response();
                    }
                }
            }
        }
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'self'; img-src 'self' data: https: http:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    ));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

async fn auth_options(State(web): State<Shared>) -> Json<Value> {
    let me = web.bot.vector.npub();
    Json(
        json!({"password": true, "vector_code": web.bot.config().bool("dashboard.vector_code_login", true), "bot": web.person(&me).await}),
    )
}

async fn login(
    State(web): State<Shared>,
    axum::Extension(addr): axum::Extension<ClientIp>,
    headers: HeaderMap,
    raw: Bytes,
) -> ApiResult<Response> {
    let data = body(&raw)?;
    if !web.login_limit.allow(&ip(&addr)) {
        return fail(429, "Too many sign-in attempts. Try again in a few minutes.");
    }
    let username: String = text(&data, "username").trim().chars().take(64).collect();
    let password: String = text(&data, "password").chars().take(256).collect();
    if username.is_empty() || password.is_empty() {
        return fail(400, "Enter your username and password.");
    }
    let (npub, why) = web.bot.stores.dashboard.check_login(&username, &password).await?;
    let Some(npub) = npub else { return fail(401, why) };
    if !web.access.may_sign_in(&web.bot, &npub).await {
        return fail(403, "This account's Vector npub doesn't manage any community this bot serves.");
    }
    let c = web.begin(&headers, &npub, &format!("password ({username})")).await?;
    Ok(([(header::SET_COOKIE, c)], Json(json!({"ok": true}))).into_response())
}

async fn request_code(
    State(web): State<Shared>,
    axum::Extension(addr): axum::Extension<ClientIp>,
    raw: Bytes,
) -> ApiResult {
    if !web.bot.config().bool("dashboard.vector_code_login", true) {
        return fail(403, "Sign-in with a Vector code is turned off. Use your username and password.");
    }
    let data = body(&raw)?;
    if !web.ip_limit.allow(&ip(&addr)) {
        return fail(429, "Too many sign-in attempts. Try again in a few minutes.");
    }
    let Some(npub) = clean_npub(&text(&data, "npub")) else { return fail(400, "That doesn't look like an npub.") };
    // same answer either way: no account probing
    if web.access.may_sign_in(&web.bot, &npub).await && web.bot.stores.dashboard.recent_logins(&npub, 600).await? < 3 {
        web.send_link(&npub).await;
    }
    Ok(Json(json!({"ok": true, "message": GENERIC_SENT})))
}

async fn verify(
    State(web): State<Shared>,
    axum::Extension(addr): axum::Extension<ClientIp>,
    headers: HeaderMap,
    raw: Bytes,
) -> ApiResult<Response> {
    let data = body(&raw)?;
    let npub = clean_npub(&text(&data, "npub"));
    let code = text(&data, "code").trim().to_string();
    if !web.verify_limit.allow(&ip(&addr)) {
        return fail(429, "Too many attempts. Try again in a few minutes.");
    }
    let good = match &npub {
        Some(n) if !code.is_empty() && code.chars().all(|c| c.is_ascii_digit()) => {
            web.bot.stores.dashboard.redeem_code(n, &code).await?
        }
        _ => false,
    };
    let Some(npub) = npub.filter(|_| good) else {
        return fail(400, "That code is wrong or has expired. Ask for a new one.");
    };
    if !web.access.may_sign_in(&web.bot, &npub).await {
        return fail(403, "You don't manage any community this bot serves.");
    }
    let c = web.begin(&headers, &npub, "Vector code").await?;
    Ok(([(header::SET_COOKIE, c)], Json(json!({"ok": true}))).into_response())
}

#[derive(serde::Deserialize)]
struct LinkQuery {
    #[serde(default)]
    t: String,
}

async fn magic(State(web): State<Shared>, headers: HeaderMap, Query(q): Query<LinkQuery>) -> Response {
    let npub = if !q.t.is_empty() && web.bot.config().bool("dashboard.vector_code_login", true) {
        web.bot.stores.dashboard.redeem_link(&q.t).await.ok().flatten()
    } else {
        None
    };
    let ok = match &npub {
        Some(n) => web.access.may_sign_in(&web.bot, n).await,
        None => false,
    };
    let Some(npub) = npub.filter(|_| ok) else {
        let html = "<p>This sign-in link has expired or was already used. <a href='/'>Ask for a new one</a>.</p>";
        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    };
    match web.begin(&headers, &npub, "Vector link").await {
        Ok(c) => (StatusCode::SEE_OTHER, [(header::LOCATION, HeaderValue::from_static("/")), (header::SET_COOKIE, c)])
            .into_response(),
        Err(e) => e.into_response(),
    }
}

async fn logout(State(web): State<Shared>, headers: HeaderMap) -> Response {
    let _ = web.bot.stores.dashboard.end_session(&cookie(&headers)).await;
    ([(header::SET_COOKIE, clear_cookie())], Json(json!({"ok": true}))).into_response()
}

async fn logout_all(State(web): State<Shared>, headers: HeaderMap) -> ApiResult<Response> {
    let npub = web.current(&headers).await?;
    let n = web.bot.stores.dashboard.end_all_sessions(&npub).await?;
    web.audit(&npub, "signed out everywhere", &format!("{n} session(s)"), "").await;
    Ok(([(header::SET_COOKIE, clear_cookie())], Json(json!({"ok": true, "ended": n}))).into_response())
}

async fn account(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    let npub = web.current(&headers).await?;
    let names = web.bot.stores.dashboard.users_for(&npub).await?;
    Ok(Json(json!({"npub": npub, "usernames": names})))
}

fn pw_error(e: anyhow::Error) -> ApiError {
    match e.downcast::<crate::stores::dashboard::PasswordError>() {
        Ok(p) => ApiError::new(400, p.0),
        Err(e) => e.into(),
    }
}

async fn account_create(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.current(&headers).await?;
    let data = body(&raw)?;
    if !web.bot.stores.dashboard.users_for(&npub).await?.is_empty() {
        return fail(409, "You already have a username. Change its password instead.");
    }
    let username = text(&data, "username").trim().to_string();
    web.bot.stores.dashboard.create_user(&username, &npub, &text(&data, "password"), &npub).await.map_err(pw_error)?;
    web.audit(&npub, "created own login", &username, "").await;
    Ok(Json(json!({"ok": true, "message": format!("You can now sign in as {username}.")})))
}

async fn account_password(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.current(&headers).await?;
    let data = body(&raw)?;
    let username = text(&data, "username").trim().to_string();
    let row = web.bot.stores.dashboard.user(&username).await?;
    if row.as_ref().is_none_or(|r| crate::db::s(r, "npub") != npub) {
        return fail(404, "That isn't your username.");
    }
    let (ok, why) = web.bot.stores.dashboard.check_login(&username, &text(&data, "current")).await?;
    if ok.is_none() {
        return fail(400, if why.contains("Wrong") { "Your current password is wrong.".to_string() } else { why });
    }
    web.bot.stores.dashboard.set_password(&username, &text(&data, "new")).await.map_err(pw_error)?;
    web.audit(&npub, "changed password", &username, "").await;
    Ok(Json(json!({"ok": true, "message": "Password changed."})))
}

async fn user_json(web: &Web, r: &crate::db::Row) -> Value {
    use crate::db::{i, s};
    let npub = s(r, "npub");
    json!({"username": s(r, "username"), "npub": npub, "person": web.person(&npub).await, "created_at": i(r, "created_at"),
           "updated_at": i(r, "updated_at"), "created_by": s(r, "created_by"), "last_login": r.get("last_login").cloned().unwrap_or(Value::Null),
           "locked": i(r, "locked_until") > crate::util::now(), "can_sign_in": web.access.may_sign_in(&web.bot, &npub).await})
}

async fn users(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    web.owner(&headers).await?;
    let mut out = vec![];
    for r in web.bot.stores.dashboard.users().await? {
        out.push(user_json(&web, &r).await);
    }
    Ok(Json(json!({"users": out})))
}

async fn users_create(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    let Some(target) = clean_npub(&text(&data, "npub")) else { return fail(400, "Give the npub this login is for.") };
    let username = text(&data, "username").trim().to_string();
    web.bot
        .stores
        .dashboard
        .create_user(&username, &target, &text(&data, "password"), &npub)
        .await
        .map_err(pw_error)?;
    web.audit(&npub, "created login", &format!("{username} → {target}"), "").await;
    let warn = if web.access.may_sign_in(&web.bot, &target).await {
        ""
    } else {
        " Note: that npub doesn't manage any community here yet, so it can't sign in until it does."
    };
    Ok(Json(json!({"ok": true, "message": format!("Created {username}.{warn}")})))
}

async fn users_reset(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(username): Path<String>,
    raw: Bytes,
) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    if web.bot.stores.dashboard.user(&username).await?.is_none() {
        return fail(404, "No such user.");
    }
    web.bot.stores.dashboard.set_password(&username, &text(&data, "password")).await.map_err(pw_error)?;
    web.audit(&npub, "reset password", &username, "").await;
    Ok(Json(json!({"ok": true, "message": format!("New password set for {username}. It also unlocks the account.")})))
}

async fn users_delete(State(web): State<Shared>, headers: HeaderMap, Path(username): Path<String>) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let Some(row) = web.bot.stores.dashboard.user(&username).await? else { return fail(404, "No such user.") };
    web.bot.stores.dashboard.delete_user(&username).await?;
    let theirs = crate::db::s(&row, "npub");
    let ended = if theirs == npub { 0 } else { web.bot.stores.dashboard.end_all_sessions(&theirs).await? };
    web.audit(&npub, "deleted login", &format!("{username} ({ended} session(s) ended)"), "").await;
    Ok(Json(json!({"ok": true, "message": format!("Deleted {username} and signed them out.")})))
}

/// Modules with a dashboard page: (module id, label, icon, scope, owner only).
fn panels(bot: &Bot) -> Vec<(String, String, String, String, bool)> {
    let mut out: Vec<_> = bot
        .modules
        .iter()
        .filter(|m| m.id().is_empty() || bot.config().enabled(m.id()))
        .filter_map(|m| {
            m.dashboard_page().map(|(l, i, s, o)| (m.id().to_string(), l.to_string(), i.to_string(), s.to_string(), o))
        })
        .collect();
    out.sort_by_key(|p| p.1.to_lowercase());
    out
}

async fn me(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    let npub = web.current(&headers).await?;
    let owner = web.access.is_owner(&web.bot, &npub).await;
    let mut person = web.person(&npub).await;
    person["name"] = json!(web.bot.name_of(&npub).await);
    let (prefix, modules) = {
        let c = web.bot.config();
        (c.prefix(), c.get("modules").cloned().unwrap_or(json!({})))
    };
    let modules: serde_json::Map<String, Value> = modules
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), json!(v.as_bool().unwrap_or(false)))).collect())
        .unwrap_or_default();
    let mut comms = vec![];
    for g in web.access.manageable(&web.bot, &npub).await {
        comms.push(json!({"id": g, "name": web.bot.vector.community_name(&g).await, "members": web.bot.vector.members(&g).await.len(),
                          "access": web.access.levels(&web.bot, &g, &npub).await, "configure": web.access.can_configure(&web.bot, &g, &npub).await}));
    }
    let panels: Vec<Value> = panels(&web.bot)
        .into_iter()
        .filter(|p| owner || !p.4)
        .map(|(m, l, i, s, o)| json!({"module": m, "label": l, "icon": i, "scope": s, "owner_only": o}))
        .collect();
    let me = web.bot.vector.npub();
    Ok(Json(
        json!({"user": person, "owner": owner, "bot": web.person(&me).await, "prefix": prefix, "modules": modules, "panels": panels, "communities": comms}),
    ))
}

async fn panel_module(
    web: &Web,
    name: &str,
    npub: &str,
    gid: Option<&str>,
    write: bool,
) -> ApiResult<(Arc<dyn crate::framework::Module>, Option<String>)> {
    let Some(spec) = panels(&web.bot).into_iter().find(|p| p.0 == name) else {
        return fail(404, "That module has no dashboard page, or it's switched off.");
    };
    if spec.4 && !web.access.is_owner(&web.bot, npub).await {
        return fail(403, "Only bot owners can open this page.");
    }
    let g = match gid {
        Some(g) => Some(web.community(g, npub).await?),
        None => None,
    };
    if let Some(g) = &g {
        if !web.access.allows(&web.bot, g, npub, Some("modules"), write).await {
            return fail(403, "You don't have access to module pages in this community.");
        }
    }
    if spec.3 == "community" && g.is_none() {
        return fail(400, "Pick a community first.");
    }
    let m = web
        .bot
        .modules
        .iter()
        .find(|m| m.id() == name)
        .cloned()
        .ok_or_else(|| ApiError::new(404, "That module has no dashboard page."))?;
    Ok((m, g))
}

#[derive(serde::Deserialize)]
struct GidQuery {
    #[serde(default)]
    gid: String,
}

async fn panel_get(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(q): Query<GidQuery>,
) -> ApiResult {
    let npub = web.current(&headers).await?;
    let (m, g) = panel_module(&web, &name, &npub, Some(q.gid.as_str()).filter(|g| !g.is_empty()), false).await?;
    let mut data = m
        .dashboard_panel(&web.bot, g.as_deref(), &npub)
        .await
        .map_err(|e| ApiError::new(500, format!("The module couldn't draw its page: {e}")))?;
    let owner = web.access.is_owner(&web.bot, &npub).await;
    if let Some(secs) = data.get_mut("sections").and_then(Value::as_array_mut) {
        for sec in secs.iter_mut().filter(|s| s["type"] == "actions") {
            if let Some(items) = sec.get_mut("items").and_then(Value::as_array_mut) {
                items.retain(|a| owner || !a["owner"].as_bool().unwrap_or(false));
                // hide owner-only buttons
            }
        }
    }
    Ok(Json(data))
}

async fn panel_action(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((name, action)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let npub = web.current(&headers).await?;
    let data = body(&raw)?;
    let gid = text(&data, "gid");
    let (m, g) = panel_module(&web, &name, &npub, Some(gid.as_str()).filter(|g| !g.is_empty()), true).await?;
    let page = m.dashboard_panel(&web.bot, g.as_deref(), &npub).await.map_err(|e| ApiError::new(500, e.to_string()))?;
    let item = page["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["type"] == "actions")
        .flat_map(|s| s["items"].as_array().cloned().unwrap_or_default())
        .find(|a| a["id"] == action.as_str());
    let Some(item) = item else { return fail(404, "That button isn't on this page.") };
    if item["owner"].as_bool().unwrap_or(false) && !web.access.is_owner(&web.bot, &npub).await {
        return fail(403, "Only bot owners can do that.");
    }
    let extra = data.get("data").cloned().unwrap_or(json!({}));
    let message = m
        .dashboard_action(&web.bot, &action, g.as_deref(), &npub, &extra)
        .await
        .map_err(|e| ApiError::new(400, e.to_string()))?;
    let label = item["label"].as_str().unwrap_or(&action).to_string();
    web.audit(&npub, &format!("{name}: {label}"), "", g.as_deref().unwrap_or("")).await;
    Ok(Json(json!({"ok": true, "message": if message.is_empty() { "Done.".to_string() } else { message }})))
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true}))
}

pub fn router(web: Shared) -> Router {
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/auth/options", get(auth_options))
        .route("/api/auth/login", post(login))
        .route("/api/auth/request", post(request_code))
        .route("/api/auth/verify", post(verify))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/logout-everywhere", post(logout_all))
        .route("/api/account", get(account).post(account_create))
        .route("/api/account/password", put(account_password))
        .route("/api/users", get(users).post(users_create))
        .route("/api/users/{username}/password", post(users_reset))
        .route("/api/users/{username}", delete(users_delete))
        .route("/api/me", get(me))
        .route("/api/panel/{name}", get(panel_get))
        .route("/api/panel/{name}/action/{action}", post(panel_action));
    let api = verify::routes(structure::routes(settings::routes(community::routes(api))));
    api.route("/", get(index))
        .route("/auth/link", get(magic))
        .route("/static/{name}", get(statics))
        .route("/fonts/{name}", get(fonts))
        .fallback(|| async { (StatusCode::NOT_FOUND, Json(json!({"detail": "Not Found"}))) })
        .layer(axum::middleware::from_fn_with_state(web.clone(), guard))
        .with_state(web)
}

/// Start the dashboard (once the bot is ready). Returns at once; the server runs in the background.
pub async fn serve(bot: Arc<Bot>) -> anyhow::Result<Shared> {
    let web = Web::new(bot.clone());
    web.access.load(&bot).await?;
    let (host, port, base) = {
        let c = bot.config();
        (c.str("dashboard.host", "127.0.0.1"), c.i64("dashboard.port", 8090), c.str("dashboard.base_url", ""))
    };
    let listener = tokio::net::TcpListener::bind((host.as_str(), port as u16)).await?;
    let app = router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("dashboard stopped: {e}");
        }
    });
    tracing::info!("dashboard on {host}:{port}, open {base}");
    Ok(web)
}

/// Only the verification page, for when the dashboard is off (`verification.mode: captcha`).
pub fn verify_router(web: Shared) -> Router {
    verify::routes(Router::new())
        .fallback(|| async { (StatusCode::NOT_FOUND, Json(json!({"detail": "Not Found"}))) })
        .layer(axum::middleware::from_fn_with_state(web.clone(), guard))
        .with_state(web)
}

/// Serve the verification page on the dashboard's address, without the dashboard.
pub async fn serve_verify(bot: Arc<Bot>) -> anyhow::Result<()> {
    let web = Web::new(bot.clone());
    let (host, port) = {
        let c = bot.config();
        (c.str("dashboard.host", "127.0.0.1"), c.i64("dashboard.port", 8090))
    };
    let listener = tokio::net::TcpListener::bind((host.as_str(), port as u16)).await?;
    let app = verify_router(web).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("verification page stopped: {e}");
        }
    });
    tracing::info!("verification page on {host}:{port} ({})", crate::modules::verification::public_url(&bot));
    Ok(())
}

/// For tests: run one request through the app without a socket.
pub async fn call(
    web: &Shared,
    method: &str,
    path: &str,
    cookie_value: Option<&str>,
    json_body: Option<Value>,
) -> (u16, Value, HeaderMap) {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder().method(method).uri(path).header("x-requested-with", "vectiq");
    if let Some(c) = cookie_value {
        req = req.header(header::COOKIE, format!("{COOKIE}={c}"));
    }
    let body = match json_body {
        Some(v) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = router(web.clone()).oneshot(req.body(body).unwrap_or_default()).await.unwrap_or_else(|e| match e {});
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), 64 * 1024 * 1024).await.unwrap_or_default();
    let value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value, headers)
}
