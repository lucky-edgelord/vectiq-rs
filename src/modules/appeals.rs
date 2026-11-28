//! Ban appeals: the form is DMed on ban, answered one question at a time, posted to staff, voted on
//! (Python `cogs/appeals.py`).

use std::sync::Arc;

use async_trait::async_trait;

use crate::bot::Bot;
use crate::embed::{fail, ok, short, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::stores::moderation::Appeal;
use crate::util::now;
use crate::vector::{perm, ChannelInfo, Incoming};

pub const YES: &str = "✅";
pub const NO: &str = "❌";
/// Separates saved answers in a draft (the same character the Python bot uses).
const SEP: &str = "\u{241e}";

pub struct Appeals;

fn questions(bot: &Bot) -> Vec<String> {
    let qs: Vec<String> = bot
        .config()
        .list("appeals.questions")
        .into_iter()
        .map(|q| q.trim().to_string())
        .filter(|q| !q.is_empty())
        .collect();
    if qs.is_empty() {
        vec!["Why should the ban be lifted?".into()]
    } else {
        qs
    }
}

async fn staff_channel(bot: &Bot, gid: &str) -> Option<ChannelInfo> {
    let r = {
        let c = bot.config();
        let a = c.str("appeals.channel", "");
        if a.is_empty() {
            c.str("moderation.log_channel", "")
        } else {
            a
        }
    };
    if r.is_empty() {
        None
    } else {
        bot.find_channel(gid, &r).await
    }
}

fn can_vote(bot: &Bot, gid: &str, npub: &str) -> bool {
    let v = &bot.vector;
    v.is_owner(gid, npub) || v.is_admin(gid, npub) || v.can(gid, npub, perm::BAN)
}

async fn invite_text(bot: &Bot, gid: &str) -> String {
    let qs = questions(bot);
    let name = bot.vector.community_name(gid).await;
    format!(
        "**You were banned from {name}.** If you think that was a mistake, you can appeal. I'll ask {} question{}, one at a time, \
         and the moderators will read your answers and vote. Send `!appeal cancel` to stop.\n\n**1/{}** {}",
        qs.len(),
        if qs.len() == 1 { "" } else { "s" },
        qs.len(),
        qs[0]
    )
}

/// Open a draft and DM how to fill it in. Returns why not, or None.
async fn begin(bot: &Bot, gid: &str, uid: &str, reply_to: &str) -> anyhow::Result<Option<String>> {
    if let Some(open) = bot.stores.appeals.latest(gid, uid, &["pending"]).await? {
        return Ok(Some(format!("Your appeal (#{}) is already with the moderators.", open.id)));
    }
    let days = bot.config().f64("appeals.cooldown_days", 7.0);
    if let Some(d) = bot.stores.appeals.latest(gid, uid, &["denied"]).await? {
        if let Some(at) = d.decided_at {
            let until = at as f64 + days * 86400.0;
            if (now() as f64) < until {
                let left = ((until - now() as f64) / 86400.0).floor() as i64 + 1;
                return Ok(Some(format!("Your last appeal was denied. You can appeal again in {left} day(s).")));
            }
        }
    }
    if staff_channel(bot, gid).await.is_none() {
        let name = bot.vector.community_name(gid).await;
        return Ok(Some(format!("{name} hasn't set up a place for appeals, so I can't pass one on.")));
    }
    bot.stores.appeals.start(gid, uid).await?;
    bot.vector.send(reply_to, &invite_text(bot, gid).await).await?;
    Ok(None)
}

async fn banned_in(bot: &Bot, uid: &str) -> Vec<String> {
    let mut out = vec![];
    for g in bot.vector.communities().await {
        if bot.serves(&g).await && bot.vector.is_banned(&g, uid) {
            out.push(g);
        }
    }
    out
}

/// A DM that isn't a command: the next answer of their draft, if they have one.
async fn answer(bot: &Bot, m: &Incoming) -> anyhow::Result<()> {
    let text = m.text.trim();
    if text.is_empty() || text.starts_with(&bot.config().prefix()) {
        return Ok(());
    }
    let Some(draft) = bot.stores.appeals.draft_of(&m.author).await? else { return Ok(()) };
    let (lo, hi) = {
        let c = bot.config();
        (c.i64("appeals.min_chars", 5) as usize, c.i64("appeals.max_chars", 1000) as usize)
    };
    let n = text.chars().count();
    if n < lo {
        bot.vector.send(&m.chat_id, &fail(format!("Say a little more (at least {lo} characters)."))).await?;
        return Ok(());
    }
    if n > hi {
        bot.vector.send(&m.chat_id, &fail(format!("That's {} characters too long. Shorten it.", n - hi))).await?;
        return Ok(());
    }
    let qs = questions(bot);
    let mut answers: Vec<String> =
        if draft.text.is_empty() { vec![] } else { draft.text.split(SEP).map(String::from).collect() };
    answers.push(text.to_string());
    if answers.len() < qs.len() {
        bot.stores.appeals.save_draft(draft.id, &answers.join(SEP)).await?;
        bot.vector.send(&m.chat_id, &format!("**{}/{}** {}", answers.len() + 1, qs.len(), qs[answers.len()])).await?;
        return Ok(());
    }
    submit(bot, &draft, m, &qs, &answers).await
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

async fn submit(bot: &Bot, draft: &Appeal, m: &Incoming, qs: &[String], answers: &[String]) -> anyhow::Result<()> {
    let Some(channel) = staff_channel(bot, &draft.guild_id).await else {
        bot.stores.appeals.cancel(draft.id).await?;
        bot.vector.send(&m.chat_id, &fail("That community can't receive appeals right now.")).await?;
        return Ok(());
    };
    let need = bot.config().i64("appeals.votes_needed", 2);
    let mut card = Embed::new(format!("Ban appeal #{}", draft.id)).description(format!(
        "From {} (`{}`)",
        bot.name_of(&m.author).await,
        short(&draft.user_id)
    ));
    for (q, a) in qs.iter().zip(answers) {
        card = card.field(clip(q, 250), clip(a, 1000), false);
    }
    card = card
        .field("Votes needed", need.to_string(), true)
        .footer(format!("React {YES} to lift the ban or {NO} to deny. Staff with Ban Members can vote."))
        .now();
    let sent = bot.vector.send(&channel.id, &card.to_markdown()).await?;
    for e in [YES, NO] {
        if let Err(err) = bot.vector.react(&channel.id, &sent, e).await {
            tracing::debug!("couldn't add {e}: {err:#}");
        }
    }
    let text: Vec<String> = qs.iter().zip(answers).map(|(q, a)| format!("{q}\n{a}")).collect();
    bot.stores.appeals.submit(draft.id, &text.join("\n\n"), &channel.id, &sent).await?;
    bot.vector
        .send(
            &m.chat_id,
            &ok(format!("Sent. Appeal #{} is with the moderators. I'll message you when they decide.", draft.id)),
        )
        .await?;
    Ok(())
}

async fn vote(bot: &Bot, a: &Appeal, voter: &str, approve: bool) -> anyhow::Result<(i64, i64)> {
    let (yes, no) = bot.stores.appeals.vote(a.id, voter, approve).await?;
    let need = bot.config().i64("appeals.votes_needed", 2);
    if yes >= need {
        finish(bot, a, true, yes, no).await?;
    } else if no >= need {
        finish(bot, a, false, yes, no).await?;
    }
    Ok((yes, no))
}

async fn finish(bot: &Bot, a: &Appeal, approved: bool, yes: i64, no: i64) -> anyhow::Result<()> {
    if !bot.stores.appeals.decide(a.id, if approved { "approved" } else { "denied" }).await? {
        return Ok(()); // someone else's vote already closed it
    }
    let mut note = String::new();
    if approved {
        let me = bot.vector.npub();
        if let Err(e) =
            super::moderation::lift_ban(bot, &a.guild_id, &a.user_id, &me, &format!("appeal #{}", a.id)).await
        {
            note = format!("\n⚠️ The vote passed but lifting the ban failed: {e}");
        }
    }
    let verdict = if approved { "approved. The ban is lifted" } else { "denied" };
    let chan = if a.channel_id.is_empty() {
        staff_channel(bot, &a.guild_id).await.map(|c| c.id)
    } else {
        Some(a.channel_id.clone())
    };
    if let Some(c) = chan {
        let _ = bot.vector.send(&c, &ok(format!("Appeal #{} {verdict} ({yes} for, {no} against).{note}", a.id))).await;
    }
    let name = bot.vector.community_name(&a.guild_id).await;
    let outcome = if approved { "approved. You can join again." } else { "denied." };
    let _ = bot.vector.dm(&a.user_id, &format!("Your appeal to {name} was {outcome}")).await;
    Ok(())
}

#[async_trait]
impl Module for Appeals {
    fn id(&self) -> &'static str {
        "appeals"
    }
    fn title(&self) -> &'static str {
        "Ban appeals"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("appeal")
                .usage("[community]")
                .help("In a DM to the bot: appeal your ban. `!appeal cancel` stops a draft.")
                .run(|ctx: Ctx| async move {
                    if !ctx.is_dm() {
                        ctx.send(fail("Send this to me in a private message, not in the community.")).await?;
                        return Ok(());
                    }
                    let b = &ctx.bot;
                    let uid = ctx.author().to_string();
                    let which = ctx.rest(0);
                    if which.eq_ignore_ascii_case("cancel") {
                        if let Some(d) = b.stores.appeals.draft_of(&uid).await? {
                            b.stores.appeals.cancel(d.id).await?;
                        }
                        ctx.send(ok("Appeal cancelled.")).await?;
                        return Ok(());
                    }
                    let mut guilds = banned_in(b, &uid).await;
                    if !which.is_empty() {
                        let want = which.to_lowercase();
                        let mut keep = vec![];
                        for g in guilds {
                            if g.to_lowercase() == want || b.vector.community_name(&g).await.to_lowercase() == want {
                                keep.push(g);
                            }
                        }
                        guilds = keep;
                    }
                    if guilds.is_empty() {
                        let extra = if which.is_empty() { "" } else { " Check the name." };
                        ctx.send(fail(format!("I can't find a ban on you in a community I serve.{extra}"))).await?;
                        return Ok(());
                    }
                    if guilds.len() > 1 {
                        let mut names = vec![];
                        for g in &guilds {
                            names.push(format!("`{}`", b.vector.community_name(g).await));
                        }
                        ctx.send(format!(
                            "You are banned in more than one community: {}.\nSay which: `!appeal <community name>`",
                            names.join(", ")
                        ))
                        .await?;
                        return Ok(());
                    }
                    if let Some(problem) = begin(b, &guilds[0], &uid, &ctx.msg.chat_id).await? {
                        ctx.send(fail(problem)).await?;
                    }
                    Ok(())
                }),
            Command::new("appealvote")
                .usage("<appeal_id> <choice>")
                .help("Vote on an appeal without reactions: `!appealvote 3 yes` or `no`.")
                .run(|ctx: Ctx| async move {
                    let Some(gid) = ctx.guild().map(String::from) else {
                        ctx.send(fail("Vote inside the community.")).await?;
                        return Ok(());
                    };
                    let id = ctx.int(0, "appeal_id")?;
                    let choice = ctx.need(1, "choice")?.to_lowercase();
                    if !can_vote(&ctx.bot, &gid, ctx.author()) {
                        ctx.send(fail("You need the Ban Members permission to vote on appeals.")).await?;
                        return Ok(());
                    }
                    let a = match ctx.bot.stores.appeals.get(id).await? {
                        Some(a) if a.guild_id == gid && a.status == "pending" => a,
                        _ => {
                            ctx.send(fail("No open appeal with that number.")).await?;
                            return Ok(());
                        }
                    };
                    if !["yes", "no", "approve", "deny"].contains(&choice.as_str()) {
                        ctx.send(fail("Say `yes` or `no`.")).await?;
                        return Ok(());
                    }
                    let (yes, no) = vote(&ctx.bot, &a, ctx.author(), choice == "yes" || choice == "approve").await?;
                    ctx.send(ok(format!("Vote counted. Appeal #{}: {yes} for, {no} against.", a.id))).await?;
                    Ok(())
                }),
            Command::new("appeals").help("Open appeals and their votes.").run(|ctx: Ctx| async move {
                let gid = match ctx.guild() {
                    Some(g) if can_vote(&ctx.bot, g, ctx.author()) => g.to_string(),
                    _ => {
                        ctx.send(fail("Staff with Ban Members only.")).await?;
                        return Ok(());
                    }
                };
                let rows = ctx.bot.stores.appeals.pending(&gid).await?;
                if rows.is_empty() {
                    ctx.send(ok("No open appeals.")).await?;
                    return Ok(());
                }
                let need = ctx.bot.config().i64("appeals.votes_needed", 2);
                let mut lines = vec![];
                for a in &rows {
                    let (y, n) = ctx.bot.stores.appeals.tally(a.id).await?;
                    lines.push(format!("`#{}` {}: {y} for, {n} against (need {need})", a.id, short(&a.user_id)));
                }
                ctx.embed(&Embed::new(format!("Open appeals ({})", rows.len())).description(lines.join("\n"))).await?;
                Ok(())
            }),
        ]
    }

    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let r = match event {
            // banned, by Vectiq or by hand: invite them to appeal without them having to ask
            Event::MemberBanned { community_id, npub, .. } => {
                if *npub == bot.vector.npub() || !bot.serves(community_id).await {
                    return;
                }
                match begin(bot, community_id, npub, npub).await {
                    Ok(_) => Ok(()),
                    Err(e) => {
                        tracing::debug!("couldn't invite {} to appeal: {e:#}", short(npub));
                        Ok(())
                    }
                }
            }
            Event::Message(m) if m.is_dm() && !m.mine && m.author != bot.vector.npub() => answer(bot, m).await,
            Event::Reaction { community_id: Some(gid), message_id, emoji, by, .. } if emoji == YES || emoji == NO => {
                if *by == bot.vector.npub() {
                    return;
                }
                match bot.stores.appeals.by_message(message_id).await {
                    Ok(Some(a)) if can_vote(bot, gid, by) => vote(bot, &a, by, emoji == YES).await.map(|_| ()),
                    _ => Ok(()),
                }
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            tracing::warn!("appeals: {e:#}");
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Appeals)
}
