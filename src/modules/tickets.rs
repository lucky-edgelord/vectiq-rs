//! Private support channels with claim, close and a stored transcript (Python `cogs/tickets.py`).

use std::sync::Arc;

use async_trait::async_trait;

use crate::bot::Bot;
use crate::db::s;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::util::mention;
use crate::vector::perm;

const ONLY: &str = "Tickets work inside a community.";

pub struct Tickets;

/// Manage Channels, an admin, or the `tickets.support_role`.
pub async fn is_staff(bot: &Bot, gid: &str, npub: &str) -> bool {
    let v = &bot.vector;
    if v.is_owner(gid, npub) || v.is_admin(gid, npub) || v.can(gid, npub, perm::MANAGE_CHANNELS) {
        return true;
    }
    let reference = bot.config().str("tickets.support_role", "");
    if reference.is_empty() {
        return false;
    }
    match bot.find_role(gid, &reference).await {
        Some(r) => v.member_roles(gid, npub).await.contains(&r.id),
        None => false,
    }
}

/// Close the ticket in `channel`, answering in it. Shared by the command and the 🔒 reaction.
pub async fn close(bot: &Bot, gid: &str, channel: &str, closer: &str, reason: &str) -> anyhow::Result<()> {
    let say = |t: String| async move {
        let _ = bot.vector.send(channel, &t).await;
    };
    let Some(t) = bot.stores.tickets.by_channel(channel).await? else {
        say(fail("This isn't a ticket channel.")).await;
        return Ok(());
    };
    if closer != t.user_id && !is_staff(bot, gid, closer).await {
        say(fail("Only the opener or staff can close this.")).await;
        return Ok(());
    }
    if !bot.stores.tickets.close(t.id, closer).await? {
        say(fail("Already closed.")).await;
        return Ok(());
    }
    let n = bot.stores.tickets.transcript(t.id).await?.len();
    bot.emit(gid, "tickets", &format!("Ticket #{} closed", t.id), &format!("{n} message(s). {reason}"));
    let log = bot.config().str("tickets.log_channel", "");
    if !log.is_empty() {
        let r = if reason.is_empty() { "none" } else { reason };
        let text = format!(
            "**By:** {}\n**Messages saved:** {n}\n**Reason:** {r}\nRead it with `tickets transcript {}`.",
            bot.name_of(closer).await,
            t.id
        );
        bot.log_to(gid, &log, &format!("Ticket #{} closed", t.id), &text).await;
    }
    say(ok(format!("Ticket #{} closed. {n} message(s) were saved.", t.id))).await;
    let _ = bot.vector.delete_channel(gid, channel).await;
    Ok(())
}

async fn open(ctx: Ctx) -> Result<(), crate::framework::CmdError> {
    let (g, b) = (ctx.gid()?, ctx.bot.clone());
    let me = ctx.author().to_string();
    let subject = {
        let r = ctx.rest(0);
        let r = if r.is_empty() { "Support".to_string() } else { r };
        r.chars().take(100).collect::<String>()
    };
    let limit = b.config().i64("tickets.max_open_per_user", 2);
    if b.stores.tickets.open_count(&g, &me).await? >= limit {
        ctx.send(fail(format!("You already have {limit} open ticket(s)."))).await?;
        return Ok(());
    }
    let support = {
        let r = b.config().str("tickets.support_role", "");
        if r.is_empty() {
            None
        } else {
            b.find_role(&g, &r).await
        }
    };
    let t = b.stores.tickets.create(&g, &me, &subject).await?;
    let name = format!("ticket-{:04}", t.id);
    let channel = match b.vector.create_channel(&g, &name, true).await {
        Ok(c) => c,
        Err(e) => {
            // usually a missing permission; don't leave a ghost ticket behind
            b.stores.tickets.close(t.id, &b.vector.npub()).await?;
            ctx.send(fail(format!("I couldn't create the ticket channel ({e}). Give me a role with Manage Channels.")))
                .await?;
            return Ok(());
        }
    };
    let mut who = vec![me.clone()];
    if let Some(r) = &support {
        for m in b.vector.members(&g).await {
            if m != me && b.vector.member_roles(&g, &m).await.contains(&r.id) {
                who.push(m);
            }
        }
    }
    for w in who {
        let _ = b.vector.grant_access(&g, &channel, &w).await; // best effort; admins still see it
    }
    b.stores.tickets.set_channel(t.id, &channel).await?;
    let emoji = b.config().str("tickets.close_emoji", "🔒");
    let hint = if emoji.is_empty() {
        "`ticket close` ends it.".to_string()
    } else {
        format!("`ticket close` or react {emoji} ends it.")
    };
    let card = Embed::new(format!("Ticket #{}", t.id))
        .description(format!("{} opened: **{subject}**\nStaff will be with you soon. {hint}", mention(&me)))
        .footer("staff: `ticket claim`");
    let welcome = b.vector.send(&channel, &card.to_markdown()).await?;
    if !emoji.is_empty() {
        let _ = b.vector.react(&channel, &welcome, &emoji).await;
    }
    let who = b.name_of(&me).await;
    b.emit(&g, "tickets", &format!("Ticket #{} opened", t.id), &format!("{who}: {subject}"));
    let log = b.config().str("tickets.log_channel", "");
    if !log.is_empty() {
        b.log_to(&g, &log, &format!("Ticket #{} opened", t.id), &format!("**By:** {who}\n**Subject:** {subject}"))
            .await;
    }
    ctx.send(ok(format!("Ticket #{} created: #{name}", t.id))).await?;
    Ok(())
}

#[async_trait]
impl Module for Tickets {
    fn id(&self) -> &'static str {
        "tickets"
    }
    fn title(&self) -> &'static str {
        "Tickets"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("tickets")
            .alias("ticket")
            .help("Support tickets.")
            .guild_only_with(ONLY)
            .run(|ctx: Ctx| async move {
                ctx.send("`ticket open <subject>` · `ticket close` · `ticket claim` · `ticket list`").await?;
                Ok(())
            })
            .sub(
                Command::new("open")
                    .alias("new")
                    .alias("create")
                    .usage("[subject]")
                    .help("Open a private ticket channel.")
                    .run(open),
            )
            .sub(Command::new("claim").help("Staff: take this ticket.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let Some(t) = ctx.bot.stores.tickets.by_channel(&ctx.msg.chat_id).await? else {
                    ctx.send(fail("This isn't a ticket channel.")).await?;
                    return Ok(());
                };
                if !is_staff(&ctx.bot, &g, ctx.author()).await {
                    ctx.send(fail("Only staff can claim tickets.")).await?;
                } else if !ctx.bot.stores.tickets.claim(t.id, ctx.author()).await? {
                    ctx.send(fail("Already claimed or closed.")).await?;
                } else {
                    ctx.send(ok(format!("{} is handling this ticket.", ctx.bot.name_of(ctx.author()).await))).await?;
                }
                Ok(())
            }))
            .sub(Command::new("close").usage("[reason]").help("Close the ticket (the opener or staff).").run(
                |ctx: Ctx| async move {
                    close(&ctx.bot, &ctx.gid()?, &ctx.msg.chat_id, ctx.author(), &ctx.rest(0)).await?;
                    Ok(())
                },
            ))
            .sub(Command::new("list").help("Open tickets.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                if !is_staff(&ctx.bot, &g, ctx.author()).await {
                    ctx.send(fail("Staff only.")).await?;
                    return Ok(());
                }
                let rows = ctx.bot.stores.tickets.open_tickets(&g).await?;
                let lines: Vec<String> = rows
                    .iter()
                    .map(|t| {
                        format!("`#{}` {}{}", t.id, t.subject, if t.claimed_by.is_some() { " · claimed" } else { "" })
                    })
                    .collect();
                ctx.embed(&Embed::new("Open tickets").description(if lines.is_empty() {
                    "None 🎉".into()
                } else {
                    lines.join("\n")
                }))
                .await?;
                Ok(())
            }))
            .sub(Command::new("transcript").usage("<ticket_id>").help("Staff: print a stored transcript.").run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    if !is_staff(&ctx.bot, &g, ctx.author()).await {
                        ctx.send(fail("Staff only.")).await?;
                        return Ok(());
                    }
                    let id = ctx.int(0, "ticket_id")?;
                    let t = match ctx.bot.stores.tickets.get(id).await? {
                        Some(t) if t.guild_id == g => t,
                        _ => {
                            ctx.send(fail("No such ticket.")).await?;
                            return Ok(());
                        }
                    };
                    let rows = ctx.bot.stores.tickets.transcript(id).await?;
                    let text: String = rows
                        .iter()
                        .map(|r| {
                            format!("{}: {}", s(r, "author_id").chars().take(10).collect::<String>(), s(r, "content"))
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let text = if text.is_empty() { "(empty)".to_string() } else { text.chars().take(1800).collect() };
                    ctx.send(format!("**Ticket #{}: {}**\n```\n{text}\n```", t.id, t.subject)).await?;
                    Ok(())
                },
            ))]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        match event {
            Event::Message(m) => {
                if m.mine
                    || m.author == bot.vector.npub()
                    || m.community_id.is_none()
                    || m.text.is_empty()
                    || !bot.config().bool("tickets.transcripts", true)
                {
                    return;
                }
                if let Ok(Some(t)) = bot.stores.tickets.by_channel(&m.chat_id).await {
                    if t.status == "open" {
                        let _ = bot.stores.tickets.log(t.id, &m.author, &m.text).await;
                    }
                }
            }
            Event::Reaction { chat_id, community_id: Some(g), emoji, by, .. } => {
                let want = bot.config().str("tickets.close_emoji", "🔒");
                if want.is_empty() || *emoji != want || *by == bot.vector.npub() {
                    return;
                }
                if let Ok(Some(_)) = bot.stores.tickets.by_channel(chat_id).await {
                    let _ = close(bot, g, chat_id, by, "closed by reaction").await;
                }
            }
            _ => {}
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Tickets)
}
