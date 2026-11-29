//! A Discord-compatible webhook server (the Python SDK's `vector.ext.webhooks`).
//!
//! Anything that can post to a Discord webhook (CI, Grafana, GitHub, uptime monitors, scripts) can post to a
//! Vector channel by swapping the URL for `https://your-host/api/webhooks/<id>/<token>`. Supported:
//! Discord execute (JSON or multipart `payload_json` + files, `?wait=true`), `/slack` and `/github` bodies,
//! the webhook itself (GET/PATCH/DELETE), its messages (GET/PATCH/DELETE), the `/api/v8`–`/api/v10`
//! prefixes, `Retry-After` rate limiting, Discord-shaped errors, and `/admin/webhooks` with a bearer key.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{FromRequest, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::bot::Bot;
use crate::embed::Embed;
use crate::webhooks::{Store, Webhook};

const PREFIXES: [&str; 4] = ["/api", "/api/v10", "/api/v9", "/api/v8"];
const RATE: (usize, f64) = (5, 2.0);
const MAX_FILE: usize = 25 * 1024 * 1024;
const MAX_CONTENT: usize = 2000;
const MAX_EMBEDS: usize = 10;

pub struct Hooks {
    bot: Arc<Bot>,
    store: Arc<Store>,
    admin_key: Option<String>,
    base_url: String,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

type S = Arc<Hooks>;

fn err(status: u16, message: &str, code: i64) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), Json(json!({"message": message, "code": code})))
        .into_response()
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

impl Hooks {
    fn limited(&self, key: &str) -> Option<f64> {
        let now = Instant::now();
        let mut hits = self.hits.lock().unwrap();
        let q = hits.entry(key.to_string()).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t).as_secs_f64() > RATE.1) {
            q.pop_front();
        }
        if q.len() >= RATE.0 {
            let wait = RATE.1 - now.duration_since(q[0]).as_secs_f64();
            return Some((wait * 1000.0).round() / 1000.0);
        }
        q.push_back(now);
        None
    }

    fn auth(&self, wid: &str, token: &str) -> Result<Webhook, Response> {
        match self.store.verify(wid, token) {
            Some(w) => Ok(w),
            None if self.store.get(wid).is_some() => Err(err(401, "Invalid Webhook Token", 50027)),
            None => Err(err(404, "Unknown Webhook", 10015)),
        }
    }
}

fn public(w: &Webhook) -> Value {
    json!({"id": w.id, "type": 1, "name": w.name, "avatar": null, "channel_id": w.channel_id, "guild_id": w.community_id,
           "application_id": null, "token": null})
}

fn colour(v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => n.as_u64().map(|x| x as u32),
        Value::String(s) => {
            let h = s.trim_start_matches('#');
            if h.len() == 3 || h.len() == 6 {
                u32::from_str_radix(h, 16).ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

fn st(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn opt(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from)
}

/// A Discord embed object → our Embed (colour kept alongside for echoing back).
pub fn embed_from(d: &Value) -> (Embed, Option<u32>) {
    let mut e = Embed::new(st(d, "title")).description(st(d, "description"));
    if let Some(u) = opt(d, "url") {
        e = e.url(u);
    }
    if let Some(a) = d.get("author").filter(|a| a.is_object()) {
        e = e.author(st(a, "name"), opt(a, "url"));
    }
    for f in d.get("fields").and_then(Value::as_array).into_iter().flatten() {
        e = e.field(st(f, "name"), st(f, "value"), f.get("inline").and_then(Value::as_bool).unwrap_or(false));
    }
    if let Some(f) = d.get("footer").filter(|f| f.is_object()) {
        e = e.footer(st(f, "text"));
    }
    for k in ["image", "thumbnail"] {
        if let Some(u) = d.get(k).and_then(|i| opt(i, "url")) {
            e = e.image(u);
        }
    }
    if let Some(t) =
        d.get("timestamp").and_then(Value::as_str).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
    {
        e = e.timestamp(t.timestamp());
    }
    (e, d.get("color").and_then(colour))
}

/// Our Embed → a Discord embed object.
pub fn embed_to(e: &Embed, color: Option<u32>) -> Value {
    let mut m = Map::new();
    let mut put = |k: &str, v: Value| {
        m.insert(k.into(), v);
    };
    if !e.title.is_empty() {
        put("title", json!(e.title));
    }
    if !e.description.is_empty() {
        put("description", json!(e.description));
    }
    if let Some(u) = &e.url {
        put("url", json!(u));
    }
    if let Some(c) = color {
        put("color", json!(c));
    }
    if let Some((n, u)) = &e.author {
        put("author", json!({"name": n, "url": u}));
    }
    if !e.fields.is_empty() {
        put(
            "fields",
            json!(e
                .fields
                .iter()
                .map(|f| json!({"name": f.name, "value": f.value, "inline": f.inline}))
                .collect::<Vec<_>>()),
        );
    }
    if !e.footer.is_empty() {
        put("footer", json!({"text": e.footer}));
    }
    if let Some(i) = e.images.first() {
        put("image", json!({"url": i}));
    }
    if let Some(t) = e.timestamp.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) {
        put("timestamp", json!(t.to_rfc3339()));
    }
    put("type", json!("rich"));
    Value::Object(m)
}

type Built = (String, Vec<(Embed, Option<u32>)>);

/// A Discord "execute webhook" body → (text, embeds). `username` becomes a bold first line.
pub fn discord_payload(p: &Value) -> Result<Built, (String, i64)> {
    let content = match p.get("content") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err(("content: must be a string".into(), 50035)),
    };
    if content.chars().count() > MAX_CONTENT {
        return Err((format!("content: Must be {MAX_CONTENT} or fewer in length."), 50035));
    }
    let raw = match p.get("embeds") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) if a.len() <= MAX_EMBEDS => a.clone(),
        _ => return Err((format!("embeds: Must be {MAX_EMBEDS} or fewer in length."), 50035)),
    };
    let embeds = raw.iter().filter(|e| e.is_object()).map(embed_from).collect();
    let content = match p.get("username").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        Some(n) if !content.is_empty() => format!("**{n}**\n{content}"),
        Some(n) => format!("**{n}**"),
        None => content,
    };
    Ok((content, embeds))
}

/// A Slack incoming-webhook body (`text` + `attachments`) → (text, embeds).
pub fn slack_payload(p: &Value) -> Built {
    let mut text = p
        .get("text")
        .map(|t| t.as_str().map(String::from).unwrap_or_else(|| t.to_string()))
        .filter(|t| t != "null")
        .unwrap_or_default();
    let mut embeds = vec![];
    for a in p.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        let mut e =
            Embed::new(st(a, "title")).description(opt(a, "text").or_else(|| opt(a, "fallback")).unwrap_or_default());
        if let Some(u) = opt(a, "title_link") {
            e = e.url(u);
        }
        if let Some(n) = opt(a, "author_name") {
            e = e.author(n, opt(a, "author_link"));
        }
        for f in a.get("fields").and_then(Value::as_array).into_iter().flatten() {
            let v = f
                .get("value")
                .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))
                .unwrap_or_default();
            e = e.field(st(f, "title"), v, f.get("short").and_then(Value::as_bool).unwrap_or(false));
        }
        if let Some(f) = opt(a, "footer") {
            e = e.footer(f);
        }
        if let Some(i) = opt(a, "image_url") {
            e = e.image(i);
        }
        if let Some(ts) = a
            .get("ts")
            .and_then(|t| t.as_i64().or_else(|| t.as_str().and_then(|s| s.parse::<f64>().ok()).map(|f| f as i64)))
        {
            e = e.timestamp(ts);
        }
        embeds.push((e, a.get("color").and_then(colour)));
    }
    if let Some(n) = p.get("username").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        text = if text.is_empty() { format!("**{n}**") } else { format!("**{n}**\n{text}") };
    }
    if text.chars().count() > MAX_CONTENT {
        text = text.chars().take(MAX_CONTENT - 1).collect::<String>() + "…";
    }
    embeds.truncate(MAX_EMBEDS);
    (text, embeds)
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A GitHub delivery → (text, embeds); None for events we don't render.
pub fn github_payload(event: &str, p: &Value) -> Option<Built> {
    let repo = p["repository"]["full_name"].as_str().unwrap_or("").to_string();
    let sender = p["sender"]["login"].as_str().unwrap_or("").to_string();
    let mut e = Embed::new("")
        .author(if sender.is_empty() { repo.clone() } else { sender.clone() }, opt(&p["sender"], "html_url"));
    match event {
        "ping" => {
            e.title = format!("Webhook connected: {repo}");
            e.description = st(p, "zen");
        }
        "push" => {
            let commits = p["commits"].as_array().cloned().unwrap_or_default();
            if commits.is_empty() {
                return None;
            }
            let branch = st(p, "ref").replace("refs/heads/", "");
            e.title =
                format!("[{repo}:{branch}] {} new commit{}", commits.len(), if commits.len() != 1 { "s" } else { "" });
            e.url = opt(p, "compare");
            let mut d: Vec<String> = commits
                .iter()
                .take(8)
                .map(|c| {
                    format!(
                        "[`{}`]({}) {}",
                        cut(&st(c, "id"), 7),
                        st(c, "url"),
                        cut(st(c, "message").lines().next().unwrap_or(""), 80)
                    )
                })
                .collect();
            if commits.len() > 8 {
                d.push(format!("… and {} more", commits.len() - 8));
            }
            e.description = d.join("\n");
        }
        "issues" | "pull_request" => {
            let obj = if p["issue"].is_object() { &p["issue"] } else { &p["pull_request"] };
            let mut action = st(p, "action");
            if event == "pull_request" && action == "closed" && obj["merged"].as_bool().unwrap_or(false) {
                action = "merged".into();
            }
            if !matches!(action.as_str(), "opened" | "closed" | "reopened" | "merged") {
                return None;
            }
            let kind = if event == "pull_request" { "Pull request" } else { "Issue" };
            e.title = cut(&format!("[{repo}] {kind} {action}: #{} {}", obj["number"], st(obj, "title")), 250);
            e.url = opt(obj, "html_url");
            e.description = if action == "opened" { cut(&st(obj, "body"), 300) } else { String::new() };
        }
        "issue_comment" => {
            if st(p, "action") != "created" {
                return None;
            }
            let (i, c) = (&p["issue"], &p["comment"]);
            e.title = cut(&format!("[{repo}] New comment on #{}: {}", i["number"], st(i, "title")), 250);
            e.url = opt(c, "html_url");
            e.description = cut(&st(c, "body"), 400);
        }
        "release" => {
            if st(p, "action") != "published" {
                return None;
            }
            let r = &p["release"];
            e.title = cut(&format!("[{repo}] Release {}: {}", st(r, "tag_name"), st(r, "name")), 250);
            e.url = opt(r, "html_url");
            e.description = cut(&st(r, "body"), 400);
        }
        "star" if st(p, "action") == "created" => {
            e.title = format!("⭐ {sender} starred {repo}");
            e.url = opt(&p["repository"], "html_url");
        }
        "fork" => {
            e.title = format!("🍴 {sender} forked {repo}");
            e.url = opt(&p["forkee"], "html_url");
        }
        _ => return None,
    }
    Some((String::new(), vec![(e, Some(0x59fcb3))]))
}

fn message_json(
    id: &str,
    w: &Webhook,
    name: &str,
    content: &str,
    embeds: &[(Embed, Option<u32>)],
    edited: bool,
) -> Value {
    let ts = chrono::Utc::now().to_rfc3339();
    json!({"id": id, "type": 0, "content": content, "channel_id": w.channel_id, "webhook_id": w.id,
           "author": {"id": w.id, "username": name, "avatar": null, "discriminator": "0000", "bot": true},
           "attachments": [], "embeds": embeds.iter().map(|(e, c)| embed_to(e, *c)).collect::<Vec<_>>(), "mentions": [], "mention_roles": [],
           "mention_everyone": false, "pinned": false, "tts": false, "flags": 0, "components": [],
           "timestamp": ts, "edited_timestamp": if edited { json!(ts) } else { Value::Null }})
}

fn render(text: &str, embeds: &[(Embed, Option<u32>)]) -> String {
    let mut parts: Vec<String> = vec![];
    if !text.is_empty() {
        parts.push(text.to_string());
    }
    parts.extend(embeds.iter().map(|(e, _)| e.to_markdown()));
    parts.join("\n\n")
}

/// The request body: (JSON payload, files).
async fn read_body(req: Request, state: &S) -> Result<(Value, Vec<(String, Vec<u8>)>), Response> {
    let ctype = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bad = || err(400, "Cannot parse request body as JSON", 50109);
    if ctype.starts_with("multipart/form-data") {
        let mut mp = axum::extract::Multipart::from_request(req, state).await.map_err(|_| bad())?;
        let (mut payload, mut files) = (json!({}), vec![]);
        while let Ok(Some(f)) = mp.next_field().await {
            let name = f.name().unwrap_or("").to_string();
            let filename = f.file_name().map(String::from);
            let data = f.bytes().await.map_err(|_| bad())?;
            if name == "payload_json" {
                payload = serde_json::from_slice(&data).map_err(|_| bad())?;
            } else if filename.is_some() || !data.is_empty() {
                if data.len() > MAX_FILE {
                    return Err(err(400, "files: file too large", 40005));
                }
                files.push((filename.unwrap_or(name), data.to_vec()));
            }
        }
        return Ok((payload, files));
    }
    let raw = Bytes::from_request(req, state).await.map_err(|_| bad())?;
    if ctype.starts_with("application/x-www-form-urlencoded") {
        let form: HashMap<String, String> = form_urlencoded::parse(&raw).into_owned().collect();
        return match form.get("payload") {
            Some(p) => serde_json::from_str(p).map(|v| (v, vec![])).map_err(|_| bad()),
            None => Ok((json!(form), vec![])),
        };
    }
    if raw.is_empty() {
        return Ok((json!({}), vec![]));
    }
    serde_json::from_slice(&raw).map(|v| (v, vec![])).map_err(|_| bad())
}

fn waits(q: &HashMap<String, String>) -> bool {
    q.get("wait").is_some_and(|v| matches!(v.to_lowercase().as_str(), "true" | "1" | "yes" | "on"))
}

#[allow(clippy::too_many_arguments)]
async fn deliver(
    h: &Hooks,
    w: &Webhook,
    text: &str,
    embeds: &[(Embed, Option<u32>)],
    files: Vec<(String, Vec<u8>)>,
    wait: bool,
    shown: Option<&str>,
    username: Option<&str>,
) -> Response {
    if text.is_empty() && embeds.is_empty() && files.is_empty() {
        return err(400, "Cannot send an empty message", 50006);
    }
    if let Some(retry) = h.limited(&w.id) {
        let mut r = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"message": "You are being rate limited.", "code": 0, "retry_after": retry, "global": false})),
        )
            .into_response();
        if let Ok(v) = HeaderValue::from_str(&retry.to_string()) {
            r.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return r;
    }
    let mut sent = None;
    let body = render(text, embeds);
    if !body.is_empty() {
        match h.bot.vector.send(&w.channel_id, &body).await {
            Ok(id) => sent = Some(id),
            Err(_) => return err(404, "Unknown Channel", 10003),
        }
    }
    for (name, data) in files {
        match h.bot.vector.send_bytes(&w.channel_id, data, &name, "").await {
            Ok(id) => sent = Some(id),
            Err(_) => return err(404, "Unknown Channel", 10003),
        }
    }
    let id = sent.unwrap_or_default();
    h.store.add_message(&id, &w.id, &w.channel_id);
    if !wait {
        return no_content();
    }
    Json(message_json(&id, w, username.unwrap_or(&w.name), shown.unwrap_or(text), embeds, false)).into_response()
}

async fn execute(
    State(h): State<S>,
    Path((wid, token)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let (payload, files) = match read_body(req, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let (text, embeds) = match discord_payload(&payload) {
        Ok(x) => x,
        Err((m, c)) => return err(400, &m, c),
    };
    let shown = payload.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let username = payload.get("username").and_then(Value::as_str).map(String::from);
    deliver(&h, &w, &text, &embeds, files, waits(&q), Some(&shown), username.as_deref()).await
}

async fn execute_slack(
    State(h): State<S>,
    Path((wid, token)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let (payload, files) = match read_body(req, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let (text, embeds) = slack_payload(&payload);
    deliver(&h, &w, &text, &embeds, files, waits(&q), None, None).await
}

async fn execute_github(
    State(h): State<S>,
    Path((wid, token)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let event = req.headers().get("x-github-event").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (payload, _) = match read_body(req, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match github_payload(&event, &payload) {
        None => no_content(),
        Some((text, embeds)) => deliver(&h, &w, &text, &embeds, vec![], waits(&q), None, None).await,
    }
}

async fn get_hook(State(h): State<S>, Path((wid, token)): Path<(String, String)>) -> Response {
    match h.auth(&wid, &token) {
        Ok(w) => Json(public(&w)).into_response(),
        Err(r) => r,
    }
}

async fn patch_hook(State(h): State<S>, Path((wid, token)): Path<(String, String)>, raw: Bytes) -> Response {
    let mut w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let body: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
    if let Some(n) = body.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        h.store.rename(&w.id, n);
        w.name = n.chars().take(80).collect();
    }
    Json(public(&w)).into_response()
}

async fn delete_hook(State(h): State<S>, Path((wid, token)): Path<(String, String)>) -> Response {
    match h.auth(&wid, &token) {
        Ok(w) => {
            h.store.delete(&w.id);
            no_content()
        }
        Err(r) => r,
    }
}

fn own_message(h: &Hooks, w: &Webhook, mid: &str) -> Result<String, Response> {
    h.store.message_channel(mid, &w.id).ok_or_else(|| err(404, "Unknown Message", 10008))
}

async fn get_message(State(h): State<S>, Path((wid, token, mid)): Path<(String, String, String)>) -> Response {
    let w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    match own_message(&h, &w, &mid) {
        Ok(_) => Json(message_json(&mid, &w, &w.name, "", &[], false)).into_response(),
        Err(r) => r,
    }
}

async fn edit_message(
    State(h): State<S>,
    Path((wid, token, mid)): Path<(String, String, String)>,
    req: Request,
) -> Response {
    let w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let chan = match own_message(&h, &w, &mid) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let (payload, _) = match read_body(req, &h).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let (text, embeds) = match discord_payload(&payload) {
        Ok(x) => x,
        Err((m, c)) => return err(400, &m, c),
    };
    let first: Vec<_> = embeds.iter().take(1).cloned().collect();
    if h.bot.vector.edit(&chan, &mid, &render(&text, &first)).await.is_err() {
        return err(404, "Unknown Message", 10008);
    }
    Json(message_json(&mid, &w, &w.name, &text, &embeds, true)).into_response()
}

async fn delete_message(State(h): State<S>, Path((wid, token, mid)): Path<(String, String, String)>) -> Response {
    let w = match h.auth(&wid, &token) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let chan = match own_message(&h, &w, &mid) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if h.bot.vector.delete(&chan, &mid).await.is_err() {
        return err(404, "Unknown Message", 10008);
    }
    h.store.drop_message(&mid);
    no_content()
}

fn admin(h: &Hooks, headers: &HeaderMap) -> Result<(), Response> {
    let Some(key) = &h.admin_key else { return Err(err(403, "admin API is disabled (no admin key configured)", 0)) };
    let got = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
    let want = format!("Bearer {key}");
    let same = got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    if same {
        Ok(())
    } else {
        Err(err(401, "Unauthorized", 50027))
    }
}

async fn admin_create(State(h): State<S>, headers: HeaderMap, raw: Bytes) -> Response {
    if let Err(r) = admin(&h, &headers) {
        return r;
    }
    let body: Value = serde_json::from_slice(&raw).unwrap_or(json!({}));
    let channel_id = body
        .get("channel_id")
        .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))
        .unwrap_or_default();
    let mut community = None;
    for g in h.bot.vector.communities().await {
        if h.bot.vector.channels(&g).await.iter().any(|c| c.id == channel_id) {
            community = Some(g);
            break;
        }
    }
    let Some(community) = community else { return err(404, "Unknown Channel", 10003) };
    let name = opt(&body, "name").unwrap_or_else(|| "webhook".into());
    match h.store.create(&name, &channel_id, Some(&community), opt(&body, "created_by").as_deref()) {
        Ok((w, token)) => {
            let mut p = public(&w);
            p["token"] = json!(token);
            p["url"] = json!(crate::webhooks::url(&h.base_url, &w.id, &token));
            Json(p).into_response()
        }
        Err(e) => err(500, &e.to_string(), 0),
    }
}

async fn admin_list(State(h): State<S>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = admin(&h, &headers) {
        return r;
    }
    Json(json!(h.store.list(q.get("channel_id").map(String::as_str), None).iter().map(public).collect::<Vec<_>>()))
        .into_response()
}

async fn admin_delete(State(h): State<S>, headers: HeaderMap, Path(wid): Path<String>) -> Response {
    if let Err(r) = admin(&h, &headers) {
        return r;
    }
    if h.store.delete(&wid) {
        no_content()
    } else {
        err(404, "Unknown Webhook", 10015)
    }
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "ready": true}))
}

pub fn router(bot: Arc<Bot>, store: Arc<Store>, admin_key: Option<String>, base_url: String) -> Router {
    let state = Arc::new(Hooks { bot, store, admin_key, base_url, hits: Mutex::new(HashMap::new()) });
    let mut r = Router::new();
    for p in PREFIXES {
        let base = format!("{p}/webhooks/{{wid}}/{{token}}");
        r = r
            .route(&base, get(get_hook).post(execute).patch(patch_hook).delete(delete_hook))
            .route(&format!("{base}/slack"), axum::routing::post(execute_slack))
            .route(&format!("{base}/github"), axum::routing::post(execute_github))
            .route(&format!("{base}/messages/{{mid}}"), get(get_message).patch(edit_message).delete(delete_message));
    }
    r.route("/admin/webhooks", get(admin_list).post(admin_create))
        .route("/admin/webhooks/{wid}", delete(admin_delete))
        .route("/health", get(health))
        .fallback(|| async { err(404, "404: Not Found", 0) })
        .layer(axum::extract::DefaultBodyLimit::max(MAX_FILE * 2))
        .with_state(state)
}

/// Start the server on `webhooks.server.host`/`port`.
pub async fn serve(bot: Arc<Bot>) -> anyhow::Result<()> {
    let store =
        crate::modules::webhooks::store(&bot).ok_or_else(|| anyhow::anyhow!("the webhook store can't be opened"))?;
    let (host, port, base, key) = {
        let c = bot.config();
        let env = c.str("webhooks.server.admin_key_env", "WEBHOOKS_ADMIN_KEY");
        (
            c.str("webhooks.server.host", "0.0.0.0"),
            c.i64("webhooks.server.port", 8080),
            c.str("webhooks.server.base_url", ""),
            Some(c.env_var(&env)).filter(|k| !k.is_empty()),
        )
    };
    let listener = tokio::net::TcpListener::bind((host.as_str(), port as u16)).await?;
    let app = router(bot, store, key, base.clone());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("webhook server stopped: {e}");
        }
    });
    tracing::info!("webhook server on {host}:{port} (public {base})");
    Ok(())
}
