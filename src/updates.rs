//! Finding out whether a newer Vectiq exists, and installing it (Python `updates.py`). No bot or Vector
//! involved, so it is easy to test. A git checkout updates itself (pull, then `cargo build --release`); a
//! downloaded binary or a Docker image is told what to do by hand.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::bot::VERSION;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateInfo {
    /// git | docker | binary
    pub kind: String,
    pub current: String,
    /// a version (binary) or the newest commit (git)
    pub latest: String,
    /// commits (git) or 1 when a newer release exists
    pub behind: i64,
    pub changes: Vec<String>,
    pub url: String,
    pub checked_at: i64,
    pub error: String,
    /// your own edits to the code would be in the way of a git update
    pub dirty: bool,
    pub can_update: bool,
    /// what to do by hand when the bot can't update itself
    pub how: String,
}

impl UpdateInfo {
    pub fn as_json(&self) -> Value {
        json!({"kind": self.kind, "current": self.current, "latest": self.latest, "behind": self.behind,
               "changes": self.changes, "url": self.url, "checked_at": self.checked_at, "error": self.error,
               "dirty": self.dirty, "can_update": self.can_update, "how": self.how, "available": self.behind > 0})
    }
}

pub fn version_key(text: &str) -> Vec<u64> {
    let head = text.split('-').next().unwrap_or("");
    head.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).take(4).filter_map(|n| n.parse().ok()).collect()
}

/// Paths in `git status --porcelain` output.
pub fn changed_files(status: &str) -> Vec<String> {
    status
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split_whitespace().last().unwrap_or("").to_string())
        .collect()
}

/// The checkout this binary was built from: the working directory when it holds Cargo.toml and .git.
pub fn root() -> PathBuf {
    std::env::var("VECTIQ_ROOT").map(PathBuf::from).unwrap_or_else(|_| std::env::current_dir().unwrap_or_default())
}

pub fn install_kind(root: &Path) -> &'static str {
    if root.join(".git").exists() && root.join("Cargo.toml").exists() {
        "git"
    } else if Path::new("/.dockerenv").exists() {
        "docker"
    } else {
        "binary"
    }
}

pub async fn sh(args: &[&str], cwd: &Path, timeout: u64) -> (i32, String) {
    let mut cmd = tokio::process::Command::new(args[0]);
    cmd.args(&args[1..]).current_dir(cwd).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(timeout), cmd.output()).await {
        Err(_) => (124, "timed out".into()),
        Ok(Err(e)) => (127, e.to_string()),
        Ok(Ok(o)) => {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            text += &String::from_utf8_lossy(&o.stderr);
            (o.status.code().unwrap_or(1), text.trim().to_string())
        }
    }
}

async fn github(path: &str) -> anyhow::Result<Value> {
    let client = vector_sdk::net::build_http_client(Duration::from_secs(10)).map_err(|e| anyhow::anyhow!(e))?;
    let r = client
        .get(format!("https://api.github.com/repos/{path}"))
        .header("User-Agent", "vectiq-update-check")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .error_for_status()
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(serde_json::from_slice(&r.bytes().await.map_err(|e| anyhow::anyhow!("{e}"))?)?)
}

/// (version, page) of the newest GitHub release, or its newest tag when there are no releases.
async fn latest_release(repo: &str) -> anyhow::Result<(String, String)> {
    if let Ok(rel) = github(&format!("{repo}/releases/latest")).await {
        if let Some(tag) = rel["tag_name"].as_str() {
            return Ok((tag.trim_start_matches('v').to_string(), rel["html_url"].as_str().unwrap_or("").to_string()));
        }
    }
    let tags = github(&format!("{repo}/tags?per_page=1")).await?;
    let name = tags[0]["name"].as_str().ok_or_else(|| anyhow::anyhow!("no releases or tags yet"))?;
    Ok((name.trim_start_matches('v').to_string(), format!("https://github.com/{repo}/releases")))
}

pub async fn check(repo: &str, root: &Path, kind: Option<&str>) -> UpdateInfo {
    let kind = kind.unwrap_or_else(|| install_kind(root)).to_string();
    let mut info = UpdateInfo {
        kind: kind.clone(),
        current: VERSION.into(),
        checked_at: crate::util::now(),
        url: format!("https://github.com/{repo}"),
        ..Default::default()
    };
    let r: anyhow::Result<()> = async {
        if kind == "git" {
            let (_, branch) = sh(&["git", "rev-parse", "--abbrev-ref", "HEAD"], root, 30).await;
            // fetch the branch by name and compare with FETCH_HEAD: works whatever the clone's refspec is
            let (rc, out) = sh(&["git", "fetch", "--quiet", "origin", &branch], root, 60).await;
            anyhow::ensure!(rc == 0, "{}", if out.is_empty() { "git fetch failed".into() } else { out });
            let (rc, count) = sh(&["git", "rev-list", "--count", "HEAD..FETCH_HEAD"], root, 30).await;
            anyhow::ensure!(rc == 0, "no FETCH_HEAD to compare with");
            info.behind = count.trim().parse().unwrap_or(0);
            let (_, log) = sh(&["git", "log", "--format=%s", "-n", "12", "HEAD..FETCH_HEAD"], root, 30).await;
            info.changes = log.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
            info.latest = sh(&["git", "rev-parse", "--short", "FETCH_HEAD"], root, 30).await.1;
            let (_, status) = sh(&["git", "status", "--porcelain", "--untracked-files=no"], root, 30).await;
            info.dirty = changed_files(&status).iter().any(|f| f != "config.yaml");
            info.can_update = !info.dirty;
            if info.dirty {
                info.how = "You've edited Vectiq's own files. Commit or undo those edits, then update.".into();
            }
        } else {
            let (latest, url) = latest_release(repo).await?;
            info.behind = i64::from(version_key(&latest) > version_key(&info.current));
            info.latest = latest;
            info.url = url;
            info.how = if kind == "docker" {
                "Pull the new image and restart: docker compose pull && docker compose up -d".into()
            } else {
                "Download the new release from GitHub, replace the vectiq binary, then restart Vectiq.".into()
            };
        }
        Ok(())
    }
    .await;
    if let Err(e) = r {
        // offline or rate limited: say so, don't crash
        info.error = e.to_string().chars().take(300).collect();
    }
    info
}

/// Update a git checkout: pull (keeping your config.yaml), then build the new binary.
pub async fn apply(root: &Path, build: bool) -> (bool, String) {
    if install_kind(root) != "git" {
        return (false, "This copy of Vectiq wasn't installed with git, so it can't update itself.".into());
    }
    let (_, status) = sh(&["git", "status", "--porcelain", "--untracked-files=no"], root, 30).await;
    let files = changed_files(&status);
    if files.iter().any(|f| f != "config.yaml") {
        return (false, "You've edited Vectiq's own files; update by hand or undo those edits first.".into());
    }
    let (cfg, aside) = (root.join("config.yaml"), root.join(".config.yaml.yours"));
    let kept = files.iter().any(|f| f == "config.yaml");
    if kept {
        let _ = std::fs::copy(&cfg, &aside);
        sh(&["git", "checkout", "-q", "--", "config.yaml"], root, 30).await;
    }
    let (_, branch) = sh(&["git", "rev-parse", "--abbrev-ref", "HEAD"], root, 30).await;
    let (rc, out) = sh(&["git", "pull", "--ff-only", "-q", "origin", &branch], root, 180).await;
    if kept {
        let _ = std::fs::rename(&aside, &cfg);
    }
    if rc != 0 {
        return (false, format!("git pull failed: {}", tail(&out)));
    }
    if build {
        let (rc, out) = sh(&["cargo", "build", "--release", "--locked"], root, 1800).await;
        if rc != 0 {
            return (false, format!("The new code is in place but building it failed: {}", tail(&out)));
        }
    }
    (true, "Updated.".into())
}

fn tail(s: &str) -> String {
    let n = s.chars().count();
    s.chars().skip(n.saturating_sub(300)).collect()
}

/// Replace this process with the freshly built binary (same arguments). A service manager sees nothing happen.
pub fn restart(root: &Path) {
    let built = root.join("target/release/vectiq");
    let exe = if built.exists() { built } else { std::env::current_exe().unwrap_or_default() };
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&exe).args(&args).exec();
        tracing::error!("could not restart: {err}");
    }
    #[cfg(not(unix))]
    {
        if std::process::Command::new(&exe).args(&args).spawn().is_ok() {
            std::process::exit(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_status() {
        assert!(version_key("0.10.0") > version_key("0.9.3"));
        assert_eq!(version_key("v1.2.3-beta"), vec![1, 2, 3]);
        assert_eq!(changed_files(" M config.yaml\nM  src/main.rs\n"), vec!["config.yaml", "src/main.rs"]);
    }

    #[tokio::test]
    async fn a_plain_folder_is_not_git() {
        let d = std::env::temp_dir().join(format!("vq-upd-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_ne!(install_kind(&d), "git");
        assert!(!apply(&d, false).await.0);
    }
}
