//! A per-community currency: daily and work rewards, a bank, a shop and a rich list (Python `cogs/economy.py`).

use std::sync::Arc;

use async_trait::async_trait;
use rand::seq::SliceRandom;

use crate::bot::Bot;
use crate::db::{i, s};
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::render::commas;
use crate::stores::fun::Money;
use crate::util::format_duration;
use crate::vector::perm;

const ONLY: &str = "The economy works inside a community.";

pub struct Economy;

fn sym(bot: &Bot) -> String {
    bot.config().str("economy.currency_symbol", "🪙")
}
fn start(bot: &Bot) -> i64 {
    bot.config().i64("economy.start_balance", 0)
}
pub fn fmt(bot: &Bot, n: i64) -> String {
    format!("{} {}", sym(bot), commas(n))
}
fn e(bot: &Bot, key: &str, d: i64) -> i64 {
    bot.config().i64(&format!("economy.{key}"), d)
}
fn cmd(name: &'static str) -> Command {
    Command::new(name).guild_only_with(ONLY)
}

#[async_trait]
impl Module for Economy {
    fn id(&self) -> &'static str {
        "economy"
    }
    fn title(&self) -> &'static str {
        "Economy"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            cmd("balance").alias("bal").alias("wallet").usage("[member]").help("Cash and bank.").run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let who =
                        if ctx.arg(0).is_some() { ctx.member(0, "member").await? } else { ctx.author().to_string() };
                    let w = ctx.bot.stores.economy.wallet(&g, &who, start(&ctx.bot)).await?;
                    let b = &ctx.bot;
                    let card = Embed::new(format!("{}'s wallet", b.name_of(&who).await))
                        .field("Cash", fmt(b, w.balance), true)
                        .field("Bank", fmt(b, w.bank), true)
                        .field("Net worth", fmt(b, w.total()), true);
                    ctx.embed(&card).await?;
                    Ok(())
                },
            ),
            cmd("daily").help("Claim your daily reward; consecutive days pay more.").run(|ctx: Ctx| async move {
                let (g, b) = (ctx.gid()?, ctx.bot.clone());
                let r = b
                    .stores
                    .economy
                    .claim_daily(
                        &g,
                        ctx.author(),
                        e(&b, "daily_amount", 100),
                        e(&b, "daily_streak_bonus", 10),
                        e(&b, "daily_streak_cap", 7),
                        start(&b),
                    )
                    .await?;
                match r {
                    Err(wait) => ctx.send(format!("⏳ Come back in {}.", format_duration(wait))).await?,
                    Ok((paid, streak)) => {
                        ctx.send(ok(format!("You claimed {}. Streak: **{streak}** day(s).", fmt(&b, paid)))).await?
                    }
                };
                Ok(())
            }),
            cmd("work").help("Earn some coins (has a cooldown).").run(|ctx: Ctx| async move {
                let (g, b) = (ctx.gid()?, ctx.bot.clone());
                let r = b
                    .stores
                    .economy
                    .claim_work(
                        &g,
                        ctx.author(),
                        e(&b, "work_min", 20),
                        e(&b, "work_max", 80),
                        e(&b, "work_cooldown_minutes", 60) * 60,
                        start(&b),
                    )
                    .await?;
                match r {
                    Err(wait) => {
                        ctx.send(format!("⏳ You're tired. Try again in {}.", format_duration(wait))).await?;
                    }
                    Ok(paid) => {
                        let jobs = [
                            "fixed a relay",
                            "reviewed a pull request",
                            "debugged a mini app",
                            "moderated a busy channel",
                            "delivered a pizza by sled",
                        ];
                        let job = jobs.choose(&mut rand::thread_rng()).copied().unwrap_or(jobs[0]);
                        ctx.send(ok(format!("You {job} and earned {}.", fmt(&b, paid)))).await?;
                    }
                }
                Ok(())
            }),
            cmd("pay").alias("give").usage("<member> <amount>").help("Send coins to someone.").run(
                |ctx: Ctx| async move {
                    let (g, b) = (ctx.gid()?, ctx.bot.clone());
                    let who = ctx.member(0, "member").await?;
                    let n = ctx.int(1, "amount")?;
                    if who == b.vector.npub() || who == ctx.author() || n <= 0 {
                        ctx.send(fail("Pick another member and a positive amount.")).await?;
                        return Ok(());
                    }
                    match b.stores.economy.transfer(&g, ctx.author(), &who, n, start(&b)).await? {
                        Ok(()) => ctx.send(ok(format!("Sent {} to {}.", fmt(&b, n), b.name_of(&who).await))).await?,
                        Err(Money::Short(_, have)) => {
                            ctx.send(fail(format!("You only have {}.", fmt(&b, have)))).await?
                        }
                        Err(_) => ctx.send(fail("Pick another member and a positive amount.")).await?,
                    };
                    Ok(())
                },
            ),
            cmd("deposit").alias("dep").usage("<amount>").help("Move cash into the bank.").run(|ctx: Ctx| async move {
                let (g, n) = (ctx.gid()?, ctx.int(0, "amount")?);
                match ctx.bot.stores.economy.move_money(&g, ctx.author(), n, true).await? {
                    Ok(()) => ctx.send(ok(format!("Deposited {}.", fmt(&ctx.bot, n)))).await?,
                    Err(_) => ctx.send(fail("Not enough cash for that.")).await?,
                };
                Ok(())
            }),
            cmd("withdraw").usage("<amount>").help("Take cash out of the bank.").run(|ctx: Ctx| async move {
                let (g, n) = (ctx.gid()?, ctx.int(0, "amount")?);
                match ctx.bot.stores.economy.move_money(&g, ctx.author(), n, false).await? {
                    Ok(()) => ctx.send(ok(format!("Withdrew {}.", fmt(&ctx.bot, n)))).await?,
                    Err(_) => ctx.send(fail("Not enough in the bank for that.")).await?,
                };
                Ok(())
            }),
            cmd("richest").alias("rich").help("The wealthiest members.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let rows = ctx.bot.stores.economy.leaderboard(&g, 10).await?;
                if rows.is_empty() {
                    ctx.send("Nobody has any coins yet. Try `daily`!").await?;
                    return Ok(());
                }
                let mut lines = vec![];
                for (n, w) in rows.iter().enumerate() {
                    lines.push(format!(
                        "`{:>2}.` {}: {}",
                        n + 1,
                        ctx.bot.name_of(&w.user_id).await,
                        fmt(&ctx.bot, w.total())
                    ));
                }
                ctx.embed(&Embed::new("Richest members").description(lines.join("\n"))).await?;
                Ok(())
            }),
            cmd("transactions").alias("txs").help("Your last few transactions.").run(|ctx: Ctx| async move {
                let rows = ctx.bot.stores.economy.history(&ctx.gid()?, ctx.author(), 10).await?;
                let lines: Vec<String> =
                    rows.iter().map(|r| format!("`{:+}` {}", i(r, "amount"), s(r, "reason"))).collect();
                ctx.embed(&Embed::new("Your transactions").description(if lines.is_empty() {
                    "Nothing yet.".into()
                } else {
                    lines.join("\n")
                }))
                .await?;
                Ok(())
            }),
            cmd("addmoney")
                .usage("<member> <amount>")
                .help("Admin: give (or take, negative) coins.")
                .perm(perm::ADMINISTRATOR)
                .run(|ctx: Ctx| async move {
                    let (g, b) = (ctx.gid()?, ctx.bot.clone());
                    let who = ctx.member(0, "member").await?;
                    let n = ctx.int(1, "amount")?;
                    match b.stores.economy.adjust(&g, &who, n, &format!("admin {}", ctx.author()), start(&b)).await? {
                        Ok(now) => {
                            ctx.send(ok(format!("{} now has {} in cash.", b.name_of(&who).await, fmt(&b, now)))).await?
                        }
                        Err(_) => ctx.send(fail("They don't have that much.")).await?,
                    };
                    Ok(())
                }),
            cmd("shop")
                .help("See what is for sale. Buy with `buy <item>`.")
                .run(|ctx: Ctx| async move {
                    let items = ctx.bot.stores.economy.shop(&ctx.gid()?).await?;
                    if items.is_empty() {
                        ctx.send("The shop is empty. Admins: `shop add <price> <name> | <description>`").await?;
                        return Ok(());
                    }
                    let lines: Vec<String> = items
                        .iter()
                        .map(|it| {
                            let stock = it.stock.map(|s| format!(" · {s} left")).unwrap_or_default();
                            let desc = if it.description.is_empty() {
                                String::new()
                            } else {
                                format!("\n  {}", it.description)
                            };
                            format!("**{}** · {}{stock}{desc}", it.name, fmt(&ctx.bot, it.price))
                        })
                        .collect();
                    ctx.embed(&Embed::new("Shop").description(lines.join("\n"))).await?;
                    Ok(())
                })
                .sub(
                    Command::new("add")
                        .usage("<price> <spec>")
                        .help("`shop add 500 VIP | Gold name colour` (add `role:<name>` to grant a role)")
                        .perm(perm::ADMINISTRATOR)
                        .run(|ctx: Ctx| async move {
                            let (g, b) = (ctx.gid()?, ctx.bot.clone());
                            let price = ctx.int(0, "price")?;
                            let spec = ctx.rest(1);
                            let (name, desc) = spec
                                .split_once('|')
                                .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
                                .unwrap_or((spec.trim().to_string(), String::new()));
                            let (desc, role_id) = match desc.split_once("role:") {
                                Some((d, r)) => (d.trim().to_string(), Some(b.ensure_role(&g, r.trim()).await?.id)),
                                None => (desc, None),
                            };
                            if price <= 0 || name.is_empty() {
                                ctx.send(fail("Give a positive price and a name.")).await?;
                                return Ok(());
                            }
                            if b.stores
                                .economy
                                .add_item(&g, &name, price, &desc, role_id.as_deref(), None)
                                .await
                                .is_err()
                            {
                                ctx.send(fail("An item with that name already exists.")).await?;
                                return Ok(());
                            }
                            ctx.send(ok(format!("Added **{name}** for {}.", fmt(&b, price)))).await?;
                            Ok(())
                        }),
                )
                .sub(
                    Command::new("remove")
                        .usage("<name>")
                        .help("Take an item out of the shop.")
                        .perm(perm::ADMINISTRATOR)
                        .run(|ctx: Ctx| async move {
                            let done = ctx.bot.stores.economy.remove_item(&ctx.gid()?, &ctx.rest(0)).await?;
                            ctx.send(if done { ok("Removed.") } else { fail("No such item.") }).await?;
                            Ok(())
                        }),
                ),
            cmd("buy").usage("<item>").help("Buy something from the shop.").run(|ctx: Ctx| async move {
                let (g, b) = (ctx.gid()?, ctx.bot.clone());
                let name = ctx.rest(0);
                if name.is_empty() {
                    return Err(crate::framework::usage("item is a required argument that is missing."));
                }
                match b.stores.economy.buy(&g, ctx.author(), &name, start(&b)).await? {
                    Err(Money::NoSuchItem) | Err(Money::Invalid) => ctx.send(fail("No such item.")).await?,
                    Err(Money::SoldOut) => ctx.send(fail("That is sold out.")).await?,
                    Err(Money::Short(need, have)) => {
                        ctx.send(fail(format!("You need {} but have {}.", fmt(&b, need), fmt(&b, have)))).await?
                    }
                    Ok(it) => {
                        if let Some(r) = &it.role_id {
                            let _ = b.vector.add_role(&g, ctx.author(), r).await;
                        }
                        ctx.send(ok(format!("You bought **{}** for {}.", it.name, fmt(&b, it.price)))).await?
                    }
                };
                Ok(())
            }),
            cmd("inventory").alias("inv").help("What you own.").run(|ctx: Ctx| async move {
                let rows = ctx.bot.stores.economy.inventory(&ctx.gid()?, ctx.author()).await?;
                let lines: Vec<String> = rows.iter().map(|(n, q)| format!("{q}× {n}")).collect();
                ctx.embed(&Embed::new("Inventory").description(if lines.is_empty() {
                    "Empty.".into()
                } else {
                    lines.join("\n")
                }))
                .await?;
                Ok(())
            }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        let reward = bot.config().i64("economy.message_reward", 0);
        let Some(g) = m.community_id.as_deref() else { return };
        if reward == 0
            || m.mine
            || m.author == bot.vector.npub()
            || m.text.starts_with(&bot.config().prefix())
            || !bot.serves(g).await
        {
            return;
        }
        let _ = bot.stores.economy.adjust(g, &m.author, reward, "chat", start(bot)).await;
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Economy)
}
