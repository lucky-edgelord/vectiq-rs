//! Echoes every message from every channel into one channel, so staff can see it all in one place
//! (Python `cogs/securitycam.py`). It also keeps the latest messages in memory for the dashboard's live feed.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::{perm, ChannelInfo, Incoming};

pub const KEY: &str = "securitycam:channel";
pub const IGNORE_KEY: &str = "securitycam:ignore";
const MAX_FILES: usize = 8;
const MAX_FILE_BYTES: u64 = 8_000_000;

/// Per community: the latest messages (memory only), the newest sequence number, and echo stats.
#[derive(Default)]
pub struct Feed {
    inner: Mutex<HashMap<String, Room>>,
}

#[derive(Default)]
struct Room {
    buf: VecDeque<Value>,
    seq: i64,
    echoed: i64,
    last: Option<i64>,
}

impl Feed {
    fn remember(&self, gid: &str, size: usize, entry: Value) {
        let mut all = self.inner.lock().unwrap();
        let room = all.entry(gid.to_string()).or_default();
        room.seq += 1;
        let mut e = entry;
        e["seq"] = json!(room.seq);
        room.buf.push_back(e);
        while room.buf.len() > size {
            room.buf.pop_front();
        }
    }
    fn echoed(&self, gid: &str) {
        let mut all = self.inner.lock().unwrap();
        let room = all.entry(gid.to_string()).or_default();
        room.echoed += 1;
        room.last = Some(crate::util::now());
    }
    /// Messages newer than `after` (the last `limit`) and the newest sequence number.
    pub fn recent(&self, gid: &str, after: i64, limit: usize) -> (Vec<Value>, i64) {
        let all = self.inner.lock().unwrap();
        let Some(room) = all.get(gid) else { return (vec![], 0) };
        let rows: Vec<Value> = room.buf.iter().filter(|e| e["seq"].as_i64().unwrap_or(0) > after).cloned().collect();
        let skip = rows.len().saturating_sub(limit.max(1));
        (rows[skip..].to_vec(), room.seq)
    }
    /// (echoed since start, when the last one was).
    pub fn stats(&self, gid: &str) -> (i64, Option<i64>) {
        self.inner.lock().unwrap().get(gid).map(|r| (r.echoed, r.last)).unwrap_or((0, None))
    }
}

/// The channel set with `!securitycam set` (or `securitycam.channel` in config.yaml).
pub async fn camera(bot: &Bot, gid: &str) -> Option<ChannelInfo> {
    let set = bot
        .stores
        .settings
        .get(gid, KEY)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    let reference = if set.is_empty() { bot.config().str("securitycam.channel", "") } else { set };
    if reference.is_empty() {
        None
    } else {
        bot.find_channel(gid, &reference).await
    }
}

/// Channel ids skipped by this community (dashboard) plus names/ids from config.yaml.
pub async fn ignored(bot: &Bot, gid: &str) -> Vec<String> {
    let mut out: Vec<String> = match bot.stores.settings.get(gid, IGNORE_KEY).await.ok().flatten() {
        Some(Value::Array(a)) => {
            a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect()
        }
        _ => vec![],
    };
    out.extend(bot.config().list("securitycam.ignore_channels"));
    out
}

async fn echo(bot: &Bot, m: &Incoming, cam: &str, channel: &str) -> anyhow::Result<()> {
    let name = bot.name_of(&m.author).await;
    let mut e = Embed::new("").author(name, None).footer(format!("#{channel}")).timestamp(m.at as i64);
    e.description = m.text.chars().take(4000).collect();
    let mut files = vec![];
    let mut extra = vec![];
    for f in m.files.iter().take(MAX_FILES) {
        let got = if f.size > MAX_FILE_BYTES {
            Err(anyhow::anyhow!("too big"))
        } else {
            bot.vector.download(f, &m.author).await
        };
        match got {
            Ok(b) => files.push((f.name.clone(), b)),
            Err(_) => extra.push(format!("📎 {} (unavailable)", f.name)), // a link rather than lose the record
        }
    }
    if m.files.len() > MAX_FILES {
        extra.push(format!("…and {} more attachments", m.files.len() - MAX_FILES));
    }
    if m.text.is_empty() && m.files.is_empty() {
        e.description = "*(empty message)*".into();
    }
    if !extra.is_empty() {
        e = e.field("Attachments", extra.join("\n"), false);
    } else if !files.is_empty() && m.text.is_empty() {
        e.description = format!("📎 {} attachment{}", files.len(), if files.len() != 1 { "s" } else { "" });
    }
    if files.is_empty() {
        bot.vector.send(cam, &e.to_markdown()).await?;
        return Ok(());
    }
    bot.vector.send(cam, &e.body_markdown()).await?;
    for (n, b) in files {
        bot.vector.send_bytes(cam, b, &n, "").await?;
    }
    let foot = e.footer_markdown();
    if !foot.is_empty() {
        bot.vector.send(cam, &foot).await?;
    }
    Ok(())
}

pub struct SecurityCam;

fn manage(c: Command) -> Command {
    c.perm(perm::MANAGE_COMMUNITY)
}

#[async_trait]
impl Module for SecurityCam {
    fn id(&self) -> &'static str {
        "securitycam"
    }
    fn title(&self) -> &'static str {
        "SecurityCam"
    }
    fn commands(&self) -> Vec<Command> {
        vec![manage(Command::new("securitycam"))
            .alias("seccam")
            .alias("cam")
            .guild_only()
            .help("Show where messages are being echoed.")
            .run(|ctx: Ctx| async move {
                match camera(&ctx.bot, &ctx.gid()?).await {
                    None => ctx.send(format!("📹 The security cam is off. Turn it on with `{}securitycam set #channel`.", ctx.p())).await?,
                    Some(c) => ctx.send(format!("📹 Every message from every channel is echoed to #{}.", c.name)).await?,
                };
                Ok(())
            })
            .sub(manage(Command::new("set")).usage("[channel]").help("Pick the channel that receives the echoes (default: this channel).").run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let want = ctx.rest(0);
                    let target = if want.is_empty() {
                        let id = ctx.msg.chat_id.clone();
                        let name = ctx.bot.vector.channels(&g).await.into_iter().find(|c| c.id == id).map(|c| c.name).unwrap_or_default();
                        Some(ChannelInfo { id, name })
                    } else {
                        ctx.bot.find_channel(&g, &want).await
                    };
                    let Some(t) = target else {
                        ctx.send(fail(format!("I can't find a channel called '{want}'."))).await?;
                        return Ok(());
                    };
                    ctx.bot.stores.settings.set(&g, KEY, &json!(t.id)).await?;
                    ctx.send(ok(format!(
                        "Security cam on. Everything said in this community is echoed to #{}. Keep that channel private to staff.",
                        t.name
                    )))
                    .await?;
                    Ok(())
                },
            ))
            .sub(manage(Command::new("off")).help("Stop echoing messages.").run(|ctx: Ctx| async move {
                ctx.bot.stores.settings.set(&ctx.gid()?, KEY, &json!("")).await?;
                ctx.send(ok("Security cam off.")).await?;
                Ok(())
            }))]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        let Some(g) = m.community_id.as_deref() else { return };
        if !bot.serves(g).await {
            return;
        }
        let cam = camera(bot, g).await;
        let channels = bot.vector.channels(g).await;
        let chan = channels.iter().find(|c| c.id == m.chat_id).map(|c| c.name.clone()).unwrap_or_default();
        // never echo the camera's own channel (that would loop forever) or ourselves
        let mut skip = cam.as_ref().is_some_and(|c| c.id == m.chat_id) || m.mine || m.author == bot.vector.npub();
        if !skip {
            let ig: Vec<String> =
                ignored(bot, g).await.iter().map(|c| c.trim_start_matches('#').to_lowercase()).collect();
            skip = ig.contains(&m.chat_id.to_lowercase()) || ig.contains(&chan.to_lowercase());
        }
        let (feed_on, size) = {
            let c = bot.config();
            (c.bool("securitycam.dashboard_feed", true), c.i64("securitycam.feed_size", 300).max(20) as usize)
        };
        if !skip && feed_on {
            let entry = json!({
                "at": m.at, "channel_id": m.chat_id, "channel": chan, "author_id": m.author,
                "author": bot.name_of(&m.author).await, "avatar": Value::Null,
                "text": m.text.chars().take(2000).collect::<String>(),
                "attachments": m.attachments.iter().take(8).collect::<Vec<_>>(),
            });
            bot.state::<Feed>().remember(g, size, entry);
        }
        let Some(cam) = cam else { return };
        if skip {
            return;
        }
        match echo(bot, m, &cam.id, &chan).await {
            Ok(()) => bot.state::<Feed>().echoed(g),
            Err(e) => tracing::warn!("could not echo a message: {e:#}"),
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(SecurityCam)
}
