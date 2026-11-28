//! Update check and one-click updater: tells the owners when a newer Vectiq exists and installs it on request
//! (Python `cogs/updates.py`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;

use crate::backup;
use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::updates::{self, UpdateInfo};

pub const NOTIFIED: &str = "updates:notified";
const REPO: &str = "lucky-edgelord/vectiq-rs";

#[derive(Default)]
pub struct State {
    info: tokio::sync::Mutex<Option<UpdateInfo>>,
    running: tokio::sync::Mutex<()>,
}

fn repo(bot: &Bot) -> String {
    // the Python bot's default repo means "not set" here: this is the Rust build
    let r = bot.config().str("updates.repo", REPO);
    if r == "lucky-edgelord/aio-vector-bot" {
        REPO.into()
    } else {
        r
    }
}

pub async fn refresh(bot: &Bot, force: bool) -> UpdateInfo {
    let every = bot.config().f64("updates.every_hours", 12.0).max(0.0) * 3600.0;
    let st = bot.state::<State>();
    let mut cached = st.info.lock().await;
    if let Some(i) = cached.as_ref().filter(|i| !force && ((crate::util::now() - i.checked_at) as f64) < every) {
        return i.clone();
    }
    let info = updates::check(&repo(bot), &updates::root(), None).await;
    *cached = Some(info.clone());
    info
}

async fn tell_owners(bot: &Bot, text: &str) {
    let owners = bot.config().owners();
    for o in owners {
        if let Err(e) = bot.vector.dm(&o, text).await {
            tracing::debug!("couldn't tell {o}: {e:#}"); // closed DMs are normal
        }
    }
}

/// Restore point, pull, build, restart. Shared by the chat command and the dashboard.
pub async fn install(bot: &Bot, who: &str) -> (bool, String) {
    let st = bot.state::<State>();
    let Ok(_one) = st.running.try_lock() else { return (false, "An update is already running.".into()) };
    let info = refresh(bot, true).await;
    if !info.error.is_empty() {
        return (false, format!("Couldn't reach GitHub: {}", info.error));
    }
    if info.behind <= 0 {
        return (false, format!("You're up to date ({}).", info.current));
    }
    if !info.can_update {
        return (false, if info.how.is_empty() { "This copy can't update itself.".into() } else { info.how });
    }
    let cfg = bot.config().clone();
    if let Err(e) =
        backup::create(&cfg, Some(&bot.db), &format!("Before updating to {}", info.latest), "automatic").await
    {
        return (false, format!("Couldn't make a restore point first, so I didn't update: {e}"));
    }
    let root = updates::root();
    let (good, message) = updates::apply(&root, true).await;
    if !good {
        return (false, message);
    }
    tracing::info!("updated by {} to {}", if who.is_empty() { "someone" } else { who }, info.latest);
    *st.info.lock().await = None;
    if bot.config().bool("updates.restart", true) {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            updates::restart(&root);
        });
        return (true, "Updated. Restarting in a few seconds; I'll be back shortly.".into());
    }
    (true, "Updated. Restart Vectiq to run the new version.".into())
}

/// True the first time we see this version, so a failing update isn't retried every half hour.
async fn first_try(bot: &Bot, version: &str) -> bool {
    let s = &bot.stores.settings;
    if s.get("", "updates:auto_tried").await.ok().flatten().and_then(|v| v.as_str().map(String::from)).as_deref()
        == Some(version)
    {
        return false;
    }
    let _ = s.set("", "updates:auto_tried", &json!(version)).await;
    true
}

async fn tick(bot: &Bot) {
    let (check, auto, notify, prefix) = {
        let c = bot.config();
        (
            c.bool("updates.check", true),
            c.bool("updates.auto_install", false),
            c.bool("updates.notify", true),
            c.prefix(),
        )
    };
    if !check {
        return;
    }
    let info = refresh(bot, false).await;
    if !info.error.is_empty() || info.behind <= 0 {
        return;
    }
    if auto && info.can_update {
        if first_try(bot, &info.latest).await {
            let (good, message) = install(bot, "automatic update").await;
            let text = if good {
                format!("Vectiq updated itself to {}. {message}", info.latest)
            } else {
                format!("Vectiq tried to update itself to {} but couldn't: {message} Update by hand from the dashboard's Updates page.", info.latest)
            };
            tell_owners(bot, &text).await;
        }
        return;
    }
    if !notify {
        return;
    }
    let s = &bot.stores.settings;
    if s.get("", NOTIFIED).await.ok().flatten().and_then(|v| v.as_str().map(String::from)).as_deref()
        == Some(info.latest.as_str())
    {
        return;
    }
    let _ = s.set("", NOTIFIED, &json!(info.latest)).await;
    let changes = if info.kind == "git" { format!(", {} changes", info.behind) } else { String::new() };
    let text = format!(
        "A newer Vectiq is ready ({} → {}{changes}). Update from the dashboard's Updates page, or send me `{prefix}update now`.",
        info.current, info.latest
    );
    tell_owners(bot, &text).await;
}

pub struct Updates;

#[async_trait]
impl Module for Updates {
    fn id(&self) -> &'static str {
        ""
    }
    fn title(&self) -> &'static str {
        "Updates"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("update")
            .owner()
            .help("Check for a newer Vectiq.")
            .run(|ctx: Ctx| async move {
                let info = refresh(&ctx.bot, true).await;
                if !info.error.is_empty() {
                    ctx.send(fail(format!("Couldn't check: {}", info.error))).await?;
                    return Ok(());
                }
                if info.behind <= 0 {
                    ctx.send(ok(format!("You're up to date ({}).", info.current))).await?;
                    return Ok(());
                }
                let hint =
                    if info.can_update { format!("`{}update now` installs it", ctx.p()) } else { info.how.clone() };
                let mut card = Embed::new("A newer Vectiq is available")
                    .description(hint)
                    .field("Now", &info.current, true)
                    .field("Newest", &info.latest, true);
                if !info.changes.is_empty() {
                    card = card.field(
                        "What's new",
                        info.changes.iter().take(8).map(|c| format!("• {c}")).collect::<Vec<_>>().join("\n"),
                        false,
                    );
                }
                ctx.embed(&card).await?;
                Ok(())
            })
            .sub(Command::new("now").owner().help("Install the newest Vectiq and restart.").run(
                |ctx: Ctx| async move {
                    ctx.send("⏳ Updating…").await?;
                    let (good, message) = install(&ctx.bot, ctx.author()).await;
                    ctx.send(if good { ok(message) } else { fail(message) }).await?;
                    Ok(())
                },
            ))]
    }
    async fn on_event(&self, _bot: &Arc<Bot>, _event: &Event) {}
    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                tick(&bot).await;
                tokio::time::sleep(Duration::from_secs(29 * 60)).await;
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Updates)
}
