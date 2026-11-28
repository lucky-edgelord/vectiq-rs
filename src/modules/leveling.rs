//! XP for chatting, rank cards, a leaderboard picture and role rewards (Python `cogs/leveling.py`).

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::render::cards::{self, Entry};
use crate::stores::fun::{xp_for_level, Rank};
use crate::util::mention;
use crate::vector::perm;

const ONLY: &str = "Leveling works inside a community.";

pub struct Leveling;

pub fn bar(done: i64, total: i64, width: usize) -> String {
    let filled = if total <= 0 { 0 } else { ((width as f64 * done as f64 / total as f64).round() as usize).min(width) };
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

/// Roles come from `!levelreward` (the database) and from `leveling.rewards` in config.yaml.
async fn grant_rewards(bot: &Bot, gid: &str, npub: &str, level: i64) {
    let mut wanted: std::collections::BTreeMap<i64, String> = match bot.config().get("leveling.rewards") {
        Some(Value::Object(m)) => m
            .iter()
            .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))))
            .collect(),
        _ => Default::default(),
    };
    for (l, r) in bot.stores.levels.rewards(gid).await.unwrap_or_default() {
        wanted.insert(l, r);
    }
    let have = bot.vector.member_roles(gid, npub).await;
    for (lvl, reference) in wanted {
        if lvl > level {
            break;
        }
        let role = match bot.find_role(gid, &reference).await {
            Some(r) => r,
            None if !reference.chars().all(char::is_alphanumeric) => continue, // a stale id, not a name to create
            None => match bot.ensure_role(gid, &reference).await {
                Ok(r) => r,
                Err(_) => continue, // never lose the level-up over a role problem
            },
        };
        if !have.contains(&role.id) {
            let _ = bot.vector.add_role(gid, npub, &role.id).await;
        }
    }
}

async fn entry(bot: &Bot, r: &Rank) -> Entry {
    Entry {
        position: r.position,
        name: bot.name_of(&r.user_id).await,
        level: r.level,
        xp: r.xp,
        into: r.into_level(),
        span: r.level_span(),
        messages: r.messages,
        avatar: bot.vector.avatar(&r.user_id).await,
        ident: r.user_id.clone(),
    }
}

fn cmd(name: &'static str) -> Command {
    Command::new(name).guild_only_with(ONLY)
}

#[async_trait]
impl Module for Leveling {
    fn id(&self) -> &'static str {
        "leveling"
    }
    fn title(&self) -> &'static str {
        "Leveling"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            cmd("rank")
                .alias("level")
                .alias("xp")
                .usage("[member]")
                .help("Your level card: XP, rank and progress.")
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let who =
                        if ctx.arg(0).is_some() { ctx.member(0, "member").await? } else { ctx.author().to_string() };
                    let r = ctx.bot.stores.levels.rank(&g, &who).await?;
                    let community = ctx.bot.vector.community_name(&g).await;
                    let name = ctx.bot.name_of(&who).await;
                    if ctx.bot.config().bool("leveling.cards", true) {
                        let e = entry(&ctx.bot, &r).await;
                        let comm = community.clone();
                        match tokio::task::spawn_blocking(move || cards::rank(&e, &comm)).await? {
                            Ok(png) => {
                                let card = Embed::new(&name)
                                    .description(format!(
                                        "Level **{}** · rank **#{}** · {} XP",
                                        r.level,
                                        r.position,
                                        crate::render::commas(r.xp)
                                    ))
                                    .footer(&community)
                                    .now();
                                ctx.embed_with_file(&card, png, "rank.png").await?;
                                return Ok(());
                            }
                            Err(e) => tracing::error!("could not render rank.png: {e:#}"),
                        }
                    }
                    let e = Embed::new(format!("{name}: level {}", r.level))
                        .description(format!(
                            "`{}` {}/{} XP",
                            bar(r.into_level(), r.level_span(), 14),
                            r.into_level(),
                            r.level_span()
                        ))
                        .field("Rank", format!("#{}", r.position), true)
                        .field("Total XP", r.xp.to_string(), true)
                        .field("Messages", r.messages.to_string(), true);
                    ctx.embed(&e).await?;
                    Ok(())
                }),
            cmd("leaderboard")
                .alias("lb")
                .alias("top")
                .usage("[page=1]")
                .help("The most active members, as an image.")
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let page = if ctx.arg(0).is_some() { ctx.int(0, "page")? } else { 1 }.max(1);
                    let rows = ctx.bot.stores.levels.leaderboard(&g, 8, (page - 1) * 8).await?;
                    if rows.is_empty() {
                        ctx.send("Nobody has any XP yet. Start chatting!").await?;
                        return Ok(());
                    }
                    let mut entries = vec![];
                    for r in &rows {
                        entries.push(entry(&ctx.bot, r).await);
                    }
                    let total = ctx.bot.stores.levels.count(&g).await?;
                    let community = ctx.bot.vector.community_name(&g).await;
                    if ctx.bot.config().bool("leveling.cards", true) {
                        let (es, comm) = (entries.clone(), community.clone());
                        match tokio::task::spawn_blocking(move || cards::leaderboard(&es, &comm, page)).await? {
                            Ok(png) => {
                                let more = if total > page * 8 {
                                    format!(" · `{}leaderboard {}` for more", ctx.p(), page + 1)
                                } else {
                                    String::new()
                                };
                                let card = Embed::new("🏆 Leaderboard")
                                    .description(format!("The most active members of **{community}**, by XP."))
                                    .footer(format!("Page {page}{more}"))
                                    .now();
                                ctx.embed_with_file(&card, png, "leaderboard.png").await?;
                                return Ok(());
                            }
                            Err(e) => tracing::error!("could not render leaderboard.png: {e:#}"),
                        }
                    }
                    let lines: Vec<String> = entries
                        .iter()
                        .map(|e| format!("`{:>2}.` {}: level {} · {} XP", e.position, e.name, e.level, e.xp))
                        .collect();
                    ctx.embed(&Embed::new("Leaderboard").description(lines.join("\n")).footer(format!("page {page}")))
                        .await?;
                    Ok(())
                }),
            cmd("givexp")
                .usage("<member> <amount>")
                .help("Add (or remove, with a negative number) XP.")
                .perm(perm::MANAGE_ROLES)
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    let n = ctx.int(1, "amount")?;
                    let r = ctx.bot.stores.levels.add_xp(&g, &who, n).await?;
                    ctx.send(ok(format!("{} now has {} XP (level {}).", ctx.bot.name_of(&who).await, r.xp, r.level)))
                        .await?;
                    Ok(())
                }),
            cmd("resetxp").usage("<member>").help("Wipe a member's XP.").perm(perm::MANAGE_ROLES).run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let who = ctx.member(0, "member").await?;
                    ctx.bot.stores.levels.reset(&g, &who).await?;
                    ctx.send(ok(format!("Reset {}.", ctx.bot.name_of(&who).await))).await?;
                    Ok(())
                },
            ),
            cmd("levelreward")
                .help("Roles granted at a level.")
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let roles = ctx.bot.vector.roles(&g).await;
                    let lines: Vec<String> = ctx
                        .bot
                        .stores
                        .levels
                        .rewards(&g)
                        .await?
                        .into_iter()
                        .map(|(l, id)| {
                            format!(
                                "level {l}: {}",
                                roles.iter().find(|r| r.id == id).map(|r| r.name.clone()).unwrap_or(id)
                            )
                        })
                        .collect();
                    ctx.send(if lines.is_empty() {
                        "No role rewards yet. `levelreward add <level> <role>`".to_string()
                    } else {
                        lines.join("\n")
                    })
                    .await?;
                    Ok(())
                })
                .sub(
                    Command::new("add")
                        .usage("<level> <role>")
                        .help("Grant a role at a level.")
                        .perm(perm::MANAGE_ROLES)
                        .run(|ctx: Ctx| async move {
                            let g = ctx.gid()?;
                            let level = ctx.int(0, "level")?;
                            let name = ctx.rest(1);
                            if name.is_empty() {
                                return Err(crate::framework::usage("role is a required argument that is missing."));
                            }
                            let role = ctx.bot.ensure_role(&g, &name).await?;
                            ctx.bot.stores.levels.set_reward(&g, level, &role.id).await?;
                            ctx.send(ok(format!("Level {level} now grants **{}**.", role.name))).await?;
                            Ok(())
                        }),
                )
                .sub(
                    Command::new("remove")
                        .usage("<level>")
                        .help("Stop granting a role at a level.")
                        .perm(perm::MANAGE_ROLES)
                        .run(|ctx: Ctx| async move {
                            let done = ctx.bot.stores.levels.remove_reward(&ctx.gid()?, ctx.int(0, "level")?).await?;
                            ctx.send(if done { ok("Removed.") } else { fail("No reward at that level.") }).await?;
                            Ok(())
                        }),
                ),
            cmd("levelcurve").help("XP needed for the next few levels.").run(|ctx: Ctx| async move {
                let lines: Vec<String> =
                    [1, 5, 10, 20, 30, 50].iter().map(|n| format!("level {n}: {} XP", xp_for_level(*n))).collect();
                ctx.send(lines.join("\n")).await?;
                Ok(())
            }),
        ]
    }

    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        let Some(g) = m.community_id.as_deref() else { return };
        if m.mine || m.author == bot.vector.npub() || !bot.serves(g).await || m.text.starts_with(&bot.config().prefix())
        {
            return;
        }
        let (skip, xp_min, xp_max, cooldown, announce, where_) = {
            let c = bot.config();
            let skip: Vec<String> =
                c.list("leveling.no_xp_channels").iter().map(|x| x.trim_start_matches('#').to_lowercase()).collect();
            (
                skip,
                c.i64("leveling.xp_min", 15),
                c.i64("leveling.xp_max", 25),
                c.f64("leveling.cooldown_seconds", 60.0),
                c.bool("leveling.announce", true),
                c.str("leveling.announce_channel", ""),
            )
        };
        if skip.contains(&m.chat_id.to_lowercase()) {
            return;
        }
        if !skip.is_empty() {
            let name = bot
                .vector
                .channels(g)
                .await
                .into_iter()
                .find(|c| c.id == m.chat_id)
                .map(|c| c.name.to_lowercase())
                .unwrap_or_default();
            if skip.contains(&name) {
                return;
            }
        }
        let Ok(Some((rank, true))) = bot.stores.levels.award(g, &m.author, xp_min, xp_max, cooldown).await else {
            return;
        };
        bot.emit(g, "levels", "Level up", &format!("{} reached level {}", bot.name_of(&m.author).await, rank.level));
        grant_rewards(bot, g, &m.author, rank.level).await;
        if announce {
            let to = bot.find_channel(g, &where_).await.map(|c| c.id).unwrap_or_else(|| m.chat_id.clone());
            let _ = bot.vector.send(&to, &format!("🎉 {} reached **level {}**!", mention(&m.author), rank.level)).await;
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Leveling)
}

#[cfg(test)]
mod tests {
    #[test]
    fn bars() {
        assert_eq!(super::bar(0, 10, 4), "░░░░");
        assert_eq!(super::bar(5, 10, 4), "██░░");
        assert_eq!(super::bar(3, 0, 4), "░░░░");
    }
}
