//! Warnings, timeouts, kicks, bans, softbans, tempbans, cleanup, lock and slowmode (Python `cogs/moderation.py`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::bot::Bot;
use crate::embed::{fail, ok, short, table, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::stores::moderation::Case;
use crate::util::{format_duration, now, parse_duration};
use crate::vector::perm;

const ONLY_IN_COMMUNITY: &str = "Moderation commands only work inside a community.";

#[derive(Default)]
pub struct Moderation {
    /// (channel, author) -> when they last posted, for slowmode.
    last_post: Mutex<HashMap<(String, String), Instant>>,
}

/// Store a case and mirror it to hooks and the mod log. Used by commands, appeals and the dashboard.
pub async fn record(
    bot: &Bot,
    gid: &str,
    uid: &str,
    moderator: &str,
    action: &str,
    reason: &str,
    expires_at: Option<i64>,
) -> anyhow::Result<Case> {
    let case = bot.stores.cases.add(gid, uid, moderator, action, reason, expires_at).await?;
    let who = bot.name_of(uid).await;
    let shown = if reason.is_empty() { "no reason" } else { reason };
    bot.emit(gid, "mod", &format!("Case #{}", case.id), &format!("{who} · {action} · {shown}"));
    let log = bot.config().str("moderation.log_channel", "");
    if !log.is_empty() {
        let by = bot.name_of(moderator).await;
        let r = if reason.is_empty() { "none" } else { reason };
        bot.log_to(
            gid,
            &log,
            &format!("Case #{}: {action}", case.id),
            &format!("**User:** {who}\n**Moderator:** {by}\n**Reason:** {r}"),
        )
        .await;
    }
    Ok(case)
}

/// Lift a ban or a softban and close its cases. Shared by `!unban`, `!unbanall`, appeals and the dashboard.
pub async fn lift_ban(bot: &Bot, gid: &str, uid: &str, moderator: &str, reason: &str) -> anyhow::Result<Case> {
    let soft = bot.stores.softbans.remove(gid, uid).await?;
    if let Err(e) = bot.vector.unban(gid, uid).await {
        if !soft {
            return Err(e);
        }
    }
    for action in ["ban", "tempban"] {
        for c in bot.stores.cases.for_user(gid, uid, Some(action), true).await? {
            bot.stores.cases.deactivate(gid, c.id).await?;
        }
    }
    record(bot, gid, uid, moderator, "unban", reason, None).await
}

/// Take their roles and kick them; after `verification.softban_escalate` kicks it becomes a real ban.
pub async fn kick_on_sight(bot: &Bot, gid: &str, uid: &str, count: bool) -> &'static str {
    for role in bot.vector.member_roles(gid, uid).await {
        if let Err(e) = bot.vector.remove_role(gid, uid, &role).await {
            tracing::warn!("could not take roles from softbanned {}: {e:#}", short(uid));
        }
    }
    if let Err(e) = bot.vector.kick(gid, uid).await {
        tracing::warn!("could not kick softbanned {}: {e:#}", short(uid));
        return "failed";
    }
    if !count {
        return "kicked";
    }
    let kicks = bot.stores.softbans.add_kick(gid, uid).await.unwrap_or(0);
    let limit = bot.config().i64("verification.softban_escalate", 3);
    if limit > 0 && kicks >= limit {
        match bot.vector.ban(gid, uid).await {
            Ok(()) => {
                let text = format!("{} came back {kicks} times", bot.name_of(uid).await);
                bot.emit(gid, "mod", "Softban became a ban", &text);
                let log = bot.config().str("moderation.log_channel", "");
                if !log.is_empty() {
                    bot.log_to(gid, &log, "⛔ Softban became a ban", &text).await;
                }
                return "banned";
            }
            Err(e) => tracing::warn!("could not ban {}: {e:#}", short(uid)),
        }
    }
    "kicked"
}

/// Record a softban and kick right away (the first kick doesn't count towards escalation).
pub async fn softban(bot: &Bot, gid: &str, uid: &str, reason: &str, by: &str) -> anyhow::Result<&'static str> {
    bot.stores.softbans.add(gid, uid, reason, by).await?;
    bot.emit(gid, "mod", "Softbanned", &format!("{}: {reason}", bot.name_of(uid).await));
    Ok(kick_on_sight(bot, gid, uid, false).await)
}

/// Why `ctx.author` can't act on `target`, if they can't.
fn cant_act_on(ctx: &Ctx, gid: &str, target: &str) -> Option<&'static str> {
    if target == ctx.author() {
        return Some("You can't do that to yourself.");
    }
    if target == ctx.bot.vector.npub() {
        return Some("Nice try.");
    }
    if ctx.bot.vector.is_owner(gid, target) {
        return Some("You can't do that to the community owner.");
    }
    None
}

/// Apply `moderation.warn_action` when a member reaches the warning threshold.
async fn escalate(ctx: &Ctx, gid: &str, uid: &str, count: i64) -> anyhow::Result<()> {
    escalate_in(&ctx.bot, gid, &ctx.msg.chat_id, uid, count, ctx.author()).await
}

/// [`escalate`] for code without a command: link safety, image guard. The outcome is said in `chat`.
pub async fn escalate_in(b: &Bot, gid: &str, chat: &str, uid: &str, count: i64, by: &str) -> anyhow::Result<()> {
    let (limit, action, minutes) = {
        let c = b.config();
        (
            c.i64("moderation.warn_threshold", 3),
            c.str("moderation.warn_action", "none"),
            c.i64("moderation.warn_action_minutes", 60),
        )
    };
    if action == "none" || limit <= 0 || count < limit || count % limit != 0 {
        return Ok(());
    }
    let why = format!("{count} warnings");
    let done = match action.as_str() {
        "timeout" => match b.vector.timeout(gid, uid, (minutes * 60) as u64).await {
            Ok(()) => record(b, gid, uid, by, "timeout", &why, Some(now() + minutes * 60)).await.map(|_| ()),
            Err(e) => Err(e),
        },
        "kick" => match b.vector.kick(gid, uid).await {
            Ok(()) => record(b, gid, uid, by, "kick", &why, None).await.map(|_| ()),
            Err(e) => Err(e),
        },
        "ban" => match b.vector.ban(gid, uid).await {
            Ok(()) => record(b, gid, uid, by, "ban", &why, None).await.map(|_| ()),
            Err(e) => Err(e),
        },
        _ => return Ok(()),
    };
    let name = b.name_of(uid).await;
    match done {
        Ok(()) => b.vector.send(chat, &format!("⚠️ {name} reached {count} warnings: {action}.")).await?,
        Err(e) => b.vector.send(chat, &fail(format!("Could not {action} {name}: {e}"))).await?,
    };
    Ok(())
}

fn cmd(name: &'static str, bit: u64) -> Command {
    Command::new(name).guild_only_with(ONLY_IN_COMMUNITY).perm(bit)
}

fn reason_of(ctx: &Ctx, from: usize) -> String {
    ctx.rest(from)
}

#[async_trait]
impl Module for Moderation {
    fn id(&self) -> &'static str {
        "moderation"
    }
    fn title(&self) -> &'static str {
        "Moderation"
    }

    fn commands(&self) -> Vec<Command> {
        vec![
            cmd("warn", perm::MODERATE_MEMBERS)
                .usage("<member> [reason]")
                .help("Warn a member. Enough warnings trigger the action set in config.yaml.")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    if let Some(p) = cant_act_on(&ctx, &gid, &who) {
                        ctx.send(fail(p)).await?;
                        return Ok(());
                    }
                    let case = record(&ctx.bot, &gid, &who, ctx.author(), "warn", &reason_of(&ctx, 1), None).await?;
                    let count = ctx.bot.stores.cases.warnings(&gid, &who).await?.len() as i64;
                    let name = ctx.bot.name_of(&who).await;
                    ctx.send(ok(format!("Warned {name} (case #{}, warning {count}).", case.id))).await?;
                    escalate(&ctx, &gid, &who, count).await?;
                    Ok(())
                }),
            cmd("warnings", perm::MODERATE_MEMBERS)
                .alias("infractions")
                .usage("<member>")
                .help("List a member's active warnings.")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    let rows = ctx.bot.stores.cases.warnings(&gid, &who).await?;
                    let name = ctx.bot.name_of(&who).await;
                    if rows.is_empty() {
                        ctx.send(format!("{name} has no warnings.")).await?;
                        return Ok(());
                    }
                    let t = now();
                    let body: Vec<String> = rows
                        .iter()
                        .map(|c| {
                            let r = if c.reason.is_empty() { "no reason" } else { &c.reason };
                            format!("`#{}` {} ago · {r}", c.id, format_duration(t - c.created_at))
                        })
                        .collect();
                    ctx.embed(
                        &Embed::new(format!("Warnings for {name}"))
                            .description(body.join("\n"))
                            .footer(format!("{} active", rows.len())),
                    )
                    .await?;
                    Ok(())
                }),
            cmd("delwarn", perm::MODERATE_MEMBERS).usage("<case_id>").help("Remove one warning by case number.").run(
                |ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let id = ctx.int(0, "case_id")?;
                    match ctx.bot.stores.cases.get(&gid, id).await? {
                        Some(c) if c.action == "warn" => {
                            ctx.bot.stores.cases.deactivate(&gid, id).await?;
                            ctx.send(ok(format!("Removed warning #{id}."))).await?;
                        }
                        _ => {
                            ctx.send(fail("No warning with that case number.")).await?;
                        }
                    }
                    Ok(())
                },
            ),
            cmd("clearwarns", perm::MODERATE_MEMBERS).usage("<member>").help("Clear all of a member's warnings.").run(
                |ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    let n = ctx.bot.stores.cases.clear_warnings(&gid, &who).await?;
                    ctx.send(ok(format!("Cleared {n} warning(s) for {}.", ctx.bot.name_of(&who).await))).await?;
                    Ok(())
                },
            ),
            cmd("timeout", perm::MODERATE_MEMBERS)
                .alias("mute")
                .usage("<member> <duration> [reason]")
                .help("Time a member out: `timeout @user 30m spamming`.")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    if let Some(p) = cant_act_on(&ctx, &gid, &who) {
                        ctx.send(fail(p)).await?;
                        return Ok(());
                    }
                    let seconds = match parse_duration(&ctx.need(1, "duration")?) {
                        Ok(s) => s,
                        Err(e) => {
                            ctx.send(fail(e.0)).await?;
                            return Ok(());
                        }
                    };
                    let longest = ctx.bot.config().i64("moderation.mute_max_days", 28) * 86400;
                    if seconds > longest {
                        ctx.send(fail(format!("The longest timeout is {}.", format_duration(longest)))).await?;
                        return Ok(());
                    }
                    ctx.bot.vector.timeout(&gid, &who, seconds as u64).await?;
                    let case = record(
                        &ctx.bot,
                        &gid,
                        &who,
                        ctx.author(),
                        "timeout",
                        &reason_of(&ctx, 2),
                        Some(now() + seconds),
                    )
                    .await?;
                    let name = ctx.bot.name_of(&who).await;
                    ctx.send(ok(format!("{name} timed out for {} (case #{}).", format_duration(seconds), case.id)))
                        .await?;
                    Ok(())
                }),
            cmd("untimeout", perm::MODERATE_MEMBERS).alias("unmute").usage("<member>").help("Lift a timeout.").run(
                |ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    ctx.bot.vector.untimeout(&gid, &who).await?;
                    for c in ctx.bot.stores.cases.for_user(&gid, &who, Some("timeout"), true).await? {
                        ctx.bot.stores.cases.deactivate(&gid, c.id).await?;
                    }
                    ctx.send(ok(format!("Lifted the timeout on {}.", ctx.bot.name_of(&who).await))).await?;
                    Ok(())
                },
            ),
            cmd("kick", perm::KICK)
                .usage("<member> [reason]")
                .help("Remove a member (they can rejoin with an invite).")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    if let Some(p) = cant_act_on(&ctx, &gid, &who) {
                        ctx.send(fail(p)).await?;
                        return Ok(());
                    }
                    let name = ctx.bot.name_of(&who).await;
                    ctx.bot.vector.kick(&gid, &who).await?;
                    let case = record(&ctx.bot, &gid, &who, ctx.author(), "kick", &reason_of(&ctx, 1), None).await?;
                    ctx.send(ok(format!("Kicked {name} (case #{}).", case.id))).await?;
                    Ok(())
                }),
            cmd("ban", perm::BAN).usage("<member> [reason]").help("Ban a member.").run(|ctx: Ctx| async move {
                let gid = ctx.gid()?;
                let who = ctx.member(0, "member").await?;
                if let Some(p) = cant_act_on(&ctx, &gid, &who) {
                    ctx.send(fail(p)).await?;
                    return Ok(());
                }
                let name = ctx.bot.name_of(&who).await;
                ctx.bot.vector.ban(&gid, &who).await?;
                let case = record(&ctx.bot, &gid, &who, ctx.author(), "ban", &reason_of(&ctx, 1), None).await?;
                ctx.send(ok(format!("Banned {name} (case #{}).", case.id))).await?;
                Ok(())
            }),
            cmd("softban", perm::KICK)
                .usage("<member> [reason]")
                .help("Take their roles and kick them, and kick them again whenever they come back.")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    if let Some(p) = cant_act_on(&ctx, &gid, &who) {
                        ctx.send(fail(p)).await?;
                        return Ok(());
                    }
                    let name = ctx.bot.name_of(&who).await;
                    let reason = reason_of(&ctx, 1);
                    softban(&ctx.bot, &gid, &who, if reason.is_empty() { "softbanned" } else { &reason }, ctx.author())
                        .await?;
                    let case = record(&ctx.bot, &gid, &who, ctx.author(), "softban", &reason, None).await?;
                    let limit = ctx.bot.config().i64("verification.softban_escalate", 3);
                    let then = if limit > 0 {
                        format!(" After {limit} returns it becomes a real ban.")
                    } else {
                        String::new()
                    };
                    ctx.send(ok(format!("Softbanned {name} (case #{}).{then}", case.id))).await?;
                    Ok(())
                }),
            cmd("tempban", perm::BAN)
                .usage("<member> <duration> [reason]")
                .help("Ban for a while; Vectiq lifts it automatically.")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    if let Some(p) = cant_act_on(&ctx, &gid, &who) {
                        ctx.send(fail(p)).await?;
                        return Ok(());
                    }
                    let seconds = match parse_duration(&ctx.need(1, "duration")?) {
                        Ok(s) => s,
                        Err(e) => {
                            ctx.send(fail(e.0)).await?;
                            return Ok(());
                        }
                    };
                    let name = ctx.bot.name_of(&who).await;
                    ctx.bot.vector.ban(&gid, &who).await?;
                    let case = record(
                        &ctx.bot,
                        &gid,
                        &who,
                        ctx.author(),
                        "tempban",
                        &reason_of(&ctx, 2),
                        Some(now() + seconds),
                    )
                    .await?;
                    ctx.send(ok(format!("Banned {name} for {} (case #{}).", format_duration(seconds), case.id)))
                        .await?;
                    Ok(())
                }),
            cmd("unban", perm::BAN).usage("<user> [reason]").help("Lift a ban or a softban.").run(
                |ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.user(0, "user").await?;
                    lift_ban(&ctx.bot, &gid, &who, ctx.author(), &reason_of(&ctx, 1)).await?;
                    ctx.send(ok(format!("Unbanned {}.", ctx.bot.name_of(&who).await))).await?;
                    Ok(())
                },
            ),
            cmd("bans", perm::BAN).help("List who is banned, with the reason.").run(|ctx: Ctx| async move {
                let gid = ctx.gid()?;
                let banned = ctx.bot.vector.banned(&gid);
                if banned.is_empty() {
                    ctx.send(ok("Nobody is banned.")).await?;
                    return Ok(());
                }
                let mut rows = Vec::new();
                for uid in banned.iter().take(50) {
                    let reason = ctx
                        .bot
                        .stores
                        .cases
                        .for_user(&gid, uid, None, true)
                        .await?
                        .into_iter()
                        .find(|c| c.action == "ban" || c.action == "tempban")
                        .map(|c| c.reason)
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| "no reason".into());
                    rows.push(vec![ctx.bot.name_of(uid).await, short(&reason)]);
                }
                ctx.embed(
                    &Embed::new(format!("Bans ({})", rows.len()))
                        .description(table(&rows, None))
                        .footer("!unban <user> lifts one"),
                )
                .await?;
                Ok(())
            }),
            cmd("unbanall", perm::ADMINISTRATOR)
                .usage("[confirm]")
                .help("Lift every ban (type !unbanall confirm).")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    if !ctx.arg(0).is_some_and(|a| a.eq_ignore_ascii_case("confirm")) {
                        ctx.send(fail("This lifts every ban. Run `!unbanall confirm` to do it.")).await?;
                        return Ok(());
                    }
                    let users = ctx.bot.vector.banned(&gid);
                    let mut done = 0;
                    for u in &users {
                        match lift_ban(&ctx.bot, &gid, u, ctx.author(), "unbanall").await {
                            Ok(_) => done += 1,
                            Err(e) => tracing::warn!("unban failed for {}: {e:#}", short(u)),
                        }
                    }
                    ctx.send(ok(format!("Lifted {done} of {} bans.", users.len()))).await?;
                    Ok(())
                }),
            cmd("case", perm::MODERATE_MEMBERS).usage("<case_id>").help("Show one case.").run(|ctx: Ctx| async move {
                let gid = ctx.gid()?;
                let id = ctx.int(0, "case_id")?;
                let Some(c) = ctx.bot.stores.cases.get(&gid, id).await? else {
                    ctx.send(fail("No such case.")).await?;
                    return Ok(());
                };
                let e = Embed::new(format!("Case #{}: {}", c.id, c.action))
                    .description(if c.reason.is_empty() { "no reason given".to_string() } else { c.reason.clone() })
                    .field("User", short(&c.user_id), true)
                    .field("Moderator", short(&c.moderator), true)
                    .field("Active", if c.active { "yes" } else { "no" }, true);
                ctx.embed(&e).await?;
                Ok(())
            }),
            cmd("history", perm::MODERATE_MEMBERS).usage("<member>").help("Every case against a member.").run(
                |ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    let rows = ctx.bot.stores.cases.for_user(&gid, &who, None, false).await?;
                    let name = ctx.bot.name_of(&who).await;
                    if rows.is_empty() {
                        ctx.send(format!("{name} has a clean record.")).await?;
                        return Ok(());
                    }
                    let t: Vec<Vec<String>> = rows
                        .iter()
                        .take(15)
                        .map(|c| {
                            let r =
                                if c.reason.is_empty() { "-".to_string() } else { c.reason.chars().take(30).collect() };
                            vec![format!("#{}", c.id), c.action.clone(), r]
                        })
                        .collect();
                    ctx.embed(
                        &Embed::new(format!("History: {name}"))
                            .description(table(&t, Some(&["case", "action", "reason"]))),
                    )
                    .await?;
                    Ok(())
                },
            ),
            cmd("modlog", perm::MODERATE_MEMBERS).usage("[limit=10]").help("The latest cases in this community.").run(
                |ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let limit = if ctx.arg(0).is_some() { ctx.int(0, "limit")? } else { 10 };
                    let rows = ctx.bot.stores.cases.recent(&gid, limit.clamp(1, 25), None, 0).await?;
                    let body = if rows.is_empty() {
                        "Nothing yet.".to_string()
                    } else {
                        let t: Vec<Vec<String>> = rows
                            .iter()
                            .map(|c| vec![format!("#{}", c.id), c.action.clone(), short(&c.user_id)])
                            .collect();
                        table(&t, Some(&["case", "action", "user"]))
                    };
                    ctx.embed(&Embed::new("Recent cases").description(body)).await?;
                    Ok(())
                },
            ),
            cmd("purge", perm::MANAGE_MESSAGES)
                .alias("clear")
                .usage("<amount>")
                .help("Delete the last N messages here (max 100).")
                .run(|ctx: Ctx| async move {
                    let amount = ctx.int(0, "amount")?.clamp(1, 100) as usize;
                    let v = ctx.bot.vector.clone();
                    let mut removed = 0usize;
                    for (id, _) in v.history(&ctx.msg.chat_id, amount + 1).await {
                        if v.hide(&ctx.msg.chat_id, &id).await.is_ok() {
                            removed += 1;
                        }
                    }
                    let note = ctx.send(ok(format!("Cleared {} message(s).", removed.saturating_sub(1)))).await?;
                    let chat = ctx.msg.chat_id.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(8)).await;
                        let _ = v.delete(&chat, &note).await;
                    });
                    Ok(())
                }),
            cmd("lock", perm::MANAGE_CHANNELS).help("Stop everyone from sending messages in this channel.").run(
                |ctx: Ctx| async move {
                    ctx.bot.vector.set_read_only(&ctx.msg.chat_id, true).await?;
                    ctx.send("🔒 Channel locked.").await?;
                    Ok(())
                },
            ),
            cmd("unlock", perm::MANAGE_CHANNELS).help("Allow messages again.").run(|ctx: Ctx| async move {
                ctx.bot.vector.set_read_only(&ctx.msg.chat_id, false).await?;
                ctx.send("🔓 Channel unlocked.").await?;
                Ok(())
            }),
            cmd("slowmode", perm::MANAGE_CHANNELS)
                .usage("[seconds=0]")
                .help("Soft slowmode: Vectiq hides messages posted faster than this (0 turns it off).")
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let seconds = if ctx.arg(0).is_some() { ctx.int(0, "seconds")? } else { 0 }.clamp(0, 21600);
                    let key = format!("slowmode:{}", ctx.msg.chat_id);
                    if seconds > 0 {
                        ctx.bot.stores.settings.set(&gid, &key, &seconds.into()).await?;
                        ctx.send(ok(format!("Slowmode is {seconds}s in this channel."))).await?;
                    } else {
                        ctx.bot.stores.settings.unset(&gid, &key).await?;
                        ctx.send(ok("Slowmode is off.")).await?;
                    }
                    Ok(())
                }),
        ]
    }

    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        match event {
            Event::MemberJoin { community_id, npub, .. } => {
                if !bot.serves(community_id).await || bot.is_staff(community_id, npub) {
                    return;
                }
                if bot.stores.softbans.is_softbanned(community_id, npub).await.unwrap_or(false) {
                    kick_on_sight(bot, community_id, npub, true).await;
                }
            }
            Event::Message(m) => {
                let Some(gid) = m.community_id.as_deref() else { return };
                if m.mine || m.author == bot.vector.npub() || !bot.serves(gid).await {
                    return;
                }
                if !bot.is_staff(gid, &m.author)
                    && bot.stores.softbans.is_softbanned(gid, &m.author).await.unwrap_or(false)
                {
                    let _ = bot.vector.hide(&m.chat_id, &m.id).await; // joined while the bot was offline
                    kick_on_sight(bot, gid, &m.author, true).await;
                    return;
                }
                if bot.vector.can(gid, &m.author, perm::MANAGE_MESSAGES) || bot.vector.is_admin(gid, &m.author) {
                    return;
                }
                let delay = bot
                    .stores
                    .settings
                    .get(gid, &format!("slowmode:{}", m.chat_id))
                    .await
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if delay > 0 {
                    let key = (m.chat_id.clone(), m.author.clone());
                    let too_fast = {
                        let mut last = self.last_post.lock().unwrap();
                        let fast = last.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(delay as u64));
                        if !fast {
                            last.insert(key, Instant::now());
                        }
                        fast
                    };
                    if too_fast {
                        let _ = bot.vector.hide(&m.chat_id, &m.id).await;
                    }
                }
            }
            _ => {}
        }
    }

    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                expire(&bot).await;
            }
        });
    }
}

/// Lift temporary bans and close out finished timeouts.
pub async fn expire(bot: &Bot) {
    let Ok(due) = bot.stores.cases.due_expiries(now()).await else { return };
    for c in due {
        if c.action == "tempban" {
            if let Err(e) = bot.vector.unban(&c.guild_id, &c.user_id).await {
                tracing::warn!("tempban expiry failed for {}: {e:#}", short(&c.user_id));
            }
        }
        let _ = bot.stores.cases.deactivate(&c.guild_id, c.id).await;
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Moderation::default())
}
