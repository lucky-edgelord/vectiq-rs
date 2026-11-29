//! Reading and checking `*.module.json` files (Python `jsonmods/fmt.py`).
//!
//! The checker is forgiving: a broken command is skipped with a note instead of rejecting the whole file. Only
//! problems that make the module unusable are errors.

use serde_json::{json, Map, Value};

pub const FORMAT: &str = "vectiq-module";
pub const SUFFIX: &str = ".module.json";
pub const MAX_FILE_BYTES: usize = 1_000_000;
const MAX_TEXT: usize = 2000;
const MAX_CHOICES: usize = 50;
pub const SETTING_TYPES: [&str; 8] = ["text", "longtext", "int", "number", "bool", "channel", "enum", "list"];
pub const MATCHES: [&str; 5] = ["contains", "word", "exact", "startswith", "endswith"];
const PRIVATE_HINTS: [&str; 8] = ["token", "secret", "password", "apikey", "api_key", "nsec", "cookie", "webhook"];

#[derive(Debug, Default)]
pub struct Checked {
    pub module: Option<Value>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

fn id_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=32).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn name_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=32).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

fn key_ok(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

pub fn time_ok(s: &str) -> bool {
    let Some((h, m)) = s.split_once(':') else { return false };
    let hh: Option<u32> = if (1..=2).contains(&h.len()) { h.parse().ok() } else { None };
    hh.is_some_and(|x| x < 24) && m.len() == 2 && m.parse::<u32>().is_ok_and(|x| x < 60)
}

pub fn private(key: &str, setting: Option<&Value>) -> bool {
    setting.and_then(|s| s.get("private")).and_then(Value::as_bool).unwrap_or(false)
        || PRIVATE_HINTS.iter().any(|h| key.to_lowercase().contains(h))
}

pub fn slug(text: &str) -> String {
    let mut s = String::new();
    for ch in text.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            s.push(ch);
        } else if !s.ends_with('_') {
            s.push('_');
        }
    }
    let s = s.trim_matches('_').to_string();
    let s = if s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) { s } else { format!("m_{s}") };
    s.chars().take(32).collect::<String>().trim_end_matches('_').to_string()
}

struct Ctx {
    errors: Vec<String>,
    warnings: Vec<String>,
}

impl Ctx {
    fn text(&mut self, at: &str, v: Option<&Value>, limit: usize) -> String {
        let s = match v {
            None | Some(Value::Null) => return String::new(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => {
                self.warnings.push(format!("{at} should be text; ignored"));
                return String::new();
            }
        };
        if s.chars().count() > limit {
            self.warnings.push(format!("{at} is longer than {limit} characters; cut short"));
            return s.chars().take(limit).collect();
        }
        s
    }
    fn texts(&mut self, at: &str, v: Option<&Value>, limit: usize, each: usize) -> Vec<String> {
        let list = match v {
            None | Some(Value::Null) => return vec![],
            Some(Value::String(s)) => vec![Value::String(s.clone())],
            Some(Value::Array(a)) => a.clone(),
            Some(_) => {
                self.warnings.push(format!("{at} should be a list of text; ignored"));
                return vec![];
            }
        };
        let mut out: Vec<String> = list
            .iter()
            .enumerate()
            .map(|(i, x)| self.text(&format!("{at}[{i}]"), Some(x), each))
            .filter(|x| !x.trim().is_empty())
            .collect();
        if out.len() > limit {
            self.warnings.push(format!("{at} has more than {limit} items; the rest were dropped"));
            out.truncate(limit);
        }
        out
    }
    fn number(&mut self, at: &str, v: Option<&Value>, low: f64, high: f64, default: f64) -> f64 {
        match v {
            None | Some(Value::Null) => default,
            Some(Value::Number(n)) => {
                let x = n.as_f64().unwrap_or(default);
                if x < low || x > high {
                    let fixed = x.clamp(low, high);
                    self.warnings.push(format!("{at} must be between {low} and {high}; using {fixed}"));
                    fixed
                } else {
                    x
                }
            }
            Some(_) => {
                self.warnings.push(format!("{at} should be a number; using {default}"));
                default
            }
        }
    }
    fn list<'a>(&mut self, key: &str, raw: Option<&'a Value>, limit: usize) -> Vec<&'a Value> {
        match raw {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(a)) => {
                if a.len() > limit {
                    self.warnings.push(format!("{key} has more than {limit}; the rest were dropped"));
                }
                a.iter().take(limit).collect()
            }
            Some(_) => {
                self.warnings.push(format!("{key} should be a list; ignored"));
                vec![]
            }
        }
    }
}

fn num(x: f64) -> Value {
    if x.fract() == 0.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// The reply part shared by commands, autoresponders and timers.
fn say(c: &mut Ctx, at: &str, d: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    let mut replies = c.texts(&format!("{at}.replies"), d.get("replies"), MAX_CHOICES, MAX_TEXT);
    let reply = c.text(&format!("{at}.reply"), d.get("reply"), MAX_TEXT);
    if !reply.trim().is_empty() {
        replies.insert(0, reply);
    }
    if !replies.is_empty() {
        out.insert("replies".into(), json!(replies));
    }
    match d.get("card") {
        Some(Value::Object(card)) => {
            let title = c.text(&format!("{at}.card.title"), card.get("title"), 256);
            let color = c.text(&format!("{at}.card.color"), card.get("color"), 7);
            let mut cm = Map::new();
            cm.insert("title".into(), json!(title));
            if !color.is_empty() {
                if color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|x| x.is_ascii_hexdigit()) {
                    cm.insert("color".into(), json!(color.to_lowercase()));
                } else {
                    c.warnings.push(format!("{at}.card.color should look like #59fcb3; ignored"));
                }
            }
            out.insert("card".into(), Value::Object(cm));
        }
        None | Some(Value::Null) => {}
        Some(_) => c.warnings.push(format!("{at}.card should be an object with a title; ignored")),
    }
    let react = c.texts(&format!("{at}.react"), d.get("react"), 5, 32);
    if !react.is_empty() {
        out.insert("react".into(), json!(react));
    }
    (!replies.is_empty() || !react.is_empty()).then_some(out)
}

fn commands(c: &mut Ctx, raw: Option<&Value>) -> Vec<Value> {
    let mut out = vec![];
    let mut taken: Vec<String> = vec![];
    for (i, d) in c.list("commands", raw, 50).into_iter().enumerate() {
        let Some(d) = d.as_object() else {
            c.warnings.push(format!("commands[{i}] isn't an object; skipped"));
            continue;
        };
        let name = c
            .text(&format!("commands[{i}].name"), d.get("name"), 32)
            .trim()
            .to_lowercase()
            .trim_start_matches('!')
            .to_string();
        if !name_ok(&name) {
            c.warnings.push(format!("commands[{i}]: the name '{name}' should be letters, digits, - or _ ; skipped"));
            continue;
        }
        let at = format!("command '{name}'");
        let Some(said) = say(c, &at, d) else {
            c.warnings.push(format!("{at} has no reply; skipped"));
            continue;
        };
        let aliases: Vec<String> = c
            .texts(&format!("{at}.aliases"), d.get("aliases"), 8, 32)
            .into_iter()
            .map(|a| a.to_lowercase().trim_start_matches('!').to_string())
            .filter(|a| name_ok(a) && *a != name)
            .collect();
        let clash: Vec<&String> = std::iter::once(&name).chain(aliases.iter()).filter(|n| taken.contains(n)).collect();
        if !clash.is_empty() {
            c.warnings.push(format!(
                "{at}: {} is already used by another command in this module; skipped",
                clash.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
            continue;
        }
        taken.push(name.clone());
        taken.extend(aliases.iter().cloned());
        let mut item = Map::new();
        item.insert("name".into(), json!(name));
        let mut help = c.text(&format!("{at}.help"), d.get("help"), 200).trim().to_string();
        if help.is_empty() {
            help = format!("The {name} command");
            c.warnings.push(format!("{at} has no help text; !help will say \"{help}\""));
        }
        item.insert("help".into(), json!(help));
        item.extend(said);
        if !aliases.is_empty() {
            item.insert("aliases".into(), json!(aliases));
        }
        item.insert("cooldown".into(), num(c.number(&format!("{at}.cooldown"), d.get("cooldown"), 0.0, 86400.0, 3.0)));
        for key in ["roles", "channels"] {
            let v = c.texts(&format!("{at}.{key}"), d.get(key), 20, 100);
            if !v.is_empty() {
                item.insert(key.into(), json!(v));
            }
        }
        for key in ["dm", "delete_trigger"] {
            if d.get(key) == Some(&Value::Bool(true)) {
                item.insert(key.into(), json!(true));
            }
        }
        out.push(Value::Object(item));
    }
    out
}

fn autoresponders(c: &mut Ctx, raw: Option<&Value>) -> Vec<Value> {
    let mut out = vec![];
    for (i, d) in c.list("autoresponders", raw, 50).into_iter().enumerate() {
        let at = format!("autoresponders[{i}]");
        let Some(d) = d.as_object() else {
            c.warnings.push(format!("{at} isn't an object; skipped"));
            continue;
        };
        let phrases = c.texts(&format!("{at}.phrases"), d.get("phrases"), 40, 200);
        if phrases.is_empty() {
            c.warnings.push(format!("{at} has no phrases to listen for; skipped"));
            continue;
        }
        let Some(said) = say(c, &at, d) else {
            c.warnings.push(format!("{at} has no reply or reaction; skipped"));
            continue;
        };
        let mut m = d.get("match").and_then(Value::as_str).unwrap_or("contains").to_string();
        if !MATCHES.contains(&m.as_str()) {
            c.warnings.push(format!("{at}.match should be one of {}; using contains", MATCHES.join(", ")));
            m = "contains".into();
        }
        let mut item = Map::new();
        item.insert("match".into(), json!(m));
        item.insert("phrases".into(), json!(phrases));
        item.extend(said);
        item.insert("cooldown".into(), num(c.number(&format!("{at}.cooldown"), d.get("cooldown"), 0.0, 86400.0, 60.0)));
        for key in ["roles", "channels"] {
            let v = c.texts(&format!("{at}.{key}"), d.get(key), 20, 100);
            if !v.is_empty() {
                item.insert(key.into(), json!(v));
            }
        }
        out.push(Value::Object(item));
    }
    out
}

fn setting_ref(text: &str) -> Option<&str> {
    text.strip_prefix("{settings.").and_then(|r| r.strip_suffix('}')).filter(|k| key_ok(k))
}

fn timers(c: &mut Ctx, raw: Option<&Value>, settings: &[Value]) -> Vec<Value> {
    let mut out = vec![];
    for (i, d) in c.list("timers", raw, 10).into_iter().enumerate() {
        let at = format!("timers[{i}]");
        let Some(d) = d.as_object() else {
            c.warnings.push(format!("{at} isn't an object; skipped"));
            continue;
        };
        let channel = c.text(&format!("{at}.channel"), d.get("channel"), 100).trim().to_string();
        if channel.is_empty() {
            c.warnings.push(format!("{at} has no channel; skipped"));
            continue;
        }
        let said = say(c, &at, d);
        let Some(said) = said.filter(|s| s.contains_key("replies")) else {
            c.warnings.push(format!("{at} has nothing to post; skipped"));
            continue;
        };
        let mut item = Map::new();
        item.insert("channel".into(), json!(channel));
        item.extend(said);
        if d.get("every_minutes").is_some_and(|v| !v.is_null()) {
            item.insert(
                "every_minutes".into(),
                num(c.number(&format!("{at}.every_minutes"), d.get("every_minutes"), 5.0, 43200.0, 60.0)),
            );
        } else if d.get("at").is_some_and(|v| !v.is_null()) {
            let when = c.text(&format!("{at}.at"), d.get("at"), 40).trim().to_string();
            let known = setting_ref(&when).is_some_and(|k| settings.iter().any(|s| s["key"] == k));
            if !(time_ok(&when) || known) {
                c.warnings.push(format!(
                    "{at}.at is '{when}'; it should be a time like 18:30 (or {{settings.name}}); skipped"
                ));
                continue;
            }
            item.insert("at".into(), json!(when));
            let tz = c.text(&format!("{at}.timezone"), d.get("timezone"), 64).trim().to_string();
            if !tz.is_empty() {
                item.insert("timezone".into(), json!(tz));
            }
        } else {
            c.warnings.push(format!("{at} needs every_minutes or at; skipped"));
            continue;
        }
        if let Some(o) = d.get("order").and_then(Value::as_str).filter(|o| *o == "random" || *o == "in_turn") {
            item.insert("order".into(), json!(o));
        }
        out.push(Value::Object(item));
    }
    out
}

fn settings(c: &mut Ctx, raw: Option<&Value>) -> Vec<Value> {
    let mut out = vec![];
    let mut seen: Vec<String> = vec![];
    for (i, d) in c.list("settings", raw, 30).into_iter().enumerate() {
        let at = format!("settings[{i}]");
        let Some(d) = d.as_object() else {
            c.warnings.push(format!("{at} isn't an object; skipped"));
            continue;
        };
        let key = c.text(&format!("{at}.key"), d.get("key"), 40).trim().to_string();
        if !key_ok(&key) || seen.contains(&key) {
            c.warnings
                .push(format!("{at}: the key '{key}' should be lowercase letters, digits and _ , and unique; skipped"));
            continue;
        }
        seen.push(key.clone());
        let mut kind = d.get("type").and_then(Value::as_str).unwrap_or("text").to_string();
        if !SETTING_TYPES.contains(&kind.as_str()) {
            c.warnings.push(format!("setting '{key}': type should be one of {}; using text", SETTING_TYPES.join(", ")));
            kind = "text".into();
        }
        let label = Some(c.text(&format!("{at}.label"), d.get("label"), 80).trim().to_string())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| key.clone());
        let mut item = Map::new();
        item.insert("key".into(), json!(key));
        item.insert("label".into(), json!(label));
        item.insert("type".into(), json!(kind));
        let help = c.text(&format!("{at}.help"), d.get("help"), 300).trim().to_string();
        if !help.is_empty() {
            item.insert("help".into(), json!(help));
        }
        let mut opts = vec![];
        if kind == "enum" {
            opts = c.texts(&format!("setting '{key}'.options"), d.get("options"), 30, 80);
            if opts.is_empty() {
                c.warnings.push(format!("setting '{key}' is a choice but has no options; skipped"));
                continue;
            }
            item.insert("options".into(), json!(opts));
        }
        for b in ["min", "max"] {
            if let Some(Value::Number(n)) = d.get(b) {
                item.insert(b.into(), Value::Number(n.clone()));
            }
        }
        let blank = match kind.as_str() {
            "bool" => json!(false),
            "int" | "number" => json!(0),
            "list" => json!([]),
            "enum" => json!(opts[0]),
            _ => json!(""),
        };
        let default = match d.get("default") {
            None | Some(Value::Null) => blank,
            Some(v) => {
                let fits = match kind.as_str() {
                    "bool" => v.is_boolean(),
                    "int" => v.is_i64() || v.is_u64(),
                    "number" => v.is_number(),
                    "list" => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
                    "enum" => opts.iter().any(|o| v == o),
                    _ => v.is_string(),
                };
                if fits {
                    v.clone()
                } else {
                    c.warnings
                        .push(format!("setting '{key}': the default doesn't fit its type ({kind}); using {blank}"));
                    blank
                }
            }
        };
        item.insert("default".into(), default);
        if d.get("private") == Some(&Value::Bool(true)) || private(&key, None) {
            item.insert("private".into(), json!(true));
        }
        out.push(Value::Object(item));
    }
    out
}

/// Check a module file. `reserved` are ids that may not be used (built-in modules).
pub fn validate(raw: &[u8], reserved: &[&str]) -> Checked {
    // a module carrying its plugin (base64) may be as big as the plugin allows
    let limit = if raw.windows(8).any(|w| w == b"\"wasm\": " || w == b"\"wasm\":{") {
        MAX_FILE_BYTES + MAX_WASM_BYTES * 4 / 3 + 1000
    } else {
        MAX_FILE_BYTES
    };
    validate_sized(raw, reserved, limit)
}

/// [`validate`] with another size limit.
pub fn validate_sized(raw: &[u8], reserved: &[&str], limit: usize) -> Checked {
    let mut c = Ctx { errors: vec![], warnings: vec![] };
    if raw.len() > limit {
        c.errors.push(format!("the file is {} KB; at most {} KB", raw.len() / 1000, limit / 1000));
        return Checked { module: None, errors: c.errors, warnings: c.warnings };
    }
    let d: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(e) => {
            c.errors.push(format!("that isn't JSON: {e}"));
            return Checked { module: None, errors: c.errors, warnings: c.warnings };
        }
    };
    let Some(d) = d.as_object() else {
        c.errors.push("a module is a JSON object".into());
        return Checked { module: None, errors: c.errors, warnings: c.warnings };
    };
    if d.get("format").and_then(Value::as_str) != Some(FORMAT) {
        c.errors.push(format!("\"format\" should be \"{FORMAT}\""));
    }
    if d.get("version").and_then(Value::as_i64).is_some_and(|v| v > 1) {
        c.errors.push("this module needs a newer Vectiq (format version above 1)".into());
    }
    let name = c.text("name", d.get("name"), 60).trim().to_string();
    if name.is_empty() {
        c.errors.push("\"name\" is missing".into());
    }
    let id =
        Some(c.text("id", d.get("id"), 32).trim().to_string()).filter(|i| !i.is_empty()).unwrap_or_else(|| slug(&name));
    if !id_ok(&id) {
        c.errors.push(format!("\"id\" '{id}' should be 2–32 of a-z 0-9 _ , starting with a letter"));
    } else if reserved.contains(&id.as_str()) {
        c.errors.push(format!("\"id\" '{id}' is a built-in module's name"));
    }
    let sets = settings(&mut c, d.get("settings"));
    let mut m = Map::new();
    for (k, v) in [("format", json!(FORMAT)), ("version", json!(1)), ("id", json!(id)), ("name", json!(name))] {
        m.insert(k.into(), v);
    }
    for (k, limit) in [
        ("summary", 200),
        ("group", 40),
        ("release", 20),
        ("description", 4000),
        ("author", 100),
        ("license", 60),
        ("homepage", 300),
        ("provides", 40),
    ] {
        let v = c.text(k, d.get(k), limit).trim().to_string();
        if !v.is_empty() {
            m.insert(k.into(), json!(v));
        }
    }
    if !m.contains_key("group") {
        m.insert("group".into(), json!("Community"));
    }
    if !m.contains_key("release") {
        m.insert("release".into(), json!("1.0.0"));
    }
    for k in ["icon", "tags", "images"] {
        if let Some(v) = d.get(k).filter(|v| !v.is_null()) {
            m.insert(k.into(), v.clone());
        }
    }
    let cmds = commands(&mut c, d.get("commands"));
    let autos = autoresponders(&mut c, d.get("autoresponders"));
    let tms = timers(&mut c, d.get("timers"), &sets);
    if !sets.is_empty() {
        m.insert("settings".into(), json!(sets));
    }
    if !cmds.is_empty() {
        m.insert("commands".into(), json!(cmds));
    }
    if !autos.is_empty() {
        m.insert("autoresponders".into(), json!(autos));
    }
    if !tms.is_empty() {
        m.insert("timers".into(), json!(tms));
    }
    if let Some(code) = d.get("code").filter(|v| !v.is_null()) {
        m.insert("code".into(), code.clone());
    }
    if let Some(w) = d.get("wasm").filter(|v| !v.is_null()) {
        if let Some(w) = wasm_section(&mut c, w, &cmds) {
            m.insert("wasm".into(), w);
        }
    }
    let ok = c.errors.is_empty();
    Checked { module: ok.then_some(Value::Object(m)), errors: c.errors, warnings: c.warnings }
}

// -- what the Marketplace page shows (Python fmt.digest, dumps, kind, summary, template, PROMPT) ---------------

pub const CATALOG_FORMAT: &str = "vectiq-catalog";

pub fn digest(data: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(data))
}

/// How a module file is written: two-space indent, UTF-8, a newline at the end.
pub fn dumps(module: &Value) -> String {
    serde_json::to_string_pretty(module).unwrap_or_default() + "\n"
}

/// `code` if it runs code (Python, WebAssembly or both), else `data` (commands, autoresponders and timers only).
pub fn kind(module: &Value) -> &'static str {
    if runs(module).is_empty() {
        "data"
    } else {
        "code"
    }
}

/// What its code runs on: `python` (the Python bot), `wasm` (this bot), both or neither.
pub fn runs(module: &Value) -> Vec<&'static str> {
    let mut out = vec![];
    if module.get("code").is_some_and(|c| !c.is_null() && c != &json!({})) {
        out.push("python");
    }
    if module.get("wasm").is_some_and(Value::is_object) {
        out.push("wasm");
    }
    out
}

// -- WebAssembly plugins (the "wasm" section) -----------------------------------------------------------------

/// The plugin API this version speaks (wit/plugin.wit, vectiq:plugin@0.1.0).
pub const WASM_API: i64 = 1;
/// The largest plugin binary (a pasted one is base64, so the file it's in can be bigger).
pub const MAX_WASM_BYTES: usize = 8_000_000;
pub const WASM_EVENTS: [&str; 3] = ["message", "reactions", "members"];
pub const WASM_MODERATE: [&str; 4] = ["delete", "kick", "ban", "timeout"];
pub const WASM_PERMS: [(&str, u64); 6] = [
    ("manage_messages", 1 << 5),
    ("kick", 1 << 3),
    ("ban", 1 << 4),
    ("manage_roles", 1 << 0),
    ("manage_channels", 1 << 1),
    ("manage_community", 1 << 2),
];

fn host_ok(h: &str) -> bool {
    let h = h.strip_prefix("*.").unwrap_or(h);
    let labels: Vec<&str> = h.split('.').collect();
    labels.len() >= 2
        && h.len() <= 253
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len())
                && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

fn secret_ok(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !["VECTOR_NSEC", "NSEC", "SENTIRE_NSEC"].contains(&s)
        && !s.contains("NSEC")
}

fn wasm_section(c: &mut Ctx, v: &Value, data_commands: &[Value]) -> Option<Value> {
    let Some(w) = v.as_object() else {
        c.errors.push("\"wasm\" should be an object".into());
        return None;
    };
    let mut out = Map::new();
    let api = w.get("api").and_then(Value::as_i64).unwrap_or(1);
    if api > WASM_API {
        c.errors.push(format!("its plugin needs a newer Vectiq (plugin API {api})"));
    }
    out.insert("api".into(), json!(api.max(1)));
    let file = c.text("wasm.file", w.get("file"), 200).trim().to_string();
    let data = w.get("data").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if file.is_empty() && data.is_empty() {
        c.errors.push("\"wasm\" needs \"file\" (the .wasm next to it) or \"data\" (the .wasm as base64)".into());
    }
    if !file.is_empty() {
        let ok = file.ends_with(".wasm")
            && !file.starts_with('/')
            && !file.contains("..")
            && !file.contains("//")
            && file.chars().all(|ch| ch.is_ascii_alphanumeric() || "_./-".contains(ch));
        if ok {
            out.insert("file".into(), json!(file));
        } else {
            c.errors.push(format!("wasm.file '{file}' should be a relative path to a .wasm file"));
        }
    }
    if !data.is_empty() {
        use base64::Engine;
        match base64::engine::general_purpose::STANDARD.decode(data) {
            Ok(b) if b.len() <= MAX_WASM_BYTES => {
                out.insert("data".into(), json!(data));
            }
            Ok(b) => {
                c.errors.push(format!("its plugin is {} KB; at most {} KB", b.len() / 1000, MAX_WASM_BYTES / 1000))
            }
            Err(_) => c.errors.push("wasm.data isn't base64".into()),
        }
    }
    let sha = w.get("sha256").and_then(Value::as_str).unwrap_or("").to_string();
    if sha.len() == 64 && sha.chars().all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch)) {
        out.insert("sha256".into(), json!(sha));
    } else {
        c.errors.push("wasm.sha256 should be the plugin file's SHA-256 (64 lowercase hex characters)".into());
    }

    // commands the plugin answers itself
    let taken: Vec<String> = data_commands
        .iter()
        .flat_map(|d| std::iter::once(d["name"].as_str().unwrap_or("").to_string()).chain(super::strs(&d["aliases"])))
        .collect();
    let mut cmds = vec![];
    let mut seen: Vec<String> = vec![];
    for (i, cmd) in
        w.get("commands").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().enumerate().take(50)
    {
        let at = format!("wasm.commands[{i}]");
        let name = c.text(&format!("{at}.name"), cmd.get("name"), 32).trim().to_lowercase();
        if !name_ok(&name) {
            c.errors.push(format!("{at}: \"name\" '{name}' should be 1–32 of a-z 0-9 _ -"));
            continue;
        }
        let aliases: Vec<String> = c
            .texts(&format!("{at}.aliases"), cmd.get("aliases"), 10, 32)
            .into_iter()
            .map(|a| a.to_lowercase())
            .filter(|a| name_ok(a))
            .collect();
        if let Some(dup) = std::iter::once(&name).chain(aliases.iter()).find(|n| seen.contains(n) || taken.contains(n))
        {
            c.errors.push(format!("{at}: !{dup} is declared twice"));
            continue;
        }
        seen.push(name.clone());
        seen.extend(aliases.iter().cloned());
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        if !aliases.is_empty() {
            o.insert("aliases".into(), json!(aliases));
        }
        for (k, limit) in [("help", 200), ("usage", 100)] {
            let t = c.text(&format!("{at}.{k}"), cmd.get(k), limit);
            if !t.trim().is_empty() {
                o.insert(k.into(), json!(t.trim()));
            }
        }
        for k in ["guild_only", "owner"] {
            if cmd.get(k).and_then(Value::as_bool) == Some(true) {
                o.insert(k.into(), json!(true));
            }
        }
        if let Some(p) = cmd.get("perm").and_then(Value::as_str) {
            if WASM_PERMS.iter().any(|(n, _)| *n == p) {
                o.insert("perm".into(), json!(p));
            } else {
                c.errors.push(format!("{at}: \"perm\" '{p}' should be one of {}", WASM_PERMS.map(|x| x.0).join(", ")));
            }
        }
        cmds.push(Value::Object(o));
    }
    if !cmds.is_empty() {
        out.insert("commands".into(), json!(cmds));
    }
    let events: Vec<String> = c
        .texts("wasm.events", w.get("events"), 10, 20)
        .into_iter()
        .filter(|e| {
            let ok = WASM_EVENTS.contains(&e.as_str());
            if !ok {
                c.warnings.push(format!(
                    "wasm.events: '{e}' isn't an event Vectiq sends (message, reactions, members); ignored"
                ));
            }
            ok
        })
        .collect();
    if !events.is_empty() {
        out.insert("events".into(), json!(events));
    }
    let mut timers = vec![];
    for (i, t) in
        w.get("timers").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().enumerate().take(10)
    {
        let id = c.text(&format!("wasm.timers[{i}].id"), t.get("id"), 32).trim().to_string();
        let every = t.get("every_minutes").and_then(Value::as_i64).unwrap_or(0);
        if !key_ok(&id) || !(1..=10080).contains(&every) {
            c.errors
                .push(format!("wasm.timers[{i}] needs an \"id\" (a-z 0-9 _) and \"every_minutes\" from 1 to 10080"));
            continue;
        }
        timers.push(json!({"id": id, "every_minutes": every}));
    }
    if !timers.is_empty() {
        out.insert("timers".into(), json!(timers));
    }
    if let Some(d) = w.get("dashboard").and_then(Value::as_object) {
        let label = c.text("wasm.dashboard.label", d.get("label"), 40).trim().to_string();
        let icon = c.text("wasm.dashboard.icon", d.get("icon"), 8).trim().to_string();
        let scope = d.get("scope").and_then(Value::as_str).unwrap_or("community");
        if !["community", "bot"].contains(&scope) {
            c.errors.push("wasm.dashboard.scope should be \"community\" or \"bot\"".into());
        }
        out.insert(
            "dashboard".into(),
            json!({"label": if label.is_empty() { "Plugin".to_string() } else { label }, "icon": if icon.is_empty() { "◆".to_string() } else { icon },
                   "scope": scope, "owner_only": d.get("owner_only").and_then(Value::as_bool).unwrap_or(false)}),
        );
    }
    // what it may reach, shown to the owner before installing
    let p = w.get("permissions").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut perms = Map::new();
    let http: Vec<String> =
        c.texts("wasm.permissions.http", p.get("http"), 20, 253).into_iter().map(|h| h.trim().to_lowercase()).collect();
    for h in &http {
        if !host_ok(h) {
            c.errors.push(format!(
                "wasm.permissions.http: '{h}' should be a host name like api.example.com or *.example.com"
            ));
        }
    }
    if !http.is_empty() {
        perms.insert("http".into(), json!(http));
    }
    for k in ["storage", "members", "dm", "roles"] {
        if p.get(k).and_then(Value::as_bool) == Some(true) {
            perms.insert(k.into(), json!(true));
        }
    }
    let moderate: Vec<String> = c.texts("wasm.permissions.moderate", p.get("moderate"), 4, 10).into_iter().collect();
    for a in &moderate {
        if !WASM_MODERATE.contains(&a.as_str()) {
            c.errors.push(format!("wasm.permissions.moderate: '{a}' should be one of delete, kick, ban, timeout"));
        }
    }
    if !moderate.is_empty() {
        perms.insert("moderate".into(), json!(moderate));
    }
    let secrets: Vec<String> = c.texts("wasm.permissions.secrets", p.get("secrets"), 10, 64).into_iter().collect();
    for s in &secrets {
        if !secret_ok(s) {
            c.errors.push(format!(
                "wasm.permissions.secrets: '{s}' should be an .env name like MY_API_KEY (never the bot's own key)"
            ));
        }
    }
    if !secrets.is_empty() {
        perms.insert("secrets".into(), json!(secrets));
    }
    out.insert("permissions".into(), Value::Object(perms));
    Some(Value::Object(out))
}

/// What a plugin may do, in plain words (the page shows these before installing).
pub fn permission_lines(module: &Value) -> Vec<String> {
    let Some(w) = module.get("wasm").filter(|w| w.is_object()) else { return vec![] };
    let p = &w["permissions"];
    let list =
        |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
    let mut out = vec!["Post, reply and react in the chats it's used in".to_string()];
    let events = list(&w["events"]);
    if events.iter().any(|e| e == "message") {
        out.push("Read every message in the chats the bot is in".into());
    }
    if events.iter().any(|e| e == "reactions") {
        out.push("See reactions".into());
    }
    if events.iter().any(|e| e == "members") || p["members"] == true {
        out.push("See who is in a community, and who joins and leaves".into());
    }
    if p["dm"] == true {
        out.push("Send people direct messages".into());
    }
    if p["roles"] == true {
        out.push("Give and take roles".into());
    }
    let m = list(&p["moderate"]);
    if !m.is_empty() {
        let words: Vec<&str> = m
            .iter()
            .map(|a| match a.as_str() {
                "delete" => "delete messages",
                "kick" => "kick",
                "ban" => "ban",
                _ => "time out",
            })
            .collect();
        out.push(format!("Moderate: {}", words.join(", ")));
    }
    if p["storage"] == true {
        out.push("Keep its own data (up to 10 MB)".into());
    }
    let http = list(&p["http"]);
    if !http.is_empty() {
        out.push(format!("Reach the internet: {}", http.join(", ")));
    }
    let secrets = list(&p["secrets"]);
    if !secrets.is_empty() {
        out.push(format!("Read from the bot's .env: {}", secrets.join(", ")));
    }
    out
}

/// The facts people see before installing, and the catalog lists.
pub fn summary(m: &Value) -> Value {
    let names =
        |k: &str, f: &str| -> Vec<Value> { m[k].as_array().into_iter().flatten().map(|x| x[f].clone()).collect() };
    let count = |k: &str| m[k].as_array().map_or(0, Vec::len);
    let mut files: Vec<String> =
        m["code"]["files"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    files.sort();
    let mut packages: Vec<String> = m["code"]["packages"]
        .as_object()
        .map(|o| o.values().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    packages.sort();
    let or = |k: &str, d: Value| m.get(k).cloned().unwrap_or(d);
    json!({
        "id": m["id"], "name": m["name"], "summary": or("summary", json!("")), "description": or("description", json!("")),
        "group": m["group"], "release": m["release"], "author": or("author", json!("")), "license": or("license", json!("")),
        "homepage": or("homepage", json!("")), "tags": or("tags", json!([])), "kind": kind(m), "provides": or("provides", json!("")),
        "icon": or("icon", json!("")), "images": or("images", json!([])),
        "commands": names("commands", "name"), "autoresponders": count("autoresponders"), "timers": count("timers"),
        "settings": names("settings", "label"), "files": files, "packages": packages,
        "runs": runs(m), "permissions": permission_lines(m),
        "plugin_commands": m["wasm"]["commands"].as_array().into_iter().flatten().map(|x| x["name"].clone()).collect::<Vec<_>>(),
    })
}

/// A small complete module that shows every part except code. Give it to an AI as an example.
pub fn template() -> Value {
    let t = json!({
        "format": FORMAT, "version": 1, "id": "hello_world", "name": "Hello world",
        "summary": "Greets people and answers a question.", "group": "Fun", "release": "1.0.0", "author": "you",
        "license": "MIT", "tags": ["example"],
        "settings": [
            {"key": "greeting", "label": "Greeting", "type": "text", "default": "Hello, {user}!",
             "help": "What the hello command says"},
            {"key": "channel", "label": "Daily post channel", "type": "channel", "default": "general"},
            {"key": "time", "label": "Daily post time", "type": "text", "default": "09:00", "help": "24-hour, like 09:00"},
        ],
        "commands": [
            {"name": "hello", "aliases": ["hi"], "help": "Say hello", "reply": "{settings.greeting}", "cooldown": 5},
            {"name": "flip", "help": "Flip a coin", "replies": ["Heads", "Tails"]},
            {"name": "about", "help": "About this community", "card": {"title": "{community}", "color": "#59fcb3"},
             "reply": "{community} has {members} members. Ask away, {mention}."},
        ],
        "autoresponders": [
            {"match": "word", "phrases": ["good morning", "gm"], "react": ["☀️"], "cooldown": 30},
            {"match": "contains", "phrases": ["how do i join"], "reply": "Ask a moderator, {user}!", "cooldown": 120},
        ],
        "timers": [
            {"channel": "{settings.channel}", "at": "{settings.time}", "timezone": "UTC", "order": "random",
             "replies": ["Good morning, {community}!", "A new day: what are you working on?"]},
        ],
    });
    validate(t.to_string().as_bytes(), &[]).module.unwrap_or(t)
}

/// The prompt is one long instruction per line on purpose: it is pasted into a chat with an AI.
pub const PROMPT: &str = r##"Write a Vectiq module as one JSON file. Vectiq is a bot for Vector messenger communities.

Use exactly this shape (no comments, no trailing commas, nothing before or after the JSON):
{"format":"vectiq-module","version":1,"id":"lowercase_id","name":"Name","summary":"One line","group":"Community|Fun|Members|Safety|Integrations","release":"1.0.0","author":"","license":"MIT","tags":["..."],
 "settings":[{"key":"name","label":"Label","type":"text|longtext|int|number|bool|channel|enum|list","default":...,"help":"","options":["for enum"]}],
 "commands":[{"name":"cmd","aliases":[],"help":"what it does","reply":"text" OR "replies":["one is picked at random"],"card":{"title":"optional: show as a card","color":"#59fcb3"},"react":["emoji"],"cooldown":3,"roles":["only these roles"],"channels":["only these channels"],"dm":false,"delete_trigger":false}],
 "autoresponders":[{"match":"contains|word|exact|startswith|endswith","phrases":["..."],"reply":"..." OR "replies":[...],"react":["emoji"],"cooldown":60,"channels":[]}],
 "timers":[{"channel":"channel name or {settings.key}","every_minutes":60 OR "at":"18:30","timezone":"Europe/London","order":"random|in_turn","replies":["..."],"card":{"title":"..."}}]}

In any text you may use {user} {mention} {args} (what followed the command) {channel} {community} {members} {prefix} and {settings.key}.
Put anything a community would want to change (texts, links, channel names, times) in "settings" and refer to it with {settings.key}.
Keep replies short and friendly. Commands are lowercase. Do not include "code".
The module I want:
"##;
