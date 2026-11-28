//! What happens when a safety module (link safety, image guard, plugins) catches a message (Python
//! `utils/enforce.py`). Every module uses the same actions so they behave alike:
//!
//! * `delete`: remove the message and say why in the channel (the notice disappears after a minute)
//! * `warn`: also add a warning case (counts towards `moderation.warn_threshold` when Moderation is on)
//! * `timeout`: also time the member out for `timeout_minutes`
//! * `log`: remove nothing, only tell the mod log (handy for trying a rule out first)

use std::time::Duration;

use serde_json::Value;

use crate::bot::Bot;
use crate::modules::moderation;
use crate::util::now;
use crate::vector::{perm, Incoming};

pub const ACTIONS: [&str; 4] = ["delete", "warn", "timeout", "log"];

fn strings(cfg: &Value, key: &str) -> Vec<String> {
    match cfg.get(key) {
        Some(Value::Array(a)) => {
            a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect()
        }
        _ => vec![],
    }
}

/// Staff (Manage Messages), the bot, and the module's `exempt_roles` / `exempt_channels` are never checked.
pub async fn exempt(bot: &Bot, m: &Incoming, cfg: &Value) -> bool {
    let Some(g) = m.community_id.as_deref() else { return true };
    if m.mine || m.author == bot.vector.npub() {
        return true;
    }
    if bot.vector.is_owner(g, &m.author)
        || bot.vector.is_admin(g, &m.author)
        || bot.vector.can(g, &m.author, perm::MANAGE_MESSAGES)
    {
        return true;
    }
    for r in strings(cfg, "exempt_channels") {
        if bot.find_channel(g, &r).await.is_some_and(|c| c.id == m.chat_id) {
            return true;
        }
    }
    let refs = strings(cfg, "exempt_roles");
    if refs.is_empty() {
        return false;
    }
    let mine = bot.vector.member_roles(g, &m.author).await;
    let mut held: Vec<String> = mine.clone();
    for r in bot.vector.roles(g).await {
        if mine.contains(&r.id) {
            held.push(r.name.to_lowercase());
        }
    }
    refs.iter().any(|r| held.contains(&r.trim_start_matches('@').to_lowercase()))
}

pub struct Catch<'a> {
    pub source: &'a str,
    pub reason: &'a str,
    pub detail: &'a str,
    pub action: &'a str,
    pub timeout_minutes: i64,
    pub quote: bool,
}

/// Apply the action to `m`. Never fails: a missing permission must not break other listeners.
pub async fn enforce(bot: &Bot, m: &Incoming, c: Catch<'_>) {
    let Some(gid) = m.community_id.as_deref() else { return };
    let who = bot.name_of(&m.author).await;
    let me = bot.vector.npub();
    let label = format!("{}: {}", c.source, c.reason);
    if c.action != "log" {
        if let Err(e) = bot.vector.delete(&m.chat_id, &m.id).await {
            tracing::warn!("{}: could not delete a message: {e:#}", c.source);
        }
        if let Ok(id) = bot.vector.send(&m.chat_id, &format!("🧹 {who}: {}", c.reason)).await {
            let (v, chat) = (bot.vector.clone(), m.chat_id.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let _ = v.delete(&chat, &id).await;
            });
        }
    }
    let modded = bot.module("moderation").is_some();
    if c.action == "warn" || c.action == "timeout" {
        if modded {
            let _ = moderation::record(bot, gid, &m.author, &me, "warn", &label, None).await;
            let count = bot.stores.cases.warnings(gid, &m.author).await.map(|w| w.len() as i64).unwrap_or(0);
            let _ = moderation::escalate_in(bot, gid, &m.chat_id, &m.author, count, &me).await;
        } else {
            let _ = bot.stores.cases.add(gid, &m.author, &me, "warn", &label, None).await;
        }
    }
    if c.action == "timeout" {
        match bot.vector.timeout(gid, &m.author, (c.timeout_minutes * 60) as u64).await {
            Ok(()) if modded => {
                let _ = moderation::record(
                    bot,
                    gid,
                    &m.author,
                    &me,
                    "timeout",
                    &label,
                    Some(now() + c.timeout_minutes * 60),
                )
                .await;
            }
            Ok(()) => {}
            Err(e) => tracing::warn!("{}: could not time out {who}: {e:#}", c.source),
        }
    }
    if !modded || c.action == "log" || c.action == "delete" {
        let log = bot.config().str("moderation.log_channel", "");
        if !log.is_empty() {
            let chan = bot
                .vector
                .channels(gid)
                .await
                .into_iter()
                .find(|x| x.id == m.chat_id)
                .map(|x| x.name)
                .unwrap_or_else(|| "?".into());
            let mut text = format!("**Member:** {who}\n**Channel:** #{chan}\n**Why:** {}", c.reason);
            if !c.detail.is_empty() {
                text += &format!("\n**Detail:** {}", c.detail);
            }
            if c.quote && !m.text.is_empty() {
                text += &format!("\n**Message:** {}", m.text.chars().take(300).collect::<String>());
            }
            let title = format!("{}: {}", c.source, if c.action == "log" { "flagged" } else { "removed a message" });
            bot.log_to(gid, &log, &title, &text).await;
        }
    }
    bot.emit(gid, "mod", c.source, &format!("{who} · {} · {}", c.action, c.reason));
}
