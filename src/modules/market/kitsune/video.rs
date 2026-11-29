//! Her talking video (the module's `avatar/`): sprites on her backdrop, a mouth and blink track from the voice's
//! loudness, timed subtitles, and one ffmpeg pass that muxes the voice and burns the subtitles in.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use image::{imageops, GrayImage, Luma, Rgb, RgbImage, RgbaImage};
use rand::{Rng, SeedableRng};

pub const MOODS: [&str; 5] = ["happy", "mad", "neutral", "sad", "shy"];
pub const FRAMES: [&str; 4] = ["open_closed", "open_talk", "blink_closed", "blink_talk"];
/// Neku's frame rate, and the smooth lip-sync's.
pub const FPS: u32 = 16;
pub const SMOOTH_FPS: u32 = 24;
const SAMPLE_RATE: u32 = 22050;
const LOOP: usize = 32;
const BLINK_AT: std::ops::Range<usize> = 24..27;

/// libass style for the burned-in subtitles (sizes are in a 288-line script space, so they scale with the video).
pub const SUBTITLE_STYLE: &str =
    "FontName=DejaVu Sans,FontSize=17,Bold=0,PrimaryColour=&H00FFFFFF,OutlineColour=&H00000000,\
BackColour=&H80000000,BorderStyle=1,Outline=2,Shadow=1,Alignment=2,MarginV=16";

pub type Frame = Arc<Vec<u8>>;

/// Whether a program is on the PATH.
pub fn which(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// A dark backdrop with a soft red glow behind her (her colours).
pub fn backdrop(size: u32) -> RgbImage {
    let s = size as f32;
    let (x0, y0, x1, y1) = (-s * 0.2, s * 0.05, s * 1.2, s * 1.3);
    let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
    let glow = GrayImage::from_fn(size, size, |x, y| {
        let (dx, dy) = ((x as f32 + 0.5 - cx) / rx, (y as f32 + 0.5 - cy) / ry);
        Luma([if dx * dx + dy * dy <= 1.0 { 150 } else { 0 }])
    });
    let glow = imageops::fast_blur(&glow, (size / 5).max(1) as f32);
    let (bg, red) = ([18.0f32, 16.0, 22.0], [120.0f32, 22.0, 34.0]);
    RgbImage::from_fn(size, size, |x, y| {
        let a = glow.get_pixel(x, y)[0] as f32 / 255.0;
        Rgb(std::array::from_fn(|i| (red[i] * a + bg[i] * (1.0 - a)).round() as u8))
    })
}

/// Square crop on the head and shoulders of a portrait sprite.
pub fn square_crop(im: &RgbaImage) -> RgbaImage {
    let (w, h) = im.dimensions();
    let side = w.min(h);
    let top = ((h as f32 * 0.02).round() as u32).min(h - side);
    imageops::crop_imm(im, (w - side) / 2, top, side, side).to_image()
}

fn open_sprite(folder: &Path, name: &str) -> anyhow::Result<RgbaImage> {
    for ext in ["png", "webp"] {
        let p = folder.join(format!("{name}.{ext}"));
        if p.is_file() {
            return Ok(image::open(&p)?.to_rgba8());
        }
    }
    anyhow::bail!("{} is missing", folder.join(format!("{name}.png")).display())
}

/// Her sprites, composited on the backdrop at the video size, one set per mood.
pub struct Bank {
    pub dir: PathBuf,
    pub size: u32,
    sets: Mutex<HashMap<String, Arc<HashMap<&'static str, Frame>>>>,
}

impl Bank {
    pub fn new(dir: PathBuf, size: u32) -> Bank {
        Bank { dir, size: size - size % 2, sets: Mutex::new(HashMap::new()) }
    }

    /// The four frames of a mood (raw RGB), by name. A mood without sprites borrows neutral's.
    pub fn frames(&self, mood: &str) -> anyhow::Result<Arc<HashMap<&'static str, Frame>>> {
        if let Some(f) = self.sets.lock().unwrap().get(mood) {
            return Ok(f.clone());
        }
        let folder = self.dir.join(mood);
        if !folder.is_dir() {
            if mood == "neutral" {
                anyhow::bail!("no sprites in {:?}", self.dir.display().to_string());
            }
            return self.frames("neutral");
        }
        let bg = backdrop(self.size);
        let mut out = HashMap::new();
        for name in FRAMES {
            let im = square_crop(&open_sprite(&folder, name)?);
            let im = imageops::resize(&im, self.size, self.size, imageops::FilterType::Lanczos3);
            let mut canvas = bg.clone();
            for (x, y, p) in im.enumerate_pixels() {
                let a = p[3] as f32 / 255.0;
                let c = canvas.get_pixel_mut(x, y);
                for i in 0..3 {
                    c[i] = (p[i] as f32 * a + c[i] as f32 * (1.0 - a)).round() as u8;
                }
            }
            out.insert(name, Arc::new(canvas.into_raw()));
        }
        let out = Arc::new(out);
        self.sets.lock().unwrap().insert(mood.to_string(), out.clone());
        Ok(out)
    }

    pub fn still_png(&self, mood: &str) -> anyhow::Result<Vec<u8>> {
        let f = self.frames(mood)?;
        let im = RgbImage::from_raw(self.size, self.size, f["open_closed"].to_vec())
            .ok_or_else(|| anyhow::anyhow!("bad frame"))?;
        let mut buf = std::io::Cursor::new(vec![]);
        im.write_to(&mut buf, image::ImageFormat::Png)?;
        Ok(buf.into_inner())
    }
}

// -- lip-sync ------------------------------------------------------------------------------------------------

/// RMS loudness per video frame.
pub fn frame_rms(y: &[f32], fps: u32) -> Vec<f32> {
    let fs = (SAMPLE_RATE / fps) as usize;
    let n = y.len().div_ceil(fs).max(1);
    (0..n)
        .map(|i| {
            let part = &y[(i * fs).min(y.len())..((i + 1) * fs).min(y.len())];
            (part.iter().map(|v| v * v).sum::<f32>() / fs as f32).sqrt()
        })
        .collect()
}

/// numpy's `percentile` (linear).
fn percentile(v: &[f32], q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let at = q / 100.0 * (s.len() - 1) as f32;
    let (lo, hi) = (at.floor() as usize, at.ceil() as usize);
    s[lo] + (s[hi] - s[lo]) * (at - lo as f32)
}

fn peak(rms: &[f32]) -> f32 {
    if rms.iter().any(|v| *v != 0.0) {
        percentile(rms, 90.0)
    } else {
        0.0
    }
}

/// The default lip-sync: open where the voice is loud relative to its own peaks, held for at least two frames,
/// closing for one frame in every seven of a long loud run so it reads as speech.
pub fn mouth_track(y: &[f32], fps: u32) -> Vec<bool> {
    let rms = frame_rms(y, fps);
    let p = peak(&rms);
    mouth_from(&rms, p)
}

/// The mouth track from per-frame loudness and the clip's peak.
pub fn mouth_from(rms: &[f32], peak: f32) -> Vec<bool> {
    let (hold, flap_every, sensitivity, floor) = (2, 7, 0.35f32, 0.003f32);
    let limit = floor.max(peak * sensitivity);
    let mut out: Vec<bool> = vec![];
    let mut run = 0;
    for &v in rms {
        let mut want = v > limit;
        if let Some(&last) = out.last() {
            if want != last && run < hold {
                want = last;
            }
        }
        run = if out.last() == Some(&want) { run + 1 } else { 1 };
        out.push(want);
    }
    let mut open_run = 0;
    for o in out.iter_mut() {
        open_run = if *o { open_run + 1 } else { 0 };
        if open_run > 0 && open_run % flap_every == 0 {
            *o = false;
        }
    }
    out
}

/// Random blinks: three frames shut every 2.5 to 5 seconds.
pub fn blink_track(frames: usize, fps: u32, rng: &mut impl Rng) -> Vec<bool> {
    let mut out = vec![false; frames];
    let mut t = (rng.gen_range(1.0..2.5) * fps as f64) as usize;
    while t < frames {
        for o in out.iter_mut().take((t + 3).min(frames)).skip(t) {
            *o = true;
        }
        t += (rng.gen_range(2.5..5.0) * fps as f64) as usize;
    }
    out
}

/// Neku's volume class per 1/16 s (0 closed, 1 half, 2 open), relative to the clip's loudness, median-smoothed.
pub fn audio_analysis(y: &[f32]) -> Vec<usize> {
    let rms = frame_rms(y, FPS);
    let p = peak(&rms);
    let (t1, t2) = (0.003f32.max(p * 0.3), (0.003f32 * 1.25).max(p * 0.6));
    let c: Vec<usize> = rms
        .iter()
        .map(|v| {
            if *v < t1 {
                0
            } else if *v < t2 {
                1
            } else {
                2
            }
        })
        .collect();
    if c.len() < 3 {
        return c;
    }
    (0..c.len())
        .map(|i| {
            let mut w = [c[i.saturating_sub(1)], c[i], c[(i + 1).min(c.len() - 1)]];
            w.sort();
            w[1]
        })
        .collect()
}

/// The frame list and fps for a voice track, by lip-sync style.
pub fn frames_for(bank: &Bank, y: &[f32], mood: &str, lipsync: &str) -> anyhow::Result<(Vec<Frame>, u32)> {
    let f = bank.frames(mood)?;
    if lipsync == "neku" {
        let list = audio_analysis(y)
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                let eyes = if BLINK_AT.contains(&(i % LOOP)) { "blink" } else { "open" };
                f[format!("{eyes}_{}", if a == 0 { "closed" } else { "talk" }).as_str()].clone()
            })
            .collect();
        return Ok((list, FPS));
    }
    let mouth = mouth_track(y, SMOOTH_FPS);
    let blinks = blink_track(mouth.len(), SMOOTH_FPS, &mut rand::rngs::StdRng::from_entropy());
    let list = mouth
        .iter()
        .zip(blinks)
        .map(|(m, b)| {
            f[format!("{}_{}", if b { "blink" } else { "open" }, if *m { "talk" } else { "closed" }).as_str()].clone()
        })
        .collect();
    Ok((list, SMOOTH_FPS))
}

// -- subtitles -----------------------------------------------------------------------------------------------

/// `HH:MM:SS,mmm` from microseconds.
pub fn srt_time(us: i64) -> String {
    let secs = us / 1_000_000;
    format!("{:02}:{:02}:{:02},{:03}", secs / 3600, secs % 3600 / 60, secs % 60, us % 1_000_000 / 1000)
}

pub fn srt_text(entries: &[(i64, i64, String)]) -> String {
    entries
        .iter()
        .enumerate()
        .map(|(i, (a, b, t))| format!("{}\n{} --> {}\n{t}\n\n", i + 1, srt_time(*a), srt_time(*b)))
        .collect()
}

/// Quote a path for ffmpeg's `subtitles=` filter.
pub fn escape_filter_path(p: &str) -> String {
    p.replace('\\', "\\\\").replace(':', "\\:").replace('\'', "\\'")
}

pub fn run(cmd: &mut Command) -> anyhow::Result<Vec<u8>> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().map_err(|_| anyhow::anyhow!("{name} is not installed"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("{name} failed: {}", tail(&err, 400));
    }
    Ok(out.stdout)
}

pub fn tail(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

pub fn duration(path: &Path) -> anyhow::Result<f64> {
    let out = run(Command::new("ffprobe")
        .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path))
    .map_err(|e| anyhow::anyhow!("ffprobe couldn't read {}: {e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_slice(&out)?;
    v["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("ffprobe couldn't read {}: no duration", path.display()))
}

/// One file per spoken line, timed with ffprobe into subtitles, joined into `out`.
pub fn merge(segments: &[(String, Vec<u8>)], out: &Path, srt: &Path, dir: &Path) -> anyhow::Result<()> {
    let mut paths = vec![];
    let mut entries = vec![];
    let mut at = 0i64;
    for (i, (text, audio)) in segments.iter().enumerate() {
        let p = dir.join(format!("segment_{i}.mp3"));
        std::fs::write(&p, audio)?;
        let end = at + (duration(&p)? * 1e6).round() as i64;
        entries.push((at, end, text.clone()));
        at = end;
        paths.push(p);
    }
    if paths.len() == 1 {
        run(Command::new("ffmpeg").args(["-v", "error", "-y", "-i"]).arg(&paths[0]).arg(out))?;
    } else if which("sox") {
        run(Command::new("sox").args(&paths).arg(out))?;
    } else {
        let mut c = Command::new("ffmpeg");
        c.args(["-v", "error", "-y"]);
        for p in &paths {
            c.arg("-i").arg(p);
        }
        let graph = (0..paths.len()).map(|i| format!("[{i}:a]")).collect::<String>()
            + &format!("concat=n={}:v=0:a=1[a]", paths.len());
        run(c.args(["-filter_complex", &graph, "-map", "[a]"]).arg(out))?;
    }
    std::fs::write(srt, srt_text(&entries))?;
    Ok(())
}

/// Any audio ffmpeg understands, as mono samples at 22050 Hz.
pub fn load_audio(path: &Path) -> anyhow::Result<Vec<f32>> {
    let raw = run(Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(path).args([
        "-ac",
        "1",
        "-ar",
        &SAMPLE_RATE.to_string(),
        "-f",
        "s16le",
        "pipe:1",
    ]))
    .map_err(|e| anyhow::anyhow!("couldn't decode audio: {e}"))?;
    Ok(raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect())
}

/// Frames piped in, the voice muxed, the subtitles burned: one encode.
pub fn encode(
    frames: &[Frame],
    size: u32,
    fps: u32,
    audio: &Path,
    out: &Path,
    srt: Option<&Path>,
) -> anyhow::Result<()> {
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{size}x{size}")])
        .args(["-r", &fps.to_string(), "-i", "pipe:0", "-i"])
        .arg(audio)
        .args(["-map", "0:v:0", "-map", "1:a:0"]);
    if let Some(srt) = srt {
        c.args([
            "-vf",
            &format!("subtitles='{}':force_style='{SUBTITLE_STYLE}'", escape_filter_path(&srt.display().to_string())),
        ]);
    }
    c.args([
        "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "96k",
    ])
    .args(["-shortest", "-movflags", "+faststart"])
    .arg(out)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|_| anyhow::anyhow!("ffmpeg is not installed"))?;
    let mut stdin = child.stdin.take().expect("piped");
    let frames = frames.to_vec();
    let writer = std::thread::spawn(move || {
        for f in frames {
            if stdin.write_all(&f).is_err() {
                break;
            }
        }
    });
    let done = child.wait_with_output()?;
    let _ = writer.join();
    if !done.status.success() {
        anyhow::bail!("ffmpeg failed: {}", tail(&String::from_utf8_lossy(&done.stderr), 400));
    }
    Ok(())
}

/// Spoken lines in, the finished MP4 out.
pub fn avatar_video(
    bank: &Bank,
    segments: &[(String, Vec<u8>)],
    mood: &str,
    lipsync: &str,
    subtitles: bool,
) -> anyhow::Result<Vec<u8>> {
    if segments.is_empty() {
        anyhow::bail!("nothing to say");
    }
    let dir = std::env::temp_dir().join(format!("kitsune-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&dir)?;
    let r = (|| {
        let (merged, srt, out) = (dir.join("merged.wav"), dir.join("subs.srt"), dir.join("kitsune.mp4"));
        merge(segments, &merged, &srt, &dir)?;
        let (frames, fps) = frames_for(bank, &load_audio(&merged)?, mood, lipsync)?;
        if frames.is_empty() {
            anyhow::bail!("nothing to say");
        }
        encode(&frames, bank.size, fps, &merged, &out, subtitles.then_some(srt.as_path()))?;
        Ok(std::fs::read(&out)?)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    r
}
