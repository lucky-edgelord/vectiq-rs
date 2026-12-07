//! The marketplace's code modules (lucky-edgelord/vectiq-marketplace), built in: in Python they arrive as JSON modules
//! carrying Python; here each is native Rust with the same id, settings, commands and wording.

pub mod ai_automod;
pub mod fable;
pub mod kitsune;
pub mod piston;
pub mod quantum;
pub mod reactions;
pub mod vectoria;
pub mod visualnovel;

use serde_json::{json, Map, Value};

use crate::bot::Bot;

/// A setting on the Settings page: `<id>.<key>`.
pub fn field(id: &str, key: &str, label: &str, kind: &str, help: &str) -> Value {
    json!({"path": format!("{id}.{key}"), "label": label, "type": kind, "help": help, "options": [], "restart": false, "min": null, "max": null})
}

pub fn bounded(mut f: Value, min: i64, max: i64) -> Value {
    f["min"] = json!(min);
    f["max"] = json!(max);
    f
}

pub fn choices(mut f: Value, options: &[&str]) -> Value {
    f["options"] = json!(options);
    f
}

/// A module's settings: its defaults, then what config.yaml or the dashboard says under `<id>:`.
pub fn section(bot: &Bot, id: &str, defaults: &Value) -> Map<String, Value> {
    let mut out = defaults.as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(set)) = bot.config().get(id) {
        for (k, v) in set {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

pub fn s(m: &Map<String, Value>, k: &str) -> String {
    match m.get(k) {
        Some(Value::String(x)) => x.clone(),
        None | Some(Value::Null) => String::new(),
        Some(v) => v.to_string(),
    }
}

pub fn n(m: &Map<String, Value>, k: &str, d: i64) -> i64 {
    m.get(k)
        .and_then(|v| {
            v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|x| x.parse().ok()))
        })
        .unwrap_or(d)
}

pub fn b(m: &Map<String, Value>, k: &str, d: bool) -> bool {
    m.get(k).and_then(Value::as_bool).unwrap_or(d)
}

/// What the dashboard lists about each: name, label, help, group, slot, fields.
pub fn meta() -> Vec<Value> {
    vec![
        ai_automod::meta(),
        fable::meta(),
        kitsune::meta(),
        piston::meta(),
        quantum::meta(),
        reactions::meta(),
        vectoria::meta(),
        visualnovel::meta(),
    ]
}

pub fn all() -> Vec<std::sync::Arc<dyn crate::framework::Module>> {
    vec![
        ai_automod::module(),
        fable::module(),
        kitsune::module(),
        piston::module(),
        quantum::module(),
        reactions::module(),
        vectoria::module(),
        visualnovel::module(),
    ]
}
