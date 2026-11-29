//! Settings, updates, restore points and webhooks of the dashboard API (owners edit), Python
//! `dashboard/server.py` and `dashboard/schema.py`.

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

use super::{body, fail, text, ApiError, ApiResult, Shared, Web};
use crate::embed::Embed;

/// The schema dumped from Python (groups, wizard, module labels).
static SCHEMA: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../assets/dashboard/schema.json")).expect("schema.json"));

fn field(path: &str, label: &str, kind: &str, help: &str) -> Value {
    json!({"path": path, "label": label, "type": kind, "help": help, "options": [], "restart": false, "min": null, "max": null})
}

/// Modules of this build, with their Python labels.
pub fn module_meta() -> Vec<Value> {
    let ids: BTreeSet<&str> = crate::modules::all().iter().map(|m| m.id()).collect();
    SCHEMA["modules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| ids.contains(m["name"].as_str().unwrap_or("")))
        .cloned()
        .chain(extra_meta())
        .collect()
}

/// Modules that aren't Python built-ins: the marketplace's (built in here) and installed JSON modules. Each may
/// carry `fields`, its settings for the Settings page.
pub fn extra_meta() -> Vec<Value> {
    let mut out = crate::modules::market_meta();
    let known: Vec<String> = out.iter().filter_map(|m| m["name"].as_str().map(String::from)).collect();
    out.extend(crate::jsonmods::loaded().into_iter().filter(|m| !known.iter().any(|k| m["name"] == k.as_str())));
    out
}

/// Every group, with the module list filled in.
pub fn groups() -> Vec<Value> {
    let mut out: Vec<Value> = SCHEMA["groups"].as_array().cloned().unwrap_or_default();
    for g in out.iter_mut() {
        if g["id"] == "modules" {
            g["fields"] = Value::Array(
                module_meta()
                    .into_iter()
                    .map(|m| {
                        let mut f = field(
                            &format!("modules.{}", m["name"].as_str().unwrap_or("")),
                            m["label"].as_str().unwrap_or(""),
                            "bool",
                            m["help"].as_str().unwrap_or(""),
                        );
                        f["group"] = m["group"].clone();
                        f["slot"] = m["slot"].clone();
                        f
                    })
                    .collect(),
            );
        }
    }
    for m in extra_meta() {
        let fields = m["fields"].as_array().cloned().unwrap_or_default();
        if !fields.is_empty() {
            out.push(json!({"id": format!("plugin-{}", m["name"].as_str().unwrap_or("")), "title": m["label"], "fields": fields, "plugin": true}));
        }
    }
    out
}

pub fn wizard() -> Vec<Value> {
    let mut w: Vec<Value> = SCHEMA["wizard"].as_array().cloned().unwrap_or_default();
    for st in w.iter_mut() {
        if st["id"] == "features" {
            st["paths"] = json!(module_meta()
                .iter()
                .map(|m| format!("modules.{}", m["name"].as_str().unwrap_or("")))
                .collect::<Vec<_>>());
        }
    }
    w
}

/// Every editable setting by path.
pub fn fields() -> HashMap<String, Value> {
    groups()
        .into_iter()
        .flat_map(|g| g["fields"].as_array().cloned().unwrap_or_default())
        .map(|f| (f["path"].as_str().unwrap_or("").to_string(), f))
        .collect()
}

/// Channel settings in Settings-page order: (path, label).
pub fn channel_fields() -> Vec<(String, String)> {
    groups()
        .iter()
        .flat_map(|g| g["fields"].as_array().cloned().unwrap_or_default())
        .filter(|f| f["type"] == "channel")
        .map(|f| (f["path"].as_str().unwrap_or("").to_string(), f["label"].as_str().unwrap_or("").to_string()))
        .collect()
}

/// Other modules that fill the same slot (switching one on switches these off).
pub fn same_slot(name: &str) -> Vec<String> {
    let all = module_meta();
    let Some(slot) = all.iter().find(|m| m["name"] == name).map(|m| m["slot"].clone()) else { return vec![] };
    all.iter()
        .filter(|m| m["slot"] == slot && m["name"] != name)
        .filter_map(|m| m["name"].as_str().map(String::from))
        .collect()
}

fn label_of(name: &str) -> String {
    module_meta()
        .iter()
        .find(|m| m["name"] == name)
        .and_then(|m| m["label"].as_str().map(String::from))
        .unwrap_or_else(|| name.to_string())
}

fn py_num(v: &Value) -> String {
    match v.as_f64() {
        Some(x) if x.fract() == 0.0 => format!("{}", x as i64),
        _ => v.to_string(),
    }
}

/// What the browser sent, turned into the type config.yaml uses (Python `schema.coerce`).
pub fn coerce(path: &str, value: &Value) -> Result<Value, String> {
    let all = fields();
    let Some(f) = all.get(path) else { return Err(format!("{path}: not an editable setting")) };
    let (kind, label) = (f["type"].as_str().unwrap_or(""), f["label"].as_str().unwrap_or(""));
    let bounds = |x: f64| -> Result<(), String> {
        if f["min"].as_f64().is_some_and(|m| x < m) {
            return Err(format!("{label}: at least {}", py_num(&f["min"])));
        }
        if f["max"].as_f64().is_some_and(|m| x > m) {
            return Err(format!("{label}: at most {}", py_num(&f["max"])));
        }
        Ok(())
    };
    match kind {
        "bool" => value.as_bool().map(Value::Bool).ok_or_else(|| format!("{label}: must be on or off")),
        "number" => {
            let x = match value {
                Value::Number(n) => n.as_f64(),
                Value::String(t) => t.trim().parse().ok(),
                Value::Bool(b) => Some(*b as i64 as f64),
                _ => None,
            }
            .ok_or_else(|| format!("{label}: must be a number"))?;
            bounds(x)?;
            Ok(json!(x))
        }
        "int" => {
            let n = match value {
                Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x.trunc() as i64)),
                Value::String(t) => t.trim().parse().ok(),
                Value::Bool(b) => Some(*b as i64),
                _ => None,
            }
            .ok_or_else(|| format!("{label}: must be a whole number"))?;
            bounds(n as f64)?;
            Ok(json!(n))
        }
        "text" | "longtext" | "channel" => {
            let t = value.as_str().ok_or_else(|| format!("{label}: must be text"))?;
            Ok(json!(if kind == "longtext" { t.to_string() } else { t.trim().to_string() }))
        }
        "enum" => {
            let opts = f["options"].as_array().cloned().unwrap_or_default();
            if opts.contains(value) {
                Ok(value.clone())
            } else {
                Err(format!(
                    "{label}: pick one of {}",
                    opts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
                ))
            }
        }
        "list" => {
            let items: Vec<Value> = match value {
                Value::String(t) => t.lines().map(|l| json!(l)).collect(),
                Value::Array(a) => a.clone(),
                _ => return Err(format!("{label}: must be a list")),
            };
            Ok(json!(items
                .iter()
                .map(|x| x.as_str().map(String::from).unwrap_or_else(|| py_num(x)).trim().to_string())
                .filter(|x| !x.is_empty())
                .collect::<Vec<_>>()))
        }
        "emoji_map" => {
            let m = value.as_object().ok_or_else(|| format!("{label}: must be emoji → role pairs"))?;
            let s = |v: &Value| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()).trim().to_string();
            Ok(Value::Object(
                m.iter()
                    .map(|(k, v)| (k.trim().to_string(), json!(s(v))))
                    .filter(|(k, v)| !k.is_empty() && v != "")
                    .collect(),
            ))
        }
        _ => Err(format!("{label}: unknown type {kind}")),
    }
}

fn dotted<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |n, k| n.get(k))
}

/// Save dashboard overrides; `None` clears one (Python `save_overrides`). Err is a message for the person.
pub async fn save_overrides_for(
    bot: &crate::bot::Bot,
    changes: &[(String, Option<Value>)],
    npub: &str,
) -> anyhow::Result<Result<(), String>> {
    let mut merged = bot.config().overrides.clone();
    let all = fields();
    {
        let c = bot.config();
        for (path, value) in changes {
            match value {
                Some(v) if !(all.contains_key(path) && dotted(&c.file_data, path) == Some(v)) => {
                    merged.insert(path.clone(), v.clone());
                }
                _ => {
                    merged.remove(path);
                }
            }
        }
        let mut test = c.clone();
        if let Err(e) = test.apply_overrides(merged.clone()) {
            return Ok(Err(e.0));
        }
    }
    for (path, _) in changes {
        match merged.get(path) {
            Some(v) => bot.stores.overrides.set(path, v, npub).await?,
            None => bot.stores.overrides.clear(path).await?,
        }
    }
    let mut bad = None;
    bot.update_config(|c| bad = c.apply_overrides(merged).err());
    if bad.is_none() && changes.iter().any(|(p, _)| p.starts_with("profile.")) {
        crate::profile::apply(bot).await;
    }
    Ok(bad.map_or(Ok(()), |e| Err(e.0)))
}

/// Switching a module on swaps out its rivals: add those changes.
pub fn with_rivals(coerced: &mut Map<String, Value>) {
    for (path, value) in coerced.clone() {
        if let (Some(name), Value::Bool(true)) = (path.strip_prefix("modules."), value) {
            for rival in same_slot(name) {
                coerced.entry(format!("modules.{rival}")).or_insert(json!(false));
            }
        }
    }
}

async fn save_overrides(web: &Web, changes: &[(String, Option<Value>)], npub: &str) -> ApiResult<()> {
    match save_overrides_for(&web.bot, changes, npub).await? {
        Ok(()) => Ok(()),
        Err(e) => fail(400, e),
    }
}

fn module_note(web: &Web, before: &HashMap<String, bool>) -> String {
    let c = web.bot.config();
    let names: Vec<String> = module_meta().iter().filter_map(|m| m["name"].as_str().map(String::from)).collect();
    let on: Vec<String> = names
        .iter()
        .filter(|m| c.enabled(m) && !before.get(*m).copied().unwrap_or(false))
        .map(|m| label_of(m))
        .collect();
    let off: Vec<String> = names
        .iter()
        .filter(|m| !c.enabled(m) && before.get(*m).copied().unwrap_or(false))
        .map(|m| label_of(m))
        .collect();
    let mut s = String::new();
    if !on.is_empty() {
        s += &format!(" Switching on: {}.", on.join(", "));
    }
    if !off.is_empty() {
        s += &format!(" Switching off: {}.", off.join(", "));
    }
    s
}

fn modules_on(web: &Web) -> HashMap<String, bool> {
    let c = web.bot.config();
    module_meta().iter().filter_map(|m| m["name"].as_str()).map(|m| (m.to_string(), c.enabled(m))).collect()
}

fn restart_labels<'a>(paths: impl Iterator<Item = &'a String>) -> Vec<String> {
    let all = fields();
    let set: BTreeSet<String> = paths
        .filter(|p| all[*p]["restart"].as_bool().unwrap_or(false))
        .map(|p| all[p]["label"].as_str().unwrap_or("").to_string())
        .collect();
    set.into_iter().collect()
}

fn restart_note(r: &[String]) -> String {
    if r.is_empty() {
        String::new()
    } else {
        format!(" Restart the bot to apply: {}.", r.join(", "))
    }
}

fn removes_self(web: &Web, owners: Option<&Value>, npub: &str) -> bool {
    let Some(list) = owners.and_then(Value::as_array) else { return false };
    !web.bot.config().owners().is_empty()
        && !list.iter().filter_map(Value::as_str).any(|o| o.eq_ignore_ascii_case(npub))
}

async fn checkpoint(web: &Web, label: &str) {
    let cfg = web.bot.config().clone();
    if let Err(e) = crate::backup::create(&cfg, Some(&web.bot.db), label, "automatic").await {
        tracing::warn!("restore point before a change failed: {e}");
    }
}

async fn settings(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    let npub = web.current(&headers).await?;
    let editable = web.access.is_owner(&web.bot, &npub).await;
    let c = web.bot.config().clone();
    let out: Vec<Value> = groups()
        .into_iter()
        .map(|g| {
            let fields: Vec<Value> = g["fields"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|mut f| {
                    let p = f["path"].as_str().unwrap_or("").to_string();
                    f["value"] = c.get(&p).cloned().or_else(|| f.get("default").cloned()).unwrap_or(Value::Null);
                    f["file_value"] = dotted(&c.file_data, &p).cloned().unwrap_or(Value::Null);
                    f["overridden"] = json!(c.overrides.contains_key(&p));
                    f
                })
                .collect();
            json!({"id": g["id"], "title": g["title"], "fields": fields})
        })
        .collect();
    Ok(Json(
        json!({"editable": editable, "groups": out, "config_path": c.path.display().to_string(), "wizard": wizard(),
                   "wizard_when": SCHEMA["when"], "option_help": SCHEMA["option_help"], "wizard_ask": SCHEMA["ask"],
                   "wizard_text": {"hello": SCHEMA["hello"], "ready": SCHEMA["ready"], "done": SCHEMA["done"]}}),
    ))
}

async fn settings_save(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    let Some(changes) = data.get("changes").and_then(Value::as_object).filter(|c| !c.is_empty()) else {
        return fail(400, "Nothing to save.");
    };
    let mut coerced: Map<String, Value> = Map::new();
    for (path, value) in changes {
        coerced.insert(path.clone(), coerce(path, value).map_err(|e| ApiError::new(400, e))?);
    }
    if removes_self(&web, coerced.get("owners"), &npub) {
        return fail(400, "You can't remove yourself from the owners here; edit config.yaml for that.");
    }
    with_rivals(&mut coerced);
    let before: HashMap<String, Option<Value>> = {
        let c = web.bot.config();
        coerced.keys().map(|p| (p.clone(), c.get(p).cloned())).collect()
    };
    if let Some(cp) = data.get("checkpoint").filter(|v| !v.is_null() && v != &&json!(false) && v != &&json!("")) {
        let label: String = cp.as_str().map(String::from).unwrap_or_else(|| cp.to_string()).chars().take(120).collect();
        checkpoint(&web, &label).await;
    }
    let was_on = modules_on(&web);
    let list: Vec<(String, Option<Value>)> = coerced.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
    save_overrides(&web, &list, &npub).await?;
    let restart = restart_labels(coerced.keys().filter(|p| before[*p].as_ref() != coerced.get(*p)));
    let mut keys: Vec<&String> = coerced.keys().collect();
    keys.sort();
    let detail: String = keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ").chars().take(480).collect();
    web.audit(&npub, "changed settings", &detail, "").await;
    Ok(Json(
        json!({"ok": true, "restart": restart, "message": format!("Saved.{}{}", module_note(&web, &was_on), restart_note(&restart))}),
    ))
}

async fn settings_reset(State(web): State<Shared>, headers: HeaderMap, Path(path): Path<String>) -> ApiResult {
    let npub = web.owner(&headers).await?;
    if !web.bot.config().overrides.contains_key(&path) {
        return fail(404, "That setting already comes from config.yaml.");
    }
    save_overrides(&web, &[(path.clone(), None)], &npub).await?;
    web.audit(&npub, "reset setting", &path, "").await;
    Ok(Json(json!({"ok": true, "message": "Back to the config.yaml value."})))
}

async fn settings_export(State(web): State<Shared>, headers: HeaderMap) -> Result<Response, ApiError> {
    let npub = web.owner(&headers).await?;
    web.audit(&npub, "exported settings", "", "").await;
    let cfg = web.bot.config().clone();
    let text = crate::backup::export_yaml(&cfg);
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=vectiq-config.yaml"),
        ],
        text,
    )
        .into_response())
}

/// Maps whose keys are yours to choose: imported as one value.
const OPEN_MAPS: [&str; 2] = ["leveling.rewards", "onboarding.role_menu"];

fn leaves(data: &Map<String, Value>, prefix: &str, out: &mut Vec<(String, Value)>) {
    for (k, v) in data {
        let path = format!("{prefix}{k}");
        match v {
            Value::Object(m) if !OPEN_MAPS.contains(&path.as_str()) && !m.is_empty() => {
                leaves(m, &format!("{path}."), out)
            }
            _ => out.push((path, v.clone())),
        }
    }
}

fn known(path: &str) -> bool {
    let d = crate::config::defaults();
    dotted(&d, path).is_some() || (path.starts_with("modules.") && path.matches('.').count() == 1)
}

async fn settings_import(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    let yaml = text(&data, "yaml");
    if yaml.len() > 256 * 1024 {
        return fail(400, "That file is too big to be a settings file.");
    }
    let parsed: Value = match serde_yaml::from_str::<serde_yaml::Value>(&yaml) {
        Ok(v) => serde_json::to_value(v).unwrap_or(Value::Null),
        Err(e) => return fail(400, format!("That isn't valid YAML: {}", e.to_string().lines().next().unwrap_or(""))),
    };
    let Value::Object(imported) = parsed else { return fail(400, "That file doesn't contain settings.") };
    let all = fields();
    let mut flat = vec![];
    leaves(&imported, "", &mut flat);
    let (mut changes, mut unchanged, mut skipped, mut errors) = (Map::new(), 0, vec![], vec![]);
    {
        let c = web.bot.config();
        for (path, value) in flat {
            if !known(&path) {
                skipped.push(format!("{path}: not a Vectiq setting"));
                continue;
            }
            if !all.contains_key(&path) {
                skipped.push(format!("{path}: change it in config.yaml or with vectiq --import-config"));
                continue;
            }
            let value = match coerce(&path, &value) {
                Ok(v) => v,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let cur = c.get(&path).cloned().unwrap_or(Value::Null);
            let cur = coerce(&path, &cur).unwrap_or(cur);
            if value == cur {
                unchanged += 1;
            } else {
                changes.insert(path, value);
            }
        }
    }
    let preview = {
        let c = web.bot.config();
        json!({"changes": changes.iter().map(|(k, v)| json!({"path": k, "label": all[k]["label"], "from": c.get(k), "to": v, "restart": all[k]["restart"]})).collect::<Vec<_>>(),
               "unchanged": unchanged, "skipped": skipped, "errors": errors})
    };
    let mut preview = preview;
    if !data.get("apply").is_some_and(|v| v.as_bool().unwrap_or(!v.is_null())) {
        return Ok(Json(preview));
    }
    if !errors.is_empty() {
        return fail(400, format!("Fix these first: {}", errors.join("; ")));
    }
    if changes.is_empty() {
        preview["ok"] = json!(true);
        preview["message"] = json!("Nothing to change.");
        return Ok(Json(preview));
    }
    if removes_self(&web, changes.get("owners"), &npub) {
        return fail(400, "That file would remove you from the owners. Edit config.yaml for that.");
    }
    checkpoint(&web, "Before importing settings").await;
    let was_on = modules_on(&web);
    let list: Vec<(String, Option<Value>)> = changes.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
    save_overrides(&web, &list, &npub).await?;
    let mut keys: Vec<&String> = changes.keys().collect();
    keys.sort();
    web.audit(
        &npub,
        "imported settings",
        &keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ").chars().take(480).collect::<String>(),
        "",
    )
    .await;
    let restart = restart_labels(changes.keys());
    preview["ok"] = json!(true);
    preview["message"] = json!(format!(
        "Imported {} setting(s).{}{}",
        changes.len(),
        module_note(&web, &was_on),
        restart_note(&restart)
    ));
    Ok(Json(preview))
}

async fn update_info(
    State(web): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    web.owner(&headers).await?;
    let force = q.get("refresh").is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"));
    let mut info = crate::modules::updates::refresh(&web.bot, force).await.as_json();
    let c = web.bot.config().clone();
    info["enabled"] = json!(c.bool("updates.check", true));
    info["restart"] = json!(c.bool("updates.restart", true));
    info["notify"] = json!(c.bool("updates.notify", true));
    info["auto_install"] = json!(c.bool("updates.auto_install", false));
    Ok(Json(info))
}

async fn update_run(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let (good, message) = crate::modules::updates::install(&web.bot, &npub).await;
    web.audit(
        &npub,
        if good { "updated Vectiq" } else { "update failed" },
        &message.chars().take(200).collect::<String>(),
        "",
    )
    .await;
    if !good {
        return fail(400, message);
    }
    Ok(Json(json!({"ok": true, "message": message})))
}

async fn points(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    web.owner(&headers).await?;
    let c = web.bot.config().clone();
    Ok(Json(
        json!({"points": crate::backup::list(&c).iter().map(|p| p.as_json()).collect::<Vec<_>>(), "dir": crate::backup::dir(&c).display().to_string(),
                   "every_hours": c.get("backup.every_hours"), "keep_automatic": c.get("backup.keep_automatic"), "keep_manual": c.get("backup.keep_manual")}),
    ))
}

async fn point_create(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    let label: String = Some(text(&data, "label").trim().chars().take(200).collect::<String>())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "Made on the dashboard".into());
    let c = web.bot.config().clone();
    let p = crate::backup::create(&c, Some(&web.bot.db), &label, "manual")
        .await
        .map_err(|e| ApiError::new(500, format!("Couldn't make a restore point: {e}")))?;
    web.audit(&npub, "made a restore point", &label, "").await;
    Ok(Json(json!({"ok": true, "message": format!("Made a restore point: {label}."), "point": p.as_json()})))
}

fn find_point(web: &Web, pid: &str) -> ApiResult<crate::backup::Point> {
    let c = web.bot.config().clone();
    match crate::backup::get(&c, pid) {
        Some(p) if p.id == pid => Ok(p),
        _ => fail(404, "That restore point is gone."),
    }
}

async fn point_rollback(State(web): State<Shared>, headers: HeaderMap, Path(pid): Path<String>) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let p = find_point(&web, &pid)?;
    let r =
        crate::backup::rollback(&web.bot, &p).await.map_err(|e| ApiError::new(400, format!("Can't roll back: {e}")))?;
    web.audit(&npub, "rolled back", &format!("{} {}", p.when(), p.label), "").await;
    let extra = if r.restart { " Features that were switched on or off there are being switched back." } else { "" };
    Ok(Json(
        json!({"ok": true, "result": {"undo": r.undo, "database": r.database, "config": r.config, "pictures": r.pictures, "restart": r.restart},
                   "message": format!("Rolled back to {}.{extra}", p.when())}),
    ))
}

async fn point_delete(State(web): State<Shared>, headers: HeaderMap, Path(pid): Path<String>) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let p = find_point(&web, &pid)?;
    let c = web.bot.config().clone();
    crate::backup::delete(&c, &p);
    web.audit(&npub, "deleted a restore point", &format!("{} {}", p.when(), p.label), "").await;
    Ok(Json(json!({"ok": true, "message": "Deleted."})))
}

async fn point_download(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(pid): Path<String>,
) -> Result<Response, ApiError> {
    let npub = web.owner(&headers).await?;
    let p = find_point(&web, &pid)?;
    let c = web.bot.config().clone();
    let bytes = tokio::fs::read(crate::backup::path(&c, &p))
        .await
        .map_err(|_| ApiError::new(404, "That restore point is gone."))?;
    web.audit(&npub, "downloaded a restore point", &p.id, "").await;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}.zip\"", p.id)),
        ],
        bytes,
    )
        .into_response())
}

async fn webhooks(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    use crate::modules::webhooks as w;
    web.owner(&headers).await?;
    let c = web.bot.config().clone();
    let on = c.enabled("webhooks");
    Ok(Json(json!({"enabled": on, "hooks": if on { w::status(&web.bot) } else { vec![] }, "events": w::EVENT_KINDS,
                   "server": {"enabled": c.get("webhooks.server.enabled"), "base_url": c.get("webhooks.server.base_url")},
                   "overridden": c.overrides.contains_key("webhooks.hooks")})))
}

fn hooks_on(web: &Web) -> ApiResult<()> {
    if web.bot.config().enabled("webhooks") {
        Ok(())
    } else {
        fail(409, "The webhooks module is turned off.")
    }
}

async fn webhooks_save(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    let Some(hooks) = data.get("hooks").and_then(Value::as_array) else { return fail(400, "Send a list of hooks.") };
    let mut clean = vec![];
    for h in hooks {
        let Some(h) = h.as_object() else { return fail(400, "Each hook needs a name and a channel.") };
        let strs = |k: &str| -> Option<Vec<String>> {
            h.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        };
        let notify: Vec<String> = strs("notify")
            .map(|n| n.into_iter().filter(|x| !x.trim().is_empty()).collect())
            .filter(|n: &Vec<String>| !n.is_empty())
            .unwrap_or_else(|| vec!["owners".into()]);
        let mut item = json!({"name": text(h, "name").trim(), "channel": text(h, "channel").trim(), "events": strs("events").unwrap_or_default(), "notify": notify});
        let community = text(h, "community").trim().to_string();
        if !community.is_empty() {
            item["community"] = json!(community);
        }
        clean.push(item);
    }
    let n = clean.len();
    save_overrides(&web, &[("webhooks.hooks".into(), Some(Value::Array(clean)))], &npub).await?;
    hooks_on(&web)?;
    let report = crate::modules::webhooks::sync(&web.bot).await;
    web.audit(&npub, "saved webhooks", &format!("{n} hook(s)"), "").await;
    Ok(Json(json!({"ok": true, "message": "Saved.", "report": report})))
}

async fn webhooks_sync(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    let npub = web.owner(&headers).await?;
    web.bot.reload_settings().await.map_err(|e| ApiError::new(400, e.to_string()))?;
    hooks_on(&web)?;
    let report = crate::modules::webhooks::sync(&web.bot).await;
    web.audit(&npub, "synced webhooks", "", "").await;
    Ok(Json(json!({"ok": true, "report": report})))
}

async fn webhooks_rotate(State(web): State<Shared>, headers: HeaderMap, Path(name): Path<String>) -> ApiResult {
    let npub = web.owner(&headers).await?;
    hooks_on(&web)?;
    if crate::modules::webhooks::resolved(&web.bot, &name).is_none() {
        return fail(404, "No such hook, or its channel was not found.");
    }
    let url = crate::modules::webhooks::rotate_url(&web.bot, &name)
        .await
        .map_err(|e| ApiError::new(502, format!("Couldn't make a new URL: {e}")))?;
    web.audit(&npub, "rotated webhook", &name, "").await;
    Ok(Json(
        json!({"ok": true, "url": url, "message": "New URL made. The old one stopped working. It is shown only now."}),
    ))
}

async fn webhooks_test(State(web): State<Shared>, headers: HeaderMap, Path(name): Path<String>) -> ApiResult {
    web.owner(&headers).await?;
    hooks_on(&web)?;
    let Some((_, ch)) = crate::modules::webhooks::resolved(&web.bot, &name) else { return fail(404, "No such hook.") };
    let card = Embed::new("Vectiq webhook test").description(format!("Hook **{name}** is wired up."));
    web.bot
        .vector
        .send(&ch.id, &card.to_markdown())
        .await
        .map_err(|e| ApiError::new(502, format!("Couldn't send: {e}")))?;
    Ok(Json(json!({"ok": true, "message": format!("Test posted in #{}.", ch.name)})))
}

// -- the Marketplace page: JSON modules to browse, check, install, update, remove and export (owners only) ----

use crate::jsonmods::{fmt as jfmt, market};

/// A plain-words problem is a 400 the page shows; anything else a 502 (GitHub unreachable and so on).
fn market_err(e: anyhow::Error) -> ApiError {
    if e.downcast_ref::<market::Problem>().is_some() {
        ApiError::new(400, e.to_string())
    } else {
        ApiError::new(502, e.to_string())
    }
}

async fn library(State(web): State<Shared>, headers: HeaderMap) -> ApiResult {
    web.owner(&headers).await?;
    let c = web.bot.config().clone();
    Ok(Json(
        json!({"installed": market::installed(&web.bot), "exportable": market::exportable(&web.bot), "allow_code": market::allow_code(&web.bot), "runtime": "wasm",
                   "repo": c.get("marketplace.repo"), "branch": c.get("marketplace.branch"),
                   "template": jfmt::dumps(&jfmt::template()), "prompt": jfmt::PROMPT}),
    ))
}

#[derive(serde::Deserialize)]
struct Fresh {
    #[serde(default)]
    fresh: Option<String>,
    #[serde(default)]
    settings: Option<String>,
}

fn truthy(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|x| matches!(x.to_lowercase().as_str(), "true" | "1" | "yes" | "on"))
}

async fn library_browse(State(web): State<Shared>, headers: HeaderMap, Query(q): Query<Fresh>) -> ApiResult {
    web.owner(&headers).await?;
    Ok(Json(market::browse(&web.bot, truthy(&q.fresh)).await))
}

async fn library_check(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    web.owner(&headers).await?;
    let data = body(&raw)?;
    Ok(Json(market::check(&web.bot, text(&data, "text").as_bytes())))
}

async fn library_preview(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    web.owner(&headers).await?;
    let data = body(&raw)?;
    market::preview(&web.bot, &text(&data, "id")).await.map(Json).map_err(market_err)
}

async fn library_install(State(web): State<Shared>, headers: HeaderMap, raw: Bytes) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let data = body(&raw)?;
    let on = data.get("on").and_then(Value::as_bool);
    let (done, how) = if !text(&data, "id").is_empty() {
        let done = market::install_from_market(&web.bot, &text(&data, "id"), on, &npub).await.map_err(market_err)?;
        (done, format!("from {}", web.bot.config().str("marketplace.repo", "")))
    } else if !text(&data, "text").is_empty() {
        let name: String = Some(text(&data, "filename"))
            .filter(|f| !f.is_empty())
            .unwrap_or("pasted".into())
            .chars()
            .take(120)
            .collect();
        let done = market::install_text(&web.bot, text(&data, "text").as_bytes(), &format!("file {name}"), on, &npub)
            .await
            .map_err(market_err)?;
        (done, "from a file".to_string())
    } else {
        return fail(400, "Choose a module first.");
    };
    web.audit(
        &npub,
        "installed a module",
        &format!("{} {} {how}", done["id"].as_str().unwrap_or(""), done["release"].as_str().unwrap_or("")),
        "",
    )
    .await;
    let mut out = json!({"ok": true});
    for (k, v) in done.as_object().cloned().unwrap_or_default() {
        out[k] = v;
    }
    Ok(Json(out))
}

async fn library_remove(State(web): State<Shared>, headers: HeaderMap, Path(mid): Path<String>) -> ApiResult {
    let npub = web.owner(&headers).await?;
    let message = market::remove(&web.bot, &mid, &npub).await.map_err(market_err)?;
    web.audit(&npub, "removed a module", &mid, "").await;
    Ok(Json(json!({"ok": true, "message": message})))
}

async fn library_export(
    State(web): State<Shared>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(q): Query<Fresh>,
) -> Result<Response, ApiError> {
    web.owner(&headers).await?;
    let m = market::export(&web.bot, &name, truthy(&q.settings)).map_err(market_err)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}{}\"", m["id"].as_str().unwrap_or(&name), jfmt::SUFFIX),
            ),
        ],
        jfmt::dumps(&m),
    )
        .into_response())
}

pub fn routes(r: Router<Shared>) -> Router<Shared> {
    r.route("/api/settings", get(settings).put(settings_save))
        .route("/api/settings/export", get(settings_export))
        .route("/api/settings/import", post(settings_import))
        .route("/api/settings/{path}", axum::routing::delete(settings_reset))
        .route("/api/update", get(update_info))
        .route("/api/update/run", post(update_run))
        .route("/api/restore-points", get(points).post(point_create))
        .route("/api/restore-points/{pid}", axum::routing::delete(point_delete))
        .route("/api/restore-points/{pid}/rollback", post(point_rollback))
        .route("/api/restore-points/{pid}/download", get(point_download))
        .route("/api/webhooks", get(webhooks).put(webhooks_save))
        .route("/api/webhooks/sync", post(webhooks_sync))
        .route("/api/webhooks/{name}/rotate", post(webhooks_rotate))
        .route("/api/webhooks/{name}/test", post(webhooks_test))
        .route("/api/library", get(library))
        .route("/api/library/browse", get(library_browse))
        .route(
            "/api/library/check",
            post(library_check).layer(axum::extract::DefaultBodyLimit::max(
                crate::jsonmods::fmt::MAX_FILE_BYTES + crate::jsonmods::fmt::MAX_WASM_BYTES * 2,
            )),
        )
        .route("/api/library/preview", post(library_preview))
        .route(
            "/api/library/install",
            post(library_install).layer(axum::extract::DefaultBodyLimit::max(
                crate::jsonmods::fmt::MAX_FILE_BYTES + crate::jsonmods::fmt::MAX_WASM_BYTES * 2,
            )),
        )
        .route("/api/library/{mid}", axum::routing::delete(library_remove))
        .route("/api/library/export/{name}", get(library_export))
}
