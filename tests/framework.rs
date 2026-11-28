//! The command framework against the fake Vector: prefixes, checks, errors, help.

use std::sync::Arc;

use async_trait::async_trait;
use vectiq::framework::{usage, Command, Ctx, Module};
use vectiq::modules;
use vectiq::testing::{dm, rig, say, MEMBER, MOD, OWNER};
use vectiq::vector::perm;

struct Demo;

#[async_trait]
impl Module for Demo {
    fn id(&self) -> &'static str {
        "demo"
    }
    fn title(&self) -> &'static str {
        "Demo"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("zap").usage("<user> [reason]").help("Zap someone.").perm(perm::BAN).run(
                |ctx: Ctx| async move {
                    let who = ctx.need(0, "user")?;
                    ctx.send(format!("zapped {who} for {}", ctx.rest(1))).await?;
                    Ok(())
                },
            ),
            Command::new("secret").owner().run(|ctx: Ctx| async move {
                ctx.send("shh").await?;
                Ok(())
            }),
            Command::new("tickets").help("Tickets.").sub(Command::new("list").help("List them.").run(
                |ctx: Ctx| async move {
                    ctx.send(format!("page {}", ctx.arg(0).unwrap_or("1"))).await?;
                    Ok(())
                },
            )),
            Command::new("boom").run(|_ctx: Ctx| async move { Err(anyhow::anyhow!("kaput").into()) }),
            Command::new("picky").run(|_ctx: Ctx| async move { Err(usage("That's not a colour.")) }),
            Command::new("ping").run(|ctx: Ctx| async move {
                ctx.send("clash").await?;
                Ok(())
            }),
        ]
    }
}

fn with_demo() -> Vec<Arc<dyn Module>> {
    let mut m = modules::all();
    m.push(Arc::new(Demo));
    m
}

#[tokio::test]
async fn ping_and_prefix_rules() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, "!ping")).await;
    assert_eq!(fake.last(), "🏓 pong");
    for text in ["ping", "! ping", "!", "!nosuchcommand"] {
        fake.clear();
        bot.dispatch(say(MEMBER, text)).await;
        assert!(fake.texts().is_empty(), "{text:?} should be ignored");
    }
    // the bot never answers itself
    let mut mine = say("npubBot", "!ping");
    mine.mine = true;
    bot.dispatch(mine).await;
    assert!(fake.texts().is_empty());
}

#[tokio::test]
async fn permission_owner_and_dm_checks_reply_like_python() {
    let (bot, fake) = rig(with_demo(), "modules: {demo: true}").await;
    bot.dispatch(say(MEMBER, "!zap npubX spam")).await;
    assert_eq!(fake.last(), "❌ You are missing Ban Members permission(s) to run this command.");
    bot.dispatch(say(MOD, "!zap npubX spamming the chat")).await;
    assert_eq!(fake.last(), "zapped npubX for spamming the chat");
    bot.dispatch(say("npubGuildOwner", "!zap npubY")).await;
    assert_eq!(fake.last(), "zapped npubY for ", "the community owner always passes");
    bot.dispatch(dm(MOD, "!zap npubX")).await;
    assert_eq!(fake.last(), "❌ This command cannot be used in private messages.");
    bot.dispatch(say(MEMBER, "!secret")).await;
    assert_eq!(fake.last(), "❌ Only a Vectiq owner can do that.");
    bot.dispatch(say(OWNER, "!secret")).await;
    assert_eq!(fake.last(), "shh");
}

#[tokio::test]
async fn usage_and_unexpected_errors() {
    let (bot, fake) = rig(with_demo(), "modules: {demo: true}").await;
    bot.dispatch(say(MOD, "!zap")).await;
    assert_eq!(fake.last(), "❌ user is a required argument that is missing.\nUsage: `!zap <user> [reason]`");
    bot.dispatch(say(MOD, "!picky")).await;
    assert_eq!(fake.last(), "❌ That's not a colour.\nUsage: `!picky`");
    bot.dispatch(say(MOD, "!boom")).await;
    assert_eq!(fake.last(), "❌ Something went wrong. It has been logged.");
}

#[tokio::test]
async fn groups_subcommands_and_clashes() {
    let (bot, fake) = rig(with_demo(), "modules: {demo: true}").await;
    bot.dispatch(say(MEMBER, "!tickets list 3")).await;
    assert_eq!(fake.last(), "page 3");
    bot.dispatch(say(MEMBER, "!TICKETS")).await;
    assert!(fake.last().contains("!tickets list") && fake.last().contains("List them."));
    // Demo's `ping` clashes with Core's and is skipped, so core still answers
    bot.dispatch(say(MEMBER, "!ping")).await;
    assert_eq!(fake.last(), "🏓 pong");
}

#[tokio::test]
async fn modules_switched_off_have_no_commands() {
    let (bot, fake) = rig(with_demo(), "").await;
    bot.dispatch(say(MOD, "!zap npubX")).await;
    assert!(fake.texts().is_empty());
}

#[tokio::test]
async fn help_lists_by_module_and_explains_one_command() {
    let (bot, fake) = rig(with_demo(), "modules: {demo: true}").await;
    bot.dispatch(say(MEMBER, "!help")).await;
    let h = fake.last();
    assert!(h.contains("**Help**") && h.contains("**Core**") && h.contains("`!ping` — Check the bot is alive."));
    assert!(h.contains("**Demo**") && h.contains("`!zap` — Zap someone.") && h.contains("!help <command> for more"));
    bot.dispatch(say(MEMBER, "!help zap")).await;
    assert!(fake.last().contains("!zap <user> [reason]") && fake.last().contains("Zap someone."));
    bot.dispatch(say(MEMBER, "!help tickets list")).await;
    assert!(fake.last().contains("!tickets list"));
    bot.dispatch(say(MEMBER, "!help nope")).await;
    assert_eq!(fake.last(), "❌ No command called \"nope\" found.");
}

#[tokio::test]
async fn about_and_stats() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, "!about")).await;
    assert!(fake.last().contains("Vectiq 0.1.0") && fake.last().contains("Prefix"));
    bot.dispatch(say(MEMBER, "!stats")).await;
    assert!(fake.last().contains("schema 11"));
}
