//! Webhooks declared in config.yaml (Python `cogs/webhooks.py`).
//!
//! Each entry under `webhooks.hooks` becomes a webhook on the named channel. Vectiq creates the missing ones on
//! start (and on `!webhooks sync`), DMs the secret URL to whoever `notify` names, and mirrors the listed Vectiq
//! events into the channel. With `webhooks.server.enabled` it also serves the Discord-compatible endpoint outside tools post
//! to ([`crate::web::hooks`]); the store is shared with the Python SDK's `vector-webhooks` server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use serde_json::Value;

use crate::bot::Bot;
use crate::embed::{fail, ok, short, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::ChannelInfo;
use crate::webhooks::{url, Store};

pub const EVENT_KINDS: [&str; 9] =
    ["mod", "joins", "leaves", "levels", "tickets", "giveaways", "games", "onboarding", "events"];

#[derive(Default)]
pub struct State {
    store: OnceLock<Option<Arc<Store>>>,
    /// hook name -> (community, channel)
    resolved: Mutex<HashMap<String, (String, ChannelInfo)>>,
    serving: std::sync::atomic::AtomicBool,
}

#[derive(Clone, Debug)]
pub struct Hook {
    pub name: String,
    pub channel: String,
    pub community: String,
    pub events: Vec<String>,
    pub notify: Vec<String>,
}

pub fn hooks(bot: &Bot) -> Vec<Hook> {
    let list = bot.config().get("webhooks.hooks").and_then(Value::as_array).cloned().unwrap_or_default();
    let strs =
        |v: &Value| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>());
    list.iter()
        .filter_map(|h| {
            Some(Hook {
                name: h["name"].as_str()?.to_string(),
                channel: h["channel"].as_str()?.to_string(),
                community: h["community"].as_str().unwrap_or("").to_string(),
                events: strs(&h["events"]).unwrap_or_default(),
                notify: strs(&h["notify"]).unwrap_or_else(|| vec!["owners".into()]),
            })
        })
        .collect()
}

/// The shared store, opened on first use.
pub fn store(bot: &Bot) -> Option<Arc<Store>> {
    bot.state::<State>()
        .store
        .get_or_init(|| {
            let c = bot.config();
            let path = c
                .env
                .get("WEBHOOKS_DB")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| c.data_dir.join("webhooks.db"));
            match Store::open(&path) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    tracing::error!("webhooks: can't open {}: {e:#}", path.display());
                    None
                }
            }
        })
        .clone()
}

fn base_url(bot: &Bot) -> String {
    let c = bot.config();
    c.env
        .get("WEBHOOKS_BASE_URL")
        .cloned()
        .unwrap_or_else(|| c.str("webhooks.server.base_url", "http://localhost:8080"))
}

async fn community_for(bot: &Bot, h: &Hook) -> Option<String> {
    let mut mine = vec![];
    for g in bot.vector.communities().await {
        if bot.serves(&g).await {
            mine.push(g);
        }
    }
    let want = h.community.trim().to_lowercase();
    if want.is_empty() {
        return mine.into_iter().next();
    }
    for g in mine {
        if g.to_lowercase() == want || bot.vector.community_name(&g).await.to_lowercase() == want {
            return Some(g);
        }
    }
    None
}

/// The URL is a secret and shown once, so it goes by DM to the people `notify` names.
async fn deliver(bot: &Bot, h: &Hook, gid: &str, ch: &ChannelInfo, link: &str) {
    let owners = bot.config().owners();
    let mut targets: Vec<String> = vec![];
    for who in &h.notify {
        if who == "owners" {
            targets.extend(owners.iter().cloned());
        } else {
            targets.push(who.clone());
        }
    }
    let community = bot.vector.community_name(gid).await;
    let text = format!("**Webhook “{}”** for #{} in {community}\n`{link}`\nUse it anywhere a Discord webhook URL works. Keep it secret.", h.name, ch.name);
    let mut sent = 0;
    let mut seen = std::collections::HashSet::new();
    for n in targets.into_iter().filter(|t| seen.insert(t.clone())) {
        match bot.vector.dm(&n, &text).await {
            Ok(_) => sent += 1,
            Err(e) => tracing::warn!("could not DM webhook {} to {}: {e:#}", h.name, short(&n)),
        }
    }
    if sent == 0 {
        tracing::warn!("webhook {} was created but nobody was told its URL; run `!webhooks rotate {}`", h.name, h.name);
    }
}

/// Create what is missing. Returns human-readable lines about what happened.
pub async fn sync(bot: &Bot) -> Vec<String> {
    let mut report = vec![];
    let Some(st) = store(bot) else { return vec!["⚠️ the webhook store can't be opened".into()] };
    bot.state::<State>().resolved.lock().unwrap().clear();
    for h in hooks(bot) {
        let gid = community_for(bot, &h).await;
        let ch = match &gid {
            Some(g) => bot.find_channel(g, &h.channel).await,
            None => None,
        };
        let (Some(g), Some(ch)) = (gid, ch) else {
            report.push(format!("⚠️ {}: channel '{}' not found", h.name, h.channel));
            continue;
        };
        bot.state::<State>().resolved.lock().unwrap().insert(h.name.clone(), (g.clone(), ch.clone()));
        if st.list(Some(&ch.id), None).iter().any(|w| w.name == h.name) {
            report.push(format!("• {}: already set up in #{}", h.name, ch.name));
            continue;
        }
        match st.create(&h.name, &ch.id, Some(&g), None) {
            Ok((w, token)) => {
                report.push(format!("✅ {}: created in #{}", h.name, ch.name));
                deliver(bot, &h, &g, &ch, &url(&base_url(bot), &w.id, &token)).await;
            }
            Err(e) => report.push(format!("⚠️ {}: {e}", h.name)),
        }
    }
    for l in &report {
        tracing::info!("{l}");
    }
    report
}

/// Replace a declared hook with a fresh one and return its URL (the old URL stops working).
pub async fn rotate_url(bot: &Bot, name: &str) -> anyhow::Result<String> {
    let st = store(bot).ok_or_else(|| anyhow::anyhow!("the webhook store can't be opened"))?;
    let (g, ch) = bot
        .state::<State>()
        .resolved
        .lock()
        .unwrap()
        .get(name)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("no such hook"))?;
    for w in st.list(Some(&ch.id), None) {
        if w.name == name {
            st.delete(&w.id);
        }
    }
    let (w, token) = st.create(name, &ch.id, Some(&g), None)?;
    Ok(url(&base_url(bot), &w.id, &token))
}

/// Where a declared hook resolved: (community, channel).
pub fn resolved(bot: &Bot, name: &str) -> Option<(String, ChannelInfo)> {
    bot.state::<State>().resolved.lock().unwrap().get(name).cloned()
}

/// Declared hooks and where they resolved, for the dashboard.
pub fn status(bot: &Bot) -> Vec<Value> {
    let resolved = bot.state::<State>().resolved.lock().unwrap().clone();
    hooks(bot)
        .into_iter()
        .map(|h| {
            let t = resolved.get(&h.name);
            serde_json::json!({"name": h.name, "channel": h.channel, "events": h.events,
                "community": t.map(|x| x.0.clone()), "channel_id": t.map(|x| x.1.id.clone()), "channel_name": t.map(|x| x.1.name.clone())})
        })
        .collect()
}

pub struct Webhooks;

#[async_trait]
impl Module for Webhooks {
    fn id(&self) -> &'static str {
        "webhooks"
    }
    fn title(&self) -> &'static str {
        "Webhooks"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("webhooks")
            .owner()
            .help("Hooks declared in config.yaml.")
            .run(|ctx: Ctx| async move {
                let resolved = ctx.bot.state::<State>().resolved.lock().unwrap().clone();
                let rows: Vec<String> = hooks(&ctx.bot)
                    .iter()
                    .map(|h| {
                        let where_ = resolved
                            .get(&h.name)
                            .map(|t| format!("#{}", t.1.name))
                            .unwrap_or_else(|| "⚠️ channel not found".into());
                        let ev = if h.events.is_empty() { "none".into() } else { h.events.join(", ") };
                        format!("**{}** → {where_} · events: {ev}", h.name)
                    })
                    .collect();
                let body = if rows.is_empty() {
                    "None declared. Add some under `webhooks.hooks` in config.yaml, then `webhooks sync`.".to_string()
                } else {
                    rows.join("\n")
                };
                ctx.embed(&Embed::new("Webhooks").description(body)).await?;
                Ok(())
            })
            .sub(Command::new("sync").owner().help("Re-read config.yaml and create any missing hooks.").run(
                |ctx: Ctx| async move {
                    if let Err(e) = ctx.bot.reload_settings().await {
                        ctx.send(fail(e.to_string())).await?;
                        return Ok(());
                    }
                    let lines = sync(&ctx.bot).await;
                    ctx.send(if lines.is_empty() { "No hooks declared.".to_string() } else { lines.join("\n") })
                        .await?;
                    Ok(())
                },
            ))
            .sub(
                Command::new("rotate")
                    .owner()
                    .usage("<name>")
                    .help("Make a fresh URL for a declared hook (the old one stops working) and DM it.")
                    .run(|ctx: Ctx| async move {
                        let name = ctx.need(0, "name")?;
                        let known = hooks(&ctx.bot).iter().any(|h| h.name == name)
                            && ctx.bot.state::<State>().resolved.lock().unwrap().contains_key(&name);
                        if !known {
                            ctx.send(fail("No such hook, or its channel was not found.")).await?;
                            return Ok(());
                        }
                        let link = rotate_url(&ctx.bot, &name).await?;
                        if ctx.bot.vector.dm(ctx.author(), &format!("**{name}** → `{link}`")).await.is_err() {
                            ctx.send(fail("Made a new hook but couldn't DM you the URL.")).await?;
                            return Ok(());
                        }
                        ctx.send(ok("New URL sent to your DMs.")).await?;
                        Ok(())
                    }),
            )
            .sub(
                Command::new("test").owner().usage("<name>").help("Post a test message through a hook's channel.").run(
                    |ctx: Ctx| async move {
                        let name = ctx.need(0, "name")?;
                        let target = ctx.bot.state::<State>().resolved.lock().unwrap().get(&name).cloned();
                        let Some((_, ch)) = target else {
                            ctx.send(fail("No such hook.")).await?;
                            return Ok(());
                        };
                        ctx.bot
                            .vector
                            .send(
                                &ch.id,
                                &Embed::new("Vectiq webhook test")
                                    .description(format!("Hook **{name}** is wired up."))
                                    .to_markdown(),
                            )
                            .await?;
                        ctx.send(ok("Sent.")).await?;
                        Ok(())
                    },
                ),
            )]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Event::Ready = event {
            sync(bot).await;
            let serve = bot.config().bool("webhooks.server.enabled", false) && bot.vector.sdk().is_some();
            let once = !bot.state::<State>().serving.swap(true, std::sync::atomic::Ordering::SeqCst);
            if serve && once {
                if let Err(e) = crate::web::hooks::serve(bot.clone()).await {
                    tracing::error!("webhook server couldn't start: {e:#}");
                }
            }
        }
    }
    async fn start(&self, bot: &Arc<Bot>) {
        // mirror the listed Vectiq events into each hook's channel
        let mut rx = bot.events.subscribe();
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                let h = match rx.recv().await {
                    Ok(h) => h,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                let resolved = bot.state::<State>().resolved.lock().unwrap().clone();
                for hook in hooks(&bot).into_iter().filter(|x| x.events.contains(&h.kind)) {
                    if let Some((g, ch)) = resolved.get(&hook.name) {
                        if *g == h.guild {
                            let card =
                                Embed::new(&h.title).description(&h.text).footer(format!("{} · {}", hook.name, h.kind));
                            if let Err(e) = bot.vector.send(&ch.id, &card.to_markdown()).await {
                                tracing::warn!("mirror to {} failed: {e:#}", hook.name);
                            }
                        }
                    }
                }
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Webhooks)
}
