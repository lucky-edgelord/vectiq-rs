//! One community's media player (Python `media/player.py`): the queue, the call, and a task that feeds the
//! call 20 ms of audio at a time. Every change of track bumps `gen`, which stops the old feeder.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{clock, scale, thumbnail_url, Lookup, Queue, Source, Track, YtDlp};
use crate::bot::Bot;
use crate::render::media::{now_playing_card, CardTrack, PlayerState};
use crate::vector::VoiceLink;

/// Reaction buttons under the "Now playing" card. Reacting (or un-reacting) presses the button.
pub const CONTROLS: [(&str, &str); 8] = [
    ("⏯", "pause"),
    ("⏭", "skip"),
    ("⏹", "stop"),
    ("🔁", "loop"),
    ("🔀", "shuffle"),
    ("📜", "queue"),
    ("🌈", "visualizer"),
    ("🎨", "preset"),
];
/// Only shown when the call can draw a visualizer.
pub const VISUALIZER_CONTROLS: [&str; 2] = ["🌈", "🎨"];

pub fn control(emoji: &str) -> Option<&'static str> {
    let e = emoji.replace('\u{fe0f}', "");
    CONTROLS.iter().find(|c| c.0 == e).map(|c| c.1)
}

pub fn bar(position: f64, duration: f64, width: usize) -> String {
    if duration <= 0.0 {
        return "▬".repeat(width);
    }
    let done = ((width as f64 * position / duration) as usize).min(width - 1);
    format!("{}🔘{}", "▬".repeat(done), "▬".repeat(width - done - 1))
}

/// Where tracks come from (yt-dlp unless a test swaps it).
pub struct Sources(pub Mutex<Arc<dyn Source>>);

impl Default for Sources {
    fn default() -> Self {
        Sources(Mutex::new(Arc::new(YtDlp)))
    }
}

pub fn source(bot: &Bot) -> Arc<dyn Source> {
    bot.state::<Sources>().0.lock().unwrap().clone()
}

pub fn lookup(bot: &Bot, requester: &str, requester_name: &str, limit: usize) -> Lookup {
    let c = bot.config();
    Lookup {
        limit,
        playlist: c.bool("media.allow_playlists", true),
        max_playlist: c.i64("media.max_playlist", 100).max(1) as usize,
        site: c.str("media.search", "ytsearch"),
        requester: requester.into(),
        requester_name: requester_name.into(),
        cookies: c.str("media.cookies_file", ""),
        ffmpeg: c.str("media.ffmpeg", "ffmpeg"),
    }
}

pub struct Inner {
    pub queue: Queue,
    pub filter: String,
    pub stay: bool,
    pub votes: HashSet<String>,
    pub idle_since: Instant,
    pub alone_since: Option<Instant>,
    pub np_message: Option<String>,
}

pub struct Player {
    pub gid: String,
    pub community: String,
    pub link: Arc<dyn VoiceLink>,
    pub text_channel: Mutex<String>,
    pub inner: tokio::sync::Mutex<Inner>,
    gen: AtomicU64,
    paused: AtomicBool,
    volume: AtomicU32,
    frames: AtomicU64,
    start: Mutex<f64>,
    covers: Mutex<HashMap<String, Option<Vec<u8>>>>,
    /// The visualizer: off unless media.visualizer or `visualizer on`; it runs as the bot's camera.
    visual: AtomicBool,
    preset: Mutex<String>,
    /// Bot TV: when the video playing now started (None: no video).
    video_since: Mutex<Option<Instant>>,
}

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

impl Player {
    pub fn new(bot: &Bot, gid: &str, community: &str, link: Arc<dyn VoiceLink>, text_channel: &str) -> Player {
        let c = bot.config();
        Player {
            gid: gid.into(),
            community: community.into(),
            link,
            text_channel: Mutex::new(text_channel.into()),
            inner: tokio::sync::Mutex::new(Inner {
                queue: Queue::new(c.i64("media.max_queue", 500).max(1) as usize),
                filter: String::new(),
                stay: c.bool("media.stay_247", false),
                votes: HashSet::new(),
                idle_since: Instant::now(),
                alone_since: None,
                np_message: None,
            }),
            gen: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(c.i64("media.default_volume", 80).max(0) as u32),
            frames: AtomicU64::new(0),
            start: Mutex::new(0.0),
            covers: Mutex::new(HashMap::new()),
            visual: AtomicBool::new(c.bool("media.visualizer", false)),
            preset: Mutex::new(c.str("media.visualizer_preset", "")),
            video_since: Mutex::new(None),
        }
    }

    // -- Bot TV ----------------------------------------------------------------------------------

    pub fn can_video(&self, bot: &Bot) -> bool {
        self.link.can_video() && bot.config().bool("media.video", true)
    }
    /// Is a video playing now?
    pub fn showing_video(&self) -> bool {
        self.video_since.lock().unwrap().is_some()
    }
    fn end_video(&self) {
        if self.video_since.lock().unwrap().take().is_some() {
            self.link.stop_video();
        }
    }

    // -- visualizer ----------------------------------------------------------------------------

    pub fn can_visualize(&self) -> bool {
        self.link.can_visualize()
    }
    /// The look showing, if the visualizer is on.
    pub fn visualizer(&self) -> Option<String> {
        self.link.visualizer()
    }
    /// The look it shows, or will show once it's on.
    pub fn preset(&self) -> String {
        self.visualizer().unwrap_or_else(|| self.preset.lock().unwrap().clone())
    }
    /// Turn the visualizer on. Err says why it can't.
    pub async fn show_visualizer(&self) -> Result<String, String> {
        self.visual.store(true, Ordering::SeqCst);
        if !self.can_visualize() {
            return Err("this build has no visualizer (the `visualizer` feature)".into());
        }
        let want = self.preset.lock().unwrap().clone();
        if self.showing_video() {
            return Ok(want); // a video has the camera; the visualizer follows it
        }
        match self.link.start_visualizer(&want).await {
            Ok(name) => {
                *self.preset.lock().unwrap() = name.clone();
                Ok(name)
            }
            Err(e) => {
                tracing::warn!("media: couldn't start the visualizer: {e:#}");
                Err(format!("{e:#}"))
            }
        }
    }
    pub fn hide_visualizer(&self) {
        self.visual.store(false, Ordering::SeqCst);
        self.link.stop_visualizer();
    }
    /// `next`, `previous`, or a look's name or number. Remembered while it's off. None: no such look.
    pub fn change_preset(&self, how: &str) -> Option<String> {
        let names = crate::vector::fake_presets();
        let cur = self.preset();
        let name = match how {
            "next" | "previous" => {
                let i = names.iter().position(|n| *n == cur);
                let n = names.len() as i64;
                let j = match (i, how) {
                    (None, "next") => 0,
                    (None, _) => n - 1,
                    (Some(i), "next") => (i as i64 + 1) % n,
                    (Some(i), _) => (i as i64 - 1 + n) % n,
                };
                names[j as usize].clone()
            }
            _ => match how.parse::<usize>() {
                Ok(k) if (1..=names.len()).contains(&k) => names[k - 1].clone(),
                _ => {
                    let low = how.to_lowercase();
                    names
                        .iter()
                        .find(|n| n.to_lowercase() == low)
                        .or_else(|| names.iter().find(|n| n.to_lowercase().contains(&low)))?
                        .clone()
                }
            },
        };
        let shown = self.link.set_visualizer_preset(&name).unwrap_or(name);
        *self.preset.lock().unwrap() = shown.clone();
        Some(shown)
    }
    pub fn channel(&self) -> String {
        self.text_channel.lock().unwrap().clone()
    }
    /// Seconds into the track (what has actually been heard).
    pub fn position(&self) -> f64 {
        if let Some(t) = *self.video_since.lock().unwrap() {
            return t.elapsed().as_secs_f64();
        }
        let fed = *self.start.lock().unwrap() + self.frames.load(Ordering::SeqCst) as f64 * 0.02;
        (fed - self.link.queued().as_secs_f64()).max(0.0)
    }
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
    pub fn volume(&self) -> u32 {
        self.volume.load(Ordering::SeqCst)
    }
    /// Live: the next 20 ms is already louder or softer.
    pub fn set_volume(&self, percent: u32) {
        self.volume.store(percent, Ordering::SeqCst);
    }
    pub fn pause(&self) {
        if !self.paused.swap(true, Ordering::SeqCst) {
            let queued = (self.link.queued().as_secs_f64() / 0.02) as u64;
            self.link.hush();
            // the feeder is paused now, so nothing else changes the count meanwhile
            let fed = self.frames.load(Ordering::SeqCst);
            self.frames.store(fed.saturating_sub(queued), Ordering::SeqCst);
        }
    }
    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }

    pub async fn say(&self, bot: &Bot, text: &str) {
        let _ = bot.vector.send(&self.channel(), text).await;
    }

    /// Move to the next track and start it, skipping ones that won't play.
    pub fn play_next(bot: Arc<Bot>, p: Arc<Player>, skipped: bool) -> Boxed<Option<Track>> {
        Box::pin(async move {
            let mut st = p.inner.lock().await;
            st.votes.clear();
            let mut next = st.queue.advance(skipped);
            while let Some(mut t) = next {
                match Player::start(&bot, &p, &mut t, 0.0, &st.filter).await {
                    Ok(()) => {
                        st.queue.current = Some(t.clone());
                        return Some(t);
                    }
                    Err(e) => {
                        tracing::warn!("media: couldn't play {}: {e:#}", t.url);
                        p.say(&bot, &format!("⚠️ Couldn't play **{}**, skipping it.", t.title)).await;
                        next = st.queue.advance(true);
                    }
                }
            }
            st.idle_since = Instant::now();
            if bot.config().bool("media.announce", true) && !st.queue.history.is_empty() {
                p.say(&bot, "✅ The queue is finished. Add more with `play`.").await;
            }
            None
        })
    }

    async fn start(bot: &Arc<Bot>, p: &Arc<Player>, track: &mut Track, at: f64, filter: &str) -> anyhow::Result<()> {
        let how = lookup(bot, &track.requester, &track.requester_name, 1);
        if track.video && p.can_video(bot) {
            return Player::start_video(bot, p, track, &how).await;
        }
        let stream = source(bot).open(track, at, filter, &how).await?;
        p.end_video();
        p.link.set_bitrate(bot.config().i64("media.bitrate", 128).clamp(8, 320) as u32);
        let mine = p.gen.fetch_add(1, Ordering::SeqCst) + 1;
        p.link.hush();
        *p.start.lock().unwrap() = at;
        p.frames.store(0, Ordering::SeqCst);
        p.paused.store(false, Ordering::SeqCst);
        if p.visual.load(Ordering::SeqCst) && p.visualizer().is_none() && p.can_visualize() {
            let _ = p.show_visualizer().await;
        }
        tokio::spawn(Player::feed(bot.clone(), p.clone(), mine, stream));
        if at == 0.0 && bot.config().bool("media.announce", true) {
            let (bot, p, t) = (bot.clone(), p.clone(), track.clone());
            tokio::spawn(async move {
                Player::announce(&bot, &p, &t, None).await;
            });
        }
        Ok(())
    }

    /// Bot TV: the picture and its sound as the bot's camera. Videos play from the start, at their own volume.
    async fn start_video(bot: &Arc<Bot>, p: &Arc<Player>, track: &mut Track, how: &Lookup) -> anyhow::Result<()> {
        let tall = bot.config().i64("media.max_video_height", 720);
        let url = source(bot).video_url(track, how, tall).await?;
        let mine = p.gen.fetch_add(1, Ordering::SeqCst) + 1;
        p.link.hush();
        p.end_video();
        p.link.stop_visualizer(); // one camera: the visualizer comes back after the video
        p.paused.store(false, Ordering::SeqCst);
        p.link.play_video(&url).await?;
        *p.video_since.lock().unwrap() = Some(Instant::now());
        let (b, pp) = (bot.clone(), p.clone());
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if pp.gen.load(Ordering::SeqCst) != mine || pp.link.ended() {
                    return;
                }
                if pp.link.video_ended() {
                    pp.video_since.lock().unwrap().take();
                    Player::play_next(b, pp, false).await;
                    return;
                }
            }
        });
        if bot.config().bool("media.announce", true) {
            let (bot, p, t) = (bot.clone(), p.clone(), track.clone());
            tokio::spawn(async move {
                Player::announce(&bot, &p, &t, None).await;
            });
        }
        Ok(())
    }

    /// Keep about 300 ms queued in the call, so pausing and skipping feel instant.
    async fn feed(bot: Arc<Bot>, p: Arc<Player>, mine: u64, mut stream: Box<dyn super::PcmStream>) {
        let current = |p: &Player| p.gen.load(Ordering::SeqCst) == mine;
        loop {
            if !current(&p) || p.link.ended() {
                return;
            }
            if p.paused() {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            if p.link.queued() > Duration::from_millis(300) {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let Some(mut frame) = stream.frame().await else { break };
            if !current(&p) {
                return;
            }
            scale(&mut frame, p.volume() as f32 / 100.0);
            if stream.stereo() {
                p.link.say_stereo(&frame);
            } else {
                p.link.say(&frame);
            }
            p.frames.fetch_add(1, Ordering::SeqCst);
        }
        drop(stream);
        while current(&p) && !p.link.ended() && p.link.queued() > Duration::ZERO {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if current(&p) && !p.link.ended() {
            Player::play_next(bot, p, false).await;
        }
    }

    pub async fn skip(bot: &Arc<Bot>, p: &Arc<Player>) -> Option<Track> {
        p.gen.fetch_add(1, Ordering::SeqCst); // the old feeder must not advance again
        Player::play_next(bot.clone(), p.clone(), true).await
    }

    pub async fn restart_at(bot: &Arc<Bot>, p: &Arc<Player>, seconds: f64) -> anyhow::Result<()> {
        let mut st = p.inner.lock().await;
        let Some(mut t) = st.queue.current.clone() else { return Ok(()) };
        let f = st.filter.clone();
        Player::start(bot, p, &mut t, seconds.max(0.0), &f).await?;
        st.queue.current = Some(t);
        Ok(())
    }

    pub async fn stop(&self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        let mut st = self.inner.lock().await;
        st.queue.clear();
        st.queue.current = None;
        st.idle_since = Instant::now();
        self.link.hush();
        self.end_video();
    }

    pub async fn leave(&self) {
        self.stop().await;
        self.link.leave();
    }

    pub async fn cover(&self, t: &Track) -> Option<Vec<u8>> {
        let url = thumbnail_url(t);
        if url.is_empty() {
            return None;
        }
        if let Some(c) = self.covers.lock().unwrap().get(&url) {
            return c.clone();
        }
        let got = fetch_bytes(&url).await;
        let mut all = self.covers.lock().unwrap();
        if all.len() > 64 {
            all.clear();
        }
        all.insert(url, got.clone());
        got
    }

    pub async fn card_track(&self, t: &Track) -> CardTrack {
        CardTrack {
            title: t.title.clone(),
            artist: t.uploader.clone(),
            duration: t.duration,
            live: t.live,
            requester: t.requester_name.clone(),
            cover: self.cover(t).await,
            ident: t.url.clone(),
        }
    }

    pub fn state_of(&self, st: &Inner) -> PlayerState {
        PlayerState {
            position: self.position(),
            paused: self.paused(),
            volume: self.volume(),
            loop_mode: st.queue.loop_mode.into(),
            filter: st.filter.clone(),
            up_next: st.queue.len(),
            queue_seconds: st.queue.total_seconds(),
            next_title: st.queue.tracks.front().map(|t| t.title.clone()).unwrap_or_default(),
            visualizer: self.visualizer().unwrap_or_default(),
        }
    }

    pub fn caption(t: &Track, video: bool) -> String {
        let who =
            if t.requester_name.is_empty() { String::new() } else { format!(" · added by {}", t.requester_name) };
        let icon = if video { "📺" } else { "🎶" };
        format!("{icon} **{}** `{}`{who}\n{}", t.title, t.length(), t.url)
    }

    pub async fn now_text(&self) -> String {
        let st = self.inner.lock().await;
        let Some(t) = &st.queue.current else { return "Nothing is playing.".into() };
        let state = if self.showing_video() {
            "📺"
        } else if self.paused() {
            "⏸️"
        } else {
            "▶️"
        };
        let pos = format!("{} / {}", clock(self.position()), t.length());
        let mut extras = vec![format!("🔊 {}%", self.volume())];
        if st.queue.loop_mode != "off" {
            extras.push(format!("🔁 {}", st.queue.loop_mode));
        }
        if !st.filter.is_empty() {
            extras.push(format!("🎛️ {}", st.filter));
        }
        if let Some(v) = self.visualizer() {
            extras.push(format!("🌈 {v}"));
        }
        if self.showing_video() {
            extras.push("📺 video".into());
        }
        let who =
            if t.requester_name.is_empty() { String::new() } else { format!(" · added by {}", t.requester_name) };
        format!(
            "{state} **{}**\n{}\n{} `{pos}`\n{}{who}",
            t.title,
            t.url,
            bar(self.position(), t.duration as f64, 18),
            extras.join(" · ")
        )
    }

    /// Post the "Now playing" card (with control reactions). Returns its message id.
    pub async fn announce(bot: &Bot, p: &Player, t: &Track, channel: Option<&str>) -> Option<String> {
        let chat = channel.map(String::from).unwrap_or_else(|| p.channel());
        let mut png = None;
        if bot.config().bool("media.cards", true) {
            let ct = p.card_track(t).await;
            let state = {
                let st = p.inner.lock().await;
                p.state_of(&st)
            };
            let community = p.community.clone();
            png = match tokio::task::spawn_blocking(move || now_playing_card(&ct, &state, &community)).await {
                Ok(Ok(b)) => Some(b),
                _ => {
                    tracing::error!("media: couldn't draw the now-playing card");
                    None
                }
            };
        }
        let sent = match png {
            Some(b) => bot.vector.send_bytes(&chat, b, "now-playing.png", &Player::caption(t, p.showing_video())).await,
            None => {
                let rest = p.now_text().await.splitn(3, '\n').nth(2).unwrap_or("").to_string();
                bot.vector.send(&chat, &format!("{}\n{rest}", Player::caption(t, p.showing_video()))).await
            }
        };
        let id = sent.ok()?;
        p.inner.lock().await.np_message = Some(id.clone());
        if bot.config().bool("media.controls", true) {
            for (e, _) in CONTROLS {
                if VISUALIZER_CONTROLS.contains(&e) && !p.can_visualize() {
                    continue;
                }
                if bot.vector.react(&chat, &id, e).await.is_err() {
                    break;
                }
            }
        }
        Some(id)
    }
}

/// A small download (cover art); None when it fails.
pub async fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    let client = vector_sdk::net::build_http_client(Duration::from_secs(8)).ok()?;
    let r = client.get(url).header("User-Agent", "Mozilla/5.0 Vectiq").send().await.ok()?.error_for_status().ok()?;
    let b = r.bytes().await.ok()?;
    Some(b[..b.len().min(4 * 1024 * 1024)].to_vec())
}

#[cfg(test)]
mod tests {
    #[test]
    fn bars_and_buttons() {
        assert_eq!(super::bar(0.0, 0.0, 4), "▬▬▬▬");
        assert_eq!(super::bar(50.0, 100.0, 4), "▬▬🔘▬");
        assert_eq!(super::control("⏭️"), Some("skip"));
    }
}
