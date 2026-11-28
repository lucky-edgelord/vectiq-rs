//! Restore points, like System Restore: go back to how the bot was at an earlier moment (Python `backup.py`;
//! the same zip files, so either bot reads the other's).
//!
//! A point is one zip holding the database, config.yaml, the settings with dashboard changes applied, and event
//! pictures. The bot's key in .env is never included. Rolling back first makes a point of the current state, so a
//! rollback can be undone too.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use chrono::{Local, TimeZone};
use serde_json::{json, Value};

use crate::bot::{Bot, VERSION};
use crate::config::Config;
use crate::db::Db;

pub const KINDS: [&str; 3] = ["scheduled", "automatic", "manual"];

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    /// the file name without .zip
    pub id: String,
    pub label: String,
    pub kind: String,
    pub created_at: f64,
    pub version: String,
    pub schema: i64,
    pub size: u64,
    pub files: usize,
}

impl Point {
    pub fn when(&self) -> String {
        Local
            .timestamp_opt(self.created_at as i64, 0)
            .single()
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default()
    }
    pub fn as_json(&self) -> Value {
        json!({"id": self.id, "label": self.label, "kind": self.kind, "created_at": self.created_at, "version": self.version,
               "schema": self.schema, "size": self.size, "files": self.files, "when": self.when()})
    }
}

pub fn size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 || unit == "GB" {
            return if unit == "B" { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    n.to_string()
}

fn valid_name(name: &str) -> bool {
    // vectiq-YYYYMMDD-HHMMSS-xxxx.zip
    let Some(rest) = name.strip_prefix("vectiq-").and_then(|r| r.strip_suffix(".zip")) else { return false };
    let b = rest.as_bytes();
    b.len() == 20
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'-'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'-'
        && b[16..].iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

pub fn dir(cfg: &Config) -> PathBuf {
    let d = cfg.str("backup.dir", "").trim().to_string();
    if d.is_empty() {
        cfg.data_dir.join("restore-points")
    } else {
        PathBuf::from(d)
    }
}

fn pictures(cfg: &Config) -> PathBuf {
    cfg.data_dir.join("event-images")
}

/// Every readable point, newest first.
pub fn list(cfg: &Config) -> Vec<Point> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(dir(cfg)) else { return out };
    for f in rd.flatten() {
        let name = f.file_name().to_string_lossy().to_string();
        if !valid_name(&name) {
            continue;
        }
        let read = || -> anyhow::Result<Point> {
            let meta = f.metadata()?;
            let mut z = zip::ZipArchive::new(std::fs::File::open(f.path())?)?;
            let mut text = String::new();
            z.by_name("manifest.json")?.read_to_string(&mut text)?;
            let m: Value = serde_json::from_str(&text)?;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            Ok(Point {
                id: name.trim_end_matches(".zip").to_string(),
                label: m["label"].as_str().unwrap_or("").into(),
                kind: m["kind"].as_str().unwrap_or("manual").into(),
                created_at: m["created_at"].as_f64().unwrap_or(mtime),
                version: m["version"].as_str().unwrap_or("?").into(),
                schema: m["schema"].as_i64().unwrap_or(0),
                size: meta.len(),
                files: z.len().saturating_sub(1),
            })
        };
        match read() {
            Ok(p) => out.push(p),
            Err(_) => tracing::warn!("skipping unreadable restore point {name}"),
        }
    }
    out.sort_by(|a, b| b.created_at.total_cmp(&a.created_at));
    out
}

/// By id, or by its number in the list (1 = newest).
pub fn get(cfg: &Config, ident: &str) -> Option<Point> {
    let points = list(cfg);
    if let Ok(n) = ident.parse::<usize>() {
        if (1..=points.len()).contains(&n) {
            return points.get(n - 1).cloned();
        }
    }
    points.into_iter().find(|p| p.id == ident)
}

pub fn path(cfg: &Config, p: &Point) -> PathBuf {
    dir(cfg).join(format!("{}.zip", p.id))
}

pub fn last(cfg: &Config, kind: Option<&str>) -> Option<Point> {
    list(cfg).into_iter().find(|p| kind.is_none_or(|k| p.kind == k))
}

pub fn delete(cfg: &Config, p: &Point) {
    let _ = std::fs::remove_file(path(cfg, p));
}

/// The settings with dashboard changes applied, as YAML (Python `config_io.export_yaml`).
pub fn export_yaml(cfg: &Config) -> String {
    let text = serde_yaml::to_string(&cfg.data).unwrap_or_default();
    format!(
        "# Vectiq settings, exported with any dashboard changes applied.\n# Import it on the dashboard (Settings > Import) or with: vectiq --import-config this-file.yaml\n# The bot's key is not included; it stays in .env.\n{text}"
    )
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Make a point now. `db` is None when the bot isn't running (the file is copied instead).
pub async fn create(cfg: &Config, db: Option<&Db>, label: &str, kind: &str) -> anyhow::Result<Point> {
    anyhow::ensure!(KINDS.contains(&kind), "unknown kind {kind}");
    let _one = LOCK.lock().await;
    let folder = dir(cfg);
    std::fs::create_dir_all(&folder)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs_f64();
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let ident = format!("vectiq-{stamp}-{:04x}", rand::random::<u16>());
    let final_path = folder.join(format!("{ident}.zip"));
    let tmp = std::env::temp_dir().join(format!("{ident}.db"));
    let _ = std::fs::remove_file(&tmp);
    match db {
        Some(d) => d.snapshot(&tmp).await?,
        None if cfg.db_path.exists() => Db::open(&cfg.db_path).await?.snapshot(&tmp).await?,
        None => {}
    }
    let schema: i64 = if tmp.exists() {
        rusqlite::Connection::open(&tmp)?.query_row("PRAGMA user_version", [], |r| r.get(0))?
    } else {
        0
    };
    let with_pics = cfg.bool("backup.include_pictures", true);
    let label: String = label.trim().chars().take(200).collect();
    let manifest = json!({"label": if label.is_empty() { kind.to_string() } else { label }, "kind": kind, "created_at": now,
                          "version": VERSION, "schema": schema, "pictures": with_pics});
    let (cfg_path, export, pics) = (cfg.path.clone(), export_yaml(cfg), pictures(cfg));
    let part = final_path.with_extension("part");
    let (tmp2, part2, final2) = (tmp.clone(), part.clone(), final_path.clone());
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&part2)?);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("manifest.json", opts)?;
        z.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        if tmp2.exists() {
            z.start_file("vectiq.db", opts)?;
            z.write_all(&std::fs::read(&tmp2)?)?;
        }
        if cfg_path.exists() {
            z.start_file("config.yaml", opts)?;
            z.write_all(&std::fs::read(&cfg_path)?)?;
        }
        z.start_file("settings-export.yaml", opts)?;
        z.write_all(export.as_bytes())?;
        if with_pics && pics.is_dir() {
            let mut files: Vec<PathBuf> =
                std::fs::read_dir(&pics)?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
            files.sort();
            for f in files {
                z.start_file(format!("event-images/{}", f.file_name().unwrap_or_default().to_string_lossy()), opts)?;
                z.write_all(&std::fs::read(&f)?)?;
            }
        }
        z.finish()?;
        std::fs::rename(&part2, &final2)?;
        Ok(())
    })
    .await??;
    let _ = std::fs::remove_file(&tmp);
    prune(cfg);
    tracing::info!("restore point {ident} ({kind})");
    get(cfg, &ident).ok_or_else(|| anyhow::anyhow!("the restore point vanished"))
}

/// Keep the newest `keep_automatic` scheduled/automatic points and `keep_manual` manual ones.
fn prune(cfg: &Config) {
    let points = list(cfg);
    let (manual, auto): (Vec<&Point>, Vec<&Point>) = points.iter().partition(|p| p.kind == "manual");
    for (group, keep) in [(auto, cfg.i64("backup.keep_automatic", 14)), (manual, cfg.i64("backup.keep_manual", 20))] {
        for old in group.iter().skip(keep.max(1) as usize) {
            delete(cfg, old);
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Rolled {
    pub undo: String,
    pub database: bool,
    pub config: bool,
    pub pictures: usize,
    pub restart: bool,
}

/// Go back to `p` while the bot runs. Saves the current state first.
pub async fn rollback(bot: &Bot, p: &Point) -> anyhow::Result<Rolled> {
    let cfg = bot.config().clone();
    let safety =
        create(&cfg, Some(&bot.db), &format!("Before rolling back to {} ({})", p.when(), p.label), "automatic").await?;
    let src = path(&cfg, p);
    let mut out = Rolled { undo: safety.id, ..Default::default() };
    let mut z = zip::ZipArchive::new(std::fs::File::open(&src)?)?;
    let names: Vec<String> = z.file_names().map(String::from).collect();
    let read = |z: &mut zip::ZipArchive<std::fs::File>, n: &str| -> anyhow::Result<Vec<u8>> {
        let mut v = vec![];
        z.by_name(n)?.read_to_end(&mut v)?;
        Ok(v)
    };
    if names.iter().any(|n| n == "vectiq.db") {
        let tmp = std::env::temp_dir().join(format!("{}-restore.db", p.id));
        std::fs::write(&tmp, read(&mut z, "vectiq.db")?)?;
        let r = bot.db.restore_from(&tmp).await;
        let _ = std::fs::remove_file(&tmp);
        r?;
        out.database = true;
    }
    if names.iter().any(|n| n == "config.yaml") {
        let new = read(&mut z, "config.yaml")?;
        if std::fs::read(&cfg.path).ok().as_deref() != Some(new.as_slice()) {
            std::fs::write(&cfg.path, new)?;
            out.config = true;
        }
    }
    let manifest: Value = serde_json::from_slice(&read(&mut z, "manifest.json")?).unwrap_or(Value::Null);
    let pics: Vec<String> =
        names.iter().filter(|n| n.starts_with("event-images/") && !n.ends_with('/')).cloned().collect();
    if manifest["pictures"].as_bool().unwrap_or(!pics.is_empty()) {
        // the point saved pictures: make the folder match it
        let folder = pictures(&cfg);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder)?;
        for n in &pics {
            let name = Path::new(n).file_name().unwrap_or_default().to_owned();
            std::fs::write(folder.join(name), read(&mut z, n)?)?;
        }
        out.pictures = pics.len();
    }
    out.restart = match bot.reload_settings().await {
        Ok(changed) => changed,
        Err(e) => {
            tracing::error!("rolled back, but the restored settings didn't load: {e:#}"); // keep running on the old ones
            true
        }
    };
    tracing::warn!("rolled back to restore point {} ({}); undo with {}", p.id, p.label, out.undo);
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_and_sizes() {
        assert!(super::valid_name("vectiq-20261128-101500-ab12.zip"));
        assert!(!super::valid_name("vectiq-2026-ab12.zip"));
        assert_eq!(super::size(900), "900 B");
        assert_eq!(super::size(2048), "2.0 KB");
    }
}
