//! Scheduled restore points, and `!restorepoint` for bot owners (Python `cogs/restorepoints.py`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::backup::{self, size};
use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};

pub struct RestorePoints;

async fn scheduled(bot: &Bot) {
    let cfg = bot.config().clone();
    let hours = cfg.f64("backup.every_hours", 24.0);
    if hours <= 0.0 {
        return;
    }
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    if backup::last(&cfg, Some("scheduled")).is_some_and(|p| now - p.created_at < hours * 3600.0) {
        return;
    }
    if let Err(e) = backup::create(&cfg, Some(&bot.db), "Scheduled restore point", "scheduled").await {
        tracing::error!("scheduled restore point failed: {e:#}");
        for o in cfg.owners() {
            let _ = bot.vector.dm(&o, &format!("⚠️ I couldn't make the scheduled restore point: {e}")).await;
        }
    }
}

#[async_trait]
impl Module for RestorePoints {
    fn id(&self) -> &'static str {
        ""
    }
    fn title(&self) -> &'static str {
        "Restore points"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("restorepoint")
            .alias("restorepoints")
            .alias("backup")
            .owner()
            .help("List restore points, newest first.")
            .run(|ctx: Ctx| async move {
                let cfg = ctx.bot.config().clone();
                let points: Vec<_> = backup::list(&cfg).into_iter().take(15).collect();
                if points.is_empty() {
                    ctx.send(ok("No restore points yet. Make one with `restorepoint create <description>`.")).await?;
                    return Ok(());
                }
                let lines: Vec<String> =
                    points.iter().enumerate().map(|(n, p)| format!("`{:>2}` {} · {} · {}\n      {}", n + 1, p.when(), p.kind, size(p.size), p.label)).collect();
                let body = lines.join("\n") + "\n\nGo back with `restorepoint rollback <number>`.";
                ctx.embed(&Embed::new("Restore points").description(body)).await?;
                Ok(())
            })
            .sub(Command::new("create").owner().usage("[description]").help("Make a restore point now, with a description to remember it by.").run(|ctx: Ctx| async move {
                let d = ctx.rest(0);
                let label = if d.is_empty() { format!("Made in chat by {}", ctx.bot.name_of(ctx.author()).await) } else { d };
                let cfg = ctx.bot.config().clone();
                let p = backup::create(&cfg, Some(&ctx.bot.db), &label, "manual").await?;
                ctx.send(ok(format!("Made a restore point: **{}** ({}).", p.label, size(p.size)))).await?;
                Ok(())
            }))
            .sub(Command::new("rollback").owner().usage("<number> [confirm]").help("Go back to a restore point. Add `confirm` to do it.").run(|ctx: Ctx| async move {
                let number = ctx.need(0, "number")?;
                let cfg = ctx.bot.config().clone();
                let Some(p) = backup::get(&cfg, &number) else {
                    ctx.send(fail("No restore point with that number. See `restorepoint`.")).await?;
                    return Ok(());
                };
                if !ctx.arg(1).unwrap_or("").eq_ignore_ascii_case("confirm") {
                    ctx.send(format!(
                        "This takes everything back to **{}** ({}). I'll save how things are now first, so you can undo it.\nType `restorepoint rollback {number} confirm` to go ahead.",
                        p.when(),
                        p.label
                    ))
                    .await?;
                    return Ok(());
                }
                let r = match backup::rollback(&ctx.bot, &p).await {
                    Ok(r) => r,
                    Err(e) => {
                        ctx.send(fail(format!("Can't roll back: {e}"))).await?;
                        return Ok(());
                    }
                };
                let note = if r.restart { " Features that were switched on or off there have been switched back." } else { "" };
                ctx.send(ok(format!(
                    "Rolled back to {}.{note} To undo, roll back to the newest point (`restorepoint rollback 1 confirm`).",
                    p.when()
                )))
                .await?;
                Ok(())
            }))]
    }
    async fn on_event(&self, _bot: &Arc<Bot>, _event: &Event) {}
    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                scheduled(&bot).await;
                tokio::time::sleep(Duration::from_secs(14 * 60)).await;
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(RestorePoints)
}
