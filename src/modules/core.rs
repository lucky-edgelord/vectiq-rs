//! Always on: `!ping`, `!about`, `!help`, `!modules`, `!stats`.

use std::sync::Arc;

use async_trait::async_trait;

use crate::bot::VERSION;
use crate::embed::{fail, Embed};
use crate::framework::{Command, Ctx, Module};

pub struct Core;

fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

#[async_trait]
impl Module for Core {
    fn id(&self) -> &'static str {
        ""
    }
    fn title(&self) -> &'static str {
        "Core"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("ping").help("Check the bot is alive.").run(|ctx: Ctx| async move {
                ctx.send("🏓 pong").await?;
                Ok(())
            }),
            Command::new("about").help("What this bot is.").run(|ctx: Ctx| async move {
                let prefix = ctx.bot.config().prefix();
                let active = ctx.bot.active();
                let on: Vec<&str> = active.iter().filter(|m| !m.id().is_empty()).map(|m| m.id()).collect();
                let on = if on.is_empty() { "core only".to_string() } else { on.join(", ") };
                let n = ctx.bot.vector.communities().await.len();
                ctx.embed(
                    &Embed::new(format!("Vectiq {VERSION}"))
                        .description("Community management for Vector, on SQLite. Written in Rust.")
                        .field("Modules", on, false)
                        .field("Communities", n.to_string(), true)
                        .field("Prefix", prefix, true),
                )
                .await?;
                Ok(())
            }),
            Command::new("help").usage("[command]").help("Show the commands, or how to use one.").run(
                |ctx: Ctx| async move {
                    let topic = ctx.rest(0);
                    match ctx.bot.help(ctx.p(), Some(&topic)) {
                        Ok(e) => ctx.embed(&e).await?,
                        Err(m) => ctx.send(fail(m)).await?,
                    };
                    Ok(())
                },
            ),
            Command::new("modules").alias("features").help("Which modules are on.").run(|ctx: Ctx| async move {
                let lines: Vec<String> = ctx
                    .bot
                    .active()
                    .iter()
                    .filter(|m| !m.id().is_empty())
                    .map(|m| format!("✅ **{}** `{}`", m.title(), m.id()))
                    .collect();
                ctx.embed(&Embed::new("Modules").description(if lines.is_empty() {
                    "Only the core is on.".into()
                } else {
                    lines.join("\n")
                }))
                .await?;
                Ok(())
            }),
            Command::new("stats").help("Uptime and size.").run(|ctx: Ctx| async move {
                let b = &ctx.bot;
                let e = Embed::new("Stats")
                    .field("Uptime", uptime(b.started.elapsed().as_secs()), true)
                    .field("Communities", b.vector.communities().await.len().to_string(), true)
                    .field("Commands", b.walk().len().to_string(), true)
                    .field("Database", format!("schema {}", b.db.version().await.unwrap_or(0)), true);
                ctx.embed(&e).await?;
                Ok(())
            }),
        ]
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Core)
}

#[cfg(test)]
mod tests {
    use super::uptime;

    #[test]
    fn uptime_reads_naturally() {
        assert_eq!(uptime(59), "0m");
        assert_eq!(uptime(3 * 3600 + 120), "3h 2m");
        assert_eq!(uptime(2 * 86400 + 5 * 3600), "2d 5h");
    }
}
