//! New-member onboarding: verify, accept the rules, pick roles, a welcome tour, in the order configured
//! (Python `cogs/onboarding.py`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

use crate::bot::Bot;
use crate::db::{opt_i, Row};
use crate::embed::Embed;
use crate::framework::{Command, Ctx, Event, Module};
use crate::util::mention;
use crate::vector::{perm, ChannelInfo};

pub const RULES_KEY: &str = "onboarding:rules_message";

pub struct Onboarding;

/// In memory, per bot: who has seen the role prompt, and where the menu has been checked since start.
#[derive(Default)]
struct State {
    prompted: Mutex<HashSet<(String, String)>>,
    ensured: Mutex<HashSet<String>>,
}

fn steps(bot: &Bot) -> Vec<String> {
    let c = bot.config();
    let mut s = c.list("onboarding.steps");
    if !c.enabled("verification") {
        s.retain(|x| x != "verify"); // nothing to verify with: skip the step
    }
    s
}

async fn channel(bot: &Bot, gid: &str) -> Option<ChannelInfo> {
    let r = bot.config().str("onboarding.channel", "");
    match bot.find_channel(gid, &r).await {
        Some(c) => Some(c),
        None => bot.vector.system_channel(gid).await,
    }
}

async fn rules_channel(bot: &Bot, gid: &str) -> Option<ChannelInfo> {
    let r = bot.config().str("onboarding.rules_channel", "");
    match bot.find_channel(gid, &r).await {
        Some(c) => Some(c),
        None => channel(bot, gid).await,
    }
}

async fn render(bot: &Bot, text: &str, gid: &str, npub: &str) -> String {
    text.replace("{mention}", &mention(npub))
        .replace("{name}", &bot.name_of(npub).await)
        .replace("{community}", &bot.vector.community_name(gid).await)
}

/// The configured role menu (`onboarding.role_menu`, emoji: Role), as ordered pairs.
fn pairs(bot: &Bot) -> Vec<(String, String)> {
    match bot.config().get("onboarding.role_menu") {
        Some(Value::Object(m)) => {
            m.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect()
        }
        _ => vec![],
    }
}

/// Create (or top up) the configured role menu. Safe to call as often as you like.
pub async fn ensure_menu(bot: &Bot, gid: &str) -> anyhow::Result<Option<String>> {
    if !steps(bot).iter().any(|s| s == "pick_roles") {
        return Ok(None);
    }
    let pairs = pairs(bot);
    let Some(ch) = channel(bot, gid).await else { return Ok(None) };
    if pairs.is_empty() {
        return Ok(None);
    }
    let (title, prompt) = {
        let c = bot.config();
        (c.str("onboarding.title", "Pick your interests"), c.str("onboarding.prompt", ""))
    };
    // resolve every role first: if one can't be created, nothing is posted half-built
    let mut roles = vec![];
    for (_, name) in &pairs {
        roles.push(bot.ensure_role(gid, name).await?);
    }
    let menus = &bot.stores.role_menus;
    let existing = menus.menus(gid).await?.into_iter().find(|m| m.title == title);
    let menu = match existing {
        Some(m) => m,
        None => {
            let lines: Vec<String> = pairs.iter().map(|(e, n)| format!("{e}  **{n}**")).collect();
            let msg = bot
                .vector
                .send(
                    &ch.id,
                    &Embed::new(&title).description(format!("{prompt}\n\n{}", lines.join("\n"))).to_markdown(),
                )
                .await?;
            menus.create(gid, &ch.id, &msg, &title).await?
        }
    };
    let have: HashSet<String> = menus.options(menu.id).await?.into_iter().map(|(e, _, _)| e).collect();
    for ((emoji, name), role) in pairs.iter().zip(&roles) {
        if have.contains(emoji) {
            continue;
        }
        menus.add_option(menu.id, emoji, &role.id, name).await?;
        bot.vector.react(&menu.channel_id, &menu.message_id, emoji).await?;
    }
    Ok(Some(menu.message_id))
}

/// Post the rules once (with the agree reaction) and remember where. Returns the message id.
async fn ensure_rules(bot: &Bot, gid: &str) -> anyhow::Result<Option<String>> {
    if let Some(Value::String(known)) = bot.stores.settings.get(gid, RULES_KEY).await? {
        if !known.is_empty() {
            return Ok(Some(known));
        }
    }
    let rules: Vec<String> =
        bot.config().list("onboarding.rules").into_iter().filter(|r| !r.trim().is_empty()).collect();
    let Some(ch) = rules_channel(bot, gid).await else { return Ok(None) };
    if rules.is_empty() {
        return Ok(None);
    }
    let (emoji, title, prefix) = {
        let c = bot.config();
        (c.str("onboarding.rules_emoji", "✅"), c.str("onboarding.rules_title", "Community rules"), c.prefix())
    };
    let lines: Vec<String> = rules.iter().enumerate().map(|(i, r)| format!("**{}.** {r}", i + 1)).collect();
    let body = format!(
        "{}\n\nReact with {emoji} (or type `{prefix}agree`) to say you've read and accept them.",
        lines.join("\n")
    );
    let msg = bot.vector.send(&ch.id, &Embed::new(title).description(body).to_markdown()).await?;
    if let Err(e) = bot.vector.react(&ch.id, &msg, &emoji).await {
        tracing::debug!("couldn't add the agree reaction: {e:#}"); // `!agree` still works
    }
    bot.stores.settings.set(gid, RULES_KEY, &Value::from(msg.clone())).await?;
    Ok(Some(msg))
}

/// The welcome tour, one page per message, by DM (posted in the channel if their DMs are closed).
pub async fn send_tutorial(bot: &Bot, gid: &str, npub: &str) -> anyhow::Result<()> {
    let pages: Vec<String> =
        bot.config().list("onboarding.tutorial").into_iter().filter(|p| !p.trim().is_empty()).collect();
    if pages.is_empty() {
        return Ok(());
    }
    let title = bot.config().str("onboarding.tutorial_title", "Welcome tour");
    let mut rendered = vec![];
    for p in &pages {
        rendered.push(render(bot, p, gid, npub).await);
    }
    let n = rendered.len();
    for (i, page) in rendered.iter().enumerate() {
        let card = Embed::new(format!("{title} ({}/{n})", i + 1)).description(page);
        if let Err(e) = bot.vector.dm(npub, &card.to_markdown()).await {
            tracing::debug!("tutorial DM failed: {e:#}");
            if let Some(ch) = channel(bot, gid).await {
                let all: Vec<String> =
                    rendered.iter().enumerate().map(|(i, p)| format!("**{}.** {p}", i + 1)).collect();
                let card = Embed::new(&title).description(all.join("\n"));
                bot.vector.send(&ch.id, &format!("{}\n\n{}", mention(npub), card.to_markdown())).await?;
            }
            break;
        }
    }
    Ok(())
}

fn done(row: &Row, col: &str) -> bool {
    opt_i(row, col).is_some()
}

/// Do the next step this member hasn't done, in the configured order, and finish when none are left.
pub async fn advance(bot: &Arc<Bot>, gid: &str, npub: &str) -> anyhow::Result<()> {
    let state = bot.state::<State>();
    // a step can finish the one before it, so loop until nothing changes (Python recursed instead)
    loop {
        let Some(row) = bot.stores.onboarding.get(gid, npub).await? else { return Ok(()) };
        if done(&row, "completed_at") {
            return Ok(());
        }
        let mut again = false;
        for step in steps(bot) {
            match step.as_str() {
                "verify" if !done(&row, "verified_at") => return Ok(()), // verification calls us when they pass
                "rules" if !done(&row, "rules_at") => {
                    if ensure_rules(bot, gid).await?.is_none() {
                        bot.stores.onboarding.mark(gid, npub, "rules_at").await?; // nothing to accept: skip
                        again = true;
                        break;
                    }
                    if let Some(ch) = rules_channel(bot, gid).await {
                        let (emoji, prefix) = {
                            let c = bot.config();
                            (c.str("onboarding.rules_emoji", "✅"), c.prefix())
                        };
                        bot.vector
                                .send(
                                    &ch.id,
                                    &format!(
                                        "{} please read the rules above and react {emoji} to accept them (or type `{prefix}agree`).",
                                        mention(npub)
                                    ),
                                )
                                .await?;
                    }
                    return Ok(());
                }
                "pick_roles" if !done(&row, "picked_at") => {
                    let first = state.prompted.lock().unwrap().insert((gid.to_string(), npub.to_string()));
                    if first {
                        if let Some(ch) = channel(bot, gid).await {
                            let prompt = bot.config().str("onboarding.prompt", "pick your roles above.");
                            bot.vector
                                .send(
                                    &ch.id,
                                    &format!("{} one more thing: {prompt} (react in #{})", mention(npub), ch.name),
                                )
                                .await?;
                        }
                    }
                    if bot.config().bool("onboarding.required", false) {
                        return Ok(());
                    }
                }
                "tutorial" if !done(&row, "tutorial_at") => {
                    bot.stores.onboarding.mark(gid, npub, "tutorial_at").await?;
                    send_tutorial(bot, gid, npub).await?;
                }
                _ => {}
            }
        }
        if again {
            continue;
        }
        return finish(bot, gid, npub).await;
    }
}

async fn finish(bot: &Bot, gid: &str, npub: &str) -> anyhow::Result<()> {
    if !bot.stores.onboarding.complete(gid, npub).await? {
        return Ok(());
    }
    let name = bot.name_of(npub).await;
    bot.emit(gid, "onboarding", "Onboarding complete", &name);
    let (log, text) = {
        let c = bot.config();
        (c.str("onboarding.log_channel", ""), c.str("onboarding.done_message", ""))
    };
    if !log.is_empty() {
        bot.log_to(gid, &log, "Onboarding complete", &name).await;
    }
    if !text.is_empty() {
        if let Some(ch) = channel(bot, gid).await {
            bot.vector.send(&ch.id, &render(bot, &text, gid, npub).await).await?;
        }
    }
    Ok(())
}

async fn on(bot: &Arc<Bot>, event: &Event) -> anyhow::Result<()> {
    let state = bot.state::<State>();
    match event {
        Event::Ready => {
            for g in bot.vector.communities().await {
                if bot.serves(&g).await && state.ensured.lock().unwrap().insert(g.clone()) {
                    if let Err(e) = ensure_menu(bot, &g).await {
                        tracing::warn!("could not set up the role menu: {e:#}");
                        // a missing permission must not stop onboarding
                    }
                }
            }
        }
        Event::MemberJoin { community_id: g, npub, .. } => {
            if *npub == bot.vector.npub() || !bot.serves(g).await {
                return Ok(());
            }
            bot.stores.onboarding.start(g, npub).await?;
            state.prompted.lock().unwrap().remove(&(g.clone(), npub.clone()));
            if !steps(bot).iter().any(|s| s == "verify") {
                bot.stores.onboarding.mark(g, npub, "verified_at").await?;
            }
            advance(bot, g, npub).await?;
        }
        Event::Verified { community_id: g, npub } => {
            if !bot.serves(g).await {
                return Ok(());
            }
            if bot.stores.onboarding.get(g, npub).await?.is_none() {
                bot.stores.onboarding.start(g, npub).await?;
            }
            bot.stores.onboarding.mark(g, npub, "verified_at").await?;
            advance(bot, g, npub).await?;
        }
        Event::Reaction { community_id: Some(g), message_id, emoji, by, .. } => {
            if *by == bot.vector.npub() {
                return Ok(());
            }
            let rules_emoji = bot.config().str("onboarding.rules_emoji", "✅");
            let rules_msg = bot.stores.settings.get(g, RULES_KEY).await?;
            if *emoji == rules_emoji && rules_msg.as_ref().and_then(Value::as_str) == Some(message_id.as_str()) {
                if bot.stores.onboarding.mark(g, by, "rules_at").await? {
                    advance(bot, g, by).await?;
                }
                return Ok(());
            }
            let title = bot.config().str("onboarding.title", "Pick your interests");
            let is_menu = bot.stores.role_menus.by_message(message_id).await?.is_some_and(|m| m.title == title);
            if is_menu && bot.stores.onboarding.mark(g, by, "picked_at").await? {
                advance(bot, g, by).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[async_trait]
impl Module for Onboarding {
    fn id(&self) -> &'static str {
        "onboarding"
    }
    fn title(&self) -> &'static str {
        "Onboarding"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("agree").help("Accept the community rules.").guild_only().run(|ctx: Ctx| async move {
                let gid = ctx.gid()?;
                if !steps(&ctx.bot).iter().any(|s| s == "rules") {
                    ctx.send("There's nothing to accept here.").await?;
                    return Ok(());
                }
                if ctx.bot.stores.onboarding.mark(&gid, ctx.author(), "rules_at").await? {
                    // the thanks comes before whatever the next steps send
                    ctx.send(format!("✅ Thanks {}, rules accepted.", ctx.bot.name_of(ctx.author()).await)).await?;
                    advance(&ctx.bot, &gid, ctx.author()).await?;
                } else {
                    ctx.send("You've already accepted the rules, or you're not in onboarding.").await?;
                }
                Ok(())
            }),
            Command::new("tutorial").help("Send yourself the welcome tour again.").guild_only().run(
                |ctx: Ctx| async move {
                    send_tutorial(&ctx.bot, &ctx.gid()?, ctx.author()).await?;
                    Ok(())
                },
            ),
            Command::new("onboarding")
                .help("Show onboarding progress and (re)post the role menu if needed.")
                .perm(perm::MANAGE_COMMUNITY)
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    ensure_menu(&ctx.bot, &gid).await?;
                    let (started, completed) = ctx.bot.stores.onboarding.counts(&gid).await?;
                    let s = steps(&ctx.bot);
                    let e = Embed::new("Onboarding")
                        .field("Steps", if s.is_empty() { "none".into() } else { s.join(" → ") }, false)
                        .field("Started", started.to_string(), true)
                        .field("Completed", completed.to_string(), true);
                    ctx.embed(&e).await?;
                    Ok(())
                }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Err(e) = on(bot, event).await {
            tracing::warn!("onboarding: {e:#}");
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Onboarding)
}
