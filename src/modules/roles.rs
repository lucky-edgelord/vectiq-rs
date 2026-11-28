//! Reaction role menus: react to a message to gain a role, un-react to drop it (Python `cogs/roles.py`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::stores::members::RoleMenu;
use crate::vector::perm;

const ONLY: &str = "Role menus work inside a community.";

pub struct Roles;

/// Post a role menu (`options` = [(emoji, role name)]). Used by the command, onboarding and the dashboard.
pub async fn build_menu(
    bot: &Bot,
    gid: &str,
    channel: &str,
    title: &str,
    options: &[(String, String)],
) -> anyhow::Result<RoleMenu> {
    let lines: Vec<String> = options.iter().map(|(e, r)| format!("{e}  **{r}**")).collect();
    let msg = bot
        .vector
        .send(
            channel,
            &Embed::new(title).description(format!("React to get a role:\n{}", lines.join("\n"))).to_markdown(),
        )
        .await?;
    let menu = bot.stores.role_menus.create(gid, channel, &msg, title).await?;
    for (emoji, name) in options {
        let role = bot.ensure_role(gid, name).await?;
        bot.stores.role_menus.add_option(menu.id, emoji, &role.id, name).await?;
        bot.vector.react(channel, &msg, emoji).await?;
    }
    Ok(menu)
}

/// Read `Pick your roles | 🎮=Gamer 🎨=Artist` (underscores become spaces in role names).
pub fn parse_spec(spec: &str) -> Result<(String, Vec<(String, String)>), String> {
    let (title, pairs) = spec.split_once('|').unwrap_or((spec, ""));
    let mut options = vec![];
    for pair in pairs.split_whitespace() {
        match pair.split_once('=') {
            Some((e, r)) if !e.is_empty() && !r.is_empty() => options.push((e.to_string(), r.replace('_', " "))),
            _ => return Err(format!("Can't read `{pair}`. Use emoji=Role.")),
        }
    }
    let title = title.trim().to_string();
    if title.is_empty() || options.is_empty() {
        return Err("Give a title and at least one emoji=Role pair.".into());
    }
    Ok((title, options))
}

#[async_trait]
impl Module for Roles {
    fn id(&self) -> &'static str {
        "roles"
    }
    fn title(&self) -> &'static str {
        "Roles"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("rolemenus")
            .alias("rolemenu")
            .help("Reaction role menus.")
            .guild_only_with(ONLY)
            .run(|ctx: Ctx| async move {
                ctx.send("`rolemenu create <title> | 🎮=Gamer 🎨=Artist` · `rolemenu list` · `rolemenu delete <id>`")
                    .await?;
                Ok(())
            })
            .sub(
                Command::new("create")
                    .usage("<spec>")
                    .help("`rolemenu create Pick your roles | 🎮=Gamer 🎨=Artist`")
                    .perm(perm::MANAGE_ROLES)
                    .run(|ctx: Ctx| async move {
                        let gid = ctx.gid()?;
                        let spec = ctx.rest(0);
                        if spec.is_empty() {
                            return Err(crate::framework::usage("spec is a required argument that is missing."));
                        }
                        match parse_spec(&spec) {
                            Err(m) => {
                                ctx.send(fail(m)).await?;
                            }
                            Ok((title, opts)) => {
                                let menu = build_menu(&ctx.bot, &gid, &ctx.msg.chat_id, &title, &opts).await?;
                                let note = ctx.send(ok(format!("Menu #{} is live.", menu.id))).await?;
                                let (v, chat) = (ctx.bot.vector.clone(), ctx.msg.chat_id.clone());
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_secs(10)).await;
                                    let _ = v.delete(&chat, &note).await;
                                });
                            }
                        }
                        Ok(())
                    }),
            )
            .sub(Command::new("list").help("The role menus here.").run(|ctx: Ctx| async move {
                let menus = ctx.bot.stores.role_menus.menus(&ctx.gid()?).await?;
                let text: Vec<String> = menus.iter().map(|m| format!("`#{}` {}", m.id, m.title)).collect();
                ctx.send(if text.is_empty() { "No role menus.".to_string() } else { text.join("\n") }).await?;
                Ok(())
            }))
            .sub(
                Command::new("delete")
                    .usage("<menu_id>")
                    .help("Forget a menu (the message stays).")
                    .perm(perm::MANAGE_ROLES)
                    .run(|ctx: Ctx| async move {
                        let id = ctx.int(0, "menu_id")?;
                        let done = ctx.bot.stores.role_menus.delete(&ctx.gid()?, id).await?;
                        ctx.send(if done { ok("Deleted (the message stays).") } else { fail("No such menu.") }).await?;
                        Ok(())
                    }),
            )]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let (gid, mid, emoji, by) = match event {
            Event::Reaction { community_id: Some(g), message_id, emoji, by, .. } => (g, message_id, emoji.clone(), by),
            Event::ReactionRemoved { community_id: Some(g), message_id, by, still, .. } => {
                return untoggle(bot, g, message_id, by, still).await;
            }
            _ => return,
        };
        if *by == bot.vector.npub() {
            return;
        }
        if let Ok(Some(role)) = bot.stores.role_menus.role_for(mid, &emoji).await {
            if let Err(e) = bot.vector.add_role(gid, by, &role).await {
                tracing::debug!("role menu: {e:#}");
            }
        }
    }
}

/// A reaction was taken back: remove the menu roles whose emoji they no longer react with.
async fn untoggle(bot: &Arc<Bot>, gid: &str, mid: &str, by: &str, still: &[String]) {
    let Ok(Some(menu)) = bot.stores.role_menus.by_message(mid).await else { return };
    let Ok(options) = bot.stores.role_menus.options(menu.id).await else { return };
    let have = bot.vector.member_roles(gid, by).await;
    for (emoji, role, _) in options {
        if !still.contains(&emoji) && have.contains(&role) {
            let _ = bot.vector.remove_role(gid, by, &role).await;
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Roles)
}

#[cfg(test)]
mod tests {
    use super::parse_spec;

    #[test]
    fn specs() {
        let (t, o) = parse_spec("Pick | 🎮=Gamer 🎨=Pixel_Artist").unwrap();
        assert_eq!(t, "Pick");
        assert_eq!(o[1], ("🎨".to_string(), "Pixel Artist".to_string()));
        assert!(parse_spec("Pick | nope").unwrap_err().contains("Can't read `nope`"));
        assert!(parse_spec("Pick").unwrap_err().contains("at least one"));
    }
}
