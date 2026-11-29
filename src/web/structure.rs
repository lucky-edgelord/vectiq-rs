//! Channels, categories, roles and permissions on the dashboard, through the shared [`crate::manage`] layer.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use super::{body, fail, text, ApiResult, Shared, Web};
use crate::manage::{self as m, ChannelChanges, RoleChanges};

async fn enter(web: &Web, headers: &HeaderMap, gid: &str) -> ApiResult<(String, String)> {
    let npub = web.current(headers).await?;
    let g = web.community(gid, &npub).await?;
    Ok((npub, g))
}

/// Run a manage action: a person's mistake is a 400, Vector refusing a 502; success is audited.
async fn run<T>(web: &Web, npub: &str, gid: &str, what: &str, detail: &str, r: m::R<T>) -> ApiResult<T> {
    match r {
        Ok(v) => {
            let d: String = detail.chars().take(480).collect();
            web.audit(npub, what, &d, gid).await;
            Ok(v)
        }
        Err(e) if m::is_mistake(&e) => fail(400, e.to_string()),
        Err(e) => fail(502, format!("That didn't work ({what}): {}", m::explain(&e))),
    }
}

fn strs(d: &Map<String, Value>, k: &str) -> Vec<String> {
    d.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect())
        .unwrap_or_default()
}

fn opt_str(d: &Map<String, Value>, k: &str) -> Option<String> {
    match d.get(k) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(v) => Some(v.to_string()),
    }
}

fn opt_bool(d: &Map<String, Value>, k: &str) -> Option<bool> {
    d.get(k).filter(|v| !v.is_null()).map(|v| v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0))
}

fn truthy(d: &Map<String, Value>, k: &str) -> bool {
    opt_bool(d, k).unwrap_or(false)
}

async fn structure(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    match m::structure(&web.bot, &gid).await {
        Ok(v) => Ok(Json(v)),
        Err(e) => fail(502, format!("Couldn't read the community: {}", m::explain(&e))),
    }
}

async fn channel_new(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let kind = Some(text(&d, "kind")).filter(|k| !k.is_empty()).unwrap_or_else(|| "text".into());
    let r = m::create_channel(
        &web.bot,
        &gid,
        &text(&d, "name"),
        &kind,
        &text(&d, "category"),
        &text(&d, "topic"),
        truthy(&d, "private"),
    )
    .await;
    let ch = run(&web, &npub, &gid, "created channel", &text(&d, "name"), r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Created #{}.", ch["name"].as_str().unwrap_or("")), "channel": ch})))
}

async fn channel_edit(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, cid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let ch = ChannelChanges {
        name: opt_str(&d, "name"),
        topic: opt_str(&d, "topic"),
        category: opt_str(&d, "category"),
        private: opt_bool(&d, "private"),
        read_only: opt_bool(&d, "read_only"),
        position: d.get("position").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))),
    };
    let r = m::edit_channel(&web.bot, &gid, &cid, ch).await;
    let ch = run(&web, &npub, &gid, "edited channel", &cid, r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Saved #{}.", ch["name"].as_str().unwrap_or("")), "channel": ch})))
}

async fn channel_delete(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, cid)): Path<(String, String)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let r = m::delete_channel(&web.bot, &gid, &cid).await;
    let name = run(&web, &npub, &gid, "deleted channel", &cid, r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Deleted #{name}.")})))
}

async fn category_new(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let r = m::create_category(&web.bot, &gid, &text(&d, "name")).await;
    let c = run(&web, &npub, &gid, "created category", &text(&d, "name"), r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Created {}.", c["name"].as_str().unwrap_or("")), "category": c})))
}

async fn category_edit(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, cid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let r = m::rename_category(&web.bot, &gid, &cid, &text(&d, "name")).await;
    let c = run(&web, &npub, &gid, "renamed category", &cid, r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Renamed to {}.", c["name"].as_str().unwrap_or(""))})))
}

async fn category_delete(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, cid)): Path<(String, String)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let r = m::delete_category(&web.bot, &gid, &cid).await;
    let name = run(&web, &npub, &gid, "deleted category", &cid, r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Deleted {name}. Its channels moved out of it.")})))
}

async fn overwrite_set(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(gid): Path<String>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let (place, target) = (text(&d, "where"), text(&d, "target"));
    let r = m::set_overwrite(&web.bot, &gid, &place, &target, &strs(&d, "allow"), &strs(&d, "deny")).await;
    let r = run(&web, &npub, &gid, "changed permissions", &format!("{place} {target}"), r).await?;
    let cleared = r["allow"].as_array().is_none_or(Vec::is_empty) && r["deny"].as_array().is_none_or(Vec::is_empty);
    Ok(Json(
        json!({"ok": true, "message": format!("{} {} in {}.", if cleared { "Reset" } else { "Saved" }, r["target"].as_str().unwrap_or(""), r["where"].as_str().unwrap_or(""))}),
    ))
}

async fn role_new(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let colour = d.get("colour").cloned().unwrap_or(Value::Null);
    let r = m::create_role(
        &web.bot,
        &gid,
        &text(&d, "name"),
        &strs(&d, "permissions"),
        &colour,
        truthy(&d, "hoist"),
        truthy(&d, "mentionable"),
    )
    .await;
    let r = run(&web, &npub, &gid, "created role", &text(&d, "name"), r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Created {}.", r["name"].as_str().unwrap_or("")), "role": r})))
}

async fn role_edit(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, rid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let ch = RoleChanges {
        name: opt_str(&d, "name"),
        permissions: d.get("permissions").filter(|v| !v.is_null()).map(|_| strs(&d, "permissions")),
        colour: d.get("colour").filter(|v| !v.is_null()).cloned(),
        hoist: opt_bool(&d, "hoist"),
        mentionable: opt_bool(&d, "mentionable"),
    };
    let r = m::edit_role(&web.bot, &gid, &rid, ch).await;
    let r = run(&web, &npub, &gid, "edited role", &rid, r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Saved {}.", r["name"].as_str().unwrap_or(""))})))
}

async fn role_delete(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, rid)): Path<(String, String)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let r = m::delete_role(&web.bot, &gid, &rid).await;
    let name = run(&web, &npub, &gid, "deleted role", &rid, r).await?;
    Ok(Json(json!({"ok": true, "message": format!("Deleted {name}.")})))
}

async fn role_order(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let r = m::order_roles(&web.bot, &gid, &strs(&d, "order")).await;
    run(&web, &npub, &gid, "reordered roles", "", r).await?;
    Ok(Json(json!({"ok": true, "message": "Role order saved."})))
}

async fn everyone_set(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let d = body(&raw)?;
    let r = m::everyone_permissions(&web.bot, &gid, &strs(&d, "permissions")).await;
    run(&web, &npub, &gid, "changed @everyone", "", r).await?;
    Ok(Json(json!({"ok": true, "message": "Saved what @everyone may do."})))
}

pub fn routes(r: Router<Shared>) -> Router<Shared> {
    r.route("/api/c/{gid}/structure", get(structure))
        .route("/api/c/{gid}/channels", post(channel_new))
        .route("/api/c/{gid}/channels/{cid}", patch(channel_edit).delete(channel_delete))
        .route("/api/c/{gid}/categories", post(category_new))
        .route("/api/c/{gid}/categories/{cid}", patch(category_edit).delete(category_delete))
        .route("/api/c/{gid}/overwrites", put(overwrite_set))
        .route("/api/c/{gid}/roles", post(role_new))
        .route("/api/c/{gid}/roles/{rid}", patch(role_edit).delete(role_delete))
        .route("/api/c/{gid}/roles-order", put(role_order))
        .route("/api/c/{gid}/everyone", put(everyone_set))
}
