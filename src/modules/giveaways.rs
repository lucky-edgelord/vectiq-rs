//! Timed giveaways: react 🎉 to enter, winners are drawn automatically (Python `cogs/giveaways.py`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rand::seq::SliceRandom;

use crate::bot::Bot;
use crate::embed::{fail, ok, short, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::stores::fun::Giveaway;
use crate::util::{format_duration, mention, now, parse_duration};
use crate::vector::perm;

pub const JOIN: &str = "🎉";
const ONLY: &str = "Giveaways work inside a community.";

pub struct Giveaways;

async fn who(bot: &Bot, gid: &str, npub: &str) -> String {
    if bot.vector.members(gid).await.iter().any(|m| m == npub) {
        mention(npub)
    } else {
        npub.chars().take(12).collect()
    }
}

/// Post a giveaway. Used by the command and the dashboard.
pub async fn launch(
    bot: &Bot,
    gid: &str,
    channel: &str,
    host: &str,
    seconds: i64,
    winners: i64,
    prize: &str,
) -> anyhow::Result<Giveaway> {
    let winners = winners.clamp(1, bot.config().i64("giveaways.max_winners", 10));
    let g = bot.stores.giveaways.create(gid, channel, host, prize, winners, now() + seconds).await?;
    let card = Embed::new(format!("🎁 {prize}"))
        .description(format!(
            "React with {JOIN} to enter!\nEnds in **{}** · {winners} winner(s)\nHosted by {}",
            format_duration(seconds),
            mention(host)
        ))
        .footer(format!("giveaway #{}", g.id));
    let msg = bot.vector.send(channel, &card.to_markdown()).await?;
    bot.stores.giveaways.set_message(g.id, &msg).await?;
    bot.vector.react(channel, &msg, JOIN).await?;
    bot.emit(gid, "giveaways", &format!("Giveaway #{}", g.id), prize);
    Ok(g)
}

pub async fn announce(bot: &Bot, g: &Giveaway, winners: &[String]) {
    let text = if winners.is_empty() {
        format!("😢 Nobody entered the **{}** giveaway.", g.prize)
    } else {
        let mut names = vec![];
        for w in winners {
            names.push(who(bot, &g.guild_id, w).await);
        }
        format!("🎉 Congratulations {}! You won **{}**.", names.join(" "), g.prize)
    };
    let _ = bot.vector.send(&g.channel_id, &text).await;
    bot.emit(&g.guild_id, "giveaways", &format!("Giveaway #{} ended", g.id), &g.prize);
}

/// End the giveaways whose time is up.
pub async fn watch(bot: &Bot) {
    let Ok(due) = bot.stores.giveaways.due(now()).await else { return };
    for g in due {
        if let Ok(w) = bot.stores.giveaways.finish(g.id).await {
            announce(bot, &g, &w).await;
        }
    }
}

fn sub(name: &'static str) -> Command {
    Command::new(name).perm(perm::MANAGE_MESSAGES)
}

#[async_trait]
impl Module for Giveaways {
    fn id(&self) -> &'static str {
        "giveaways"
    }
    fn title(&self) -> &'static str {
        "Giveaways"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("giveaway")
            .alias("gw")
            .help("Timed giveaways.")
            .guild_only_with(ONLY)
            .run(|ctx: Ctx| async move {
                ctx.send(
                    "`giveaway start <time> <winners> <prize>` · `end <id>` · `reroll <id>` · `cancel <id>` · `list`",
                )
                .await?;
                Ok(())
            })
            .sub(
                sub("start")
                    .usage("<duration> <winners> <prize>")
                    .help("`giveaway start 1h 2 Nitro` (time: 30m, 2h, 1d)")
                    .run(|ctx: Ctx| async move {
                        let g = ctx.gid()?;
                        let d = ctx.need(0, "duration")?;
                        let winners = ctx.int(1, "winners")?;
                        let prize = ctx.rest(2);
                        if prize.is_empty() {
                            return Err(crate::framework::usage("prize is a required argument that is missing."));
                        }
                        let seconds = match parse_duration(&d) {
                            Ok(s) => s,
                            Err(e) => {
                                ctx.send(fail(e.0)).await?;
                                return Ok(());
                            }
                        };
                        if seconds < ctx.bot.config().i64("giveaways.min_minutes", 1) * 60 {
                            ctx.send(fail("That is too short.")).await?;
                            return Ok(());
                        }
                        launch(&ctx.bot, &g, &ctx.msg.chat_id, ctx.author(), seconds, winners, &prize).await?;
                        Ok(())
                    }),
            )
            .sub(sub("end").usage("<giveaway_id>").help("End a giveaway now.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                match ctx.bot.stores.giveaways.get(ctx.int(0, "giveaway_id")?).await? {
                    Some(gw) if gw.guild_id == g && !gw.ended => {
                        let w = ctx.bot.stores.giveaways.finish(gw.id).await?;
                        announce(&ctx.bot, &gw, &w).await;
                    }
                    _ => {
                        ctx.send(fail("No running giveaway with that id.")).await?;
                    }
                }
                Ok(())
            }))
            .sub(sub("reroll").usage("<giveaway_id>").help("Draw a new winner.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                match ctx.bot.stores.giveaways.get(ctx.int(0, "giveaway_id")?).await? {
                    Some(gw) if gw.guild_id == g && gw.ended => {
                        let pool = ctx.bot.stores.giveaways.entries(gw.id).await?;
                        let Some(w) = pool.choose(&mut rand::thread_rng()).cloned() else {
                            ctx.send(fail("Nobody entered.")).await?;
                            return Ok(());
                        };
                        ctx.send(format!("🎉 New winner: {}", who(&ctx.bot, &g, &w).await)).await?;
                    }
                    _ => {
                        ctx.send(fail("That giveaway hasn't ended.")).await?;
                    }
                }
                Ok(())
            }))
            .sub(sub("cancel").usage("<giveaway_id>").help("Cancel a running giveaway.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let id = ctx.int(0, "giveaway_id")?;
                let mine = ctx.bot.stores.giveaways.get(id).await?.is_some_and(|gw| gw.guild_id == g);
                if mine && ctx.bot.stores.giveaways.cancel(id).await? {
                    ctx.send(ok("Cancelled.")).await?;
                } else {
                    ctx.send(fail("No running giveaway with that id.")).await?;
                }
                Ok(())
            }))
            .sub(Command::new("list").help("Running giveaways.").run(|ctx: Ctx| async move {
                let rows = ctx.bot.stores.giveaways.active(&ctx.gid()?).await?;
                let t = now();
                let lines: Vec<String> = rows
                    .iter()
                    .map(|g| format!("`#{}` {} · ends in {}", g.id, g.prize, format_duration((g.ends_at - t).max(0))))
                    .collect();
                ctx.embed(&Embed::new("Running giveaways").description(if lines.is_empty() {
                    "None right now.".into()
                } else {
                    lines.join("\n")
                }))
                .await?;
                Ok(())
            }))]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let (mid, by, joining) = match event {
            Event::Reaction { message_id, emoji, by, .. } if emoji == JOIN => (message_id, by, true),
            Event::ReactionRemoved { message_id, by, still, .. } if !still.iter().any(|e| e == JOIN) => {
                (message_id, by, false)
            }
            _ => return,
        };
        if *by == bot.vector.npub() {
            return;
        }
        let Ok(Some(g)) = bot.stores.giveaways.by_message(mid).await else { return };
        if g.ended {
            return;
        }
        let r = if joining {
            bot.stores.giveaways.enter(g.id, by).await.map(|_| ())
        } else {
            bot.stores.giveaways.leave(g.id, by).await
        };
        if let Err(e) = r {
            tracing::warn!("giveaway entry for {}: {e:#}", short(by));
        }
    }
    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                watch(&bot).await;
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Giveaways)
}
