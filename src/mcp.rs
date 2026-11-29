//! Vectiq as an MCP server (Python `mcp_server.py`): lets Claude or any MCP client run your communities.
//!
//! Streamable HTTP, answering every request with JSON (no event streams), behind one bearer token. The tools call
//! the same [`crate::manage`] layer the dashboard uses, so both behave the same, and every change is written to
//! the dashboard's audit log as `mcp`. `mcp.read_only: true` leaves only the tools that read.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use crate::bot::{Bot, VERSION};
use crate::manage::{self as m, ChannelChanges, RoleChanges};

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub fn instructions() -> String {
    format!(
        "Vectiq manages Vector communities (an encrypted, Nostr-based messenger) as a bot.\n\
         Start with list_communities. Every community tool takes `community` (its name or id; it can be left empty when the\n\
         bot serves just one). Channels, categories, roles and members can be named instead of using ids.\n\
         Permissions use these names: {}.\n\
         Changes take effect in the real community straight away: confirm destructive ones (delete, ban) with the person.",
        m::PERMISSIONS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
    )
}

/// The token from the configured env var, or one made once and kept in `data/mcp-token` (owner-readable only).
pub fn token_for(bot: &Bot) -> anyhow::Result<String> {
    let (env, dir) = {
        let c = bot.config();
        (c.str("mcp.token_env", "VECTIQ_MCP_TOKEN"), c.data_dir.clone())
    };
    let from_env = bot.config().env_var(&env);
    if !env.is_empty() && !from_env.is_empty() {
        return Ok(from_env);
    }
    token_file(&dir)
}

pub fn token_file(dir: &std::path::Path) -> anyhow::Result<String> {
    let path = dir.join("mcp-token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    use base64::Engine;
    use rand::Rng;
    let raw: [u8; 32] = rand::thread_rng().gen();
    let tok = format!("vq_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw));
    std::fs::create_dir_all(dir)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    use std::io::Write;
    o.open(&path)?.write_all(format!("{tok}\n").as_bytes())?;
    Ok(tok)
}

// -- tools ---------------------------------------------------------------------------------------

/// (name, type, required, description)
type P = (&'static str, &'static str, bool, &'static str);

const COMMUNITY: P = ("community", "string", false, "Community name or id; empty if the bot serves only one");

struct Tool {
    name: &'static str,
    description: &'static str,
    params: Vec<P>,
    writes: bool,
}

fn tool(name: &'static str, description: &'static str, writes: bool, params: &[P]) -> Tool {
    Tool { name, description, params: params.to_vec(), writes }
}

fn tools() -> Vec<Tool> {
    let c = COMMUNITY;
    vec![
        tool("list_communities", "The communities this bot serves, with member counts.", false, &[]),
        tool("get_structure", "Categories, channels (with their permission overwrites), roles and what @everyone may do.", false, &[c]),
        tool("list_members", "Members (name, npub, roles), optionally filtered by part of a name or npub.", false, &[c, ("query", "string", false, ""), ("limit", "integer", false, "")]),
        tool("read_messages", "The latest messages in a channel, oldest first (at most 100).", false, &[("channel", "string", true, ""), c, ("limit", "integer", false, "")]),
        tool("list_modules", "Every Vectiq module (feature), whether it's on, and which job it does.", false, &[]),
        tool("get_settings", "Settings you can change with change_setting: path, label, type, current value. Filter by path prefix.", false, &[("prefix", "string", false, "")]),
        tool("create_channel", "Create a channel. kind: text, voice or forum. category: a category name or id (optional).", true,
             &[("name", "string", true, ""), c, ("kind", "string", false, ""), ("category", "string", false, ""), ("topic", "string", false, ""), ("private", "boolean", false, "")]),
        tool("edit_channel", "Rename a channel, change its topic, move it to a category (\"\" = none), or make it private/read-only.", true,
             &[("channel", "string", true, ""), c, ("name", "string", false, ""), ("topic", "string", false, ""), ("category", "string", false, ""), ("private", "boolean", false, ""), ("read_only", "boolean", false, "")]),
        tool("delete_channel", "Delete a channel and its messages. Can't be undone: confirm with the person first.", true, &[("channel", "string", true, ""), c]),
        tool("create_category", "Create a category to group channels.", true, &[("name", "string", true, ""), c]),
        tool("rename_category", "Rename a category.", true, &[("category", "string", true, ""), ("name", "string", true, ""), c]),
        tool("delete_category", "Delete a category (its channels stay, without a category).", true, &[("category", "string", true, ""), c]),
        tool("set_permissions", "Permissions in one channel or category for `target`: \"everyone\", a role, or a member's npub.\nListed permissions are allowed or denied; everything else is inherited. Both empty resets the target.", true,
             &[("where", "string", true, ""), ("target", "string", true, ""), c, ("allow", "array", false, ""), ("deny", "array", false, "")]),
        tool("create_role", "Create a role. colour like #1abc9c; hoist shows its members separately.", true,
             &[("name", "string", true, ""), c, ("permissions", "array", false, ""), ("colour", "string", false, ""), ("hoist", "boolean", false, ""), ("mentionable", "boolean", false, "")]),
        tool("edit_role", "Change a role. `permissions` replaces the whole list.", true,
             &[("role", "string", true, ""), c, ("name", "string", false, ""), ("permissions", "array", false, ""), ("colour", "string", false, ""), ("hoist", "boolean", false, ""), ("mentionable", "boolean", false, "")]),
        tool("delete_role", "Delete a role.", true, &[("role", "string", true, ""), c]),
        tool("order_roles", "Put roles in order, highest first (names or ids).", true, &[("order", "array", true, ""), c]),
        tool("set_everyone_permissions", "What every member may do (the whole list).", true, &[("permissions", "array", true, ""), c]),
        tool("give_role", "Give a member a role. member: name or npub.", true, &[("member", "string", true, ""), ("role", "string", true, ""), c]),
        tool("take_role", "Take a role from a member.", true, &[("member", "string", true, ""), ("role", "string", true, ""), c]),
        tool("moderate", "warn, timeout (needs minutes), kick, ban or unban (member = npub). Recorded as a moderation case.\nConfirm kicks and bans with the person first.", true,
             &[("member", "string", true, ""), ("action", "string", true, ""), c, ("reason", "string", false, ""), ("minutes", "integer", false, "")]),
        tool("send_message", "Post a message as the bot.", true, &[("channel", "string", true, ""), ("text", "string", true, ""), c]),
        tool("set_module", "Switch a module on or off now (no restart). Switching one on swaps out a module doing the same job.", true, &[("name", "string", true, ""), ("on", "boolean", true, "")]),
        tool("change_setting", "Change one setting (see get_settings), like the dashboard does. Lists are JSON arrays.", true, &[("path", "string", true, ""), ("value", "any", true, "")]),
    ]
}

fn schema(t: &Tool) -> Value {
    let mut props = Map::new();
    for (n, ty, _, d) in &t.params {
        let mut p = match *ty {
            "array" => json!({"type": "array", "items": {"type": "string"}}),
            "any" => json!({}),
            other => json!({"type": other}),
        };
        if !d.is_empty() {
            p["description"] = json!(d);
        }
        props.insert(n.to_string(), p);
    }
    let req: Vec<&str> = t.params.iter().filter(|p| p.2).map(|p| p.0).collect();
    json!({"type": "object", "properties": props, "required": req})
}

pub fn list(read_only: bool) -> Vec<Value> {
    tools()
        .iter()
        .filter(|t| !(read_only && t.writes))
        .map(|t| json!({"name": t.name, "description": t.description, "inputSchema": schema(t)}))
        .collect()
}

fn s(a: &Map<String, Value>, k: &str) -> String {
    match a.get(k) {
        Some(Value::String(x)) => x.clone(),
        None | Some(Value::Null) => String::new(),
        Some(v) => v.to_string(),
    }
}
fn os(a: &Map<String, Value>, k: &str) -> Option<String> {
    a.get(k).filter(|v| !v.is_null()).map(|_| s(a, k))
}
fn ob(a: &Map<String, Value>, k: &str) -> Option<bool> {
    a.get(k).and_then(Value::as_bool)
}
fn list_arg(a: &Map<String, Value>, k: &str) -> Vec<String> {
    match a.get(k) {
        Some(Value::Array(v)) => {
            v.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect()
        }
        Some(Value::String(t)) if t.trim_start().starts_with('[') => serde_json::from_str(t).unwrap_or_default(),
        _ => vec![],
    }
}
fn n(a: &Map<String, Value>, k: &str, d: i64) -> i64 {
    a.get(k).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|x| x.parse().ok()))).unwrap_or(d)
}

/// What a tool call failed with, for the assistant.
fn tool_error(e: anyhow::Error) -> String {
    if m::is_mistake(&e) {
        e.to_string()
    } else {
        format!("Vector refused: {}", m::explain(&e))
    }
}

async fn audit(bot: &Bot, action: &str, detail: &str, gid: &str) {
    let d: String = detail.chars().take(480).collect();
    let _ = bot.stores.dashboard.audit("mcp", action, &d, gid).await;
}

/// Run one tool. Ok is the result, Err a message the assistant reads.
pub async fn call(bot: &Arc<Bot>, name: &str, a: &Map<String, Value>, read_only: bool) -> Result<Value, String> {
    let Some(t) = tools().into_iter().find(|t| t.name == name) else { return Err(format!("Unknown tool: {name}")) };
    if read_only && t.writes {
        return Err(format!("Unknown tool: {name}"));
    }
    for (p, _, req, _) in &t.params {
        if *req && a.get(*p).is_none_or(Value::is_null) {
            return Err(format!("{p}: Field required"));
        }
    }
    let gid = if t.params.iter().any(|p| p.0 == "community") {
        m::community(bot, &s(a, "community")).await.map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    macro_rules! done {
        ($action:expr, $detail:expr, $fut:expr) => {{
            let out = $fut.await.map_err(tool_error)?;
            audit(bot, &$action, &$detail, &gid).await;
            out
        }};
    }
    let r = match name {
        "list_communities" => json!(m::communities(bot).await),
        "get_structure" => {
            let mut v = m::structure(bot, &gid).await.map_err(tool_error)?;
            v.as_object_mut().map(|o| o.remove("permissions"));
            v
        }
        "list_members" => json!(m::members(bot, &gid, &s(a, "query"), n(a, "limit", 50).clamp(1, 500) as usize).await),
        "read_messages" => json!(m::history(bot, &gid, &s(a, "channel"), n(a, "limit", 20).max(1) as usize)
            .await
            .map_err(|e| e.to_string())?),
        "list_modules" => {
            let c = bot.config().clone();
            json!(crate::web::settings::module_meta()
                .iter()
                .map(|x| json!({"name": x["name"], "label": x["label"], "on": c.enabled(x["name"].as_str().unwrap_or("")), "group": x["group"], "job": x["slot"], "plugin": false, "problem": ""}))
                .collect::<Vec<_>>())
        }
        "get_settings" => {
            let prefix = s(a, "prefix");
            let c = bot.config().clone();
            let mut out: Vec<Value> = crate::web::settings::fields()
                .iter()
                .filter(|(p, _)| p.starts_with(&prefix))
                .map(|(p, f)| {
                    let opts = f["options"].as_array().filter(|o| !o.is_empty()).map(|o| json!(o)).unwrap_or(Value::Null);
                    json!({"path": p, "label": f["label"], "type": f["type"], "value": c.get(p), "options": opts, "help": f["help"]})
                })
                .collect();
            out.sort_by(|x, y| x["path"].as_str().cmp(&y["path"].as_str()));
            json!(out)
        }
        "create_channel" => done!(
            "created channel",
            s(a, "name"),
            m::create_channel(
                bot,
                &gid,
                &s(a, "name"),
                &os(a, "kind").unwrap_or_else(|| "text".into()),
                &s(a, "category"),
                &s(a, "topic"),
                ob(a, "private").unwrap_or(false)
            )
        ),
        "edit_channel" => {
            let ch = ChannelChanges {
                name: os(a, "name"),
                topic: os(a, "topic"),
                category: os(a, "category"),
                private: ob(a, "private"),
                read_only: ob(a, "read_only"),
                position: None,
            };
            done!("edited channel", s(a, "channel"), m::edit_channel(bot, &gid, &s(a, "channel"), ch))
        }
        "delete_channel" => json!(format!(
            "deleted #{}",
            done!("deleted channel", s(a, "channel"), m::delete_channel(bot, &gid, &s(a, "channel")))
        )),
        "create_category" => done!("created category", s(a, "name"), m::create_category(bot, &gid, &s(a, "name"))),
        "rename_category" => {
            done!("renamed category", s(a, "category"), m::rename_category(bot, &gid, &s(a, "category"), &s(a, "name")))
        }
        "delete_category" => json!(format!(
            "deleted {}",
            done!("deleted category", s(a, "category"), m::delete_category(bot, &gid, &s(a, "category")))
        )),
        "set_permissions" => done!(
            "changed permissions",
            format!("{} {}", s(a, "where"), s(a, "target")),
            m::set_overwrite(bot, &gid, &s(a, "where"), &s(a, "target"), &list_arg(a, "allow"), &list_arg(a, "deny"))
        ),
        "create_role" => {
            let colour = a.get("colour").cloned().unwrap_or(Value::Null);
            done!(
                "created role",
                s(a, "name"),
                m::create_role(
                    bot,
                    &gid,
                    &s(a, "name"),
                    &list_arg(a, "permissions"),
                    &colour,
                    ob(a, "hoist").unwrap_or(false),
                    ob(a, "mentionable").unwrap_or(false)
                )
            )
        }
        "edit_role" => {
            let ch = RoleChanges {
                name: os(a, "name"),
                permissions: a.get("permissions").filter(|v| !v.is_null()).map(|_| list_arg(a, "permissions")),
                colour: a.get("colour").filter(|v| !v.is_null()).cloned(),
                hoist: ob(a, "hoist"),
                mentionable: ob(a, "mentionable"),
            };
            done!("edited role", s(a, "role"), m::edit_role(bot, &gid, &s(a, "role"), ch))
        }
        "delete_role" => {
            json!(format!("deleted {}", done!("deleted role", s(a, "role"), m::delete_role(bot, &gid, &s(a, "role")))))
        }
        "order_roles" => {
            let order = list_arg(a, "order");
            json!(done!("reordered roles", order.join(", "), m::order_roles(bot, &gid, &order)))
        }
        "set_everyone_permissions" => {
            json!(done!("changed @everyone", "", m::everyone_permissions(bot, &gid, &list_arg(a, "permissions"))))
        }
        "give_role" => json!(done!(
            "gave role",
            format!("{} {}", s(a, "role"), s(a, "member")),
            m::give_role(bot, &gid, &s(a, "member"), &s(a, "role"), true)
        )),
        "take_role" => json!(done!(
            "removed role",
            format!("{} {}", s(a, "role"), s(a, "member")),
            m::give_role(bot, &gid, &s(a, "member"), &s(a, "role"), false)
        )),
        "moderate" => json!(done!(
            format!("moderation: {}", s(a, "action")),
            format!("{} {}", s(a, "member"), s(a, "reason")),
            m::moderate(bot, &gid, &s(a, "member"), &s(a, "action"), &s(a, "reason"), n(a, "minutes", 0), "mcp")
        )),
        "send_message" => {
            done!("sent message", format!("#{}", s(a, "channel")), m::send(bot, &gid, &s(a, "channel"), &s(a, "text")))
        }
        "set_module" => {
            let name = s(a, "name");
            if !crate::web::settings::module_meta().iter().any(|x| x["name"] == name.as_str()) {
                return Err(format!("no module called {name}"));
            }
            let on = ob(a, "on").unwrap_or(false);
            let mut ch = Map::new();
            ch.insert(format!("modules.{name}"), json!(on));
            crate::web::settings::with_rivals(&mut ch);
            let list: Vec<(String, Option<Value>)> = ch.into_iter().map(|(k, v)| (k, Some(v))).collect();
            crate::web::settings::save_overrides_for(bot, &list, "mcp").await.map_err(|e| e.to_string())??;
            audit(bot, &format!("module {}", if on { "on" } else { "off" }), &name, "").await;
            let c = bot.config();
            json!({"name": name, "on": c.enabled(&name), "switched_off": list.iter().skip(1).filter_map(|(k, _)| k.strip_prefix("modules.")).filter(|k| *k != name).collect::<Vec<_>>()})
        }
        "change_setting" => {
            let path = s(a, "path");
            let fields = crate::web::settings::fields();
            let Some(f) = fields.get(&path) else { return Err(format!("unknown setting {path}; see get_settings")) };
            let mut value = a.get("value").cloned().unwrap_or(Value::Null);
            if f["type"] == "list" {
                if let Some(t) = value.as_str().filter(|t| t.trim_start().starts_with('[')) {
                    value = serde_json::from_str(t).map_err(|e| e.to_string())?;
                }
            }
            let coerced = crate::web::settings::coerce(&path, &value)?;
            crate::web::settings::save_overrides_for(bot, &[(path.clone(), Some(coerced))], "mcp")
                .await
                .map_err(|e| e.to_string())??;
            audit(bot, "changed setting", &path, "").await;
            json!({"path": path, "value": bot.config().get(&path)})
        }
        _ => return Err(format!("Unknown tool: {name}")),
    };
    Ok(r)
}

// -- protocol ------------------------------------------------------------------------------------

pub struct Server {
    pub bot: Arc<Bot>,
    pub token: String,
    pub read_only: bool,
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Answer one JSON-RPC message; None for notifications.
pub async fn answer(srv: &Server, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let id = id?;
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let v = if VERSIONS.contains(&asked) { asked } else { VERSIONS[0] };
            json!({"protocolVersion": v, "capabilities": {"tools": {"listChanged": false}},
                   "serverInfo": {"name": "Vectiq", "version": VERSION}, "instructions": instructions()})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": list(srv.read_only)}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = params["arguments"].as_object().cloned().unwrap_or_default();
            match call(&srv.bot, name, &args, srv.read_only).await {
                Ok(v) => {
                    let text = match &v {
                        Value::String(t) => t.clone(),
                        other => serde_json::to_string(other).unwrap_or_default(),
                    };
                    json!({"content": [{"type": "text", "text": text}], "isError": false})
                }
                Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            }
        }
        "resources/list" => json!({"resources": []}),
        "prompts/list" => json!({"prompts": []}),
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn authorised(srv: &Server, headers: &HeaderMap) -> bool {
    let got = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
    let want = format!("Bearer {}", srv.token);
    !srv.token.is_empty()
        && got.len() == want.len()
        && got.bytes().zip(want.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

async fn handle(State(srv): State<Arc<Server>>, headers: HeaderMap, raw: Bytes) -> Response {
    if !authorised(&srv, &headers) {
        let mut r = (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_token", "error_description": "Authentication required"})),
        )
            .into_response();
        r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return r;
    }
    let Ok(msg) = serde_json::from_slice::<Value>(&raw) else {
        return (StatusCode::BAD_REQUEST, Json(rpc_error(Value::Null, -32700, "Parse error"))).into_response();
    };
    let initialize = msg.get("method").and_then(Value::as_str) == Some("initialize");
    let out = match &msg {
        Value::Array(batch) => {
            let mut all = vec![];
            for m in batch {
                if let Some(r) = answer(&srv, m).await {
                    all.push(r);
                }
            }
            if all.is_empty() {
                None
            } else {
                Some(Value::Array(all))
            }
        }
        one => answer(&srv, one).await,
    };
    let mut r = match out {
        Some(v) => Json(v).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    };
    if initialize {
        use rand::Rng;
        let sid: String = (0..16).map(|_| format!("{:02x}", rand::thread_rng().gen::<u8>())).collect();
        if let Ok(v) = HeaderValue::from_str(&sid) {
            r.headers_mut().insert("mcp-session-id", v);
        }
    }
    r
}

pub fn router(srv: Arc<Server>, path: &str) -> Router {
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    Router::new()
        .route(
            &path,
            post(handle)
                .get(|| async { (StatusCode::METHOD_NOT_ALLOWED, "This server answers POST requests with JSON.") })
                .delete(|| async { StatusCode::OK }),
        )
        .with_state(srv)
}

/// `vectiq --mcp`: speak MCP over stdio (what desktop apps expect) and pass it to the running bot.
pub async fn bridge(url: &str, token: &str) -> anyhow::Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let client = vector_sdk::net::build_http_client(std::time::Duration::from_secs(120))
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    let mut session: Option<String> = None;
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let mut req = client
            .post(url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {token}"));
        if let Some(s) = &session {
            req = req.header("mcp-session-id", s.as_str());
        }
        let reply = match req.body(line.clone()).send().await {
            Ok(r) => {
                if let Some(s) = r.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
                    session = Some(s.to_string());
                }
                r.text().await.unwrap_or_default()
            }
            Err(e) => {
                let id = serde_json::from_str::<Value>(&line).ok().and_then(|v| v.get("id").cloned());
                match id {
                    Some(id) => rpc_error(
                        id,
                        -32000,
                        &format!("Can't reach the bot at {url}: {e:?}. Is it running with the mcp module on?"),
                    )
                    .to_string(),
                    None => String::new(),
                }
            }
        };
        if !reply.trim().is_empty() {
            out.write_all(reply.trim().as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}
