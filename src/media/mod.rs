//! Media in voice channels (Python `media/`): the queue (pure logic), finding tracks with the `yt-dlp` program,
//! and streaming them through `ffmpeg` as 48 kHz mono PCM. Stream links expire, so they are looked up just
//! before a track plays, not when it is queued.

use std::collections::VecDeque;
use std::process::Stdio;

use async_trait::async_trait;
use rand::seq::SliceRandom;
use serde_json::Value;
use tokio::io::AsyncReadExt;

pub mod player;

pub const LOOP_MODES: [&str; 3] = ["off", "track", "queue"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub title: String,
    /// the page (YouTube, SoundCloud…), or a direct audio link
    pub url: String,
    /// seconds; 0 = unknown or live
    pub duration: i64,
    pub uploader: String,
    pub thumbnail: String,
    /// member npub
    pub requester: String,
    pub requester_name: String,
    pub live: bool,
    /// play the picture too (Bot TV), not just the sound
    pub video: bool,
}

impl Track {
    pub fn length(&self) -> String {
        if self.live {
            "live".into()
        } else if self.duration > 0 {
            clock(self.duration as f64)
        } else {
            "?".into()
        }
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as i64;
    let (h, m, s) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `90`, `1:30`, `1:02:03`, `1m30s`, `2m` -> seconds.
pub fn parse_time(text: &str) -> Option<i64> {
    let t = text.trim().to_lowercase();
    if t.contains(':') {
        let mut total = 0;
        for part in t.split(':') {
            total = total * 60 + part.parse::<i64>().ok()?;
        }
        return Some(total);
    }
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse().ok();
    }
    let (mut total, mut num) = (0, String::new());
    for ch in t.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
        } else if "hms".contains(ch) && !num.is_empty() {
            total += num.parse::<i64>().ok()?
                * match ch {
                    'h' => 3600,
                    'm' => 60,
                    _ => 1,
                };
            num.clear();
        } else {
            return None;
        }
    }
    (num.is_empty() && !t.is_empty()).then_some(total)
}

#[derive(Clone, Debug)]
pub struct Queue {
    pub max_size: usize,
    pub tracks: VecDeque<Track>,
    pub history: VecDeque<Track>,
    pub current: Option<Track>,
    pub loop_mode: &'static str,
}

impl Queue {
    pub fn new(max_size: usize) -> Queue {
        Queue { max_size, tracks: VecDeque::new(), history: VecDeque::new(), current: None, loop_mode: "off" }
    }
    pub fn len(&self) -> usize {
        self.tracks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
    /// Add tracks (at the end, or next up). Returns how many fit.
    pub fn add(&mut self, tracks: Vec<Track>, front: bool) -> usize {
        let room = self.max_size.saturating_sub(self.tracks.len());
        let tracks: Vec<Track> = tracks.into_iter().take(room).collect();
        let n = tracks.len();
        if front {
            for t in tracks.into_iter().rev() {
                self.tracks.push_front(t);
            }
        } else {
            self.tracks.extend(tracks);
        }
        n
    }
    /// Move to the next track and return it. Track loop repeats unless the track was skipped.
    pub fn advance(&mut self, skipped: bool) -> Option<Track> {
        if let Some(prev) = self.current.clone() {
            if self.loop_mode == "track" && !skipped {
                return Some(prev);
            }
            self.history.push_back(prev.clone());
            if self.history.len() > 50 {
                self.history.pop_front();
            }
            if self.loop_mode == "queue" {
                self.tracks.push_back(prev);
            }
        }
        self.current = self.tracks.pop_front();
        self.current.clone()
    }
    /// Go back to the previous track (the current one goes to the front of the queue).
    pub fn back(&mut self) -> Option<Track> {
        let prev = self.history.pop_back()?;
        if let Some(c) = self.current.take() {
            self.tracks.push_front(c);
        }
        self.tracks.push_front(prev);
        self.tracks.front().cloned()
    }
    /// Drop everything before `position` (1 = next up), so it plays next.
    pub fn skip_to(&mut self, position: usize) -> bool {
        if !(1..=self.tracks.len()).contains(&position) {
            return false;
        }
        for _ in 0..position - 1 {
            if let Some(t) = self.tracks.pop_front() {
                if self.loop_mode == "queue" {
                    self.tracks.push_back(t);
                }
            }
        }
        true
    }
    pub fn remove(&mut self, position: usize) -> Option<Track> {
        if !(1..=self.tracks.len()).contains(&position) {
            return None;
        }
        self.tracks.remove(position - 1)
    }
    pub fn move_track(&mut self, src: usize, dest: usize) -> Option<Track> {
        let n = self.tracks.len();
        if !(1..=n).contains(&src) || !(1..=n).contains(&dest) {
            return None;
        }
        let t = self.tracks.remove(src - 1)?;
        self.tracks.insert(dest - 1, t.clone());
        Some(t)
    }
    pub fn shuffle(&mut self) {
        let mut items: Vec<Track> = self.tracks.drain(..).collect();
        items.shuffle(&mut rand::thread_rng());
        self.tracks = items.into();
    }
    pub fn clear(&mut self) -> usize {
        let n = self.tracks.len();
        self.tracks.clear();
        n
    }
    pub fn dedupe(&mut self) -> usize {
        let before = self.tracks.len();
        let mut seen = std::collections::HashSet::new();
        self.tracks.retain(|t| seen.insert(t.url.clone()));
        before - self.tracks.len()
    }
    pub fn remove_by(&mut self, requester: &str) -> usize {
        let before = self.tracks.len();
        self.tracks.retain(|t| t.requester != requester);
        before - self.tracks.len()
    }
    pub fn total_seconds(&self) -> i64 {
        self.tracks.iter().map(|t| t.duration).sum()
    }
    pub fn page(&self, n: usize, size: usize) -> Vec<(usize, Track)> {
        let start = (n.max(1) - 1) * size;
        self.tracks.iter().skip(start).take(size).enumerate().map(|(i, t)| (start + i + 1, t.clone())).collect()
    }
}

pub const FILTERS: [(&str, &str); 11] = [
    ("bassboost", "bass=g=10,dynaudnorm=f=200"),
    ("nightcore", "asetrate=48000*1.25,aresample=48000,atempo=1.0"),
    ("vaporwave", "asetrate=48000*0.8,aresample=48000,atempo=1.0"),
    ("slowed", "atempo=0.85"),
    ("speed", "atempo=1.25"),
    ("8d", "apulsator=hz=0.08"),
    ("karaoke", "stereotools=mlev=0.03"),
    ("treble", "treble=g=5"),
    ("soft", "lowpass=f=3000"),
    ("loud", "dynaudnorm=f=150:g=15"),
    ("mono", "pan=mono|c0=.5*c0+.5*c1"),
];

pub fn filter(name: &str) -> Option<&'static str> {
    FILTERS.iter().find(|f| f.0 == name).map(|f| f.1)
}

fn is_url(s: &str) -> bool {
    let l = s.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// The ffmpeg command that turns `url` into 48 kHz stereo 16-bit PCM (interleaved) on stdout.
pub fn ffmpeg_args(
    ffmpeg: &str,
    url: &str,
    headers: &[(String, String)],
    start: f64,
    filter_name: &str,
) -> Vec<String> {
    let mut a: Vec<String> = [ffmpeg, "-nostdin", "-hide_banner", "-loglevel", "error"].map(String::from).to_vec();
    if is_url(url) {
        a.extend(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"].map(String::from));
    }
    if !headers.is_empty() {
        a.push("-headers".into());
        a.push(headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect());
    }
    if start > 0.0 {
        a.push("-ss".into());
        a.push(format!("{start:.2}"));
    }
    a.extend(["-i".into(), url.into(), "-vn".into()]);
    if let Some(f) = filter(filter_name) {
        a.extend(["-af".into(), f.into()]);
    }
    a.extend(["-f", "s16le", "-ar", "48000", "-ac", "2", "pipe:1"].map(String::from));
    a
}

/// Change the loudness of 16-bit PCM (clipped, never wrapped).
pub fn scale(pcm: &mut [i16], volume: f32) {
    if (volume - 1.0).abs() < 1e-3 {
        return;
    }
    for x in pcm.iter_mut() {
        *x = (*x as f32 * volume).clamp(-32768.0, 32767.0) as i16;
    }
}

pub fn thumbnail_url(t: &Track) -> String {
    if !t.thumbnail.is_empty() {
        return t.thumbnail.clone();
    }
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| regex::Regex::new(r"(?:v=|youtu\.be/|/shorts/|/live/)([\w-]{11})").unwrap());
    r.captures(&t.url).map(|c| format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", &c[1])).unwrap_or_default()
}

/// What a lookup needs to know.
#[derive(Clone, Debug, Default)]
pub struct Lookup {
    pub limit: usize,
    pub playlist: bool,
    pub max_playlist: usize,
    pub site: String,
    pub requester: String,
    pub requester_name: String,
    pub cookies: String,
    pub ffmpeg: String,
}

/// 20 ms frames of 48 kHz mono audio, until the track ends.
#[async_trait]
pub trait PcmStream: Send {
    /// The next 20 ms: 960 samples mono, or 1920 interleaved when [`stereo`](Self::stereo).
    async fn frame(&mut self) -> Option<Vec<i16>>;
    fn stereo(&self) -> bool {
        false
    }
}

/// Where tracks come from. The real one runs yt-dlp and ffmpeg; tests use their own.
#[async_trait]
pub trait Source: Send + Sync {
    async fn search(&self, query: &str, how: &Lookup) -> anyhow::Result<Vec<Track>>;
    /// Start streaming `track` from `start` seconds. May fill in the track's length, art and uploader.
    async fn open(
        &self,
        track: &mut Track,
        start: f64,
        filter: &str,
        how: &Lookup,
    ) -> anyhow::Result<Box<dyn PcmStream>>;
    /// Bot TV: the direct link to `track`'s picture and sound together.
    async fn video_url(&self, track: &mut Track, how: &Lookup, max_height: i64) -> anyhow::Result<String> {
        let _ = (how, max_height);
        Ok(track.url.clone())
    }
}

pub fn track_of(info: &Value, requester: &str, requester_name: &str) -> Track {
    let g = |k: &str| info[k].as_str().unwrap_or("").to_string();
    let mut url =
        [g("webpage_url"), g("original_url"), g("url")].into_iter().find(|u| !u.is_empty()).unwrap_or_default();
    if !is_url(&url) && !g("id").is_empty() && g("ie_key").to_lowercase().starts_with("youtube") {
        url = format!("https://www.youtube.com/watch?v={}", g("id"));
    }
    let thumbs: Vec<String> = info["thumbnails"]
        .as_array()
        .map(|a| a.iter().filter_map(|t| t["url"].as_str().map(String::from)).collect())
        .unwrap_or_default();
    Track {
        title: Some(g("title")).filter(|t| !t.is_empty()).unwrap_or_else(|| url.clone()),
        url,
        duration: info["duration"].as_f64().unwrap_or(0.0) as i64,
        uploader: [g("uploader"), g("channel"), g("artist")].into_iter().find(|u| !u.is_empty()).unwrap_or_default(),
        thumbnail: Some(g("thumbnail"))
            .filter(|t| !t.is_empty())
            .or_else(|| thumbs.last().cloned())
            .unwrap_or_default(),
        requester: requester.into(),
        requester_name: requester_name.into(),
        live: info["is_live"].as_bool().unwrap_or(false),
        video: has_video(info),
    }
}

/// Does a fully looked-up link have a picture? (Flat search and playlist entries don't say, so: no.)
pub fn has_video(info: &Value) -> bool {
    let formats = info["formats"].as_array();
    if info["_type"].as_str() == Some("url") || (info["ie_key"].is_string() && formats.is_none()) {
        return false;
    }
    let pic = |v: &Value| v["vcodec"].as_str().is_some_and(|c| !c.is_empty() && c != "none");
    pic(info) || formats.is_some_and(|f| f.iter().any(pic))
}

/// yt-dlp's pick for Bot TV: one file with both picture and sound (ffmpeg plays a single link).
pub fn video_format(max_height: i64) -> String {
    let h = max_height.max(144);
    format!("best[vcodec!=none][acodec!=none][height<={h}]/best[vcodec!=none][acodec!=none]/best[height<={h}]/best")
}

/// yt-dlp and ffmpeg, as programs on the PATH.
pub struct YtDlp;

async fn ytdlp(args: Vec<String>, cookies: &str) -> anyhow::Result<Value> {
    let mut cmd = tokio::process::Command::new("yt-dlp");
    cmd.args(["--dump-single-json", "--no-warnings", "--quiet", "--skip-download", "--no-cache-dir"]);
    if !cookies.is_empty() {
        cmd.args(["--cookies", cookies]); // YouTube asks servers in data centres to sign in
    }
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    let out = match tokio::time::timeout(std::time::Duration::from_secs(60), cmd.output()).await {
        Err(_) => anyhow::bail!("yt-dlp took too long"),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("media needs yt-dlp: install it (pip install yt-dlp) and put it on the PATH")
        }
        Ok(r) => r?,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("{}", err.trim().lines().last().unwrap_or("yt-dlp failed").trim_start_matches("ERROR: "));
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

#[async_trait]
impl Source for YtDlp {
    async fn search(&self, query: &str, how: &Lookup) -> anyhow::Result<Vec<Track>> {
        let url = is_url(query);
        let target = if url { query.to_string() } else { format!("{}{}:{query}", how.site, how.limit.max(1)) };
        let mut args = vec!["--flat-playlist".to_string(), "--playlist-end".into(), how.max_playlist.to_string()];
        args.push(if how.playlist { "--yes-playlist" } else { "--no-playlist" }.into());
        args.push(target);
        let info = ytdlp(args, &how.cookies).await?;
        let Some(entries) = info["entries"].as_array() else {
            return Ok(vec![track_of(&info, &how.requester, &how.requester_name)]);
        };
        let cap = if url { how.max_playlist } else { how.limit };
        Ok(entries
            .iter()
            .filter(|e| e.is_object())
            .take(cap)
            .map(|e| track_of(e, &how.requester, &how.requester_name))
            .collect())
    }
    async fn open(
        &self,
        t: &mut Track,
        start: f64,
        filter_name: &str,
        how: &Lookup,
    ) -> anyhow::Result<Box<dyn PcmStream>> {
        let args =
            vec!["-f".into(), "bestaudio[acodec=opus]/bestaudio/best".into(), "--no-playlist".into(), t.url.clone()];
        let mut info = ytdlp(args, &how.cookies).await?;
        if let Some(first) = info["entries"].as_array().and_then(|e| e.iter().find(|x| x.is_object())).cloned() {
            info = first;
        }
        if t.duration == 0 {
            t.duration = info["duration"].as_f64().unwrap_or(0.0) as i64;
        }
        if t.thumbnail.is_empty() {
            t.thumbnail = info["thumbnail"].as_str().unwrap_or("").into();
        }
        if t.uploader.is_empty() {
            t.uploader = info["uploader"].as_str().or(info["channel"].as_str()).unwrap_or("").into();
        }
        t.live = t.live || info["is_live"].as_bool().unwrap_or(false);
        let stream = info["url"].as_str().ok_or_else(|| anyhow::anyhow!("no audio in that link"))?.to_string();
        let headers: Vec<(String, String)> = info["http_headers"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
            .unwrap_or_default();
        Ok(Box::new(Ffmpeg::spawn(&ffmpeg_args(&how.ffmpeg, &stream, &headers, start, filter_name))?))
    }
    async fn video_url(&self, t: &mut Track, how: &Lookup, max_height: i64) -> anyhow::Result<String> {
        let args = vec!["-f".into(), video_format(max_height), "--no-playlist".into(), t.url.clone()];
        let mut info = ytdlp(args, &how.cookies).await?;
        if let Some(first) = info["entries"].as_array().and_then(|e| e.iter().find(|x| x.is_object())).cloned() {
            info = first;
        }
        if t.duration == 0 {
            t.duration = info["duration"].as_f64().unwrap_or(0.0) as i64;
        }
        t.live = t.live || info["is_live"].as_bool().unwrap_or(false);
        Ok(info["url"].as_str().ok_or_else(|| anyhow::anyhow!("no video in that link"))?.to_string())
    }
}

/// An ffmpeg process writing PCM to its stdout.
pub struct Ffmpeg {
    child: tokio::process::Child,
    out: tokio::process::ChildStdout,
}

impl Ffmpeg {
    pub fn spawn(args: &[String]) -> anyhow::Result<Ffmpeg> {
        let mut child = tokio::process::Command::new(&args[0])
            .args(&args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    anyhow::anyhow!("media needs ffmpeg on the PATH")
                } else {
                    e.into()
                }
            })?;
        let out = child.stdout.take().ok_or_else(|| anyhow::anyhow!("ffmpeg has no output"))?;
        Ok(Ffmpeg { child, out })
    }
}

#[async_trait]
impl PcmStream for Ffmpeg {
    async fn frame(&mut self) -> Option<Vec<i16>> {
        let mut buf = [0u8; 3840];
        self.out.read_exact(&mut buf).await.ok()?;
        Some(buf.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
    }
    fn stereo(&self) -> bool {
        true
    }
}

impl Drop for Ffmpeg {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(n: &str) -> Track {
        Track { title: n.into(), url: format!("u/{n}"), duration: 60, ..Default::default() }
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("1:30"), Some(90));
        assert_eq!(parse_time("1m30s"), Some(90));
        assert_eq!(parse_time("90"), Some(90));
        assert_eq!(parse_time("1m3"), None);
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(clock(65.0), "1:05");
    }

    #[test]
    fn the_queue() {
        let mut q = Queue::new(3);
        assert_eq!(q.add(vec![t("a"), t("b"), t("c"), t("d")], false), 3);
        assert_eq!(q.advance(false).unwrap().title, "a");
        q.loop_mode = "track";
        assert_eq!(q.advance(false).unwrap().title, "a");
        assert_eq!(q.advance(true).unwrap().title, "b");
        q.loop_mode = "off";
        assert_eq!(q.back().unwrap().title, "a");
        assert_eq!(q.advance(false).unwrap().title, "a");
        q.add(vec![t("b")], true);
        assert_eq!(q.dedupe(), 1);
        assert_eq!(q.move_track(2, 1).unwrap().title, "c");
        assert!(q.skip_to(2));
        assert_eq!(q.page(1, 10).len(), 1);
        assert!(q.remove(5).is_none());
    }

    #[test]
    fn ffmpeg_command_and_volume() {
        let a = ffmpeg_args("ffmpeg", "https://x/a", &[("A".into(), "b".into())], 12.0, "nightcore");
        let s = a.join(" ");
        assert!(
            s.contains("-reconnect 1")
                && s.contains("-ss 12.00")
                && s.contains("-af asetrate=48000*1.25")
                && s.ends_with("-ac 2 pipe:1")
        );
        let mut pcm = [20000i16, -20000, 100];
        scale(&mut pcm, 2.0);
        assert_eq!(pcm, [32767, -32768, 200]);
        let yt = Track { url: "https://youtu.be/dQw4w9WgXcQ".into(), ..Default::default() };
        assert_eq!(thumbnail_url(&yt), "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg");
    }

    #[test]
    fn reads_ytdlp_entries() {
        let e = serde_json::json!({"id": "dQw4w9WgXcQ", "ie_key": "Youtube", "url": "dQw4w9WgXcQ", "title": "Song", "duration": 212.0, "channel": "Rick"});
        let tr = track_of(&e, "npub1", "Me");
        assert_eq!(
            (tr.url.as_str(), tr.duration, tr.uploader.as_str()),
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ", 212, "Rick")
        );
    }
}
