//! Music and video in voice channels, with the commands people know from the big Discord music bots (Python
//! `cogs/media.py`). Needs the `voice` feature, and `ffmpeg` and `yt-dlp` on the PATH.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{CmdError, Command, Ctx, Event, Module};
use crate::media::player::{control, lookup, source, Player};
use crate::media::{clock, parse_time, Track, FILTERS, LOOP_MODES};
use crate::render::media::queue_card;
use crate::vector::{perm, ChannelInfo};

const ONLY: &str = "Media only works inside a community.";

#[derive(Default)]
pub struct State {
    pub players: Mutex<HashMap<String, Arc<Player>>>,
    /// someone picking a search result: (chat, author) -> their next message
    picks: Mutex<HashMap<(String, String), tokio::sync::oneshot::Sender<String>>>,
}

pub fn player(bot: &Bot, gid: &str) -> Option<Arc<Player>> {
    bot.state::<State>().players.lock().unwrap().get(gid).cloned()
}

fn drop_player(bot: &Bot, gid: &str) {
    bot.state::<State>().players.lock().unwrap().remove(gid);
}

/// The voice channel `npub` is in, or None.
pub async fn voice_channel_of(bot: &Bot, gid: &str, npub: &str) -> Option<ChannelInfo> {
    bot.vector.channels(gid).await.into_iter().find(|c| bot.vector.voice_members(&c.id).iter().any(|m| m == npub))
}

fn listeners(bot: &Bot, p: &Player) -> Vec<String> {
    let me = bot.vector.npub();
    bot.vector.voice_members(&p.link.channel_id()).into_iter().filter(|n| *n != me).collect()
}

async fn channel_name(bot: &Bot, gid: &str, id: &str) -> String {
    bot.vector.channels(gid).await.into_iter().find(|c| c.id == id).map(|c| c.name).unwrap_or_else(|| "voice".into())
}

pub async fn is_dj(bot: &Bot, gid: &str, npub: &str, p: Option<&Player>) -> bool {
    let v = &bot.vector;
    if v.is_owner(gid, npub)
        || v.is_admin(gid, npub)
        || v.can(gid, npub, perm::MANAGE_CHANNELS)
        || v.can(gid, npub, perm::MANAGE_COMMUNITY)
    {
        return true;
    }
    let role = bot.config().str("media.dj_role", "DJ");
    if role.is_empty() {
        return true;
    }
    let mine = v.member_roles(gid, npub).await;
    if v.roles(gid).await.iter().any(|r| mine.contains(&r.id) && (r.name.eq_ignore_ascii_case(&role) || r.id == role)) {
        return true;
    }
    p.is_some_and(|p| listeners(bot, p).len() <= 1) // alone with the bot
}

/// The player, if the author is in its channel (and a DJ when `dj`). Says why not otherwise.
async fn need_player(ctx: &Ctx, dj: bool) -> Result<Option<Arc<Player>>, CmdError> {
    let g = ctx.gid()?;
    let Some(p) = player(&ctx.bot, &g) else {
        ctx.send(fail("I'm not playing anything. Start with `play <song or link>`.")).await?;
        return Ok(None);
    };
    let here = voice_channel_of(&ctx.bot, &g, ctx.author()).await;
    if here.is_none_or(|c| c.id != p.link.channel_id()) {
        ctx.send(fail(format!("Join #{} first.", channel_name(&ctx.bot, &g, &p.link.channel_id()).await))).await?;
        return Ok(None);
    }
    if dj && !is_dj(&ctx.bot, &g, ctx.author(), Some(&p)).await {
        ctx.send(fail(format!(
            "Only DJs can do that (the **{}** role, or staff).",
            ctx.bot.config().str("media.dj_role", "DJ")
        )))
        .await?;
        return Ok(None);
    }
    Ok(Some(p))
}

/// Join the author's voice channel (or reuse the player). None after saying why not.
async fn connect(ctx: &Ctx) -> Result<Option<Arc<Player>>, CmdError> {
    let g = ctx.gid()?;
    let Some(ch) = voice_channel_of(&ctx.bot, &g, ctx.author()).await else {
        ctx.send(fail("Join a voice channel first.")).await?;
        return Ok(None);
    };
    if let Some(p) = player(&ctx.bot, &g) {
        if p.link.channel_id() == ch.id {
            *p.text_channel.lock().unwrap() = ctx.msg.chat_id.clone();
            return Ok(Some(p));
        }
        let busy = p.inner.lock().await.queue.current.is_some();
        if busy && !is_dj(&ctx.bot, &g, ctx.author(), Some(&p)).await {
            ctx.send(fail(format!(
                "I'm already playing in #{}.",
                channel_name(&ctx.bot, &g, &p.link.channel_id()).await
            )))
            .await?;
            return Ok(None);
        }
        p.leave().await; // moving: a call is per channel, so leave and join again
        drop_player(&ctx.bot, &g);
    }
    let link = match ctx.bot.vector.join_voice(&ch.id).await {
        Ok(l) => l,
        Err(e) => {
            ctx.send(fail(format!("I couldn't join #{}: {e}", ch.name))).await?;
            return Ok(None);
        }
    };
    let community = ctx.bot.vector.community_name(&g).await;
    let p = Arc::new(Player::new(&ctx.bot, &g, &community, link, &ctx.msg.chat_id));
    ctx.bot.state::<State>().players.lock().unwrap().insert(g, p.clone());
    Ok(Some(p))
}

async fn find(ctx: &Ctx, query: &str, limit: usize) -> Result<Option<Vec<Track>>, CmdError> {
    let name = ctx.bot.name_of(ctx.author()).await;
    let how = lookup(&ctx.bot, ctx.author(), &name, limit);
    let q = query.trim_matches(['<', '>']);
    let mut tracks = match source(&ctx.bot).search(q, &how).await {
        Ok(t) => t,
        Err(e) => {
            let msg = e.to_string();
            let text = if msg.starts_with("media needs") {
                msg
            } else {
                format!("I couldn't find that: {}", msg.chars().take(200).collect::<String>())
            };
            ctx.send(fail(text)).await?;
            return Ok(None);
        }
    };
    let limit_s = ctx.bot.config().i64("media.max_track_minutes", 0) * 60;
    if limit_s > 0 {
        tracks.retain(|t| t.live || t.duration == 0 || t.duration <= limit_s);
    }
    if tracks.is_empty() {
        ctx.send(fail("Nothing found.")).await?;
        return Ok(None);
    }
    Ok(Some(tracks))
}

async fn enqueue(ctx: &Ctx, query: &str, front: bool) -> Result<(), CmdError> {
    enqueue_as(ctx, query, front, false).await
}

/// `video`: play every track as video (Bot TV), even search hits.
async fn enqueue_as(ctx: &Ctx, query: &str, front: bool, video: bool) -> Result<(), CmdError> {
    let Some(p) = connect(ctx).await? else { return Ok(()) };
    if video && !p.can_video(&ctx.bot) {
        ctx.send(fail("Video is off here (`media.video`), or this build can't send it.")).await?;
        return Ok(());
    }
    let Some(mut tracks) = find(ctx, query, 1).await? else { return Ok(()) };
    if video {
        for t in &mut tracks {
            t.video = true;
        }
    }
    let (added, idle, len, max) = {
        let mut st = p.inner.lock().await;
        let n = st.queue.add(tracks.clone(), front);
        (n, st.queue.current.is_none(), st.queue.len(), st.queue.max_size)
    };
    if added == 0 {
        ctx.send(fail(format!("The queue is full ({max} tracks)."))).await?;
        return Ok(());
    }
    if idle {
        Player::play_next(ctx.bot.clone(), p.clone(), false).await;
    } else if added == 1 {
        let at = if front { "next".to_string() } else { format!("#{len}") };
        ctx.send(ok(format!("Queued **{}** `{}` ({at}).", tracks[0].title, tracks[0].length()))).await?;
    }
    if added > 1 {
        let left = if added < tracks.len() {
            format!(" (the queue is full, {} left out)", tracks.len() - added)
        } else {
            String::new()
        };
        ctx.send(ok(format!("Queued {added} tracks{left}."))).await?;
    }
    Ok(())
}

async fn send_queue(bot: &Bot, chat: &str, p: &Player, page: usize) -> anyhow::Result<()> {
    let (rows, current, state, len, total) = {
        let st = p.inner.lock().await;
        let pages = st.queue.len().div_ceil(10).max(1);
        let page = page.clamp(1, pages);
        (st.queue.page(page, 10), st.queue.current.clone(), p.state_of(&st), st.queue.len(), st.queue.total_seconds())
    };
    let pages = len.div_ceil(10).max(1);
    let page = page.clamp(1, pages);
    if bot.config().bool("media.cards", true) {
        let mut cards = vec![];
        for (n, t) in &rows {
            cards.push((*n, p.card_track(t).await));
        }
        let cur = match &current {
            Some(t) => Some(p.card_track(t).await),
            None => None,
        };
        let (st2, community) = (state.clone(), p.community.clone());
        if let Ok(Ok(png)) =
            tokio::task::spawn_blocking(move || queue_card(cur.as_ref(), &st2, &cards, page, pages, &community)).await
        {
            let more = if page < pages { format!(" `queue {}` for more.", page + 1) } else { String::new() };
            bot.vector
                .send_bytes(chat, png, "queue.png", &format!("📜 Queue: {len} songs · {}.{more}", clock(total as f64)))
                .await?;
            return Ok(());
        }
        tracing::error!("media: couldn't draw the queue card"); // fall back to text
    }
    let lines: Vec<String> =
        rows.iter().map(|(i, t)| format!("`{i}.` **{}** `{}` · {}", t.title, t.length(), t.requester_name)).collect();
    let head = current
        .map(|c| format!("**Now:** {} `{}/{}`\n\n", c.title, clock(p.position()), c.length()))
        .unwrap_or_default();
    let pg = if pages > 1 { format!(" · page {page}/{pages}") } else { String::new() };
    let foot = format!("\n\n{len} songs · {} · loop {}{pg}", clock(total as f64), state.loop_mode);
    let body =
        format!("{head}{}{foot}", if lines.is_empty() { "Nothing up next.".to_string() } else { lines.join("\n") });
    bot.vector.send(chat, &Embed::new("Queue").description(body).to_markdown()).await?;
    Ok(())
}

async fn vote_skip(bot: &Arc<Bot>, p: &Arc<Player>, who: &str, gid: &str, say: &str) -> String {
    let current = p.inner.lock().await.queue.current.clone();
    let Some(t) = current else { return String::new() };
    if is_dj(bot, gid, who, Some(p)).await || who == t.requester {
        Player::skip(bot, p).await;
        return format!("⏭️ {say}skipped **{}**.", t.title);
    }
    let votes = {
        let mut st = p.inner.lock().await;
        st.votes.insert(who.to_string());
        st.votes.len()
    };
    let ratio = bot.config().f64("media.vote_skip_ratio", 0.5);
    let need = ((listeners(bot, p).len() as f64 * ratio).ceil() as usize).max(1);
    if votes >= need {
        Player::skip(bot, p).await;
        return format!("⏭️ Vote passed, skipped **{}**.", t.title);
    }
    format!("🗳️ Skip vote {votes}/{need}.")
}

fn cycle(mode: &str) -> &'static str {
    let i = LOOP_MODES.iter().position(|m| *m == mode).unwrap_or(0);
    LOOP_MODES[(i + 1) % LOOP_MODES.len()]
}

fn cmd(name: &'static str) -> Command {
    Command::new(name).guild_only_with(ONLY)
}

fn pos(ctx: &Ctx, i: usize, name: &str) -> Result<usize, CmdError> {
    Ok(ctx.int(i, name)?.max(0) as usize)
}

pub struct Media;

#[async_trait]
impl Module for Media {
    fn id(&self) -> &'static str {
        "media"
    }
    fn title(&self) -> &'static str {
        "Media"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            cmd("play")
                .alias("p")
                .usage("<query>")
                .help("Play a song: search words, or a YouTube, SoundCloud, Bandcamp or audio link (playlists too).")
                .run(|ctx: Ctx| async move {
                    let q = ctx.rest(0);
                    if q.is_empty() {
                        ctx.send("What should I play? `play <song name or link>`. Mini games are `game <name>`.")
                            .await?;
                        return Ok(());
                    }
                    enqueue(&ctx, &q, false).await
                }),
            cmd("watch")
                .alias("tv")
                .alias("pv")
                .alias("playvideo")
                .usage("<query>")
                .help("Bot TV: play a video, picture and sound, as the bot's camera. Search words or a link.")
                .run(|ctx: Ctx| async move {
                    let q = ctx.rest(0);
                    if q.is_empty() {
                        ctx.send(
                            "What should I show? `watch <video name or link>`. Turn on video in the call to see it.",
                        )
                        .await?;
                        return Ok(());
                    }
                    enqueue_as(&ctx, &q, false, true).await
                }),
            cmd("playnext")
                .alias("pn")
                .alias("playtop")
                .usage("<query>")
                .help("Put a song at the front of the queue.")
                .run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    if let Some(p) = player(&ctx.bot, &g) {
                        if !is_dj(&ctx.bot, &g, ctx.author(), Some(&p)).await {
                            ctx.send(fail("Only DJs can jump the queue.")).await?;
                            return Ok(());
                        }
                    }
                    let q = ctx.need(0, "query")?;
                    enqueue(
                        &ctx,
                        &format!(
                            "{q}{}",
                            if ctx.rest(1).is_empty() { String::new() } else { format!(" {}", ctx.rest(1)) }
                        ),
                        true,
                    )
                    .await
                }),
            cmd("search")
                .alias("find")
                .usage("<query>")
                .help("Show the top results and pick one by typing its number.")
                .run(|ctx: Ctx| async move {
                    let q = ctx.rest(0);
                    if q.is_empty() {
                        return Err(crate::framework::usage("query is a required argument that is missing."));
                    }
                    let Some(tracks) = find(&ctx, &q, 5).await? else { return Ok(()) };
                    let lines: Vec<String> = tracks
                        .iter()
                        .enumerate()
                        .map(|(i, t)| format!("`{}.` **{}** `{}` · {}", i + 1, t.title, t.length(), t.uploader))
                        .collect();
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let key = (ctx.msg.chat_id.clone(), ctx.author().to_string());
                    ctx.bot.state::<State>().picks.lock().unwrap().insert(key.clone(), tx);
                    ctx.embed(
                        &Embed::new("Pick a track").description(lines.join("\n") + "\n\nType a number, or `cancel`."),
                    )
                    .await?;
                    let reply = tokio::time::timeout(Duration::from_secs(30), rx).await;
                    ctx.bot.state::<State>().picks.lock().unwrap().remove(&key);
                    let pick = match reply {
                        Ok(Ok(text)) => text.trim().parse::<usize>().ok().filter(|n| (1..=tracks.len()).contains(n)),
                        _ => None,
                    };
                    let Some(n) = pick else {
                        ctx.send("Search closed.").await?;
                        return Ok(());
                    };
                    let Some(p) = connect(&ctx).await? else { return Ok(()) };
                    let t = tracks[n - 1].clone();
                    let idle = {
                        let mut st = p.inner.lock().await;
                        st.queue.add(vec![t.clone()], false);
                        st.queue.current.is_none()
                    };
                    if idle {
                        Player::play_next(ctx.bot.clone(), p, false).await;
                    } else {
                        ctx.send(ok(format!("Queued **{}**.", t.title))).await?;
                    }
                    Ok(())
                }),
            cmd("join").help("Join your voice channel.").run(|ctx: Ctx| async move {
                if let Some(p) = connect(&ctx).await? {
                    let name = channel_name(&ctx.bot, &ctx.gid()?, &p.link.channel_id()).await;
                    ctx.send(ok(format!("Joined #{name}."))).await?;
                }
                Ok(())
            }),
            cmd("leave").alias("dc").alias("disconnect").alias("stop").help("Stop and leave the voice channel.").run(
                |ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    p.leave().await;
                    drop_player(&ctx.bot, &ctx.gid()?);
                    ctx.send("👋 Bye!").await?;
                    Ok(())
                },
            ),
            cmd("pause").help("Pause the music.").run(|ctx: Ctx| async move {
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                if p.showing_video() {
                    ctx.send(fail("Videos can't pause. `skip` or `stop` instead.")).await?;
                    return Ok(());
                }
                if !p.paused() && p.inner.lock().await.queue.current.is_some() {
                    p.pause();
                    ctx.send("⏸️ Paused. `resume` to carry on.").await?;
                }
                Ok(())
            }),
            cmd("resume").alias("unpause").help("Carry on playing.").run(|ctx: Ctx| async move {
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                if p.paused() {
                    p.resume();
                    ctx.send("▶️ Playing.").await?;
                }
                Ok(())
            }),
            cmd("skip")
                .alias("s")
                .alias("next")
                .help("Skip the song (DJs and whoever added it skip at once; others vote).")
                .run(|ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, false).await? else { return Ok(()) };
                    let text = vote_skip(&ctx.bot, &p, ctx.author(), &ctx.gid()?, "").await;
                    let text = text.replacen("⏭️ skipped", "⏭️ Skipped", 1);
                    if !text.is_empty() {
                        ctx.send(text).await?;
                    }
                    Ok(())
                }),
            cmd("forceskip").alias("fs").help("Skip without a vote.").run(|ctx: Ctx| async move {
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                let cur = p.inner.lock().await.queue.current.clone();
                if let Some(t) = cur {
                    Player::skip(&ctx.bot, &p).await;
                    ctx.send(format!("⏭️ Skipped **{}**.", t.title)).await?;
                }
                Ok(())
            }),
            cmd("skipto").alias("st").alias("jump").usage("<position>").help("Jump to a song in the queue.").run(
                |ctx: Ctx| async move {
                    let n = pos(&ctx, 0, "position")?;
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let (good, len) = {
                        let mut st = p.inner.lock().await;
                        (st.queue.skip_to(n), st.queue.len())
                    };
                    if !good {
                        ctx.send(fail(format!("The queue has {len} songs."))).await?;
                        return Ok(());
                    }
                    Player::skip(&ctx.bot, &p).await;
                    Ok(())
                },
            ),
            cmd("back").alias("previous").alias("prev").help("Play the previous song again.").run(
                |ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    if p.inner.lock().await.queue.back().is_none() {
                        ctx.send(fail("There's no previous song.")).await?;
                        return Ok(());
                    }
                    Player::skip(&ctx.bot, &p).await;
                    Ok(())
                },
            ),
            cmd("replay").alias("restart").help("Start the song again.").run(|ctx: Ctx| async move {
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                Player::restart_at(&ctx.bot, &p, 0.0).await?;
                ctx.send("⏮️ From the top.").await?;
                Ok(())
            }),
            cmd("seek").usage("<time>").help("Go to a time: `seek 1:30`, `seek +30`, `seek -10`.").run(
                |ctx: Ctx| async move {
                    let to = ctx.need(0, "to")?;
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let Some(t) = p.inner.lock().await.queue.current.clone() else { return Ok(()) };
                    if t.live {
                        ctx.send(fail("You can't seek in a live stream.")).await?;
                        return Ok(());
                    }
                    if p.showing_video() {
                        ctx.send(fail("Videos play from the start; `replay` starts this one again.")).await?;
                        return Ok(());
                    }
                    let rel = to.starts_with(['+', '-']);
                    let Some(secs) = parse_time(to.trim_start_matches(['+', '-'])) else {
                        ctx.send(fail("Give a time like 1:30, 90 or +30.")).await?;
                        return Ok(());
                    };
                    let target = if rel {
                        p.position() + if to.starts_with('+') { secs as f64 } else { -(secs as f64) }
                    } else {
                        secs as f64
                    };
                    if t.duration > 0 && target >= t.duration as f64 {
                        ctx.send(fail(format!("The song is only {} long.", t.length()))).await?;
                        return Ok(());
                    }
                    Player::restart_at(&ctx.bot, &p, target).await?;
                    ctx.send(format!("⏩ {}", clock(target))).await?;
                    Ok(())
                },
            ),
            cmd("nowplaying").alias("np").alias("current").help("What's playing, with the controls.").run(
                |ctx: Ctx| async move {
                    let p = player(&ctx.bot, &ctx.gid()?);
                    let cur = match &p {
                        Some(p) => p.inner.lock().await.queue.current.clone(),
                        None => None,
                    };
                    match (p, cur) {
                        (Some(p), Some(t)) => {
                            Player::announce(&ctx.bot, &p, &t, Some(&ctx.msg.chat_id)).await;
                        }
                        _ => {
                            ctx.send("Nothing is playing.").await?;
                        }
                    }
                    Ok(())
                },
            ),
            cmd("queue").alias("q").usage("[page]").help("The queue.").run(|ctx: Ctx| async move {
                let page = if ctx.arg(0).is_some() { pos(&ctx, 0, "page")? } else { 1 };
                let p = player(&ctx.bot, &ctx.gid()?);
                let empty = match &p {
                    Some(p) => {
                        let st = p.inner.lock().await;
                        st.queue.current.is_none() && st.queue.is_empty()
                    }
                    None => true,
                };
                match p {
                    Some(p) if !empty => send_queue(&ctx.bot, &ctx.msg.chat_id, &p, page).await?,
                    _ => {
                        ctx.send("The queue is empty.").await?;
                    }
                }
                Ok(())
            }),
            cmd("remove").alias("rm").usage("<position>").help("Remove a song (your own, or any as a DJ).").run(
                |ctx: Ctx| async move {
                    let n = pos(&ctx, 0, "position")?;
                    let Some(p) = need_player(&ctx, false).await? else { return Ok(()) };
                    let (t, len) = {
                        let st = p.inner.lock().await;
                        (n.checked_sub(1).and_then(|i| st.queue.tracks.get(i).cloned()), st.queue.len())
                    };
                    let Some(t) = t else {
                        ctx.send(fail(format!("The queue has {len} songs."))).await?;
                        return Ok(());
                    };
                    if !is_dj(&ctx.bot, &ctx.gid()?, ctx.author(), Some(&p)).await && t.requester != ctx.author() {
                        ctx.send(fail("You can only remove songs you added.")).await?;
                        return Ok(());
                    }
                    p.inner.lock().await.queue.remove(n);
                    ctx.send(ok(format!("Removed **{}**.", t.title))).await?;
                    Ok(())
                },
            ),
            cmd("move").alias("mv").usage("<from> <to>").help("Move a song in the queue.").run(|ctx: Ctx| async move {
                let (a, b) = (pos(&ctx, 0, "src")?, pos(&ctx, 1, "dest")?);
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                let (moved, len) = {
                    let mut st = p.inner.lock().await;
                    (st.queue.move_track(a, b), st.queue.len())
                };
                match moved {
                    Some(t) => ctx.send(ok(format!("Moved **{}** to #{b}.", t.title))).await?,
                    None => ctx.send(fail(format!("The queue has {len} songs."))).await?,
                };
                Ok(())
            }),
            cmd("shuffle").help("Shuffle the queue.").run(|ctx: Ctx| async move {
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                p.inner.lock().await.queue.shuffle();
                ctx.send("🔀 Shuffled.").await?;
                Ok(())
            }),
            cmd("clearqueue").alias("cq").help("Empty the queue.").run(|ctx: Ctx| async move {
                let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                let n = p.inner.lock().await.queue.clear();
                ctx.send(ok(format!("Cleared {n} songs."))).await?;
                Ok(())
            }),
            cmd("removedupes").alias("dedupe").help("Remove repeated songs from the queue.").run(
                |ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let n = p.inner.lock().await.queue.dedupe();
                    ctx.send(ok(format!("Removed {n} duplicates."))).await?;
                    Ok(())
                },
            ),
            cmd("leavecleanup").help("Remove songs added by people who left the voice channel.").run(
                |ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let here = listeners(&ctx.bot, &p);
                    let n = {
                        let mut st = p.inner.lock().await;
                        let gone: std::collections::HashSet<String> = st
                            .queue
                            .tracks
                            .iter()
                            .map(|t| t.requester.clone())
                            .filter(|r| !r.is_empty() && !here.contains(r))
                            .collect();
                        gone.iter().map(|r| st.queue.remove_by(r)).sum::<usize>()
                    };
                    ctx.send(ok(format!("Removed {n} songs."))).await?;
                    Ok(())
                },
            ),
            cmd("loop")
                .alias("repeat")
                .alias("l")
                .usage("[mode]")
                .help("Loop off, track or queue (no mode: the next one).")
                .run(|ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let mut st = p.inner.lock().await;
                    let asked = ctx.arg(0).unwrap_or("").to_lowercase();
                    let mode = match asked.as_str() {
                        "" => cycle(st.queue.loop_mode),
                        "song" | "one" | "single" | "track" => "track",
                        "all" | "queue" => "queue",
                        "off" => "off",
                        _ => {
                            drop(st);
                            ctx.send(fail("Use `loop off`, `loop track` or `loop queue`.")).await?;
                            return Ok(());
                        }
                    };
                    st.queue.loop_mode = mode;
                    drop(st);
                    ctx.send(format!("🔁 Loop: **{mode}**")).await?;
                    Ok(())
                }),
            cmd("volume").alias("vol").alias("v").usage("[percent]").help("Show or set the volume.").run(
                |ctx: Ctx| async move {
                    let set = ctx.arg(0).is_some();
                    let pct = if set { Some(ctx.int(0, "percent")?) } else { None };
                    let Some(p) = need_player(&ctx, set).await? else { return Ok(()) };
                    let Some(pct) = pct else {
                        ctx.send(format!("🔊 {}%", p.volume())).await?;
                        return Ok(());
                    };
                    let top = ctx.bot.config().i64("media.max_volume", 150);
                    if !(0..=top).contains(&pct) {
                        ctx.send(fail(format!("Pick 0 to {top}."))).await?;
                        return Ok(());
                    }
                    p.set_volume(pct as u32);
                    let note =
                        if p.showing_video() { " (from the next song; videos play at their own volume)" } else { "" };
                    ctx.send(format!("🔊 {pct}%{note}")).await?;
                    Ok(())
                },
            ),
            cmd("filter")
                .alias("fx")
                .alias("effect")
                .usage("[name]")
                .help("Sound filters: bassboost, nightcore, vaporwave… or off.")
                .run(|ctx: Ctx| async move {
                    let name = ctx.arg(0).unwrap_or("").to_lowercase();
                    if name.is_empty() {
                        let all: Vec<String> = FILTERS.iter().map(|f| format!("`{}`", f.0)).collect();
                        ctx.send(format!("Filters: {}, `off`", all.join(", "))).await?;
                        return Ok(());
                    }
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let off = ["off", "none", "clear"].contains(&name.as_str());
                    if !off && crate::media::filter(&name).is_none() {
                        let all: Vec<&str> = FILTERS.iter().map(|f| f.0).collect();
                        ctx.send(fail(format!("Unknown filter. Try: {}", all.join(", ")))).await?;
                        return Ok(());
                    }
                    let live = {
                        let mut st = p.inner.lock().await;
                        st.filter = if off { String::new() } else { name.clone() };
                        st.queue.current.as_ref().map(|t| t.live)
                    };
                    let shown = if off { "off" } else { &name };
                    if p.showing_video() {
                        ctx.send(format!("🎛️ Filter: **{shown}** (from the next song; videos play as they are)"))
                            .await?;
                        return Ok(());
                    }
                    if live == Some(false) {
                        Player::restart_at(&ctx.bot, &p, p.position()).await?;
                    }
                    ctx.send(format!("🎛️ Filter: **{shown}**")).await?;
                    Ok(())
                }),
            cmd("247").alias("stay").alias("24/7").help("Stay in the channel even when it's empty or idle.").run(
                |ctx: Ctx| async move {
                    let Some(p) = need_player(&ctx, true).await? else { return Ok(()) };
                    let on = {
                        let mut st = p.inner.lock().await;
                        st.stay = !st.stay;
                        st.stay
                    };
                    ctx.send(format!("🌙 24/7 mode is **{}**.", if on { "on" } else { "off" })).await?;
                    Ok(())
                },
            ),
            cmd("visualizer")
                .alias("viz")
                .alias("visualiser")
                .help(
                    "A MilkDrop-style light show as video while music plays: `visualizer on`, `off`, `next`, \
                     `previous`, `list`, or a look's name or number. No argument says what's showing.",
                )
                .run(|ctx: Ctx| async move {
                    let what = ctx.rest(0).trim().to_string();
                    let word = what.to_lowercase();
                    const NONE: &str = "This bot's Vector SDK has no visualizer yet.";
                    if matches!(word.as_str(), "list" | "presets" | "looks") {
                        let names = crate::vector::visualizer_presets();
                        if names.is_empty() {
                            ctx.send(fail(NONE)).await?;
                            return Ok(());
                        }
                        let rows: Vec<String> =
                            names.iter().enumerate().map(|(i, n)| format!("`{}.` {n}", i + 1)).collect();
                        ctx.send(format!("🎨 Looks:\n{}", rows.join("\n"))).await?;
                        return Ok(());
                    }
                    let Some(p) = need_player(&ctx, !what.is_empty()).await? else { return Ok(()) };
                    let text = if what.is_empty() {
                        match p.visualizer() {
                            Some(v) => format!("🌈 The visualizer is on: **{v}**."),
                            None => "🌈 The visualizer is off. Turn it on with `visualizer on`.".into(),
                        }
                    } else if !p.can_visualize() {
                        fail(NONE)
                    } else if matches!(word.as_str(), "on" | "start" | "show") {
                        match p.show_visualizer().await {
                            Ok(_) if p.showing_video() => "🌈 The visualizer comes on after this video.".into(),
                            Ok(v) => format!("🌈 Visualizer on: **{v}**. Turn on video in the call to watch."),
                            Err(e) => fail(format!("I couldn't start the visualizer: {e}")),
                        }
                    } else if matches!(word.as_str(), "off" | "stop" | "hide") {
                        p.hide_visualizer();
                        "🌈 Visualizer off.".into()
                    } else {
                        let how = match word.as_str() {
                            "next" => "next",
                            "previous" | "prev" | "back" => "previous",
                            _ => what.as_str(),
                        };
                        match p.change_preset(how) {
                            Some(v) => format!(
                                "🎨 Look: **{v}**{}",
                                if p.visualizer().is_some() { "" } else { " (when the visualizer is on)" }
                            ),
                            None => fail("I don't know that look. `visualizer list` shows them."),
                        }
                    };
                    ctx.send(text).await?;
                    Ok(())
                }),
        ]
    }

    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        match event {
            Event::Message(m) => {
                let key = (m.chat_id.clone(), m.author.clone());
                if let Some(tx) = bot.state::<State>().picks.lock().unwrap().remove(&key) {
                    let _ = tx.send(m.text.clone());
                }
            }
            Event::Reaction { message_id, emoji, by, community_id: Some(g), .. } => {
                press(bot, g, message_id, emoji, by).await
            }
            Event::ReactionRemoved { message_id, by, community_id: Some(g), still, .. } => {
                // reactions toggle, so taking one back presses the button again: the one no longer held
                for (e, _) in crate::media::player::CONTROLS {
                    if !still.iter().any(|s| s.replace('\u{fe0f}', "") == e) {
                        let np =
                            player(bot, g).and_then(|p| p.inner.try_lock().ok().and_then(|st| st.np_message.clone()));
                        if np.as_deref() == Some(message_id.as_str()) {
                            // only one button changes per event; the first missing one is the best guess
                            press(bot, g, message_id, e, by).await;
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                watch(&bot).await;
            }
        });
    }
}

async fn press(bot: &Arc<Bot>, gid: &str, message_id: &str, emoji: &str, by: &str) {
    if by == bot.vector.npub() {
        return;
    }
    let Some(p) = player(bot, gid) else { return };
    if p.inner.lock().await.np_message.as_deref() != Some(message_id) {
        return;
    }
    let Some(action) = control(emoji) else { return };
    if voice_channel_of(bot, gid, by).await.is_none_or(|c| c.id != p.link.channel_id()) {
        return;
    }
    let who = bot.name_of(by).await;
    if action == "queue" {
        let _ = send_queue(bot, &p.channel(), &p, 1).await;
        return;
    }
    if action == "skip" {
        let text = vote_skip(bot, &p, by, gid, &format!("{who} ")).await;
        if !text.is_empty() {
            p.say(bot, &text).await;
        }
        return;
    }
    if !is_dj(bot, gid, by, Some(&p)).await {
        return;
    }
    match action {
        "pause" if p.showing_video() => {}
        "pause" => {
            if p.paused() {
                p.resume();
                p.say(bot, &format!("▶️ {who} resumed.")).await;
            } else {
                p.pause();
                p.say(bot, &format!("⏸️ {who} paused.")).await;
            }
        }
        "stop" => {
            p.leave().await;
            drop_player(bot, gid);
            p.say(bot, &format!("⏹️ {who} stopped the player. Bye!")).await;
        }
        "loop" => {
            let mode = {
                let mut st = p.inner.lock().await;
                st.queue.loop_mode = cycle(st.queue.loop_mode);
                st.queue.loop_mode
            };
            p.say(bot, &format!("🔁 Loop: **{mode}**")).await;
        }
        "shuffle" => {
            p.inner.lock().await.queue.shuffle();
            p.say(bot, &format!("🔀 {who} shuffled the queue.")).await;
        }
        "visualizer" if p.can_visualize() => {
            if p.visualizer().is_some() {
                p.hide_visualizer();
                p.say(bot, &format!("🌈 {who} turned the visualizer off.")).await;
            } else {
                let text = match p.show_visualizer().await {
                    Ok(v) => format!("🌈 {who} turned the visualizer on: **{v}**."),
                    Err(e) => fail(format!("I couldn't start the visualizer: {e}")),
                };
                p.say(bot, &text).await;
            }
        }
        "preset" if p.can_visualize() => {
            if let Some(v) = p.change_preset("next") {
                p.say(bot, &format!("🎨 {who} changed the look: **{v}**.")).await;
            }
        }
        _ => {}
    }
}

/// Leave when everyone left, or nothing has played for a while (unless 24/7 is on).
pub async fn watch(bot: &Bot) {
    let (alone_for, idle_for) = {
        let c = bot.config();
        (c.f64("media.leave_when_alone_seconds", 60.0), c.f64("media.leave_when_idle_seconds", 300.0))
    };
    let all: Vec<(String, Arc<Player>)> =
        bot.state::<State>().players.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let now = Instant::now();
    for (gid, p) in all {
        if p.link.ended() {
            drop_player(bot, &gid);
            continue;
        }
        let alone = listeners(bot, &p).is_empty();
        let text = {
            let mut st = p.inner.lock().await;
            if st.stay {
                continue;
            }
            st.alone_since = if alone { Some(st.alone_since.unwrap_or(now)) } else { None };
            if st.alone_since.is_some_and(|a| now.duration_since(a).as_secs_f64() >= alone_for) {
                "👋 Everyone left, so I did too."
            } else if st.queue.current.is_none() && now.duration_since(st.idle_since).as_secs_f64() >= idle_for {
                "👋 Nothing to play, so I'm heading out."
            } else {
                continue;
            }
        };
        p.say(bot, text).await;
        p.leave().await;
        drop_player(bot, &gid);
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Media)
}
