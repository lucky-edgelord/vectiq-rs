//! The bot's own profile from `profile:` in the settings (Python `apply_profile`).

use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::bot::Bot;

/// Give the bot's Vector account the name, about text and picture in `profile:`, where they differ.
///
/// Empty values leave that part alone. The picture (a file next to config.yaml, or a web address) is uploaded
/// once: data/.profile-picture remembers which one was set, so a restart doesn't upload it again.
/// Returns what changed.
pub async fn apply(bot: &Bot) -> Vec<String> {
    let (name, about, picture, base, stamp) = {
        let c = bot.config();
        let get = |k: &str| c.str(&format!("profile.{k}"), "").trim().to_string();
        let base = c.path.parent().map(PathBuf::from).unwrap_or_default();
        (get("name"), get("about"), get("avatar"), base, c.data_dir.join(".profile-picture"))
    };
    if name.is_empty() && about.is_empty() && picture.is_empty() {
        return vec![];
    }
    let (have_name, have_about) = bot.vector.my_profile().await.unwrap_or_default();
    let new_name = if !name.is_empty() && name != have_name { name } else { String::new() };
    let new_about = if !about.is_empty() && about != have_about { about } else { String::new() };
    let mut source = String::new();
    let mut mark = String::new();
    if !picture.is_empty() {
        if picture.starts_with("http://") || picture.starts_with("https://") {
            (source, mark) = (picture.clone(), picture);
        } else {
            let mut path = PathBuf::from(shellish_home(&picture));
            if !path.is_absolute() {
                path = base.join(path);
            }
            match std::fs::read(&path) {
                Ok(bytes) if path.is_file() => {
                    source = path.display().to_string();
                    mark = hex::encode(Sha256::digest(&bytes));
                }
                _ => tracing::warn!("profile picture {} doesn't exist; keeping the current one", path.display()),
            }
        }
        if !source.is_empty() && std::fs::read_to_string(&stamp).map(|s| s.trim() == mark).unwrap_or(false) {
            source.clear();
        }
    }
    if new_name.is_empty() && new_about.is_empty() && source.is_empty() {
        return vec![];
    }
    if let Err(e) = bot.vector.set_profile(&new_name, &new_about, &source).await {
        tracing::warn!("couldn't update the bot's profile: {e}");
        return vec![];
    }
    let mut done = vec![];
    if !new_name.is_empty() {
        done.push("name".to_string());
    }
    if !new_about.is_empty() {
        done.push("about".to_string());
    }
    if !source.is_empty() {
        if let Some(dir) = stamp.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&stamp, &mark);
        done.push("picture".to_string());
    }
    tracing::info!("profile updated: {}", done.join(", "));
    done
}

fn shellish_home(p: &str) -> String {
    match (p.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => p.to_string(),
    }
}
