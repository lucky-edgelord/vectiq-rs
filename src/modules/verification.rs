//! Member verification: a question, a ✅ reaction, or a CAPTCHA web page; the message gate, device and age checks,
//! and the invite gate (Python `cogs/verification.py`, itself from GateBot, MIT).
//!
//! The CAPTCHA page is served by the dashboard; it calls [`finish`] when someone submits it.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;

use crate::bot::Bot;
use crate::db::{i, s};
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::modules::moderation::{kick_on_sight, softban};
use crate::stores::members::Attempt;
use crate::util::mention;
use crate::vector::{perm, ChannelInfo, Incoming};

const NOTICE_SECONDS: u64 = 60;
const INVITE_KICK_SECONDS: u64 = 60;
const SPAM_WINDOW: Duration = Duration::from_secs(15 * 60);

pub struct Verification;

#[derive(Default)]
struct State {
    spam: Mutex<HashMap<(String, String), VecDeque<Instant>>>,
}

pub fn v(bot: &Bot, key: &str, default: &str) -> String {
    bot.config().str(&format!("verification.{key}"), default)
}
pub fn vi(bot: &Bot, key: &str, default: i64) -> i64 {
    bot.config().i64(&format!("verification.{key}"), default)
}
pub fn mode(bot: &Bot) -> String {
    v(bot, "mode", "question")
}
pub fn public_url(bot: &Bot) -> String {
    let u = v(bot, "public_url", "");
    let u = if u.is_empty() { bot.config().str("dashboard.base_url", "") } else { u };
    u.trim_end_matches('/').to_string()
}

async fn where_(bot: &Bot, gid: &str) -> Option<ChannelInfo> {
    match bot.find_channel(gid, &v(bot, "channel", "")).await {
        Some(c) => Some(c),
        None => bot.vector.system_channel(gid).await,
    }
}

/// The community verified members are invited to (invite gate), or None.
async fn target(bot: &Bot, gid: &str) -> Option<String> {
    let r = v(bot, "invite_to", "").trim().to_lowercase();
    if r.is_empty() {
        return None;
    }
    for g in bot.vector.communities().await {
        if g.to_lowercase() == r || bot.vector.community_name(&g).await.to_lowercase() == r {
            return if g == gid { None } else { Some(g) };
        }
    }
    None
}

/// The community a verification counts for: the invite target, or this one.
pub async fn scope(bot: &Bot, gid: &str) -> String {
    target(bot, gid).await.unwrap_or_else(|| gid.to_string())
}

async fn log(bot: &Bot, gid: &str, title: &str, text: &str) {
    let r = {
        let c = bot.config();
        let a = c.str("verification.log_channel", "");
        if a.is_empty() {
            c.str("moderation.log_channel", "")
        } else {
            a
        }
    };
    if !r.is_empty() {
        bot.log_to(gid, &r, title, text).await;
    }
}

/// Post a public notice that deletes itself.
async fn notice(bot: &Bot, chat: Option<&str>, text: &str) {
    let Some(chat) = chat else { return };
    match bot.vector.send(chat, text).await {
        Ok(id) => {
            let (vv, chat) = (bot.vector.clone(), chat.to_string());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(NOTICE_SECONDS)).await;
                let _ = vv.delete(&chat, &id).await;
            });
        }
        Err(e) => tracing::warn!("verification notice failed: {e:#}"),
    }
}

/// Give a verified member the role if they lost it. True when it was added.
async fn ensure_role(bot: &Bot, gid: &str, npub: &str) -> anyhow::Result<bool> {
    let role = bot.ensure_role(gid, &v(bot, "role", "Verified")).await?;
    if bot.vector.member_roles(gid, npub).await.contains(&role.id) {
        return Ok(false);
    }
    bot.vector.add_role(gid, npub, &role.id).await?;
    Ok(true)
}

async fn grant(
    bot: &Arc<Bot>,
    gid: &str,
    npub: &str,
    method: &str,
    is_adult: bool,
    recorded: bool,
) -> anyhow::Result<()> {
    if !recorded {
        bot.stores.gate.mark_verified(gid, npub, method, is_adult).await?;
    }
    ensure_role(bot, gid, npub).await?;
    let name = bot.name_of(npub).await;
    bot.emit(gid, "joins", "Member verified", &name);
    log(bot, gid, "✅ Member verified", &format!("{name} ({method})")).await;
    bot.handle(Event::Verified { community_id: gid.into(), npub: npub.into() }).await;
    Ok(())
}

/// DM a personal one-time link; the public notice names only the site. If the DM fails, post the link publicly.
async fn send_link(bot: &Bot, gid: &str, npub: &str, chat: Option<&str>) -> anyhow::Result<String> {
    let token = bot.stores.gate.new_link(gid, npub, chat.unwrap_or("")).await?;
    let link = format!("{}/verify/{token}", public_url(bot));
    let into = bot.vector.community_name(&scope(bot, gid).await).await;
    let mins = vi(bot, "link_minutes", 10);
    let dm = format!("🔐 To talk in **{into}**, verify here: {link}\nIt works once, for {mins} minutes. It's your personal link, so don't share it.");
    let who = mention(npub);
    if let Err(e) = bot.vector.dm(npub, &dm).await {
        tracing::info!("couldn't DM a verification link ({e:#}); posting it instead");
        notice(bot, chat, &format!("🔐 {who} to talk here, verify first: {link}")).await;
        return Ok(token);
    }
    let domain = link.split("://").nth(1).unwrap_or(&link).split('/').next().unwrap_or("").to_string();
    notice(
        bot,
        chat,
        &format!(
            "🔐 {who} to talk here, verify first. I've sent you a personal link to **{domain}** by DM. A real verification page \
             only asks for a CAPTCHA: never your key, a sign-in or a download."
        ),
    )
    .await;
    Ok(token)
}

/// Start (or repeat) verification for someone, in the configured mode.
async fn challenge(bot: &Bot, gid: &str, npub: &str, chat: Option<String>) -> anyhow::Result<()> {
    let chat = match chat {
        Some(c) => Some(c),
        None => where_(bot, gid).await.map(|c| c.id),
    };
    let who = mention(npub);
    match mode(bot).as_str() {
        "captcha" => {
            send_link(bot, gid, npub, chat.as_deref()).await?;
        }
        "button" => {
            if let Some(c) = chat {
                let m = bot.vector.send(&c, &format!("{who} react with ✅ to verify.")).await?;
                bot.vector.react(&c, &m, "✅").await?;
            }
        }
        _ => {
            let q = bot.stores.challenges.start(gid, npub).await?;
            if let Some(c) = chat {
                let p = bot.config().prefix();
                bot.vector.send(&c, &format!("{who} to join in, type `{p}verify <answer>`: **{q}**")).await?;
            }
        }
    }
    Ok(())
}

/// Invite a verified member to the real community, then remove them from the lobby.
fn invite_then_kick(bot: &Arc<Bot>, lobby: &str, target: &str, npub: &str) {
    let (bot, lobby, target, npub) = (bot.clone(), lobby.to_string(), target.to_string(), npub.to_string());
    tokio::spawn(async move {
        if let Err(e) = bot.vector.invite(&target, &npub).await {
            tracing::warn!("invite failed: {e:#}");
            return; // keep them in the lobby so they can try again
        }
        tokio::time::sleep(Duration::from_secs(INVITE_KICK_SECONDS)).await;
        if let Err(e) = bot.vector.kick(&lobby, &npub).await {
            tracing::warn!("couldn't remove someone from the lobby: {e:#}");
        }
    });
}

/// Someone in an invite-gate lobby. True when nothing more should happen.
async fn lobby(bot: &Arc<Bot>, gid: &str, npub: &str, chat: Option<&str>) -> anyhow::Result<bool> {
    let Some(t) = target(bot, gid).await else { return Ok(false) };
    if bot.stores.softbans.is_softbanned(&t, npub).await? {
        kick_on_sight(bot, gid, npub, false).await;
        return Ok(true);
    }
    if bot.stores.gate.is_verified(&t, npub).await? {
        let name = bot.vector.community_name(&t).await;
        notice(
            bot,
            chat,
            &format!(
                "{} you're verified. Your invite to **{name}** is on its way, and you'll leave this lobby in a minute.",
                mention(npub)
            ),
        )
        .await;
        invite_then_kick(bot, gid, &t, npub);
        return Ok(true);
    }
    Ok(false)
}

async fn has_verified_role(bot: &Bot, gid: &str, npub: &str) -> bool {
    match bot.find_role(gid, &v(bot, "role", "Verified")).await {
        Some(r) => bot.vector.member_roles(gid, npub).await.contains(&r.id),
        None => false,
    }
}

/// An unverified member spoke behind the gate: hide it, count it, and point them at verification.
async fn gated(bot: &Arc<Bot>, m: &Incoming, gid: &str) -> anyhow::Result<()> {
    if let Err(e) = bot.vector.hide(&m.chat_id, &m.id).await {
        tracing::debug!("couldn't hide a gated message: {e:#}");
    }
    if lobby(bot, gid, &m.author, Some(&m.chat_id)).await? {
        return Ok(());
    }
    let limit = vi(bot, "spam_kick", 3);
    if limit > 0 {
        let state = bot.state::<State>();
        let hit = {
            let mut spam = state.spam.lock().unwrap();
            let hits = spam.entry((gid.to_string(), m.author.clone())).or_default();
            while hits.front().is_some_and(|t| t.elapsed() > SPAM_WINDOW) {
                hits.pop_front();
            }
            hits.push_back(Instant::now());
            if hits.len() as i64 >= limit {
                hits.clear();
                true
            } else {
                false
            }
        };
        if hit {
            softban(bot, gid, &m.author, "kept posting without verifying", "").await?;
            log(bot, gid, "⛔ Softbanned for posting without verifying", &bot.name_of(&m.author).await).await;
            return Ok(());
        }
    }
    challenge(bot, gid, &m.author, Some(m.chat_id.clone())).await
}

async fn on(bot: &Arc<Bot>, event: &Event) -> anyhow::Result<()> {
    match event {
        Event::MemberJoin { community_id: g, npub, .. } => {
            if !bot.serves(g).await || *npub == bot.vector.npub() || bot.stores.softbans.is_softbanned(g, npub).await? {
                return Ok(()); // moderation kicks softbanned members
            }
            let chat = where_(bot, g).await.map(|c| c.id);
            if lobby(bot, g, npub, chat.as_deref()).await? {
                return Ok(());
            }
            if bot.stores.gate.is_verified(g, npub).await? {
                ensure_role(bot, g, npub).await?; // rejoined: give the role back, no new check
                return Ok(());
            }
            challenge(bot, g, npub, None).await?;
        }
        Event::Message(m) => {
            let Some(g) = m.community_id.as_deref() else { return Ok(()) };
            if m.mine
                || m.author == bot.vector.npub()
                || !bot.serves(g).await
                || bot.stores.softbans.is_softbanned(g, &m.author).await?
            {
                return Ok(());
            }
            if bot.stores.gate.is_verified(g, &m.author).await? {
                if let Err(e) = ensure_role(bot, g, &m.author).await {
                    tracing::debug!("role restore failed: {e:#}");
                }
                return Ok(());
            }
            let gate = v(bot, "gate", "off");
            if gate == "off" || bot.is_staff(g, &m.author) {
                return Ok(());
            }
            if gate == "channel" && where_(bot, g).await.is_none_or(|c| c.id != m.chat_id) {
                return Ok(());
            }
            if has_verified_role(bot, g, &m.author).await
                || m.text.starts_with(&format!("{}verify", bot.config().prefix()))
            {
                return Ok(());
            }
            gated(bot, m, g).await?;
        }
        Event::Reaction { community_id: Some(g), chat_id, emoji, by, .. } => {
            if mode(bot) != "button" || emoji != "✅" || *by == bot.vector.npub() {
                return Ok(());
            }
            if where_(bot, g).await.is_some_and(|c| c.id == *chat_id) && !bot.stores.gate.is_verified(g, by).await? {
                grant(bot, g, by, "button", false, false).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

// -- the CAPTCHA page calls this ------------------------------------------------------------------

async fn check_captcha(bot: &Bot, token: &str, ip: Option<&str>) -> bool {
    let (env, url) = {
        let c = bot.config();
        let e = c.str("verification.captcha.secret_key_env", "CAPTCHA_SECRET");
        (if e.is_empty() { "CAPTCHA_SECRET".to_string() } else { e }, c.str("verification.captcha.verify_url", ""))
    };
    let secret = std::env::var(&env).unwrap_or_default();
    if secret.is_empty() {
        tracing::error!("no CAPTCHA secret: set the {env} environment variable");
        return false;
    }
    let body = {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("secret", &secret).append_pair("response", token);
        if let Some(ip) = ip {
            form.append_pair("remoteip", ip);
        }
        form.finish()
    };
    let client = match vector_sdk::net::build_http_client(Duration::from_secs(10)) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("CAPTCHA check failed: {e}");
            return false;
        }
    };
    let sent =
        client.post(url.as_str()).header("content-type", "application/x-www-form-urlencoded").body(body).send().await;
    match sent {
        Ok(r) => r.json::<Value>().await.ok().and_then(|v| v.get("success").and_then(Value::as_bool)).unwrap_or(false),
        Err(e) => {
            tracing::warn!("CAPTCHA check failed: {e:?}");
            false
        }
    }
}

pub fn needs_age(bot: &Bot) -> bool {
    vi(bot, "min_age", 0) > 0 || !v(bot, "adult_role", "").is_empty()
}

/// Complete a web verification. Returns (HTTP status, message for the page).
pub async fn finish(
    bot: &Arc<Bot>,
    token: &str,
    captcha: &str,
    age: Option<i64>,
    ip: Option<&str>,
    cookie: Option<&str>,
    fingerprint: Option<&str>,
) -> anyhow::Result<(u16, String)> {
    let minutes = vi(bot, "link_minutes", 10);
    let Some(link) = bot.stores.gate.link(token, minutes).await? else {
        return Ok((404, "This link has expired. Ask for a new one by typing !verify in the community.".into()));
    };
    if i(&link, "used") != 0 {
        return Ok((400, "This link has already been used.".into()));
    }
    let (gid, uid) = (s(&link, "guild_id"), s(&link, "user_id"));
    if !bot.vector.members(&gid).await.contains(&uid) {
        return Ok((404, "You're no longer in the community. Join again to get a new link.".into()));
    }
    if !check_captcha(bot, captcha, ip).await {
        return Ok((400, "The CAPTCHA wasn't accepted. Please try again.".into()));
    }
    let sid = scope(bot, &gid).await;
    let name = bot.name_of(&uid).await;
    let min_age = vi(bot, "min_age", 0);
    if min_age > 0 {
        match age {
            None => return Ok((400, format!("This community asks you to confirm you are at least {min_age}."))),
            Some(a) if a < min_age => {
                bot.stores.softbans.add(&sid, &uid, &format!("under {min_age}"), "").await?;
                kick_on_sight(bot, &gid, &uid, false).await;
                bot.emit(&gid, "mod", "Under the minimum age", &name);
                log(bot, &gid, "🔞 Under the minimum age", &format!("{name} was softbanned and kicked.")).await;
                return Ok((403, "You don't meet the minimum age for this community.".into()));
            }
            _ => {}
        }
    }
    if !bot.stores.gate.claim(token).await? {
        return Ok((400, "This link has already been used.".into()));
    }
    let is_adult = age.is_some_and(|a| a >= 18);
    if bot.config().bool("verification.device_check", true) {
        let hashes = bot.stores.gate.device_hashes(&sid, ip, cookie, fingerprint).await?;
        if !bot
            .stores
            .gate
            .try_mark_device_verified(&sid, &uid, &hashes, vi(bot, "device_check_days", 30), is_adult)
            .await?
        {
            let action = v(bot, "on_duplicate", "refuse");
            bot.emit(&gid, "mod", "Second account on one device", &format!("{name} ({action})"));
            log(bot, &gid, "🖥️ Second account on one device", &format!("{name}: {action}")).await;
            let why = "a second account on a device that already verified";
            match action.as_str() {
                "softban" => {
                    softban(bot, &gid, &uid, why, "").await?;
                }
                "kick" => {
                    bot.vector.kick(&gid, &uid).await?;
                }
                _ => {}
            }
            return Ok((403, "This device was already used to verify another account here. Ask a moderator if you think that's a mistake.".into()));
        }
    } else {
        bot.stores.gate.mark_verified(&sid, &uid, "captcha", is_adult).await?;
    }
    let chat = {
        let c = s(&link, "channel_id");
        if c.is_empty() {
            where_(bot, &gid).await.map(|c| c.id)
        } else {
            Some(c)
        }
    };
    if sid != gid {
        let into = bot.vector.community_name(&sid).await;
        notice(
            bot,
            chat.as_deref(),
            &format!(
                "{} you're verified. Your invite to **{into}** is on its way, and you'll leave this lobby in a minute.",
                mention(&uid)
            ),
        )
        .await;
        let _ = bot.vector.dm(&uid, &format!("✅ You're verified and I've invited you to **{into}**. If the invite doesn't show up, restart your app.")).await;
        invite_then_kick(bot, &gid, &sid, &uid);
        bot.emit(&gid, "joins", "Member verified", &name);
        log(bot, &gid, "✅ Member verified", &format!("{name}, invited to {into}")).await;
        return Ok((200, format!("You're verified. Look for your invite to {into} in Vector.")));
    }
    if let Err(e) = grant(bot, &gid, &uid, "captcha", is_adult, true).await {
        tracing::warn!("verified but the role failed ({e:#}); it's retried when they post");
    }
    notice(bot, chat.as_deref(), &format!("✅ {} is now verified.", mention(&uid))).await;
    let here = bot.vector.community_name(&gid).await;
    let _ = bot.vector.dm(&uid, &format!("✅ You're verified. You can now talk in **{here}**.")).await;
    Ok((200, format!("You're verified. Head back to {here} in Vector.")))
}

/// What would stop verification from working here.
async fn warnings(bot: &Bot, gid: &str) -> Vec<String> {
    let me = bot.vector.npub();
    let vv = &bot.vector;
    let admin = vv.is_admin(gid, &me) || vv.is_owner(gid, &me);
    let mut out = vec![];
    if !admin {
        if !vv.can(gid, &me, perm::MANAGE_ROLES) {
            out.push("I need **Manage Roles** to give the verified role.".to_string());
        }
        if !vv.can(gid, &me, perm::KICK) {
            out.push("I need **Kick Members** for softbans, the spam limit and the invite gate.".into());
        }
        if v(bot, "gate", "off") != "off" && !vv.can(gid, &me, perm::MANAGE_MESSAGES) {
            out.push("I need **Manage Messages** to hide messages from unverified members.".into());
        }
    }
    let role = v(bot, "role", "Verified");
    if bot.find_role(gid, &role).await.is_none() {
        out.push(format!("The role **{role}** doesn't exist yet; I'll create it the first time someone verifies."));
    }
    if mode(bot) == "captcha" {
        let env = bot.config().str("verification.captcha.secret_key_env", "CAPTCHA_SECRET");
        if std::env::var(&env).unwrap_or_default().is_empty() {
            out.push(format!("Set the CAPTCHA secret in the **{env}** environment variable."));
        }
        if !public_url(bot).starts_with("https://") {
            out.push("Serve the verification page over **https** before you rely on it.".into());
        }
    }
    let inv = v(bot, "invite_to", "");
    if !inv.is_empty() && target(bot, gid).await.is_none() {
        out.push(format!("I'm not in the invite-gate community **{inv}**, or it is this one."));
    }
    out
}

#[async_trait]
impl Module for Verification {
    fn id(&self) -> &'static str {
        "verification"
    }
    fn title(&self) -> &'static str {
        "Verification"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("verify").usage("[answer]").help("Verify yourself: answer your question, or get a fresh CAPTCHA link.").guild_only().run(
                |ctx: Ctx| async move {
                    let (g, me, b) = (ctx.gid()?, ctx.author().to_string(), ctx.bot.clone());
                    if b.stores.gate.is_verified(&g, &me).await? {
                        ensure_role(&b, &g, &me).await?;
                        ctx.send(ok("You're already verified.")).await?;
                        return Ok(());
                    }
                    match mode(&b).as_str() {
                        "captcha" => {
                            send_link(&b, &g, &me, Some(&ctx.msg.chat_id)).await?;
                            return Ok(());
                        }
                        "button" => {
                            let w = where_(&b, &g).await.map(|c| format!("#{}", c.name)).unwrap_or_else(|| "the verification channel".into());
                            ctx.send(ok(format!("React with ✅ on the message in {w}."))).await?;
                            return Ok(());
                        }
                        _ => {}
                    }
                    let answer = ctx.rest(0);
                    if answer.is_empty() {
                        let q = match b.stores.challenges.pending(&g, &me).await? {
                            Some(q) => q,
                            None => b.stores.challenges.start(&g, &me).await?,
                        };
                        ctx.send(format!("**{q}** → `verify <answer>`")).await?;
                        return Ok(());
                    }
                    match b.stores.challenges.attempt(&g, &me, &answer, vi(&b, "max_attempts", 3)).await? {
                        Attempt::Ok => {
                            grant(&b, &g, &me, "question", false, false).await?;
                            ctx.send(ok(format!("Welcome in, {}!", b.name_of(&me).await))).await?;
                        }
                        Attempt::Wrong => {
                            ctx.send(fail("That's not it. Try again.")).await?;
                        }
                        Attempt::Locked => {
                            ctx.send(fail("Too many wrong answers. Ask a moderator for help.")).await?;
                        }
                        Attempt::None => {
                            ctx.send(ok("You have nothing to verify.")).await?;
                        }
                    }
                    Ok(())
                },
            ),
            Command::new("forceverify").alias("verifyuser").usage("<member>").help("Staff: verify someone by hand.").perm(perm::MANAGE_ROLES).run(
                |ctx: Ctx| async move {
                    let (g, who) = (ctx.gid()?, ctx.member(0, "member").await?);
                    ctx.bot.stores.challenges.clear(&g, &who).await?;
                    grant(&ctx.bot, &g, &who, "staff", false, false).await?;
                    ctx.send(ok(format!("Verified {}.", ctx.bot.name_of(&who).await))).await?;
                    Ok(())
                },
            ),
            Command::new("unverify").usage("<member>").help("Staff: take someone's verification and verified role away.").perm(perm::MANAGE_ROLES).run(
                |ctx: Ctx| async move {
                    let (g, who, b) = (ctx.gid()?, ctx.member(0, "member").await?, ctx.bot.clone());
                    b.stores.gate.unverify(&g, &who).await?;
                    let have = b.vector.member_roles(&g, &who).await;
                    for name in [v(&b, "role", "Verified"), v(&b, "adult_role", "")] {
                        if name.is_empty() {
                            continue;
                        }
                        if let Some(r) = b.find_role(&g, &name).await {
                            if have.contains(&r.id) {
                                b.vector.remove_role(&g, &who, &r.id).await?;
                            }
                        }
                    }
                    let note = if mode(&b) == "captcha" && b.config().bool("verification.device_check", true) {
                        " Their device stays marked, so they can't verify themselves again for a while; use `forceverify` to let them back."
                    } else {
                        ""
                    };
                    ctx.send(ok(format!("Unverified {}.{note}", b.name_of(&who).await))).await?;
                    Ok(())
                },
            ),
            Command::new("adult").help("Get the adults-only role, if you said you were 18 or over when you verified.").guild_only().run(
                |ctx: Ctx| async move {
                    let (g, me, b) = (ctx.gid()?, ctx.author().to_string(), ctx.bot.clone());
                    let name = v(&b, "adult_role", "");
                    if name.is_empty() {
                        ctx.send(fail("This community has no adults-only role.")).await?;
                        return Ok(());
                    }
                    if !b.stores.gate.is_adult(&scope(&b, &g).await, &me).await? {
                        ctx.send(fail("Only members who said they were 18 or over when they verified can have it.")).await?;
                        return Ok(());
                    }
                    let role = b.ensure_role(&g, &name).await?;
                    if b.vector.member_roles(&g, &me).await.contains(&role.id) {
                        ctx.send(ok("You already have it.")).await?;
                        return Ok(());
                    }
                    b.vector.add_role(&g, &me, &role.id).await?;
                    ctx.send(ok(format!("Gave you **{}**.", role.name))).await?;
                    Ok(())
                },
            ),
            Command::new("verification")
                .help("How verification is set up here, and anything stopping it from working.")
                .perm(perm::MANAGE_COMMUNITY)
                .run(|ctx: Ctx| async move {
                    let (g, b) = (ctx.gid()?, ctx.bot.clone());
                    let mut lines = vec![
                        format!("**Mode:** {}", mode(&b)),
                        format!("**Gate:** {}", v(&b, "gate", "off")),
                        format!("**Role:** {}", v(&b, "role", "Verified")),
                        format!("**Verified members:** {}", b.stores.gate.count(&scope(&b, &g).await).await?),
                    ];
                    if vi(&b, "min_age", 0) > 0 {
                        lines.push(format!("**Minimum age:** {}", vi(&b, "min_age", 0)));
                    }
                    if let Some(t) = target(&b, &g).await {
                        lines.push(format!("**Invite gate:** verified members are invited to {}", b.vector.community_name(&t).await));
                    }
                    let problems = warnings(&b, &g).await;
                    lines.push(if problems.is_empty() {
                        "\n✅ Everything I need is in place.".to_string()
                    } else {
                        format!("\n{}", problems.iter().map(|p| format!("⚠️ {p}")).collect::<Vec<_>>().join("\n"))
                    });
                    ctx.embed(&Embed::new("Verification").description(lines.join("\n"))).await?;
                    Ok(())
                })
                .sub(Command::new("reset").help("Forget every verification here (roles members already have are left alone).").perm(perm::MANAGE_COMMUNITY).run(
                    |ctx: Ctx| async move {
                        ctx.bot.stores.gate.reset(&ctx.gid()?).await?;
                        ctx.send(ok("Forgot every verification, link and device mark for this community.")).await?;
                        Ok(())
                    },
                )),
        ]
    }

    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Err(e) = on(bot, event).await {
            tracing::warn!("verification: {e:#}");
        }
    }

    async fn start(&self, bot: &Arc<Bot>) {
        // the CAPTCHA page needs a web server: the dashboard's, or one of its own
        let own = mode(bot) == "captcha" && !bot.config().enabled("dashboard") && bot.vector.sdk().is_some();
        if own {
            if let Err(e) = crate::web::serve_verify(bot.clone()).await {
                tracing::error!("verification page couldn't start: {e:#}");
            }
        }
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                let (days, mins) = (vi(&bot, "device_check_days", 30), vi(&bot, "link_minutes", 10));
                if let Err(e) = bot.stores.gate.prune(days, mins).await {
                    tracing::warn!("verification prune: {e:#}");
                }
                tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Verification)
}
