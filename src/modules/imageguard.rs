//! Image guard: polices pictures. A blocklist of known pictures always works; nudity detection through
//! Sightengine or your own HTTP endpoint is optional (Python `cogs/imageguard.py`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::bot::Bot;
use crate::db::{i, s};
use crate::embed::{fail, ok, table, Embed};
use crate::enforce::{enforce, exempt, Catch};
use crate::framework::{Command, Ctx, Event, Module};
use crate::imagecheck::{dhash, open_image, score, Unavailable};
use crate::vector::{perm, Incoming};

#[derive(Default)]
struct Warned(Mutex<HashSet<String>>);

fn cfg(bot: &Bot) -> Value {
    bot.config().get("imageguard").cloned().unwrap_or(json!({}))
}
fn f(c: &Value, k: &str, d: f64) -> f64 {
    c.get(k).and_then(Value::as_f64).unwrap_or(d)
}
fn st(c: &Value, k: &str, d: &str) -> String {
    c.get(k).and_then(Value::as_str).unwrap_or(d).to_string()
}
fn b(c: &Value, k: &str, d: bool) -> bool {
    c.get(k).and_then(Value::as_bool).unwrap_or(d)
}

async fn env_score(bot: &Bot, c: &Value, img: &image::RgbImage) -> anyhow::Result<(f64, String)> {
    let env = bot.config().env.clone();
    score(c, img, &move |k: &str| env.get(k).cloned().unwrap_or_default()).await
}

/// (reason, detail) when the picture must go. Nothing for a broken picture.
pub async fn inspect(bot: &Bot, gid: &str, data: &[u8]) -> Option<(String, String)> {
    let c = cfg(bot);
    if data.len() as f64 > f(&c, "max_mb", 15.0) * 1024.0 * 1024.0 {
        return None;
    }
    let bytes = data.to_vec();
    let img = tokio::task::spawn_blocking(move || open_image(&bytes)).await.ok()?.ok()?;
    let img2 = img.clone();
    let h = tokio::task::spawn_blocking(move || dhash(&img2)).await.ok()?;
    if b(&c, "blocklist", true) {
        if let Ok(Some(hit)) = bot.stores.image_blocks.matches(gid, &h, f(&c, "match_distance", 6.0) as u32).await {
            let detail = format!("matches blocked picture #{} {}", hit.id, hit.note).trim().to_string();
            return Some(("that picture isn't allowed here".into(), detail));
        }
    }
    let det = st(&c, "detector", "off");
    if det == "off" {
        return None;
    }
    let (sc, label) = match env_score(bot, &c, &img).await {
        Ok(x) => x,
        Err(e) if e.is::<Unavailable>() => {
            if bot.state::<Warned>().0.lock().unwrap().insert(det.clone()) {
                tracing::error!("image guard: {e}");
            }
            return None;
        }
        Err(e) => {
            tracing::warn!("image guard: the {det} detector failed: {e:#}"); // a flaky API must not remove pictures
            return None;
        }
    };
    if sc >= f(&c, "threshold", 0.7) {
        if b(&c, "remember", true) {
            let _ = bot.stores.image_blocks.add(gid, &h, &format!("auto: {label} {sc:.2}"), &bot.vector.npub()).await;
        }
        return Some(("that picture isn't allowed here".into(), format!("{det}: {label} {sc:.2}")));
    }
    None
}

/// The pictures attached to a message.
async fn pictures(bot: &Bot, m: &Incoming) -> Vec<Vec<u8>> {
    let mut out = vec![];
    for file in m.files.iter().filter(|x| x.is_picture()) {
        match bot.vector.download(file, &m.author).await {
            Ok(d) => out.push(d),
            Err(e) => tracing::warn!("image guard: couldn't download a picture: {e:#}"),
        }
    }
    out
}

pub struct ImageGuard;

#[async_trait]
impl Module for ImageGuard {
    fn id(&self) -> &'static str {
        "imageguard"
    }
    fn title(&self) -> &'static str {
        "ImageGuard"
    }
    fn commands(&self) -> Vec<Command> {
        const NONE: &str = "Attach a picture or reply to a message that has one.";
        vec![Command::new("imageguard")
            .alias("ig")
            .perm(perm::MANAGE_MESSAGES)
            .guild_only()
            .help("Show the image guard's settings.")
            .run(|ctx: Ctx| async move {
                let c = cfg(&ctx.bot);
                let n = ctx.bot.stores.image_blocks.list(&ctx.gid()?).await?.len();
                let det = st(&c, "detector", "off");
                let level = if det != "off" { format!(" (removes at {:.2} and above)", f(&c, "threshold", 0.7)) } else { String::new() };
                let text = format!(
                    "Detector: **{det}**{level}\nBlocked pictures: **{n}**\nAction: **{}**\n\nReply to a picture with `!imageguard block [note]` to block it, `!imageguard list`, `!imageguard unblock <id>`, `!imageguard test` (attach or reply to a picture).",
                    st(&c, "action", "delete")
                );
                ctx.embed(&Embed::new("Image guard").description(text)).await?;
                Ok(())
            })
            .sub(Command::new("block").usage("[note]").help("Block a picture: attach it, or reply to the message that has it.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let pics = pictures(&ctx.bot, &ctx.msg).await;
                if pics.is_empty() {
                    ctx.send(fail(NONE)).await?;
                    return Ok(());
                }
                let note = ctx.rest(0);
                let mut ids = vec![];
                for d in pics {
                    if let Ok(h) = crate::imagecheck::dhash_bytes(&d) {
                        if let Ok(id) = ctx.bot.stores.image_blocks.add(&g, &h, &note, ctx.author()).await {
                            ids.push(format!("#{id}"));
                        }
                    }
                }
                ctx.send(ok(format!("Blocked {} picture(s): {}", ids.len(), ids.join(", ")))).await?;
                Ok(())
            }))
            .sub(Command::new("unblock").usage("<block_id>").help("Allow a blocked picture again.").run(|ctx: Ctx| async move {
                let id = ctx.int(0, "block_id")?;
                let done = ctx.bot.stores.image_blocks.remove(&ctx.gid()?, id).await?;
                ctx.send(if done { ok(format!("Picture #{id} is allowed again.")) } else { fail(format!("No blocked picture #{id}.")) }).await?;
                Ok(())
            }))
            .sub(Command::new("list").help("The blocked pictures.").run(|ctx: Ctx| async move {
                let rows = ctx.bot.stores.image_blocks.list(&ctx.gid()?).await?;
                if rows.is_empty() {
                    ctx.send("No blocked pictures yet.").await?;
                    return Ok(());
                }
                let data: Vec<Vec<String>> = rows
                    .iter()
                    .take(25)
                    .map(|r| vec![i(r, "id").to_string(), Some(s(r, "note")).filter(|n| !n.is_empty()).unwrap_or_else(|| "-".into())])
                    .collect();
                ctx.embed(&Embed::new("Blocked pictures").description(table(&data, Some(&["#", "note"])))).await?;
                Ok(())
            }))
            .sub(Command::new("test").help("Check a picture without removing anything.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let pics = pictures(&ctx.bot, &ctx.msg).await;
                if pics.is_empty() {
                    ctx.send(fail(NONE)).await?;
                    return Ok(());
                }
                let c = cfg(&ctx.bot);
                let det = st(&c, "detector", "off");
                let mut lines = vec![];
                for d in pics {
                    let Ok(img) = open_image(&d) else { continue };
                    let hit = ctx.bot.stores.image_blocks.matches(&g, &dhash(&img), f(&c, "match_distance", 6.0) as u32).await?;
                    let mut line = format!("blocklist: {}", hit.map(|h| format!("#{}", h.id)).unwrap_or_else(|| "no match".into()));
                    if det != "off" {
                        match env_score(&ctx.bot, &c, &img).await {
                            Ok((sc, label)) => line += &format!(" · {det}: {label} {sc:.2}"),
                            Err(e) => line += &format!(" · {det}: {e}"),
                        }
                    }
                    lines.push(line);
                }
                ctx.send(lines.join("\n")).await?;
                Ok(())
            }))]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        let Some(g) = m.community_id.as_deref() else { return };
        if m.files.is_empty() || !bot.serves(g).await || m.text.starts_with(&bot.config().prefix()) {
            return;
        }
        let mut c = cfg(bot);
        let mut ex: Vec<Value> = c.get("exempt_channels").and_then(Value::as_array).cloned().unwrap_or_default();
        ex.extend(c.get("allow_channels").and_then(Value::as_array).cloned().unwrap_or_default());
        c["exempt_channels"] = Value::Array(ex);
        if exempt(bot, m, &c).await {
            return;
        }
        for file in m.files.iter().filter(|x| x.is_picture()) {
            let data = match bot.vector.download(file, &m.author).await {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!("image guard: couldn't download a picture: {e:#}");
                    continue;
                }
            };
            if let Some((reason, detail)) = inspect(bot, g, &data).await {
                let action = st(&c, "action", "delete");
                let catch = Catch {
                    source: "image guard",
                    reason: &reason,
                    detail: &detail,
                    action: &action,
                    timeout_minutes: f(&c, "timeout_minutes", 10.0) as i64,
                    quote: true,
                };
                enforce(bot, m, catch).await;
                return;
            }
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(ImageGuard)
}
