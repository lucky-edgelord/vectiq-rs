//! Community pages of the dashboard API (`/api/c/{gid}/…`), Python `dashboard/server.py`.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use rand::seq::SliceRandom;
use serde_json::{json, Map, Value};

use super::access::{clean_levels, presets_json, Rules, AREAS, LEVELS};
use super::{body, fail, text, ApiError, ApiResult, Shared, Web};
use crate::db::{i, s};
use crate::embed::Embed;
use crate::p;
use crate::util::{format_duration, now, parse_duration};
use crate::vector::ChannelInfo;

type Q = Query<HashMap<String, String>>;

fn qi(q: &HashMap<String, String>, k: &str, d: i64) -> i64 {
    q.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn num(v: Option<&Value>, label: &str) -> ApiResult<i64> {
    match v {
        Some(Value::Number(n)) if n.is_i64() => Ok(n.as_i64().unwrap_or(0)),
        Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::String(t)) => {
            t.trim().parse().map_err(|_| ApiError::new(400, format!("{label} must be a whole number.")))
        }
        _ => fail(400, format!("{label} must be a whole number.")),
    }
}

/// Signed in and allowed into this community: (npub, gid).
async fn enter(web: &Web, headers: &HeaderMap, gid: &str) -> ApiResult<(String, String)> {
    let npub = web.current(headers).await?;
    let g = web.community(gid, &npub).await?;
    Ok((npub, g))
}

fn on(web: &Web, module: &str, name: &str) -> ApiResult<()> {
    if web.bot.config().enabled(module) {
        Ok(())
    } else {
        fail(409, format!("The {} module is turned off.", name.to_lowercase()))
    }
}

async fn who(web: &Web, npub: &str) -> Value {
    web.person(npub).await
}

fn channel_json(c: &ChannelInfo) -> Value {
    json!({"id": c.id, "name": c.name, "category": Value::Null, "private": false})
}

async fn role_json(web: &Web, gid: &str, id: &str) -> Option<Value> {
    web.bot
        .vector
        .roles(gid)
        .await
        .into_iter()
        .find(|r| r.id == id)
        .map(|r| json!({"id": r.id, "name": r.name, "color": Value::Null, "default": false}))
}

async fn channel(web: &Web, gid: &str, id: Option<&Value>) -> ApiResult<ChannelInfo> {
    let want = id.map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_default();
    match web.bot.vector.channels(gid).await.into_iter().find(|c| c.id == want) {
        Some(c) => Ok(c),
        None => fail(400, "Pick a text channel."),
    }
}

async fn target(web: &Web, gid: &str, npub: &str, uid: &str) -> ApiResult<()> {
    if !web.bot.vector.members(gid).await.iter().any(|m| m == uid) {
        return fail(404, "That member isn't in this community.");
    }
    if uid == npub {
        return fail(400, "You can't do that to yourself.");
    }
    if uid == web.bot.vector.npub() {
        return fail(400, "That's the bot.");
    }
    if web.bot.vector.is_owner(gid, uid) {
        return fail(400, "You can't do that to the community owner.");
    }
    Ok(())
}

fn act<T>(r: anyhow::Result<T>, what: &str) -> ApiResult<T> {
    r.map_err(|e| ApiError::new(502, format!("Couldn't {what}: {e}")))
}

fn ok(msg: impl Into<String>) -> ApiResult {
    Ok(Json(json!({"ok": true, "message": msg.into()})))
}

async fn case_json(web: &Web, c: &crate::stores::moderation::Case) -> Value {
    json!({"id": c.id, "user": who(web, &c.user_id).await, "moderator": who(web, &c.moderator).await, "action": c.action,
           "reason": c.reason, "created_at": c.created_at, "expires_at": c.expires_at, "active": c.active})
}

async fn overview(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let (b, st) = (&web.bot, &web.bot.stores);
    let days = st.activity.daily(&gid, 30).await?;
    let top = st.activity.top_channels(&gid, 6).await?;
    let chans = b.vector.channels(&gid).await;
    let week_ago = now() - 7 * 86400;
    let all_cases = st.cases.recent(&gid, 500, None, 0).await?;
    let mut recent = vec![];
    for c in all_cases.iter().take(8) {
        recent.push(case_json(&web, c).await);
    }
    let owner = b.vector.members(&gid).await.into_iter().find(|m| b.vector.is_owner(&gid, m)).unwrap_or_default();
    let totals = b.db.one("SELECT COUNT(*) n, COALESCE(SUM(balance),0) cash, COALESCE(SUM(bank),0) bank FROM wallets WHERE guild_id=?", p![gid.clone()]).await?;
    let (started, done) = st.onboarding.counts(&gid).await?;
    let mut activity: Vec<Value> = days
        .iter()
        .map(|r| json!({"day": s(r, "day"), "messages": i(r, "m"), "joins": i(r, "j"), "leaves": i(r, "l")}))
        .collect();
    activity.reverse();
    Ok(Json(json!({
        "community": {"id": gid, "name": b.vector.community_name(&gid).await, "members": b.vector.members(&gid).await.len(),
                      "owner": who(&web, &owner).await, "channels": chans.len(), "roles": b.vector.roles(&gid).await.len()},
        "bot_can": {},
        "stats": {
            "ranked": st.levels.count(&gid).await?,
            "open_tickets": st.tickets.open_tickets(&gid).await?.len(),
            "giveaways": st.giveaways.active(&gid).await?.len(),
            "cases_week": all_cases.iter().filter(|c| c.created_at >= week_ago).count(),
            "economy": totals.map(|r| json!({"wallets": i(&r, "n"), "cash": i(&r, "cash"), "bank": i(&r, "bank")})).unwrap_or(json!({"wallets": 0, "cash": 0, "bank": 0})),
            "onboarding": {"started": started, "completed": done},
            "role_menus": st.role_menus.menus(&gid).await?.len(),
        },
        "activity": activity,
        "top_channels": top.iter().map(|r| { let id = s(r, "channel_id"); json!({"id": id, "name": chans.iter().find(|c| c.id == id).map(|c| c.name.clone()), "messages": i(r, "m")}) }).collect::<Vec<_>>(),
        "recent_cases": recent,
    })))
}

async fn channels(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let chans: Vec<Value> = web.bot.vector.channels(&gid).await.iter().map(channel_json).collect();
    let roles: Vec<Value> = web
        .bot
        .vector
        .roles(&gid)
        .await
        .into_iter()
        .map(|r| json!({"id": r.id, "name": r.name, "color": Value::Null, "default": false}))
        .collect();
    Ok(Json(json!({"channels": chans, "roles": roles})))
}

async fn setup_check(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let mut problems = vec![];
    for (path, label) in super::settings::channel_fields() {
        let module = path.split('.').next().unwrap_or("").to_string();
        let (reference, on) = {
            let c = web.bot.config();
            (c.str(&path, ""), c.get(&format!("modules.{module}")).and_then(Value::as_bool) != Some(false))
        };
        if !reference.is_empty() && on && web.bot.find_channel(&gid, &reference).await.is_none() {
            problems.push(format!("{label}: no channel matches \"{reference}\"."));
        }
    }
    Ok(Json(json!({"problems": problems})))
}

async fn members(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, Query(q): Q) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let b = &web.bot;
    let needle = q.get("q").map(|x| x.trim().to_lowercase()).unwrap_or_default();
    let filter = q.get("filter").cloned().unwrap_or_default();
    let warns: HashMap<String, i64> = b
        .db
        .all("SELECT user_id, COUNT(*) n FROM mod_cases WHERE guild_id=? AND action='warn' AND active=1 GROUP BY user_id", p![gid.clone()])
        .await?
        .iter()
        .map(|r| (s(r, "user_id"), i(r, "n")))
        .collect();
    let mut rows: Vec<(String, String)> = vec![];
    for m in b.vector.members(&gid).await {
        let name = b.name_of(&m).await;
        if needle.is_empty() || m.to_lowercase().contains(&needle) || name.to_lowercase().contains(&needle) {
            rows.push((m, name));
        }
    }
    match filter.as_str() {
        "warned" => rows.retain(|(m, _)| warns.get(m).copied().unwrap_or(0) > 0),
        "admins" => rows.retain(|(m, _)| b.vector.is_admin(&gid, m)),
        "timed_out" => rows.clear(),
        "bots" => rows.retain(|(m, _)| *m == b.vector.npub()),
        _ => {}
    }
    rows.sort_by_key(|(_, n)| n.to_lowercase());
    let total = rows.len();
    let (offset, limit) = (qi(&q, "offset", 0).max(0) as usize, qi(&q, "limit", 50).clamp(1, 200) as usize);
    let mut out = vec![];
    for (m, _) in rows.into_iter().skip(offset).take(limit) {
        let lv =
            b.db.one("SELECT xp, level FROM levels WHERE guild_id=? AND user_id=?", p![gid.clone(), m.clone()]).await?;
        let coins =
            b.db.one("SELECT balance+bank t FROM wallets WHERE guild_id=? AND user_id=?", p![gid.clone(), m.clone()])
                .await?;
        let mut p = who(&web, &m).await;
        p["bot"] = json!(m == b.vector.npub());
        p["admin"] = json!(b.vector.is_admin(&gid, &m));
        p["timed_out"] = json!(false);
        p["owner"] = json!(b.vector.is_owner(&gid, &m));
        p["roles"] = json!(b.vector.member_roles(&gid, &m).await);
        p["level"] = json!(lv.as_ref().map(|r| i(r, "level")).unwrap_or(0));
        p["xp"] = json!(lv.as_ref().map(|r| i(r, "xp")).unwrap_or(0));
        p["coins"] = coins.map(|r| json!(i(&r, "t"))).unwrap_or(Value::Null);
        p["warnings"] = json!(warns.get(&m).copied().unwrap_or(0));
        out.push(p);
    }
    Ok(Json(json!({"total": total, "members": out})))
}

fn rows_json(rows: &[crate::db::Row]) -> Vec<Value> {
    rows.iter().map(|r| Value::Object(r.iter().map(|(k, v)| (k.clone(), v.clone())).collect())).collect()
}

async fn member(State(web): State<Shared>, headers: HeaderMap, Path((gid, uid)): Path<(String, String)>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let (b, st) = (&web.bot, &web.bot.stores);
    let inside = b.vector.members(&gid).await.contains(&uid);
    let rank = st.levels.rank(&gid, &uid).await?;
    let start = b.config().i64("economy.start_balance", 0);
    let wallet = st.economy.wallet(&gid, &uid, start).await?;
    let mut p = who(&web, &uid).await;
    p["in_community"] = json!(inside);
    p["bot"] = json!(uid == b.vector.npub());
    p["admin"] = json!(b.vector.is_admin(&gid, &uid));
    p["timed_out"] = json!(false);
    p["timed_out_until"] = Value::Null;
    p["joined_at"] = Value::Null;
    p["roles"] = json!(if inside { b.vector.member_roles(&gid, &uid).await } else { vec![] });
    p["owner"] = json!(b.vector.is_owner(&gid, &uid));
    let mut cases = vec![];
    for c in st.cases.for_user(&gid, &uid, None, false).await? {
        cases.push(case_json(&web, &c).await);
    }
    let inventory: Vec<Value> =
        st.economy.inventory(&gid, &uid).await?.into_iter().map(|(n, q)| json!({"name": n, "quantity": q})).collect();
    let onboarding =
        st.onboarding.get(&gid, &uid).await?.map(|r| Value::Object(r.into_iter().collect())).unwrap_or(Value::Null);
    Ok(Json(json!({
        "member": p,
        "rank": {"position": rank.position, "level": rank.level, "xp": rank.xp, "messages": rank.messages, "into": rank.into_level(), "span": rank.level_span()},
        "wallet": {"cash": wallet.balance, "bank": wallet.bank, "streak": wallet.daily_streak},
        "transactions": rows_json(&st.economy.history(&gid, &uid, 15).await?),
        "inventory": inventory,
        "cases": cases,
        "games": rows_json(&st.games.for_user(&gid, &uid).await?),
        "onboarding": onboarding,
    })))
}

async fn member_action(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, uid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    use crate::modules::moderation::{escalate_in, record};
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let b = &web.bot;
    on(&web, "moderation", "Moderation")?;
    let action = text(&data, "action");
    let reason: String = text(&data, "reason").chars().take(400).collect();
    let name = b.name_of(&uid).await;
    let msg = match action.as_str() {
        "warn" => {
            target(&web, &gid, &npub, &uid).await?;
            let case = record(b, &gid, &uid, &npub, "warn", &reason, None).await?;
            let count = b.stores.cases.warnings(&gid, &uid).await?.len() as i64;
            let chat = b.config().str("moderation.log_channel", "");
            if let Some(ch) = b.find_channel(&gid, &chat).await {
                let _ = escalate_in(b, &gid, &ch.id, &uid, count, &npub).await;
            }
            format!("Warned {name} (case #{}, warning {count}).", case.id)
        }
        "timeout" | "tempban" => {
            target(&web, &gid, &npub, &uid).await?;
            let seconds = parse_duration(&text(&data, "duration")).map_err(|e| ApiError::new(400, e.0))?;
            if action == "timeout" {
                let longest = b.config().i64("moderation.mute_max_days", 28) * 86400;
                if seconds > longest {
                    return fail(400, format!("The longest timeout is {}.", format_duration(longest)));
                }
                act(b.vector.timeout(&gid, &uid, seconds as u64).await, "time them out")?;
            } else {
                act(b.vector.ban(&gid, &uid).await, "ban them")?;
            }
            let case = record(b, &gid, &uid, &npub, &action, &reason, Some(now() + seconds)).await?;
            format!(
                "{} {name} for {} (case #{}).",
                if action == "timeout" { "Timed out" } else { "Banned" },
                format_duration(seconds),
                case.id
            )
        }
        "untimeout" => {
            target(&web, &gid, &npub, &uid).await?;
            act(b.vector.untimeout(&gid, &uid).await, "lift the timeout")?;
            for c in b.stores.cases.for_user(&gid, &uid, Some("timeout"), true).await? {
                b.stores.cases.deactivate(&gid, c.id).await?;
            }
            format!("Lifted the timeout on {name}.")
        }
        "kick" | "ban" => {
            target(&web, &gid, &npub, &uid).await?;
            act(
                if action == "kick" { b.vector.kick(&gid, &uid).await } else { b.vector.ban(&gid, &uid).await },
                &format!("{action} them"),
            )?;
            let case = record(b, &gid, &uid, &npub, &action, &reason, None).await?;
            format!("{} {name} (case #{}).", if action == "kick" { "Kicked" } else { "Banned" }, case.id)
        }
        "clearwarns" => format!("Cleared {} warning(s).", b.stores.cases.clear_warnings(&gid, &uid).await?),
        _ => return fail(400, "Unknown action."),
    };
    web.audit(&npub, &action, format!("{uid} {reason}").trim(), &gid).await;
    ok(msg)
}

async fn member_xp(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, uid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    if data.get("reset").is_some_and(|v| v.as_bool().unwrap_or(false) || v.as_i64().unwrap_or(0) != 0) {
        web.bot.stores.levels.reset(&gid, &uid).await?;
        web.audit(&npub, "reset XP", &uid, &gid).await;
        return ok("XP reset.");
    }
    let amount = num(data.get("amount"), "Amount")?;
    let r = web.bot.stores.levels.add_xp(&gid, &uid, amount).await?;
    web.audit(&npub, "changed XP", &format!("{uid} {amount:+}"), &gid).await;
    ok(format!("Now level {} with {} XP.", r.level, crate::render::commas(r.xp)))
}

async fn member_coins(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, uid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let amount = num(data.get("amount"), "Amount")?;
    let reason: String = Some(text(&data, "reason"))
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "adjusted in the dashboard".into())
        .chars()
        .take(100)
        .collect();
    let start = web.bot.config().i64("economy.start_balance", 0);
    match web.bot.stores.economy.adjust(&gid, &uid, amount, &reason, start).await? {
        Ok(n) => {
            web.audit(&npub, "changed coins", &format!("{uid} {amount:+} {reason}"), &gid).await;
            ok(format!("Cash is now {}.", crate::render::commas(n)))
        }
        Err(crate::stores::fun::Money::Short(_, have)) => {
            fail(400, format!("They only have {} in cash.", crate::render::commas(have)))
        }
        Err(e) => fail(400, e.to_string()),
    }
}

async fn member_roles(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, uid)): Path<(String, String)>,
    raw: Bytes,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    if !web.bot.vector.members(&gid).await.contains(&uid) {
        return fail(404, "That member isn't in this community.");
    }
    let want = text(&data, "role");
    let Some(role) = web.bot.vector.roles(&gid).await.into_iter().find(|r| r.id == want) else {
        return fail(400, "Pick a role.");
    };
    let add = data.get("add").map(|v| v.as_bool().unwrap_or(true)).unwrap_or(true);
    let r = if add {
        web.bot.vector.add_role(&gid, &uid, &role.id).await
    } else {
        web.bot.vector.remove_role(&gid, &uid, &role.id).await
    };
    act(r, "change roles")?;
    web.audit(&npub, if add { "gave role" } else { "removed role" }, &format!("{} {uid}", role.name), &gid).await;
    ok(format!("{} {}.", if add { "Gave" } else { "Removed" }, role.name))
}

async fn cases(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, Query(q): Q) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let action = q.get("action").filter(|a| !a.is_empty()).cloned();
    let rows = web
        .bot
        .stores
        .cases
        .recent(&gid, qi(&q, "limit", 50).clamp(1, 500), action.as_deref(), qi(&q, "offset", 0).max(0))
        .await?;
    let mut out = vec![];
    for c in &rows {
        out.push(case_json(&web, c).await);
    }
    Ok(Json(json!({"cases": out, "total": web.bot.stores.cases.count(&gid, action.as_deref()).await?})))
}

async fn case_off(State(web): State<Shared>, headers: HeaderMap, Path((gid, id)): Path<(String, i64)>) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    if !web.bot.stores.cases.deactivate(&gid, id).await? {
        return fail(404, "No such case.");
    }
    web.audit(&npub, "removed case", &format!("#{id}"), &gid).await;
    ok(format!("Case #{id} is no longer active."))
}

async fn bans(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, Query(q): Q) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let all = web.bot.vector.banned(&gid);
    let (offset, limit) = (qi(&q, "offset", 0).max(0) as usize, qi(&q, "limit", 50).clamp(1, 200) as usize);
    let mut out = vec![];
    for u in all.iter().skip(offset).take(limit) {
        let mut p = who(&web, u).await;
        p["reason"] = json!("");
        out.push(p);
    }
    Ok(Json(json!({"bans": out, "total": all.len()})))
}

async fn unban(State(web): State<Shared>, headers: HeaderMap, Path((gid, uid)): Path<(String, String)>) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    on(&web, "moderation", "Moderation")?;
    act(crate::modules::moderation::lift_ban(&web.bot, &gid, &uid, &npub, "dashboard").await, "unban")?;
    web.audit(&npub, "unban", &uid, &gid).await;
    ok("Unbanned.")
}

async fn leveling(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, Query(q): Q) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let page = qi(&q, "page", 1).max(1);
    let st = &web.bot.stores;
    let mut lb = vec![];
    for r in st.levels.leaderboard(&gid, 25, (page - 1) * 25).await? {
        let mut p = who(&web, &r.user_id).await;
        for (k, v) in [
            ("position", r.position),
            ("level", r.level),
            ("xp", r.xp),
            ("messages", r.messages),
            ("into", r.into_level()),
            ("span", r.level_span()),
        ] {
            p[k] = json!(v);
        }
        lb.push(p);
    }
    let mut rewards = vec![];
    for (lv, rid) in st.levels.rewards(&gid).await? {
        let role = role_json(&web, &gid, &rid)
            .await
            .unwrap_or(json!({"id": rid, "name": "(deleted role)", "color": Value::Null}));
        rewards.push(json!({"level": lv, "role": role}));
    }
    Ok(Json(json!({"total": st.levels.count(&gid).await?, "page": page, "leaderboard": lb, "rewards": rewards})))
}

async fn leaderboard_png(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(gid): Path<String>,
    Query(q): Q,
) -> Result<Response, ApiError> {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let page = qi(&q, "page", 1).max(1);
    let b = &web.bot;
    let mut entries = vec![];
    for r in b.stores.levels.leaderboard(&gid, 8, (page - 1) * 8).await? {
        entries.push(crate::render::cards::Entry {
            position: r.position,
            name: b.name_of(&r.user_id).await,
            level: r.level,
            xp: r.xp,
            into: r.into_level(),
            span: r.level_span(),
            messages: r.messages,
            avatar: b.vector.avatar(&r.user_id).await,
            ident: r.user_id.clone(),
        });
    }
    let community = b.vector.community_name(&gid).await;
    let png = tokio::task::spawn_blocking(move || crate::render::cards::leaderboard(&entries, &community, page))
        .await
        .map_err(|e| anyhow::anyhow!(e))??;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "private, max-age=30")], png).into_response())
}

async fn add_reward(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let level = num(data.get("level"), "Level")?;
    if !(1..=500).contains(&level) {
        return fail(400, "Level must be 1–500.");
    }
    let want = text(&data, "role");
    let Some(role) = web.bot.vector.roles(&gid).await.into_iter().find(|r| r.id == want) else {
        return fail(400, "Pick a role.");
    };
    web.bot.stores.levels.set_reward(&gid, level, &role.id).await?;
    web.audit(&npub, "set level reward", &format!("{level} → {}", role.name), &gid).await;
    ok(format!("Level {level} now gives {}.", role.name))
}

async fn del_reward(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, level)): Path<(String, i64)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    if !web.bot.stores.levels.remove_reward(&gid, level).await? {
        return fail(404, "No reward at that level.");
    }
    web.audit(&npub, "removed level reward", &level.to_string(), &gid).await;
    ok("Removed.")
}

async fn economy(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let b = &web.bot;
    let (name, symbol) = {
        let c = b.config();
        (
            c.get("economy.currency_name").cloned().unwrap_or(Value::Null),
            c.get("economy.currency_symbol").cloned().unwrap_or(Value::Null),
        )
    };
    let t = b.db.one("SELECT COUNT(*) n, COALESCE(SUM(balance),0) cash, COALESCE(SUM(bank),0) bank FROM wallets WHERE guild_id=?", p![gid.clone()]).await?;
    let mut richest = vec![];
    for w in b.stores.economy.leaderboard(&gid, 25).await? {
        let mut p = who(&web, &w.user_id).await;
        p["cash"] = json!(w.balance);
        p["bank"] = json!(w.bank);
        richest.push(p);
    }
    let mut shop = vec![];
    for it in b.stores.economy.shop(&gid).await? {
        let role = match &it.role_id {
            Some(r) => role_json(&web, &gid, r).await,
            None => None,
        };
        shop.push(json!({"id": it.id, "name": it.name, "price": it.price, "description": it.description, "role": role, "stock": it.stock}));
    }
    Ok(Json(json!({"currency": {"name": name, "symbol": symbol},
                   "totals": t.map(|r| json!({"wallets": i(&r, "n"), "cash": i(&r, "cash"), "bank": i(&r, "bank")})),
                   "richest": richest, "shop": shop})))
}

async fn add_item(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let name: String = text(&data, "name").trim().chars().take(60).collect();
    if name.is_empty() {
        return fail(400, "Give the item a name.");
    }
    let price = num(data.get("price"), "Price")?;
    if price < 0 {
        return fail(400, "Price can't be negative.");
    }
    let stock = match data.get("stock") {
        None | Some(Value::Null) => None,
        Some(Value::String(x)) if x.is_empty() => None,
        v => Some(num(v, "Stock")?),
    };
    let role = Some(text(&data, "role")).filter(|r| !r.is_empty());
    if let Some(r) = &role {
        if role_json(&web, &gid, r).await.is_none() {
            return fail(400, "That role doesn't exist.");
        }
    }
    if web.bot.stores.economy.shop(&gid).await?.iter().any(|i| i.name.eq_ignore_ascii_case(&name)) {
        return fail(409, "There's already an item with that name.");
    }
    let desc: String = text(&data, "description").chars().take(200).collect();
    web.bot.stores.economy.add_item(&gid, &name, price, &desc, role.as_deref(), stock).await?;
    web.audit(&npub, "added shop item", &format!("{name} ({price})"), &gid).await;
    ok(format!("Added {name}."))
}

async fn del_item(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, name)): Path<(String, String)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    if !web.bot.stores.economy.remove_item(&gid, &name).await? {
        return fail(404, "No such item.");
    }
    web.audit(&npub, "removed shop item", &name, &gid).await;
    ok(format!("Removed {name}."))
}

async fn ticket_json(web: &Web, gid: &str, t: &crate::stores::safety::Ticket) -> Value {
    let ch = match &t.channel_id {
        Some(id) => web.bot.vector.channels(gid).await.into_iter().find(|c| &c.id == id).map(|c| channel_json(&c)),
        None => None,
    };
    let claimed = match &t.claimed_by {
        Some(c) => Some(who(web, c).await),
        None => None,
    };
    json!({"id": t.id, "user": who(web, &t.user_id).await, "subject": t.subject, "status": t.status, "claimed_by": claimed,
           "created_at": t.created_at, "closed_at": t.closed_at, "channel": ch})
}

async fn tickets(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, Query(q): Q) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let status = q.get("status").filter(|x| !x.is_empty()).cloned();
    let mut out = vec![];
    for t in web.bot.stores.tickets.recent(&gid, status.as_deref(), 200).await? {
        let mut j = ticket_json(&web, &gid, &t).await;
        j["messages"] = json!(web.bot.stores.tickets.message_count(t.id).await?);
        out.push(j);
    }
    Ok(Json(json!({"tickets": out})))
}

async fn own_ticket(web: &Web, gid: &str, id: i64) -> ApiResult<crate::stores::safety::Ticket> {
    match web.bot.stores.tickets.get(id).await? {
        Some(t) if t.guild_id == gid => Ok(t),
        _ => fail(404, "No such ticket."),
    }
}

async fn ticket(State(web): State<Shared>, headers: HeaderMap, Path((gid, id)): Path<(String, i64)>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let t = own_ticket(&web, &gid, id).await?;
    let mut lines = vec![];
    for r in web.bot.stores.tickets.transcript(t.id).await? {
        lines.push(json!({"author": who(&web, &s(&r, "author_id")).await, "content": s(&r, "content"), "at": r.get("sent_at").cloned().unwrap_or(Value::Null)}));
    }
    Ok(Json(json!({"ticket": ticket_json(&web, &gid, &t).await, "transcript": lines})))
}

async fn ticket_claim(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, id)): Path<(String, i64)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let t = own_ticket(&web, &gid, id).await?;
    if !web.bot.stores.tickets.claim(t.id, &npub).await? {
        return fail(409, "Already claimed or closed.");
    }
    if let Some(ch) = &t.channel_id {
        let name = web.bot.name_of(&npub).await;
        act(
            web.bot.vector.send(ch, &format!("✅ {name} is handling this ticket.")).await.map(|_| ()),
            "post in the ticket",
        )?;
    }
    web.audit(&npub, "claimed ticket", &format!("#{}", t.id), &gid).await;
    ok(format!("You're handling ticket #{}.", t.id))
}

async fn ticket_close(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, id)): Path<(String, i64)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let t = own_ticket(&web, &gid, id).await?;
    if t.status != "open" {
        return fail(409, "Already closed.");
    }
    let tickets_on = web.bot.config().enabled("tickets");
    match (&t.channel_id, tickets_on) {
        (Some(ch), true) => {
            crate::modules::tickets::close(&web.bot, &gid, ch, &npub, "closed in the dashboard").await?
        }
        _ => {
            web.bot.stores.tickets.close(t.id, &npub).await?;
        }
    }
    if web.bot.stores.tickets.get(t.id).await?.is_some_and(|x| x.status == "open") {
        return fail(409, "Only the opener or staff can close this.");
    }
    web.audit(&npub, "closed ticket", &format!("#{}", t.id), &gid).await;
    ok(format!("Ticket #{} closed.", t.id))
}

async fn rolemenus(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let chans = web.bot.vector.channels(&gid).await;
    let mut out = vec![];
    for m in web.bot.stores.role_menus.menus(&gid).await? {
        let mut opts = vec![];
        for o in web.bot.stores.role_menus.options(m.id).await? {
            let (emoji, rid, label) = o;
            let label = Some(label).filter(|l| !l.is_empty()).unwrap_or_else(|| "?".into());
            let role =
                role_json(&web, &gid, &rid).await.unwrap_or(json!({"id": rid, "name": label, "color": Value::Null}));
            opts.push(json!({"emoji": emoji, "role": role}));
        }
        let ch = chans.iter().find(|c| c.id == m.channel_id).map(channel_json);
        out.push(json!({"id": m.id, "title": m.title, "channel": ch, "options": opts}));
    }
    Ok(Json(json!({"menus": out})))
}

async fn rolemenu_new(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    on(&web, "roles", "Roles")?;
    let ch = channel(&web, &gid, data.get("channel")).await?;
    let title: String = text(&data, "title").trim().chars().take(100).collect();
    if title.is_empty() {
        return fail(400, "Give the menu a title.");
    }
    let roles = web.bot.vector.roles(&gid).await;
    let mut options: Vec<(String, String)> = vec![];
    for o in data.get("options").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object) {
        let (e, r) = (text(o, "emoji").trim().to_string(), text(o, "role").trim().to_string());
        if e.is_empty() || r.is_empty() {
            continue;
        }
        // the role may be given by id: the menu text shows its name
        let name = roles.iter().find(|x| x.id == r).map(|x| x.name.clone()).unwrap_or(r);
        options.push((e, name));
    }
    if options.is_empty() {
        return fail(400, "Add at least one emoji and role.");
    }
    if options.iter().map(|o| &o.0).collect::<std::collections::HashSet<_>>().len() != options.len() {
        return fail(400, "Each emoji can only be used once.");
    }
    let menu = act(crate::modules::roles::build_menu(&web.bot, &gid, &ch.id, &title, &options).await, "post the menu")?;
    web.audit(&npub, "created role menu", &format!("#{} {title} in #{}", menu.id, ch.name), &gid).await;
    ok(format!("Menu #{} is live in #{}.", menu.id, ch.name))
}

async fn rolemenu_del(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, id)): Path<(String, i64)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    if !web.bot.stores.role_menus.delete(&gid, id).await? {
        return fail(404, "No such menu.");
    }
    web.audit(&npub, "deleted role menu", &format!("#{id}"), &gid).await;
    ok("Deleted. The message stays in the channel; reactions on it no longer give roles.")
}

async fn giveaways(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let chans = web.bot.vector.channels(&gid).await;
    let mut out = vec![];
    for g in web.bot.stores.giveaways.recent(&gid, 50).await? {
        out.push(json!({"id": g.id, "prize": g.prize, "winners": g.winners, "ends_at": g.ends_at, "ended": g.ended, "host": who(&web, &g.host_id).await,
                        "channel": chans.iter().find(|c| c.id == g.channel_id).map(channel_json), "entries": web.bot.stores.giveaways.entry_count(g.id).await?}));
    }
    Ok(Json(json!({"giveaways": out, "max_winners": web.bot.config().i64("giveaways.max_winners", 10)})))
}

async fn giveaway_new(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    on(&web, "giveaways", "Giveaways")?;
    let ch = channel(&web, &gid, data.get("channel")).await?;
    let prize: String = text(&data, "prize").trim().chars().take(200).collect();
    if prize.is_empty() {
        return fail(400, "What's the prize?");
    }
    let seconds = parse_duration(&text(&data, "duration")).map_err(|e| ApiError::new(400, e.0))?;
    if seconds < web.bot.config().i64("giveaways.min_minutes", 1) * 60 {
        return fail(400, "That is too short.");
    }
    let winners = num(data.get("winners").or(Some(&json!(1))), "Winners")?;
    let g = act(
        crate::modules::giveaways::launch(&web.bot, &gid, &ch.id, &npub, seconds, winners, &prize).await,
        "start the giveaway",
    )?;
    web.audit(&npub, "started giveaway", &format!("#{} {prize}", g.id), &gid).await;
    ok(format!("Giveaway #{} is running in #{}.", g.id, ch.name))
}

async fn giveaway_op(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path((gid, id, op)): Path<(String, i64, String)>,
) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    on(&web, "giveaways", "Giveaways")?;
    let st = &web.bot.stores.giveaways;
    let Some(g) = st.get(id).await?.filter(|g| g.guild_id == gid) else { return fail(404, "No such giveaway.") };
    let msg = match op.as_str() {
        "end" => {
            if g.ended {
                return fail(409, "It has already ended.");
            }
            let w = st.finish(g.id).await?;
            crate::modules::giveaways::announce(&web.bot, &g, &w).await;
            "Ended. Winners were announced in the channel.".to_string()
        }
        "cancel" => {
            if !st.cancel(g.id).await? {
                return fail(409, "It has already ended.");
            }
            "Cancelled.".into()
        }
        "reroll" => {
            if !g.ended {
                return fail(409, "It hasn't ended yet.");
            }
            let pool = st.entries(g.id).await?;
            let Some(w) = pool.choose(&mut rand::thread_rng()).cloned() else { return fail(409, "Nobody entered.") };
            let mention = if web.bot.vector.members(&gid).await.contains(&w) {
                crate::util::mention(&w)
            } else {
                w.chars().take(12).collect()
            };
            act(
                web.bot
                    .vector
                    .send(&g.channel_id, &format!("🎉 New winner of **{}**: {mention}", g.prize))
                    .await
                    .map(|_| ()),
                "announce",
            )?;
            format!("New winner: {}.", who(&web, &w).await["name"].as_str().unwrap_or(""))
        }
        _ => return fail(400, "Unknown action."),
    };
    web.audit(&npub, &format!("{op} giveaway"), &format!("#{}", g.id), &gid).await;
    ok(msg)
}

async fn games(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let mut out = vec![];
    for (id, title, _) in crate::games::GAMES {
        let mut top = vec![];
        for r in web.bot.stores.games.leaderboard(&gid, id, 10).await? {
            let mut p = who(&web, &s(&r, "user_id")).await;
            for k in ["played", "won", "drawn", "score"] {
                p[k] = json!(i(&r, k));
            }
            top.push(p);
        }
        out.push(json!({"id": id, "title": title, "top": top}));
    }
    Ok(Json(json!({"games": out, "enabled": web.bot.config().enabled("games")})))
}

async fn game_post(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    on(&web, "games", "Games")?;
    let want = text(&data, "game");
    let Some((game, title, _)) = crate::games::GAMES.iter().find(|g| g.0 == want).copied() else {
        return fail(400, "Unknown game.");
    };
    let ch = channel(&web, &gid, data.get("channel")).await?;
    act(crate::modules::games::post_game(&web.bot, &ch.id, game).await, "post the game")?;
    act(
        web.bot.vector.send(&ch.id, &format!("🎮 **{title}** is ready. Tap the app above to play.")).await.map(|_| ()),
        "post",
    )?;
    web.audit(&npub, "posted game", &format!("{game} in #{}", ch.name), &gid).await;
    ok(format!("{title} posted in #{}.", ch.name))
}

async fn onboarding(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let (started, done) = web.bot.stores.onboarding.counts(&gid).await?;
    let c = web.bot.config().clone();
    let g = |k: &str, d: Value| c.get(k).cloned().unwrap_or(d);
    Ok(Json(
        json!({"enabled": c.enabled("onboarding"), "steps": g("onboarding.steps", json!([])), "counts": {"started": started, "completed": done},
                   "role_menu": g("onboarding.role_menu", json!({})), "channel": g("onboarding.channel", json!("")),
                   "title": g("onboarding.title", json!("")), "required": g("onboarding.required", json!(false))}),
    ))
}

async fn onboarding_repost(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    on(&web, "onboarding", "Onboarding")?;
    act(crate::modules::onboarding::ensure_menu(&web.bot, &gid).await, "post the role menu")?;
    web.audit(&npub, "reposted onboarding menu", "", &gid).await;
    ok("The onboarding role menu is up to date.")
}

async fn securitycam(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    use crate::modules::securitycam::{camera, Feed, IGNORE_KEY};
    let (_, gid) = enter(&web, &headers, &gid).await?;
    if !web.bot.config().enabled("securitycam") {
        return Ok(Json(json!({"enabled": false})));
    }
    let cam = camera(&web.bot, &gid).await;
    let (echoed, last) = web.bot.state::<Feed>().stats(&gid);
    let ignore = web.bot.stores.settings.get(&gid, IGNORE_KEY).await?.unwrap_or(json!([]));
    let c = web.bot.config().clone();
    let last = last.map(|t| chrono::DateTime::from_timestamp(t, 0).map(|d| d.to_rfc3339()).unwrap_or_default());
    Ok(Json(
        json!({"enabled": true, "channel": cam.as_ref().map(|c| c.id.clone()).unwrap_or_default(), "channel_name": cam.map(|c| c.name).unwrap_or_default(),
                   "ignore": ignore, "config_ignore": c.list("securitycam.ignore_channels"), "include_bots": c.bool("securitycam.include_bots", false),
                   "feed": c.bool("securitycam.dashboard_feed", true), "echoed": echoed, "last": last}),
    ))
}

async fn securitycam_feed(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(gid): Path<String>,
    Query(q): Q,
) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    on(&web, "securitycam", "SecurityCam")?;
    if !web.bot.config().bool("securitycam.dashboard_feed", true) {
        return Ok(Json(json!({"enabled": false, "entries": [], "last": 0})));
    }
    let (entries, last) = web.bot.state::<crate::modules::securitycam::Feed>().recent(
        &gid,
        qi(&q, "after", 0).max(0),
        qi(&q, "limit", 100).clamp(1, 300) as usize,
    );
    Ok(Json(json!({"enabled": true, "entries": entries, "last": last})))
}

async fn securitycam_save(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(gid): Path<String>,
    raw: Bytes,
) -> ApiResult {
    use crate::modules::securitycam::{IGNORE_KEY, KEY};
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    on(&web, "securitycam", "SecurityCam")?;
    let data = body(&raw)?;
    let settings = &web.bot.stores.settings;
    if let Some(v) = data.get("channel") {
        if v.as_str().is_some_and(|x| !x.is_empty()) {
            let ch = channel(&web, &gid, Some(v)).await?;
            settings.set(&gid, KEY, &json!(ch.id)).await?;
            web.audit(&npub, "security cam on", &format!("#{}", ch.name), &gid).await;
        } else {
            settings.set(&gid, KEY, &json!("")).await?;
            web.audit(&npub, "security cam off", "", &gid).await;
        }
    }
    if let Some(v) = data.get("ignore") {
        let known: Vec<String> = web.bot.vector.channels(&gid).await.into_iter().map(|c| c.id).collect();
        let ids: Vec<String> = v
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))
            .filter(|x| known.contains(x))
            .collect();
        settings.set(&gid, IGNORE_KEY, &json!(ids)).await?;
        web.audit(&npub, "security cam skips", &format!("{} channels", ids.len()), &gid).await;
    }
    ok("Security cam saved.")
}

async fn securitycam_test(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    on(&web, "securitycam", "SecurityCam")?;
    let Some(cam) = crate::modules::securitycam::camera(&web.bot, &gid).await else {
        return fail(400, "Pick a camera channel first.");
    };
    let card = Embed::new("📹 Security cam test").description("If you can read this, echoes will land here.").now();
    act(web.bot.vector.send(&cam.id, &card.to_markdown()).await.map(|_| ()), "send")?;
    ok(format!("Test sent to #{}.", cam.name))
}

async fn command_limits(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    use crate::modules::limits;
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let rules = limits::get(&web.bot, &gid).await;
    let roles = web.bot.vector.roles(&gid).await;
    let names: HashMap<String, String> = roles.iter().map(|r| (r.id.clone(), r.name.clone())).collect();
    let mut keys: Vec<&String> = rules.keys().collect();
    keys.sort();
    let lims: Vec<Value> = keys
        .into_iter()
        .map(|k| {
            let ids: Vec<String> = rules[k].as_array().into_iter().flatten().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect();
            json!({"target": k, "roles": ids.iter().map(|i| json!({"id": i, "name": names.get(i).cloned().unwrap_or_else(|| "(deleted role)".into())})).collect::<Vec<_>>()})
        })
        .collect();
    let (cmds, mods) = limits::targets(&web.bot);
    Ok(Json(
        json!({"limits": lims, "targets": {"commands": cmds, "modules": mods}, "roles": roles.iter().map(|r| json!({"id": r.id, "name": r.name})).collect::<Vec<_>>()}),
    ))
}

async fn command_limits_save(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(gid): Path<String>,
    raw: Bytes,
) -> ApiResult {
    use crate::modules::limits;
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let Some(name) = limits::known(&web.bot, &text(&data, "target")) else {
        return fail(400, "That isn't a command or module I know.");
    };
    let known: Vec<String> = web.bot.vector.roles(&gid).await.into_iter().map(|r| r.id).collect();
    let asked: Vec<String> = data
        .get("roles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))
        .collect();
    let ids: Vec<String> = asked.iter().filter(|i| known.contains(i)).cloned().collect();
    if !asked.is_empty() && ids.is_empty() {
        return fail(400, "None of those roles exist.");
    }
    limits::save(&web.bot, &gid, &name, &ids).await?;
    let names = limits::role_names(&web.bot, &gid, &ids).await;
    web.audit(
        &npub,
        if ids.is_empty() { "opened a command" } else { "limited a command" },
        &format!("{name}: {names}"),
        &gid,
    )
    .await;
    ok(if ids.is_empty() { format!("{name} is open to everyone.") } else { format!("{name} is limited to {names}.") })
}

async fn announce(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = enter(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let ch = channel(&web, &gid, data.get("channel")).await?;
    let title: String = text(&data, "title").trim().chars().take(200).collect();
    let body_text: String = text(&data, "text").trim().chars().take(4000).collect();
    if title.is_empty() && body_text.is_empty() {
        return fail(400, "Write something to send.");
    }
    let as_embed = data.get("embed").map(|v| v.as_bool().unwrap_or(true)).unwrap_or(true);
    let msg = if as_embed {
        let mut e = Embed::new(&title).description(&body_text);
        let footer: String = text(&data, "footer").chars().take(200).collect();
        if !footer.is_empty() {
            e = e.footer(footer);
        }
        if data.get("timestamp").and_then(Value::as_bool).unwrap_or(false) {
            e = e.now();
        }
        e.to_markdown()
    } else {
        [if title.is_empty() { String::new() } else { format!("**{title}**") }, body_text.clone()]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    act(web.bot.vector.send(&ch.id, &msg).await.map(|_| ()), "send")?;
    let what = if title.is_empty() { body_text.chars().take(60).collect() } else { title };
    web.audit(&npub, "sent announcement", &format!("#{}: {what}", ch.name), &gid).await;
    ok(format!("Sent to #{}.", ch.name))
}

async fn configurable(web: &Web, headers: &HeaderMap, gid: &str) -> ApiResult<(String, String)> {
    let (npub, gid) = enter(web, headers, gid).await?;
    if !web.access.can_configure(&web.bot, &gid, &npub).await {
        return fail(403, "Only the community's owner and bot owners can change who has access.");
    }
    Ok((npub, gid))
}

async fn access_get(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>) -> ApiResult {
    let (_, gid) = configurable(&web, &headers, &gid).await?;
    let rules = web.access.rules.read().unwrap().get(&gid).cloned().unwrap_or_else(|| Rules::clean(&json!({})));
    let roles: Vec<Value> = web
        .bot
        .vector
        .roles(&gid)
        .await
        .into_iter()
        .map(|r| json!({"id": r.id, "name": r.name, "color": Value::Null}))
        .collect();
    let names: HashMap<String, String> = roles
        .iter()
        .map(|r| (r["id"].as_str().unwrap_or("").to_string(), r["name"].as_str().unwrap_or("").to_string()))
        .collect();
    let owner =
        web.bot.vector.members(&gid).await.into_iter().find(|m| web.bot.vector.is_owner(&gid, m)).unwrap_or_default();
    Ok(Json(json!({
        "areas": AREAS.iter().map(|(a, l, h)| json!({"id": a, "label": l, "help": h})).collect::<Vec<_>>(),
        "presets": presets_json(), "levels": LEVELS, "admins": rules.admins,
        "rules": rules.roles.iter().map(|(id, n, a)| json!({"role_id": id, "name": names.get(id).cloned().unwrap_or_else(|| n.clone()), "areas": a, "missing": !names.contains_key(id)})).collect::<Vec<_>>(),
        "roles": roles, "owner": who(&web, &owner).await,
    })))
}

async fn access_put(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, raw: Bytes) -> ApiResult {
    let (npub, gid) = configurable(&web, &headers, &gid).await?;
    let data = body(&raw)?;
    let known: HashMap<String, String> = web.bot.vector.roles(&gid).await.into_iter().map(|r| (r.id, r.name)).collect();
    let mut roles = vec![];
    let mut seen = std::collections::HashSet::new();
    for r in data.get("rules").and_then(Value::as_array).into_iter().flatten() {
        let rid =
            r.get("role_id").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_default();
        let Some(name) = known.get(&rid) else {
            return fail(400, "One of those roles isn't in this community any more. Reload the page.");
        };
        if !seen.insert(rid.clone()) {
            return fail(400, format!("{name} is listed twice."));
        }
        roles
            .push(json!({"role_id": rid, "name": name, "areas": clean_levels(r.get("areas").unwrap_or(&Value::Null))}));
    }
    let admins = clean_levels(data.get("admins").unwrap_or(&json!("full")));
    let rules = json!({"admins": admins, "roles": roles});
    web.bot.stores.dashboard.set_access_rules(&gid, &rules, &npub).await?;
    web.access.rules.write().unwrap().insert(gid.clone(), Rules::clean(&rules));
    let detail: String = format!(
        "admins: {} areas; {}",
        admins.len(),
        roles
            .iter()
            .map(|r| format!(
                "{}: {} areas",
                r["name"].as_str().unwrap_or(""),
                r["areas"].as_object().map(Map::len).unwrap_or(0)
            ))
            .collect::<Vec<_>>()
            .join(", ")
    )
    .chars()
    .take(400)
    .collect();
    web.audit(&npub, "changed dashboard access", &detail, &gid).await;
    ok("Saved. It applies straight away, even to people already signed in.")
}

async fn audit_log(State(web): State<Shared>, headers: HeaderMap, Path(gid): Path<String>, Query(q): Q) -> ApiResult {
    let (_, gid) = enter(&web, &headers, &gid).await?;
    let rows = web
        .bot
        .stores
        .dashboard
        .audit_log(Some(&gid), qi(&q, "limit", 50).clamp(1, 200), qi(&q, "offset", 0).max(0))
        .await?;
    let mut out = vec![];
    for r in rows {
        out.push(json!({"at": i(&r, "at"), "who": who(&web, &s(&r, "npub")).await, "action": s(&r, "action"), "detail": s(&r, "detail")}));
    }
    Ok(Json(json!({"entries": out, "total": web.bot.stores.dashboard.audit_count(&gid).await?})))
}

pub fn routes(r: Router<Shared>) -> Router<Shared> {
    r.route("/api/c/{gid}/overview", get(overview))
        .route("/api/c/{gid}/channels", get(channels))
        .route("/api/c/{gid}/setup-check", get(setup_check))
        .route("/api/c/{gid}/members", get(members))
        .route("/api/c/{gid}/members/{uid}", get(member))
        .route("/api/c/{gid}/members/{uid}/action", post(member_action))
        .route("/api/c/{gid}/members/{uid}/xp", post(member_xp))
        .route("/api/c/{gid}/members/{uid}/coins", post(member_coins))
        .route("/api/c/{gid}/members/{uid}/roles", post(member_roles))
        .route("/api/c/{gid}/cases", get(cases))
        .route("/api/c/{gid}/cases/{case_id}/deactivate", post(case_off))
        .route("/api/c/{gid}/bans", get(bans))
        .route("/api/c/{gid}/bans/{uid}/unban", post(unban))
        .route("/api/c/{gid}/leveling", get(leveling))
        .route("/api/c/{gid}/leaderboard.png", get(leaderboard_png))
        .route("/api/c/{gid}/rewards", post(add_reward))
        .route("/api/c/{gid}/rewards/{level}", delete(del_reward))
        .route("/api/c/{gid}/economy", get(economy))
        .route("/api/c/{gid}/shop", post(add_item))
        .route("/api/c/{gid}/shop/{name}", delete(del_item))
        .route("/api/c/{gid}/tickets", get(tickets))
        .route("/api/c/{gid}/tickets/{ticket_id}", get(ticket))
        .route("/api/c/{gid}/tickets/{ticket_id}/claim", post(ticket_claim))
        .route("/api/c/{gid}/tickets/{ticket_id}/close", post(ticket_close))
        .route("/api/c/{gid}/rolemenus", get(rolemenus).post(rolemenu_new))
        .route("/api/c/{gid}/rolemenus/{menu_id}", delete(rolemenu_del))
        .route("/api/c/{gid}/giveaways", get(giveaways).post(giveaway_new))
        .route("/api/c/{gid}/giveaways/{gw_id}/{op}", post(giveaway_op))
        .route("/api/c/{gid}/games", get(games).post(game_post))
        .route("/api/c/{gid}/onboarding", get(onboarding))
        .route("/api/c/{gid}/onboarding/repost", post(onboarding_repost))
        .route("/api/c/{gid}/securitycam", get(securitycam).put(securitycam_save))
        .route("/api/c/{gid}/securitycam/feed", get(securitycam_feed))
        .route("/api/c/{gid}/securitycam/test", post(securitycam_test))
        .route("/api/c/{gid}/command-limits", get(command_limits).put(command_limits_save))
        .route("/api/c/{gid}/announce", post(announce))
        .route("/api/c/{gid}/access", get(access_get).put(access_put))
        .route("/api/c/{gid}/audit", get(audit_log))
}
