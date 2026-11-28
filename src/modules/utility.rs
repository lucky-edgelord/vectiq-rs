//! Info commands, polls and community analytics (Python `cogs/utility.py`).

use std::sync::Arc;

use async_trait::async_trait;

use crate::bot::Bot;
use crate::db::{i, s};
use crate::embed::{fail, short, Embed};
use crate::framework::{Command, Ctx, Event, Module};

pub const NUMBERS: [&str; 9] = ["1️⃣", "2️⃣", "3️⃣", "4️⃣", "5️⃣", "6️⃣", "7️⃣", "8️⃣", "9️⃣"];

pub struct Utility;

#[async_trait]
impl Module for Utility {
    fn id(&self) -> &'static str {
        "utility"
    }
    fn title(&self) -> &'static str {
        "Utility"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("userinfo").alias("whois").usage("[member]").help("About a member.").guild_only().run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let who =
                        if ctx.arg(0).is_some() { ctx.member(0, "member").await? } else { ctx.author().to_string() };
                    let all = ctx.bot.vector.roles(&g).await;
                    let mine = ctx.bot.vector.member_roles(&g, &who).await;
                    let names: Vec<String> =
                        all.iter().filter(|r| mine.contains(&r.id)).map(|r| r.name.clone()).collect();
                    let e = Embed::new(ctx.bot.name_of(&who).await)
                        .field("ID", short(&who), true)
                        .field("Bot", if who == ctx.bot.vector.npub() { "yes" } else { "no" }, true)
                        .field("Roles", if names.is_empty() { "none".into() } else { names.join(", ") }, false);
                    ctx.embed(&e).await?;
                    Ok(())
                },
            ),
            Command::new("communityinfo")
                .alias("serverinfo")
                .alias("community")
                .help("About this community.")
                .guild_only()
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let v = &ctx.bot.vector;
                    let e = Embed::new(v.community_name(&g).await)
                        .field("Members", v.members(&g).await.len().to_string(), true)
                        .field("Channels", v.channels(&g).await.len().to_string(), true)
                        .field("Roles", v.roles(&g).await.len().to_string(), true)
                        .field("ID", format!("`{g}`"), false);
                    ctx.embed(&e).await?;
                    Ok(())
                }),
            Command::new("poll")
                .usage("<spec>")
                .help("`poll Best colour? | Red | Green | Blue` (up to 9 options).")
                .guild_only()
                .run(|ctx: Ctx| async move {
                    let spec = ctx.rest(0);
                    let parts: Vec<String> = spec.split('|').map(|p| p.trim().to_string()).collect();
                    let (q, opts) = parts.split_first().map(|(q, o)| (q.clone(), o.to_vec())).unwrap_or_default();
                    if q.is_empty() || !(2..=9).contains(&opts.len()) {
                        ctx.send(fail("A question and 2 to 9 options, separated by |.")).await?;
                        return Ok(());
                    }
                    let lines: Vec<String> =
                        opts.iter().enumerate().map(|(i, o)| format!("{} {o}", NUMBERS[i])).collect();
                    let id = ctx.embed(&Embed::new(format!("📊 {q}")).description(lines.join("\n"))).await?;
                    for n in NUMBERS.iter().take(opts.len()) {
                        ctx.bot.vector.react(&ctx.msg.chat_id, &id, n).await?;
                    }
                    Ok(())
                }),
            Command::new("analytics")
                .alias("activity")
                .usage("[days=7]")
                .help("Messages, joins and leaves per day, and the busiest channels.")
                .guild_only()
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let days = if ctx.arg(0).is_some() { ctx.int(0, "days")? } else { 7 }.clamp(1, 30);
                    let rows = ctx.bot.stores.activity.daily(&g, days).await?;
                    if rows.is_empty() {
                        ctx.send("No activity recorded yet.").await?;
                        return Ok(());
                    }
                    let chans = ctx.bot.vector.channels(&g).await;
                    let mut busiest = vec![];
                    for r in ctx.bot.stores.activity.top_channels(&g, 5).await? {
                        let id = s(&r, "channel_id");
                        let name =
                            chans.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_else(|| short(&id));
                        busiest.push(format!("#{name}: {}", i(&r, "m")));
                    }
                    let peak = rows.iter().map(|r| i(r, "m")).max().unwrap_or(0).max(1);
                    let lines: Vec<String> = rows
                        .iter()
                        .rev()
                        .map(|r| {
                            let m = i(r, "m");
                            let blocks = ((10.0 * m as f64 / peak as f64).round() as usize).max(1);
                            format!("`{}` {} {m} msgs (+{}/-{})", s(r, "day"), "▇".repeat(blocks), i(r, "j"), i(r, "l"))
                        })
                        .collect();
                    let e = Embed::new(format!("Activity: last {} day(s)", rows.len()))
                        .description(lines.join("\n"))
                        .field(
                            "Busiest channels",
                            if busiest.is_empty() { "-".into() } else { busiest.join("\n") },
                            false,
                        );
                    ctx.embed(&e).await?;
                    Ok(())
                }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Event::Message(m) = event {
            if let Some(g) = m.community_id.as_deref() {
                if !m.mine && m.author != bot.vector.npub() && bot.serves(g).await {
                    let _ = bot.stores.activity.bump(g, &m.chat_id, 1, 0, 0).await;
                }
            }
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Utility)
}
