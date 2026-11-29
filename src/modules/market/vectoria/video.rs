//! Vectoria's voice and face: SAM speaks each line, her sprite lip-syncs to it, then a VHS pass and C64 subtitles.
//!
//! SAM (https://github.com/s-macke/SAM) has no licence file, so it is never bundled: [`build_sam`] clones and
//! compiles it on the bot's computer when an owner asks (`!vecvoice` or the dashboard).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use image::{imageops, GrayImage, Luma, Rgb, RgbImage};
use regex::Regex;

use crate::modules::market::kitsune::{break_lines, punct_split, video as kv};

pub const FRAMES: [&str; 4] = ["open_closed", "open_talk", "blink_closed", "blink_talk"];
pub const FPS: u32 = 24;
const AUDIO_KBPS: u32 = 40; // SAM is 22 kHz mono: it needs very little
pub const SAM_REPO: &str = "https://github.com/s-macke/SAM";

/// libass style for the burned-in subtitles: pale phosphor green on a black outline, like a C64 screen.
pub const SUBTITLE_STYLE: &str =
    "FontName=Press Start 2P,FontSize=12,Bold=0,PrimaryColour=&H00C8FFD2,OutlineColour=&H00000000,\
BackColour=&H80000000,BorderStyle=1,Outline=1.2,Shadow=0,Alignment=2,MarginV=12,Spacing=0.3";

const SPRITES: [(&str, &[u8]); 4] = [
    ("open_closed", include_bytes!("../../../../assets/vectoria/open_closed.webp")),
    ("open_talk", include_bytes!("../../../../assets/vectoria/open_talk.webp")),
    ("blink_closed", include_bytes!("../../../../assets/vectoria/blink_closed.webp")),
    ("blink_talk", include_bytes!("../../../../assets/vectoria/blink_talk.webp")),
];
const FONT: &[u8] = include_bytes!("../../../../assets/vectoria/PressStart2P-Regular.ttf");
const OFL: &str = include_str!("../../../../assets/vectoria/OFL.txt");
pub const AVATAR: &[u8] = include_bytes!("../../../../assets/vectoria/avatar.webp");

/// Run with a time limit, feeding `input` on stdin. Errors read like Python's.
fn run(cmd: &mut Command, input: Option<Vec<u8>>, secs: u64) -> anyhow::Result<Vec<u8>> {
    let prog = cmd.get_program().to_string_lossy().into_owned();
    let name = Path::new(&prog).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(prog.clone());
    let mut child = cmd
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| anyhow::anyhow!("{prog} is not installed"))?;
    let writer = input.map(|data| {
        let mut stdin = child.stdin.take().expect("piped");
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        })
    });
    let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let reader = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = std::io::Read::read_to_end(&mut out, &mut b);
        b
    });
    let ereader = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = std::io::Read::read_to_end(&mut err, &mut b);
        b
    });
    let deadline = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("{prog} took too long");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    let (stdout, stderr) = (reader.join().unwrap_or_default(), ereader.join().unwrap_or_default());
    if !status.success() {
        anyhow::bail!("{name} failed: {}", kv::tail(&String::from_utf8_lossy(&stderr), 400));
    }
    Ok(stdout)
}

// -- text -------------------------------------------------------------------------------------------------------

fn abbrev() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)(\b(e\.g|i\.e|etc|vs|mr|mrs|ms|dr|st|no|approx)\.|\b[A-Za-z]\.)$").expect("valid")
    })
}

/// Sentences, one thought per line: a line break always ends one. "e.g.", "Mr." and the like don't.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.trim().split('\n').filter(|l| !l.is_empty()) {
        let mut parts: Vec<String> = vec![];
        for piece in punct_split(line) {
            match parts.last_mut() {
                Some(last) if abbrev().is_match(last) => {
                    last.push(' ');
                    last.push_str(&piece);
                }
                _ if !piece.trim().is_empty() => parts.push(piece.trim().to_string()),
                _ => {}
            }
        }
        out.extend(parts);
    }
    out
}

/// Short enough for a short video: the first sentences, within `max_chars`.
pub fn trim_spoken(text: &str, max_sentences: usize, max_chars: usize) -> String {
    let (mut out, mut used): (Vec<String>, usize) = (vec![], 0);
    for s in sentences(text) {
        let n = s.chars().count();
        if out.len() >= max_sentences || (!out.is_empty() && used + n > max_chars) {
            break;
        }
        out.push(s);
        used += n + 1;
    }
    let mut spoken = if out.is_empty() { text.trim().to_string() } else { out.join(" ") };
    if spoken.chars().count() > max_chars {
        let head: String = spoken.chars().take(max_chars).collect();
        let find = |p: &str| head.rfind(p).map(|b| head[..b].chars().count() as i64).unwrap_or(-1);
        let at = find(", ").max(find(" "));
        let at = if at > (max_chars / 3) as i64 { at as usize } else { max_chars };
        spoken = spoken.chars().take(at).collect::<String>().trim_end_matches([' ', ',', ';', ':']).to_string() + ".";
    }
    spoken
}

pub fn split_lines(text: &str) -> Vec<String> {
    break_lines(sentences(text), 80)
}

fn say_rules() -> &'static Vec<(Regex, &'static str)> {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    R.get_or_init(|| {
        [
            (r"```.*?```", " "),
            (r"https?://\S+", "link"),
            (r"`+", ""),
            (r"[*_#>~|]+", ""),
            (r"\bwebxdc\b", "web ex dee cee"),
            (r"\bxdc\b", "ex dee cee"),
            (r"\bnpub\b", "en pub"),
            (r"\bnsec\b", "en sec"),
            (r"\bsdk\b", "ess dee kay"),
            (r"\bapi\b", "ay pee eye"),
            (r"\bjs\b", "jay ess"),
            (r"\bnostr\b", "nostur"),
            (r"&", " and "),
            (r"@", " at "),
            (r"%", " percent "),
            (r"\+", " plus "),
            (r"=+", " equals "),
            (r"[/\\]", " "),
            (r"[‘’]", "'"),
            (r"[“”]", "\""),
            (r"[–—]", ", "),
            (r"…", "..."),
        ]
        .into_iter()
        .map(|(p, r)| (Regex::new(&format!("(?is){p}")).expect("valid"), r))
        .collect()
    })
}

/// SAM reads plain ASCII only, 254 characters at most.
pub fn sayable(text: &str) -> String {
    let limit = 250;
    let mut t = text.to_string();
    for (re, rep) in say_rules() {
        t = re.replace_all(&t, regex::NoExpand(rep)).into_owned();
    }
    let t: String = t
        .chars()
        .filter(char::is_ascii)
        .map(|c| if c.is_ascii_alphanumeric() || " .,?!'-:;".contains(c) { c } else { ' ' })
        .collect();
    let mut t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.len() > limit {
        let head = &t[..limit];
        let at = [head.rfind(". "), head.rfind(", "), head.rfind(' ')]
            .into_iter()
            .flatten()
            .max()
            .map(|x| x as i64)
            .unwrap_or(-1);
        let at = if at > (limit / 3) as i64 { at as usize } else { limit };
        t = t[..at].trim_end_matches([' ', ',', ';', ':']).to_string();
    }
    t
}

// -- the voice: SAM ---------------------------------------------------------------------------------------------

pub fn sam_home(data_dir: &Path) -> PathBuf {
    data_dir.join("vectoria").join("SAM")
}

fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// The SAM binary: the configured path, the one built in the data folder, `$SAM_BIN`, or `sam` on the PATH.
pub fn find_sam(configured: &str, data_dir: &Path) -> Option<String> {
    let built = sam_home(data_dir).join("sam").display().to_string();
    let env = std::env::var("SAM_BIN").unwrap_or_default();
    for c in [configured, built.as_str(), env.as_str()] {
        if !c.is_empty() && executable(Path::new(c)) {
            return Some(c.to_string());
        }
    }
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p).map(|d| d.join("sam")).find(|x| executable(x)).map(|x| x.display().to_string())
    })
}

fn which_any(names: &[&str]) -> Option<String> {
    names.iter().find(|n| kv::which(n)).map(|n| n.to_string())
}

/// Blocking: clone SAM and compile it into `<data>/vectoria/SAM/sam` (needs git and a C compiler).
pub fn build_sam(data_dir: &Path) -> anyhow::Result<String> {
    let home = sam_home(data_dir);
    let Some(cc) = which_any(&["cc", "gcc", "clang"]) else {
        anyhow::bail!("no C compiler (on a Mac: xcode-select --install; on Linux: install gcc)");
    };
    if home.join(".git").is_dir() {
        let _ = run(Command::new("git").arg("-C").arg(&home).args(["pull", "--ff-only", "-q"]), None, 120);
    } else {
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.parent().unwrap_or(data_dir))?;
        run(Command::new("git").args(["clone", "-q", "--depth", "1", SAM_REPO]).arg(&home), None, 180)?;
    }
    let mut sources: Vec<PathBuf> = std::fs::read_dir(home.join("src"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    sources.sort();
    // -fcommon: SAM defines globals in headers; modern compilers default to -fno-common. No SDL needed for -wav.
    let bin = home.join("sam");
    run(Command::new(&cc).args(["-O2", "-fcommon", "-w", "-o"]).arg(&bin).args(&sources), None, 300)?;
    let bin = bin.display().to_string();
    speak(&bin, "Vectoria is alive.", &Voice::default())?;
    Ok(bin)
}

#[derive(Clone)]
pub struct Voice {
    pub pitch: i64,
    pub speed: i64,
    pub mouth: i64,
    pub throat: i64,
}

impl Default for Voice {
    fn default() -> Self {
        Voice { pitch: 40, speed: 72, mouth: 150, throat: 155 }
    }
}

/// Blocking: one line through SAM, as 8-bit mono 22050 Hz WAV bytes.
pub fn speak(binary: &str, text: &str, v: &Voice) -> anyhow::Result<Vec<u8>> {
    let said = sayable(text);
    if !said.chars().any(|c| c.is_alphanumeric()) {
        anyhow::bail!("nothing speakable in {text:?}");
    }
    let dir = std::env::temp_dir().join(format!("vectoria-sam-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&dir)?;
    let out = dir.join("line.wav");
    let r = run(
        Command::new(binary)
            .args(["-pitch", &v.pitch.to_string(), "-speed", &v.speed.to_string()])
            .args(["-mouth", &v.mouth.to_string(), "-throat", &v.throat.to_string(), "-wav"])
            .arg(&out)
            .arg(&said),
        None,
        30,
    )
    .and_then(|_| match std::fs::read(&out) {
        Ok(b) if b.len() >= 100 => Ok(b),
        _ => anyhow::bail!("SAM made no sound"),
    });
    let _ = std::fs::remove_dir_all(&dir);
    r
}

// -- lip-sync -----------------------------------------------------------------------------------------------------

/// Her mouth: [`kv::mouth_from`] with the peak picked as the Python module does (no interpolation).
pub fn mouth_track(y: &[f32]) -> Vec<bool> {
    let rms = kv::frame_rms(y, FPS);
    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let peak = sorted.get((0.9 * (sorted.len().max(1) - 1) as f64) as usize).copied().unwrap_or(0.0);
    kv::mouth_from(&rms, peak)
}

// -- her face -----------------------------------------------------------------------------------------------------

/// Press Start 2P (SIL OFL, unmodified, with its licence), written next to her other files once.
pub fn font_dir(data_dir: &Path) -> anyhow::Result<PathBuf> {
    let d = data_dir.join("vectoria").join("fonts");
    let ttf = d.join("PressStart2P-Regular.ttf");
    if !ttf.is_file() {
        std::fs::create_dir_all(&d)?;
        std::fs::write(&ttf, FONT)?;
        std::fs::write(d.join("OFL.txt"), OFL)?;
    }
    Ok(d)
}

/// A dark backdrop with a soft green glow behind her.
pub fn backdrop(size: u32) -> RgbImage {
    let s = size as f32;
    let (x0, y0, x1, y1) = (-s * 0.15, s * 0.1, s * 1.15, s * 1.25);
    let (cx, cy, rx, ry) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
    let glow = GrayImage::from_fn(size, size, |x, y| {
        let (dx, dy) = ((x as f32 + 0.5 - cx) / rx, (y as f32 + 0.5 - cy) / ry);
        Luma([if dx * dx + dy * dy <= 1.0 { 140 } else { 0 }])
    });
    let glow = imageops::fast_blur(&glow, (size / 5).max(1) as f32);
    let (bg, green) = ([10.0f32, 14.0, 13.0], [16.0f32, 70.0, 40.0]);
    RgbImage::from_fn(size, size, |x, y| {
        let a = glow.get_pixel(x, y)[0] as f32 / 255.0;
        Rgb(std::array::from_fn(|i| (green[i] * a + bg[i] * (1.0 - a)).round() as u8))
    })
}

fn composite(size: u32, sprite: &[u8]) -> anyhow::Result<RgbImage> {
    let mut canvas = backdrop(size);
    let im = image::load_from_memory(sprite)?.to_rgba8();
    let im = imageops::resize(&im, size, size, imageops::FilterType::Lanczos3);
    for (x, y, p) in im.enumerate_pixels() {
        let a = p[3] as f32 / 255.0;
        let c = canvas.get_pixel_mut(x, y);
        for i in 0..3 {
            c[i] = (p[i] as f32 * a + c[i] as f32 * (1.0 - a)).round() as u8;
        }
    }
    Ok(canvas)
}

type FrameSet = Arc<HashMap<&'static str, kv::Frame>>;

/// The four sprite frames at `size` (raw RGB), with the still VHS look baked in once.
pub fn frames(size: u32, vhs: bool, strength: f64) -> anyhow::Result<FrameSet> {
    type Cached = Option<((u32, bool, i64), FrameSet)>;
    static CACHE: OnceLock<Mutex<Cached>> = OnceLock::new();
    let key = (size, vhs, (strength * 100.0).round() as i64);
    let cache = CACHE.get_or_init(Mutex::default);
    if let Some((k, f)) = cache.lock().unwrap().as_ref() {
        if *k == key {
            return Ok(f.clone());
        }
    }
    let mut out = HashMap::new();
    for (name, bytes) in SPRITES {
        let raw = composite(size, bytes)?.into_raw();
        let raw = if vhs && strength > 0.0 { style_frame(&raw, size, strength)? } else { raw };
        out.insert(name, Arc::new(raw));
    }
    let out = Arc::new(out);
    *cache.lock().unwrap() = Some((key, out.clone())); // only one size is in use at a time
    Ok(out)
}

pub fn still_png() -> anyhow::Result<Vec<u8>> {
    let im = composite(512, SPRITES[0].1)?;
    let mut buf = std::io::Cursor::new(vec![]);
    im.write_to(&mut buf, image::ImageFormat::Png)?;
    Ok(buf.into_inner())
}

// -- the VHS look -------------------------------------------------------------------------------------------------

/// x264 settings that keep the whole file under `max_kb` (0 = quality target only).
pub fn rate_args(duration: f64, max_kb: i64) -> Vec<String> {
    let crf = 31;
    if max_kb <= 0 || duration <= 0.0 {
        return vec!["-crf".into(), crf.to_string()];
    }
    let kbps = ((max_kb as f64 * 8.0 / duration - AUDIO_KBPS as f64 * 1.05) as i64).max(30);
    vec![
        "-crf".into(),
        crf.to_string(),
        "-maxrate".into(),
        format!("{kbps}k"),
        "-bufsize".into(),
        format!("{}k", kbps * 2),
    ]
}

fn pyround(x: f64) -> i64 {
    // Python's round(): halves to even
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && r as i64 % 2 != 0 {
        (r - x.signum()) as i64
    } else {
        r as i64
    }
}

/// The still part of the VHS look on one frame: soft blur, colour bleed, RGB shift, scanlines, vignette.
pub fn style_frame(raw: &[u8], size: u32, strength: f64) -> anyhow::Result<Vec<u8>> {
    let s = strength.clamp(0.0, 2.0);
    let sz = size as f64;
    let (shift, chroma) = (pyround(sz / 170.0 * s).max(1), pyround(sz / 128.0 * s).max(1));
    let (period, thick) = (pyround(sz / 85.0).max(4) as u32, pyround(sz / 170.0).max(2) as u32);
    let dark = pyround(255.0 * (1.0 - 0.32 * s.min(1.5))) as u8;
    let mask = GrayImage::from_fn(size, size, |_, y| Luma([if y % period < thick { dark } else { 255 }]));
    let graph = format!(
        "[0:v]gblur=sigma={:.2}:steps=1,format=yuv444p,chromashift=crh={chroma}:cbh=-{chroma},format=gbrp,rgbashift=rh=-{shift}:bh={shift}[c];\
         [c][1:v]blend=all_mode=multiply,vignette=angle=PI/5,eq=contrast=1.08:saturation=1.18:brightness=0.01,format=rgb24[v]",
        0.5 + 0.5 * s.min(1.5)
    );
    let dir = std::env::temp_dir().join(format!("vectoria-style-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&dir)?;
    let mask_path = dir.join("scan.png");
    mask.save(&mask_path)?;
    let r = run(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                &format!("{size}x{size}"),
                "-i",
                "pipe:0",
            ])
            .args(["-loop", "1", "-i"])
            .arg(&mask_path)
            .args(["-filter_complex", &graph, "-map", "[v]", "-frames:v", "1", "-f", "rawvideo", "pipe:1"]),
        Some(raw.to_vec()),
        120,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let out = r?;
    if out.len() != (size * size * 3) as usize {
        anyhow::bail!("the VHS look couldn't be applied");
    }
    Ok(out)
}

/// What moves, in the encoding pass: a tracking band that drifts and tears, tape noise, then the subtitles.
pub fn moving_graph(size: u32, strength: f64, subtitles: Option<&str>) -> String {
    let s = strength.clamp(0.0, 2.0);
    let sz = size as f64;
    let band = pyround(sz * 0.05);
    let amp = pyround(sz / 70.0 * s);
    let top = format!("clip(mod(t*{:.1}\\,{})-{band}\\,0\\,{})", sz * 0.27, size as i64 + band, size as i64 - band);
    [
        "[0:v]split[a][b]".to_string(),
        format!("[b]crop=iw:{band}:0:'{top}'[band]"),
        format!(
            "[a][band]overlay=x='{amp}*sin(t*37)':y='{top}':eval=frame,format=yuv420p,noise=alls={}:allf=t+u{}[v]",
            pyround(9.0 * s),
            subtitles.map(|x| format!(",{x}")).unwrap_or_default()
        ),
    ]
    .join(";")
}

// -- the clip -----------------------------------------------------------------------------------------------------

/// Why a video can't be made right now ("" when it can).
pub fn ready(sam: Option<&str>) -> String {
    if !kv::which("ffmpeg") || !kv::which("ffprobe") {
        return "ffmpeg isn't installed on the bot's computer".into();
    }
    if sam.is_none() {
        return "her voice (SAM) isn't built yet".into();
    }
    String::new()
}

pub struct Opts {
    pub voice: Voice,
    pub size: i64,
    pub vhs: bool,
    pub strength: f64,
    pub max_kb: i64,
    pub subtitles: bool,
}

/// Blocking: the finished MP4 for `text` (already short).
pub fn render(text: &str, sam: &str, data_dir: &Path, o: &Opts) -> anyhow::Result<Vec<u8>> {
    let size = (o.size.clamp(128, 512) as u32) / 2 * 2;
    let mut lines = split_lines(text);
    if lines.is_empty() {
        lines = vec![text.to_string()];
    }
    let d = std::env::temp_dir().join(format!("vectoria-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&d)?;
    let r = (|| {
        let (mut paths, mut srt, mut t) = (vec![], vec![], 0i64);
        for (i, line) in lines.iter().enumerate() {
            if !sayable(line).chars().any(|c| c.is_alphanumeric()) {
                continue;
            }
            let path = d.join(format!("line{i}.wav"));
            std::fs::write(&path, speak(sam, line, &o.voice)?)?;
            let end = t + (kv::duration(&path)? * 1e6).round() as i64;
            srt.push(format!(
                "{}\n{} --> {}\n{}\n",
                srt.len() + 1,
                kv::srt_time(t),
                kv::srt_time(end),
                line.to_uppercase()
            ));
            paths.push(path);
            t = end;
        }
        if paths.is_empty() {
            anyhow::bail!("nothing to say");
        }
        let voice = d.join("voice.wav");
        let mut join = Command::new("ffmpeg");
        join.args(["-v", "error", "-y"]);
        for p in &paths {
            join.arg("-i").arg(p);
        }
        let graph = (0..paths.len()).map(|i| format!("[{i}:a]")).collect::<String>()
            + &format!("concat=n={}:v=0:a=1[a]", paths.len());
        run(join.args(["-filter_complex", &graph, "-map", "[a]"]).arg(&voice), None, 120)?;
        let subs_path = d.join("subs.srt");
        std::fs::write(&subs_path, srt.join("\n"))?;

        let mouth = mouth_track(&kv::load_audio(&voice)?);
        let blinks = kv::blink_track(mouth.len(), FPS, &mut rand::thread_rng());
        let faces = frames(size, o.vhs, o.strength)?;
        let mut seq = Vec::with_capacity(mouth.len() * (size * size * 3) as usize);
        for (m, b) in mouth.iter().zip(blinks) {
            seq.extend_from_slice(
                &faces[format!("{}_{}", if b { "blink" } else { "open" }, if *m { "talk" } else { "closed" }).as_str()],
            );
        }
        let subs = if o.subtitles {
            Some(format!(
                "subtitles='{}':fontsdir='{}':force_style='{SUBTITLE_STYLE}'",
                kv::escape_filter_path(&subs_path.display().to_string()),
                kv::escape_filter_path(&font_dir(data_dir)?.display().to_string())
            ))
        } else {
            None
        };
        let out = d.join("vectoria.mp4");
        let mut c = Command::new("ffmpeg");
        c.args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{size}x{size}")])
            .args(["-r", &FPS.to_string(), "-i", "pipe:0", "-i"])
            .arg(&voice);
        if o.vhs && o.strength > 0.0 {
            c.args([
                "-filter_complex",
                &moving_graph(size, o.strength, subs.as_deref()),
                "-map",
                "[v]",
                "-map",
                "1:a:0",
            ])
            .args(["-af", "highpass=f=90,lowpass=f=6500,acompressor=threshold=0.25:ratio=3,volume=1.4"]);
        } else {
            c.args(["-map", "0:v:0", "-map", "1:a:0"]);
            if let Some(s) = &subs {
                c.args(["-vf", s]);
            }
        }
        c.args(["-c:v", "libx264", "-preset", "veryfast"])
            .args(rate_args(kv::duration(&voice)?, o.max_kb))
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "1", "-b:a", &format!("{AUDIO_KBPS}k")])
            .args(["-shortest", "-movflags", "+faststart"])
            .arg(&out);
        run(&mut c, Some(seq), 300)?;
        Ok(std::fs::read(&out)?)
    })();
    let _ = std::fs::remove_dir_all(&d);
    r
}
