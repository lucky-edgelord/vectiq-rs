//! Sentire (official): invite the Sentire-001 bot VectorPrivacy already runs, instead of running one yourself
//! (Python `cogs/sentire_official.py`).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use super::sentire::{apply_role, invite_and_grant, role_bits};
use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::sentire::OFFICIAL_NPUB;
use crate::vector::perm;

fn cfg(bot: &Bot) -> Value {
    crate::sentire::deep_merge(
        &json!({"role": "Sentire", "delete": true, "kick": false, "ban": false}),
        &bot.config().get("sentire_official").cloned().unwrap_or(Value::Null),
    )
}

fn role_name(bot: &Bot) -> String {
    cfg(bot)["role"].as_str().unwrap_or("Sentire").to_string()
}

fn bits(bot: &Bot) -> u64 {
    let c = cfg(bot);
    let b = |k: &str| c[k].as_bool().unwrap_or(false);
    role_bits(b("delete"), b("kick"), b("ban"))
}

fn allowed(bot: &Bot) -> Vec<&'static str> {
    let c = cfg(bot);
    ["delete", "kick", "ban"].into_iter().filter(|k| c[*k].as_bool().unwrap_or(false)).collect()
}

/// (joined, has its role, role permissions up to date)
pub async fn state(bot: &Bot, gid: &str) -> (bool, bool, bool) {
    let joined = bot.vector.members(gid).await.iter().any(|m| m == OFFICIAL_NPUB);
    let name = role_name(bot);
    let role = bot.vector.roles(gid).await.into_iter().find(|r| r.name == name);
    let has = match &role {
        Some(r) if joined => bot.vector.member_roles(gid, OFFICIAL_NPUB).await.contains(&r.id),
        _ => false,
    };
    let current = match &role {
        Some(r) => bot.vector.role_permissions(gid, &r.id).await == Some(bits(bot)),
        None => false,
    };
    (joined, has, current)
}

pub async fn invite(bot: &Arc<Bot>, gid: &str) -> anyhow::Result<String> {
    if bot.vector.members(gid).await.iter().any(|m| m == OFFICIAL_NPUB) {
        return apply_role(bot, gid, OFFICIAL_NPUB, &role_name(bot), bits(bot)).await;
    }
    invite_and_grant(bot, gid, OFFICIAL_NPUB, &role_name(bot), bits(bot)).await?;
    Ok("invited it".into())
}

pub struct SentireOfficial;

#[async_trait]
impl Module for SentireOfficial {
    fn id(&self) -> &'static str {
        "sentire_official"
    }
    fn title(&self) -> &'static str {
        "Sentire (official)"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("sentire")
            .guild_only()
            .perm(perm::MANAGE_COMMUNITY)
            .help("Is the official Sentire here, and what may it do?")
            .run(|ctx: Ctx| async move {
                let (joined, has, _) = state(&ctx.bot, &ctx.gid()?).await;
                let may = allowed(&ctx.bot);
                let lines = [
                    format!("**Sentire-001:** {}", if joined { "here" } else { "not in this community" }),
                    format!("**Vector ID:** `{OFFICIAL_NPUB}`"),
                    format!("**Its role:** {} {}", role_name(&ctx.bot), if has { "✅" } else { "(not given yet)" }),
                    format!(
                        "**May:** {}",
                        if may.is_empty() { "only watch and report".to_string() } else { may.join(", ") }
                    ),
                    String::new(),
                    "Its rules are set with its own commands: `/help`, `/status`, `/words`, `/links`, `/ladder`."
                        .into(),
                    "`sentire invite` brings it here or updates its role.".into(),
                ];
                ctx.embed(&Embed::new("Sentire (official)").description(lines.join("\n"))).await?;
                Ok(())
            })
            .sub(
                Command::new("invite")
                    .alias("role")
                    .help("Invite the official Sentire, or update its role to match the settings.")
                    .run(|ctx: Ctx| async move {
                        match invite(&ctx.bot, &ctx.gid()?).await {
                            Ok(w) if w == "invited it" => {
                                ctx.send(ok(format!(
                                    "Invited Sentire-001. When it joins I'll give it the **{}** role.",
                                    role_name(&ctx.bot)
                                )))
                                .await?
                            }
                            Ok(w) => ctx.send(ok(format!("Sentire is here; I {w}."))).await?,
                            Err(e) => ctx.send(fail(e.to_string())).await?,
                        };
                        Ok(())
                    }),
            )]
    }
    async fn on_event(&self, _bot: &Arc<Bot>, _event: &Event) {}
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Sentire", "⛨", "community", false))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let g = gid.ok_or_else(|| anyhow::anyhow!("Pick a community first."))?;
        let (joined, has, current) = state(bot, g).await;
        let may = allowed(bot);
        let items = vec![
            json!({"label": "Sentire-001", "value": if joined { "In this community" } else { "Not invited" }, "tone": if joined { "green" } else { "yellow" }}),
            json!({"label": "Its role", "value": if has { role_name(bot) } else { "Not given".into() }, "tone": if has { "green" } else { "yellow" }}),
            json!({"label": "May", "value": if may.is_empty() { "Only watch and report".to_string() } else { may.join(", ") }}),
            json!({"label": "Vector ID", "value": OFFICIAL_NPUB, "mono": true}),
        ];
        let mut actions = vec![];
        if !joined {
            actions.push(json!({"id": "invite", "label": "Invite Sentire here", "kind": "primary",
                "confirm": "Sentire-001 is run by VectorPrivacy, not by you. It gets a role that lets it do what Settings → Sentire (official) allows."}));
        } else if !(has && current) {
            actions.push(json!({"id": "invite", "label": "Update its role", "kind": "primary"}));
        }
        let middle = if actions.is_empty() {
            json!({"type": "text", "text": "All set."})
        } else {
            json!({"type": "actions", "items": actions})
        };
        Ok(
            json!({"title": "Sentire (official)", "subtitle": "The Sentire-001 moderation bot, run by VectorPrivacy.", "refresh": 15, "sections": [
                {"type": "status", "items": items},
                middle,
                {"type": "text", "title": "Its rules",
                 "text": "Sentire-001 keeps its own settings. In the community, try /help, /status, /words, /links and /ladder. What it may do is set by its role: Settings → Sentire (official)."},
            ]}),
        )
    }
    async fn dashboard_action(
        &self,
        bot: &Arc<Bot>,
        action: &str,
        gid: Option<&str>,
        _viewer: &str,
        _data: &Value,
    ) -> anyhow::Result<String> {
        anyhow::ensure!(action == "invite", "unknown action");
        let g = gid.ok_or_else(|| anyhow::anyhow!("Pick a community first."))?;
        let what = invite(bot, g).await?;
        Ok(if what == "invited it" {
            "Invited. I'll give it its role when it joins.".into()
        } else {
            format!("Done: {what}.")
        })
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(SentireOfficial)
}
