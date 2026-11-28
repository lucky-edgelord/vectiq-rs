//! Welcome and goodbye messages, an optional welcome DM, and join/leave counts (Python `cogs/welcome.py`).

use std::sync::Arc;

use async_trait::async_trait;

use crate::bot::Bot;
use crate::framework::{Command, Ctx, Event, Module};
use crate::util::mention;
use crate::vector::{perm, ChannelInfo};

pub struct Welcome;

pub async fn render(bot: &Bot, template: &str, gid: &str, npub: &str) -> String {
    let community = bot.vector.community_name(gid).await;
    let count = bot.vector.members(gid).await.len();
    template
        .replace("{mention}", &mention(npub))
        .replace("{name}", &bot.name_of(npub).await)
        .replace("{community}", &community)
        .replace("{server}", &community)
        .replace("{count}", &count.to_string())
}

async fn channel(bot: &Bot, gid: &str, key: &str) -> Option<ChannelInfo> {
    let r = bot.config().str(key, "");
    match bot.find_channel(gid, &r).await {
        Some(c) => Some(c),
        None => bot.vector.system_channel(gid).await,
    }
}

#[async_trait]
impl Module for Welcome {
    fn id(&self) -> &'static str {
        "welcome"
    }
    fn title(&self) -> &'static str {
        "Welcome"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("testwelcome").help("Preview the welcome message.").perm(perm::MANAGE_COMMUNITY).run(
            |ctx: Ctx| async move {
                let gid = ctx.gid()?;
                let t = ctx.bot.config().str("welcome.message", "");
                ctx.send(render(&ctx.bot, &t, &gid, ctx.author()).await).await?;
                Ok(())
            },
        )]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let r: anyhow::Result<()> = async {
            match event {
                Event::MemberJoin { community_id: g, npub, .. } => {
                    if !bot.serves(g).await || *npub == bot.vector.npub() {
                        return Ok(());
                    }
                    bot.stores.activity.bump(g, "", 0, 1, 0).await?;
                    bot.emit(g, "joins", "Member joined", &bot.name_of(npub).await);
                    let (on, msg, dm) = {
                        let c = bot.config();
                        (c.bool("welcome.enabled", true), c.str("welcome.message", ""), c.str("welcome.dm_message", ""))
                    };
                    if on && !msg.is_empty() {
                        if let Some(ch) = channel(bot, g, "welcome.channel").await {
                            bot.vector.send(&ch.id, &render(bot, &msg, g, npub).await).await?;
                        }
                    }
                    if !dm.is_empty() {
                        let _ = bot.vector.dm(npub, &render(bot, &dm, g, npub).await).await;
                    }
                }
                Event::MemberLeave { community_id: g, npub } => {
                    if !bot.serves(g).await {
                        return Ok(());
                    }
                    bot.stores.activity.bump(g, "", 0, 0, 1).await?;
                    bot.emit(g, "leaves", "Member left", &bot.name_of(npub).await);
                    let (on, msg) = {
                        let c = bot.config();
                        (c.bool("welcome.enabled", true), c.str("welcome.leave_message", ""))
                    };
                    if on && !msg.is_empty() {
                        let leave = bot.config().str("welcome.leave_channel", "");
                        let ch = match bot.find_channel(g, &leave).await {
                            Some(c) => Some(c),
                            None => channel(bot, g, "welcome.channel").await,
                        };
                        if let Some(ch) = ch {
                            bot.vector.send(&ch.id, &render(bot, &msg, g, npub).await).await?;
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            tracing::warn!("welcome: {e:#}");
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Welcome)
}
