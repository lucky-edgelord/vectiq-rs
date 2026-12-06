//! `config.yaml` with the same keys, defaults and environment variables as Python Vectiq.
//!
//! The defaults are exported from the Python bot (`tools/export_python_assets.py`) so one config file
//! drives either bot. Settings edited on the dashboard are layered on top (`apply_overrides`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

const DEFAULTS: &str = include_str!("../assets/defaults.json");

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

#[derive(Clone, Debug)]
pub struct Config {
    /// The merged settings: defaults, then config.yaml, then dashboard overrides.
    pub data: Value,
    /// Defaults + config.yaml, without the dashboard overrides.
    pub file_data: Value,
    pub overrides: Map<String, Value>,
    pub path: PathBuf,
    pub nsec: String,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub invite_urls: Vec<String>,
    /// The process environment plus `.env` (API keys named by `*_env` settings live here).
    pub env: HashMap<String, String>,
}

pub fn defaults() -> Value {
    serde_json::from_str(DEFAULTS).expect("assets/defaults.json is valid JSON")
}

/// Deep-merge `over` into `base`: mappings merge key by key, anything else replaces.
pub fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    Some(slot) if slot.is_object() && v.is_object() => merge(slot, v),
                    _ => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// `{"a.b": 1}` -> `{"a": {"b": 1}}`.
pub fn unflatten(flat: &Map<String, Value>) -> Value {
    fn put(node: &mut Map<String, Value>, parts: &[&str], value: &Value) {
        match parts {
            [] => {}
            [last] => {
                node.insert((*last).to_string(), value.clone());
            }
            [head, tail @ ..] => {
                let child = node.entry((*head).to_string()).or_insert_with(|| Value::Object(Map::new()));
                if !child.is_object() {
                    *child = Value::Object(Map::new());
                }
                put(child.as_object_mut().expect("object"), tail, value);
            }
        }
    }
    let mut out = Map::new();
    for (path, value) in flat {
        let parts: Vec<&str> = path.split('.').collect();
        put(&mut out, &parts, value);
    }
    Value::Object(out)
}

/// Read `KEY=VALUE` lines into `env` without overriding what is already set. Returns how many were added.
pub fn load_dotenv(path: &Path, env: &mut HashMap<String, String>) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else { return 0 };
    let mut n = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        let mut v = v.trim();
        if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
            v = &v[1..v.len() - 1];
        }
        if !k.is_empty() && !env.contains_key(k) {
            env.insert(k.to_string(), v.to_string());
            n += 1;
        }
    }
    n
}

impl Config {
    /// Load `path` (or `$VECTIQ_CONFIG`, or `config.yaml`). A missing file means all defaults.
    pub fn load(path: Option<&Path>, env: &HashMap<String, String>) -> Result<Config, ConfigError> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| env.get("VECTIQ_CONFIG").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("config.yaml"));
        let raw: Value = if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|e| ConfigError(format!("{}: {e}", path.display())))?;
            let yaml: serde_yaml::Value = serde_yaml::from_str(&text)
                .map_err(|e| ConfigError(format!("{}: not valid YAML ({e})", path.display())))?;
            let json = serde_json::to_value(yaml).map_err(|e| ConfigError(format!("{}: {e}", path.display())))?;
            match json {
                Value::Null => Value::Object(Map::new()),
                Value::Object(_) => json,
                _ => return Err(ConfigError(format!("{}: the top level must be a mapping", path.display()))),
            }
        } else {
            Value::Object(Map::new())
        };
        let mut data = defaults();
        merge(&mut data, &raw);
        if let Some(host) = env.get("VECTIQ_DASHBOARD_HOST").filter(|h| !h.is_empty()) {
            data["dashboard"]["host"] = Value::String(host.clone());
        }
        let data_dir = PathBuf::from(env.get("VECTIQ_DATA_DIR").cloned().unwrap_or_else(|| "data".into()));
        let db_path = env.get("VECTIQ_DB").map(PathBuf::from).unwrap_or_else(|| data_dir.join("vectiq.db"));
        let cfg = Config {
            file_data: data.clone(),
            data,
            overrides: Map::new(),
            path,
            nsec: env.get("VECTOR_NSEC").cloned().unwrap_or_default(),
            data_dir,
            db_path,
            invite_urls: env
                .get("VECTIQ_INVITE_URLS")
                .map(|s| s.split_whitespace().map(String::from).collect())
                .unwrap_or_default(),
            env: env.iter().filter(|(k, _)| k.as_str() != "VECTOR_NSEC").map(|(k, v)| (k.clone(), v.clone())).collect(),
        };
        cfg.validate()?;
        Ok(cfg)
    }

    /// Layer dashboard-edited settings over config.yaml. On error nothing changes.
    pub fn apply_overrides(&mut self, overrides: Map<String, Value>) -> Result<(), ConfigError> {
        let mut data = self.file_data.clone();
        merge(&mut data, &unflatten(&overrides));
        let candidate = Config { data, overrides, ..self.clone() };
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.prefix().is_empty() {
            return Err(ConfigError("prefix must not be empty".into()));
        }
        if !self.data.get("modules").is_some_and(Value::is_object) {
            return Err(ConfigError("modules must be a mapping of module: true/false".into()));
        }
        if !self.data.get("owners").is_some_and(Value::is_array) {
            return Err(ConfigError("owners must be a list of npubs".into()));
        }
        Ok(())
    }

    // -- access ---------------------------------------------------------------------------

    pub fn get(&self, dotted: &str) -> Option<&Value> {
        dotted.split('.').try_fold(&self.data, |node, part| node.get(part))
    }

    pub fn str(&self, dotted: &str, default: &str) -> String {
        match self.get(dotted) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => default.to_string(),
            Some(v) => v.to_string(),
        }
    }

    pub fn bool(&self, dotted: &str, default: bool) -> bool {
        match self.get(dotted) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
            Some(Value::String(s)) => matches!(s.to_lowercase().as_str(), "true" | "yes" | "on" | "1"),
            _ => default,
        }
    }

    pub fn i64(&self, dotted: &str, default: i64) -> i64 {
        match self.get(dotted) {
            Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(default),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
            _ => default,
        }
    }

    pub fn f64(&self, dotted: &str, default: f64) -> f64 {
        match self.get(dotted) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(default),
            _ => default,
        }
    }

    pub fn list(&self, dotted: &str) -> Vec<String> {
        match self.get(dotted) {
            Some(Value::Array(a)) => a
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect(),
            Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
            _ => Vec::new(),
        }
    }

    pub fn enabled(&self, module: &str) -> bool {
        self.data["modules"].get(module).and_then(Value::as_bool).unwrap_or(false)
    }

    /// Modules that are switched on, in config order.
    pub fn enabled_modules(&self) -> Vec<String> {
        self.data["modules"]
            .as_object()
            .map(|m| m.iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k.clone()).collect())
            .unwrap_or_default()
    }

    /// An environment variable (or `.env` entry), empty when missing.
    pub fn env_var(&self, name: &str) -> String {
        if name.is_empty() {
            String::new()
        } else {
            self.env.get(name).cloned().unwrap_or_default()
        }
    }

    pub fn prefix(&self) -> String {
        self.str("prefix", "!")
    }

    pub fn owners(&self) -> Vec<String> {
        self.list("owners")
    }

    pub fn is_owner(&self, npub: &str) -> bool {
        self.owners().iter().any(|o| o == npub)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn missing_file_gives_the_python_defaults() {
        let cfg = Config::load(Some(Path::new("/nonexistent/config.yaml")), &env()).unwrap();
        assert_eq!(cfg.prefix(), "!");
        assert_eq!(cfg.i64("appeals.votes_needed", 0), 2);
        assert!(cfg.enabled("moderation"));
        assert_eq!(cfg.db_path, PathBuf::from("data/vectiq.db"));
    }

    #[test]
    fn yaml_merges_over_defaults_and_env_sets_paths() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.yaml");
        std::fs::write(&p, "prefix: '?'\nowners: [npub1abc]\nmodules: {media: true}\nappeals: {votes_needed: 3}\n")
            .unwrap();
        let mut e = env();
        e.insert("VECTIQ_DATA_DIR".into(), "/srv/vq".into());
        e.insert("VECTIQ_INVITE_URLS".into(), "https://a https://b".into());
        let cfg = Config::load(Some(&p), &e).unwrap();
        assert_eq!(cfg.prefix(), "?");
        assert!(cfg.is_owner("npub1abc"));
        assert!(cfg.enabled("media") && cfg.enabled("moderation"));
        assert_eq!(cfg.i64("appeals.votes_needed", 0), 3);
        assert_eq!(cfg.i64("appeals.cooldown_days", 0), 7, "untouched keys keep their defaults");
        assert_eq!(cfg.db_path, PathBuf::from("/srv/vq/vectiq.db"));
        assert_eq!(cfg.invite_urls.len(), 2);
    }

    #[test]
    fn bad_yaml_and_bad_shapes_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(&p, "prefix: [unclosed").unwrap();
        assert!(Config::load(Some(&p), &env()).unwrap_err().0.contains("not valid YAML"));
        std::fs::write(&p, "- a list").unwrap();
        assert!(Config::load(Some(&p), &env()).unwrap_err().0.contains("mapping"));
        std::fs::write(&p, "prefix: ''").unwrap();
        assert!(Config::load(Some(&p), &env()).unwrap_err().0.contains("prefix"));
    }

    #[test]
    fn overrides_layer_on_top_and_bad_ones_change_nothing() {
        let mut cfg = Config::load(Some(Path::new("/nonexistent")), &env()).unwrap();
        let mut o = Map::new();
        o.insert("updates.every_hours".into(), Value::from(6));
        cfg.apply_overrides(o).unwrap();
        assert_eq!(cfg.i64("updates.every_hours", 0), 6);
        let mut bad = Map::new();
        bad.insert("prefix".into(), Value::from(""));
        assert!(cfg.apply_overrides(bad).is_err());
        assert_eq!(cfg.prefix(), "!");
        assert_eq!(cfg.i64("updates.every_hours", 0), 6);
    }

    #[test]
    fn dotenv_does_not_override() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(".env");
        std::fs::write(&p, "# c\nA=1\nexport B=\"two\"\nC='3'\n").unwrap();
        let mut e = env();
        e.insert("A".into(), "keep".into());
        assert_eq!(load_dotenv(&p, &mut e), 2);
        assert_eq!(e["A"], "keep");
        assert_eq!(e["B"], "two");
        assert_eq!(e["C"], "3");
    }
}
