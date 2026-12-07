//! Visual Novel (marketplace `visualnovel`): chat with a character who answers as a visual-novel screen (her
//! expression, where you both are, her line in the dialogue box). One scene per person, pictures made in memory,
//! reactions in place of buttons. From atorsvn/visual_novel_chat_poc.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use async_trait::async_trait;
use image::{Rgba, RgbaImage};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::{b, bounded, choices, field, n, s, section};
use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{card_with_file, Command, Ctx, Event, Module};
use crate::vector::Incoming;

pub const ID: &str = "visualnovel";
pub const DEFAULT_ASSETS: &str =
    "https://raw.githubusercontent.com/lucky-edgelord/vectiq-marketplace/main/modules/media/visualnovel/assets/";
const PREV: &str = "◀️";
const NEXT: &str = "▶️";
const MAP: &str = "🗺️";
const NUMBERS: [&str; 7] = ["1️⃣", "2️⃣", "3️⃣", "4️⃣", "5️⃣", "6️⃣", "7️⃣"];
const DEFAULT_PERSONA: &str = "Gwen is a sweet, playful girl with silver hair and red glasses. She has a soft spot for the person \
she's talking with and calls them Senpai. She gets flustered easily, but she's clever and teases back, loves autumn, books and quiet walks in the park.";

pub const PLACES: [(&str, &str); 7] = [
    ("bridge", "an old iron bridge in a park, under pink autumn trees"),
    ("swing", "a wooden swing at the edge of the park, among tall bushes"),
    ("grove", "a quiet grove of tall red trees"),
    ("path", "a leafy path in the park that leads into the woods"),
    ("greenhouse", "a warm greenhouse full of plants"),
    ("house", "outside a cosy little house"),
    ("table", "a small table, sitting across from each other"),
];
pub const MOODS: [&str; 11] =
    ["normal", "smile", "smile_2", "delighted", "laugh", "smug", "shocked", "sad", "annoyed", "angry", "sleepy"];

const W: u32 = 720;
const H: u32 = 540;
const SPRITE_AT: (i64, i64) = (108, 0);
const TEXT_BOX: (f32, f32, f32, f32) = (150.0, 336.0, 668.0, 506.0);
const LINE_GAP: f32 = 1.22;

pub fn defaults() -> Value {
    json!({"character_name": "Gwen", "persona": "", "start_place": "bridge", "channels": [], "allow_dms": true, "ollama_host": "https://ollama.com",
           "model": "gpt-oss:120b", "api_key_env": "OLLAMA_API_KEY", "temperature": 0.8, "history_messages": 20, "timeout": 90, "assets_url": ""})
}

pub fn meta() -> Value {
    json!({"name": ID, "label": "Visual Novel", "help": "Talk with Gwen, an AI visual-novel character who answers as a scene: her expression, where you are, her line in the dialogue box.",
           "group": "Fun", "slot": ID, "fields": [
        field(ID, "character_name", "Her name", "text", ""),
        field(ID, "persona", "Personality", "longtext", "Who she is and how she talks. Empty uses the built-in Gwen."),
        choices(field(ID, "start_place", "Where you meet", "enum", ""), &PLACES.map(|p| p.0)),
        field(ID, "channels", "Chat in these channels", "list", "She answers every message in these channels without !vn"),
        field(ID, "allow_dms", "Also in DMs", "bool", ""),
        field(ID, "ollama_host", "Ollama address", "text", "ollama.com (cloud, needs a key) or your own server, like http://localhost:11434"),
        field(ID, "model", "Model", "text", ""),
        field(ID, "api_key_env", "API key variable in .env", "text", ""),
        {"path": format!("{ID}.temperature"), "label": "Creativity", "type": "number", "help": "0 is predictable, 1.5 is wild", "options": [], "restart": false, "min": 0, "max": 2},
        bounded(field(ID, "history_messages", "Messages she remembers", "int", "Per person; older ones are dropped"), 2, 200),
        bounded(field(ID, "timeout", "Seconds to wait for the model", "int", ""), 10, 600),
        field(ID, "assets_url", "Pictures from", "text", "Leave empty for this marketplace, or a folder on the bot's computer"),
    ]})
}

fn describe(place: &str) -> &'static str {
    PLACES.iter().find(|p| p.0 == place).map(|p| p.1).unwrap_or("")
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
}

// -- story.py ---------------------------------------------------------------------------------------------

pub fn system_prompt(name: &str, persona: &str, place: &str, user: &str) -> String {
    let at = Some(describe(place)).filter(|d| !d.is_empty()).unwrap_or(place);
    format!(
        "{}\n\nYou are {name}, a character in a visual novel. You are talking with {user}. Right now you are both at {at}.\n\
         Stay in character. Reply in 1 to 4 short sentences of natural speech, no lists, no markdown, no stage directions in asterisks.\n\
         Start every reply with your expression in square brackets, one of: {}. For example: [smile] It's nice out here, isn't it?",
        persona.trim(),
        MOODS.iter().map(|m| format!("[{m}]")).collect::<Vec<_>>().join(", ")
    )
}

const KEYWORDS: [(&str, &[&str]); 10] = [
    ("laugh", &["haha", "hehe", "lol", "funny", "laugh"]),
    ("delighted", &["yay", "amazing", "wonderful", "love it", "so happy", "!!"]),
    ("smug", &["obviously", "of course", "told you", "hmph", "smug"]),
    ("shocked", &["what?!", "wait", "really?", "no way", "whoa", "surprise"]),
    ("sad", &["sorry", "sad", "miss", "lonely", "cry", "unfortunately"]),
    ("annoyed", &["ugh", "seriously", "annoying", "whatever", "sigh"]),
    ("angry", &["angry", "how dare", "stop it", "furious", "idiot"]),
    ("sleepy", &["sleepy", "tired", "yawn", "bed", "late"]),
    ("smile_2", &["blush", "embarrass", "senpai", "cute"]),
    ("smile", &["happy", "glad", "nice", "thank", "sure", "of course"]),
];

/// A leading `[word]` tag: (word, the rest).
fn tag(reply: &str) -> Option<(String, &str)> {
    let t = reply.trim_start();
    let inner = t.strip_prefix('[')?;
    let close = inner.find(']')?;
    let word = &inner[..close];
    if word.is_empty() || !word.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((word.to_lowercase(), inner[close + 1..].trim_start()))
}

/// (mood, text without the tag). Falls back to keywords when the model forgot the tag.
pub fn split_mood(reply: &str) -> (String, String) {
    match tag(reply) {
        Some((w, rest)) if MOODS.contains(&w.as_str()) => (w, rest.trim().to_string()),
        Some((_, rest)) => {
            let t = rest.trim().to_string();
            (guess(&t), t)
        }
        None => {
            let t = reply.trim().to_string();
            (guess(&t), t)
        }
    }
}

pub fn guess(text: &str) -> String {
    let low = text.to_lowercase();
    let (mut best, mut hits) = ("normal", 0);
    for (mood, words) in KEYWORDS {
        let n: usize = words.iter().map(|w| low.matches(w).count()).sum();
        if n > hits {
            best = mood;
            hits = n;
        }
    }
    best.to_string()
}

/// A place named (or numbered) in `text`.
pub fn place_from(text: &str) -> Option<&'static str> {
    let t = text.trim().to_lowercase();
    if let Ok(i) = t.parse::<usize>() {
        return (1..=PLACES.len()).contains(&i).then(|| PLACES[i - 1].0);
    }
    PLACES.iter().map(|p| p.0).find(|p| t.contains(p))
}

// -- store.py ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub place: String,
    pub mood: String,
    pub pages: Vec<String>,
    pub page: usize,
}

pub struct Store {
    db: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let db = Connection::open(path)?;
        let _ = db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()));
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS scenes (key TEXT PRIMARY KEY, place TEXT NOT NULL, mood TEXT NOT NULL,
                pages TEXT NOT NULL DEFAULT '[]', page INTEGER NOT NULL DEFAULT 0, at REAL NOT NULL);
             CREATE TABLE IF NOT EXISTS history (id INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT NOT NULL, role TEXT NOT NULL,
                content TEXT NOT NULL, at REAL NOT NULL);
             CREATE INDEX IF NOT EXISTS history_key ON history (key, id);
             CREATE TABLE IF NOT EXISTS screens (message_id TEXT PRIMARY KEY, key TEXT NOT NULL, kind TEXT NOT NULL,
                user TEXT NOT NULL, at REAL NOT NULL);",
        )?;
        Ok(Store { db: Mutex::new(db) })
    }
    fn now() -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
    }
    pub fn scene(&self, key: &str, place: &str) -> Scene {
        let r: Option<(String, String, String, i64)> = self
            .db
            .lock()
            .unwrap()
            .query_row("SELECT place, mood, pages, page FROM scenes WHERE key=?", [key], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .ok()
            .flatten();
        match r {
            Some((place, mood, pages, page)) => Scene {
                place,
                mood,
                pages: serde_json::from_str(&pages).unwrap_or_default(),
                page: page.max(0) as usize,
            },
            None => Scene { place: place.into(), mood: "smile".into(), pages: vec![], page: 0 },
        }
    }
    pub fn save_scene(&self, key: &str, s: &Scene) {
        let _ = self.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO scenes (key, place, mood, pages, page, at) VALUES (?,?,?,?,?,?)",
            params![
                key,
                s.place,
                s.mood,
                serde_json::to_string(&s.pages).unwrap_or_default(),
                s.page as i64,
                Self::now()
            ],
        );
    }
    pub fn add(&self, key: &str, role: &str, content: &str, keep: i64) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO history (key, role, content, at) VALUES (?,?,?,?)",
            params![key, role, content, Self::now()],
        );
        let _ = db.execute("DELETE FROM history WHERE key=? AND id NOT IN (SELECT id FROM history WHERE key=? ORDER BY id DESC LIMIT ?)", params![key, key, keep]);
    }
    pub fn history(&self, key: &str) -> Vec<Value> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT role, content FROM history WHERE key=? ORDER BY id") else { return vec![] };
        st.query_map([key], |r| Ok(json!({"role": r.get::<_, String>(0)?, "content": r.get::<_, String>(1)?})))
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
    }
    pub fn forget(&self, key: &str) {
        let db = self.db.lock().unwrap();
        let _ = db.execute("DELETE FROM history WHERE key=?", [key]);
        let _ = db.execute("DELETE FROM scenes WHERE key=?", [key]);
    }
    pub fn mark(&self, message_id: &str, key: &str, kind: &str, user: &str) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT OR REPLACE INTO screens (message_id, key, kind, user, at) VALUES (?,?,?,?,?)",
            params![message_id, key, kind, user, Self::now()],
        );
        let _ = db.execute("DELETE FROM screens WHERE at < ?", [Self::now() - 30.0 * 86400.0]);
    }
    /// (key, kind, user) of a screen message.
    pub fn screen(&self, message_id: &str) -> Option<(String, String, String)> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT key, kind, user FROM screens WHERE message_id=?", [message_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
            .ok()
            .flatten()
    }
    pub fn counts(&self) -> (i64, i64) {
        let db = self.db.lock().unwrap();
        let one = |q: &str| db.query_row(q, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        (one("SELECT COUNT(*) FROM scenes"), one("SELECT COUNT(*) FROM history WHERE role='assistant'"))
    }
}

// -- scene.py: drawing ------------------------------------------------------------------------------------

/// The module's pictures and font, loaded once and kept in memory.
pub struct Art {
    root: PathBuf,
    images: Mutex<HashMap<String, Arc<RgbaImage>>>,
    stages: Mutex<HashMap<(String, String), Arc<RgbaImage>>>,
    font: FontArc,
}

impl Art {
    pub fn new(root: &Path) -> Art {
        let font = std::fs::read(root.join("OpenSansEmoji.ttf"))
            .ok()
            .and_then(|b| FontArc::try_from_vec(b).ok())
            .unwrap_or_else(|| FontArc::try_from_slice(crate::render::FONT_FILES[0].1).expect("Inter"));
        Art { root: root.into(), images: Mutex::default(), stages: Mutex::default(), font }
    }
    pub fn get(&self, rel: &str) -> anyhow::Result<Arc<RgbaImage>> {
        if let Some(i) = self.images.lock().unwrap().get(rel) {
            return Ok(i.clone());
        }
        for ext in ["webp", "png", "jpg"] {
            let p = self.root.join(format!("{rel}.{ext}"));
            if p.is_file() {
                let im = Arc::new(image::open(&p)?.to_rgba8());
                self.images.lock().unwrap().insert(rel.into(), im.clone());
                return Ok(im);
            }
        }
        anyhow::bail!("{rel} is missing from the pictures")
    }
    /// Background, character and dialogue box, composited once per place and expression.
    fn stage(&self, place: &str, mood: &str) -> anyhow::Result<Arc<RgbaImage>> {
        let k = (place.to_string(), mood.to_string());
        if let Some(i) = self.stages.lock().unwrap().get(&k) {
            return Ok(i.clone());
        }
        let mut base = RgbaImage::from_pixel(W, H, Rgba([0, 0, 0, 255]));
        let bg = image::imageops::resize(
            self.get(&format!("backgrounds/{place}"))?.as_ref(),
            W,
            H,
            image::imageops::FilterType::Triangle,
        );
        image::imageops::overlay(&mut base, &bg, 0, 0);
        image::imageops::overlay(&mut base, self.get(&format!("sprites/{mood}"))?.as_ref(), SPRITE_AT.0, SPRITE_AT.1);
        image::imageops::overlay(&mut base, self.get("ui/chat")?.as_ref(), 0, 0);
        let base = Arc::new(base);
        self.stages.lock().unwrap().insert(k, base.clone());
        Ok(base)
    }
    pub fn width(&self, text: &str, size: f32) -> f32 {
        let f = self.font.as_scaled(PxScale::from(size));
        let mut w = 0.0;
        let mut prev = None;
        for ch in text.chars() {
            let id = f.glyph_id(ch);
            if let Some(p) = prev {
                w += f.kern(p, id);
            }
            w += f.h_advance(id);
            prev = Some(id);
        }
        w
    }
    /// Text with its top-left at (x, y), as Pillow's default anchor.
    fn text(&self, im: &mut RgbaImage, x: f32, y: f32, text: &str, size: f32, color: [u8; 3]) {
        let f = self.font.as_scaled(PxScale::from(size));
        let baseline = y + f.ascent();
        let (w, h) = (im.width() as i32, im.height() as i32);
        let mut pen = x;
        let mut prev = None;
        for ch in text.chars() {
            let id = f.glyph_id(ch);
            if let Some(p) = prev {
                pen += f.kern(p, id);
            }
            if let Some(g) =
                self.font.outline_glyph(id.with_scale_and_position(PxScale::from(size), ab_glyph::point(pen, baseline)))
            {
                let bb = g.px_bounds();
                g.draw(|gx, gy, cov| {
                    let (px, py) = (bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32);
                    if px < 0 || py < 0 || px >= w || py >= h || cov <= 0.0 {
                        return;
                    }
                    let p = im.get_pixel_mut(px as u32, py as u32);
                    let a = cov.min(1.0);
                    for k in 0..3 {
                        p[k] = (color[k] as f32 * a + p[k] as f32 * (1.0 - a)).round() as u8;
                    }
                });
            }
            pen += f.h_advance(id);
            prev = Some(id);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn stroked(&self, im: &mut RgbaImage, x: f32, y: f32, text: &str, size: f32, color: [u8; 3], stroke: f32) {
        for (dx, dy) in
            [(-1.0, -1.0), (0.0, -1.0), (1.0, -1.0), (-1.0, 0.0), (1.0, 0.0), (-1.0, 1.0), (0.0, 1.0), (1.0, 1.0)]
        {
            self.text(im, x + dx * stroke, y + dy * stroke, text, size, [0, 0, 0]);
        }
        self.text(im, x, y, text, size, color);
    }
}

pub fn wrap(art: &Art, text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = vec![];
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let trial = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if art.width(&trial, size) <= width || line.is_empty() {
                line = trial;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        lines.push(line);
    }
    lines.into_iter().filter(|l| !l.trim().is_empty()).collect()
}

pub fn clean(text: &str) -> String {
    let t: String = text.chars().filter(|c| !"*_`#>".contains(*c)).collect();
    let mut out = String::new();
    let mut space = false;
    for c in t.chars() {
        if c == ' ' || c == '\t' {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out.trim().to_string()
}

/// Split `text` into pages that each fit the dialogue box.
pub fn paginate(text: &str, art: &Art) -> Vec<String> {
    let size = 24.0;
    let (x0, y0, x1, y1) = TEXT_BOX;
    let per = (((y1 - y0 - 26.0 - 22.0) / (size * LINE_GAP)) as usize).max(1);
    let lines = wrap(art, &clean(text), size, x1 - x0);
    let pages: Vec<String> = lines.chunks(per).map(|c| c.join("\n")).collect();
    if pages.is_empty() {
        vec!["…".into()]
    } else {
        pages
    }
}

fn jpeg(im: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    let rgb = image::DynamicImage::ImageRgba8(im.clone()).to_rgb8();
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 87).encode_image(&rgb)?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub fn screen(
    art: &Art,
    place: &str,
    mood: &str,
    page: &str,
    status: &str,
    page_no: usize,
    pages: usize,
    speaker: &str,
) -> anyhow::Result<Vec<u8>> {
    let mut im = (*art.stage(place, mood)?).clone();
    let (x0, mut y0, x1, y1) = TEXT_BOX;
    if !speaker.is_empty() {
        art.text(&mut im, x0, y0 - 2.0, speaker, 20.0, [255, 196, 214]);
        y0 += 26.0;
    }
    for (i, line) in page.split('\n').enumerate() {
        art.text(&mut im, x0, y0 + i as f32 * 24.0 * LINE_GAP, line, 24.0, [255, 255, 255]);
    }
    if pages > 1 {
        let tag = format!("{page_no}/{pages}");
        art.text(&mut im, x1 - art.width(&tag, 18.0), y1 - 4.0, &tag, 18.0, [220, 220, 230]);
    }
    art.text(&mut im, (W as f32 - art.width(status, 22.0)) / 2.0, 24.0, status, 22.0, [255, 255, 255]);
    jpeg(&im)
}

/// Inside a rounded rectangle of size (w, h)? `inset` shrinks it.
fn in_round(x: f32, y: f32, w: f32, h: f32, r: f32, inset: f32) -> bool {
    let (x, y, w, h, r) = (x - inset, y - inset, w - 2.0 * inset, h - 2.0 * inset, (r - inset).max(0.0));
    if x < 0.0 || y < 0.0 || x > w || y > h {
        return false;
    }
    let cx = x.clamp(r, w - r);
    let cy = y.clamp(r, h - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

/// Every place as a numbered thumbnail over the current scene.
pub fn map_screen(art: &Art, here: &str, status: &str) -> anyhow::Result<Vec<u8>> {
    let mut im = image::imageops::resize(
        art.get(&format!("backgrounds/{here}"))?.as_ref(),
        W,
        H,
        image::imageops::FilterType::Triangle,
    );
    for p in im.pixels_mut() {
        let a = 170.0 / 255.0;
        for (k, c) in [10.0, 10.0, 20.0].into_iter().enumerate() {
            p[k] = (c * a + p[k] as f32 * (1.0 - a)).round() as u8;
        }
    }
    let (cols, tw, th, gap) = (4u32, 150u32, 112u32, 18u32);
    let count = PLACES.len() as u32;
    let rows = count.div_ceil(cols);
    let top = 80 + (H - 80 - rows * (th + 34) - (rows - 1) * gap) / 2;
    for (i, (name, _)) in PLACES.iter().enumerate() {
        let (r, c) = (i as u32 / cols, i as u32 % cols);
        let in_row = cols.min(count - r * cols);
        let left = (W - in_row * tw - (in_row - 1) * gap) / 2;
        let (x, y) = (left + c * (tw + gap), top + r * (th + 34 + gap));
        let thumb = image::imageops::resize(
            art.get(&format!("backgrounds/{name}"))?.as_ref(),
            tw,
            th,
            image::imageops::FilterType::Triangle,
        );
        let (outline, width) = if *name == here { ([255, 196, 214], 4.0) } else { ([255, 255, 255], 2.0) };
        for (ix, iy, p) in thumb.enumerate_pixels() {
            let (fx, fy) = (ix as f32 + 0.5, iy as f32 + 0.5);
            if !in_round(fx, fy, tw as f32, th as f32, 12.0, 0.0) {
                continue;
            }
            let dst = im.get_pixel_mut(x + ix, y + iy);
            if !in_round(fx, fy, tw as f32, th as f32, 12.0, width) {
                *dst = Rgba([outline[0], outline[1], outline[2], 255]);
            } else {
                *dst = *p;
            }
        }
        let num = (i + 1).to_string();
        art.stroked(
            &mut im,
            x as f32 + (tw as f32 - art.width(&num, 46.0)) / 2.0,
            y as f32 + 22.0,
            &num,
            46.0,
            [255, 255, 255],
            3.0,
        );
        let label = cap(name);
        art.text(
            &mut im,
            x as f32 + (tw as f32 - art.width(&label, 19.0)) / 2.0,
            (y + th + 4) as f32,
            &label,
            19.0,
            [255, 255, 255],
        );
    }
    art.text(&mut im, (W as f32 - art.width(status, 22.0)) / 2.0, 24.0, status, 22.0, [255, 255, 255]);
    jpeg(&im)
}

// -- the module -------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct State {
    store: Mutex<Option<Arc<Store>>>,
    art: Mutex<Option<(String, Arc<Art>)>>,
    busy: Mutex<HashSet<String>>,
    last_error: Mutex<String>,
}

fn cfg(bot: &Bot) -> Map<String, Value> {
    section(bot, ID, &defaults())
}

fn name(bot: &Bot) -> String {
    Some(s(&cfg(bot), "character_name")).filter(|x| !x.is_empty()).unwrap_or_else(|| "Gwen".into())
}

fn start_place(bot: &Bot) -> String {
    let p = s(&cfg(bot), "start_place").to_lowercase();
    if PLACES.iter().any(|x| x.0 == p) {
        p
    } else {
        "bridge".into()
    }
}

fn data(bot: &Bot) -> PathBuf {
    bot.config().data_dir.join("visualnovel")
}

pub fn store(bot: &Bot) -> anyhow::Result<Arc<Store>> {
    let st = bot.state::<State>();
    let mut g = st.store.lock().unwrap();
    if let Some(s) = g.as_ref() {
        return Ok(s.clone());
    }
    let s = Arc::new(Store::open(&data(bot).join("vn.db"))?);
    *g = Some(s.clone());
    Ok(s)
}

fn asset_files() -> Vec<String> {
    let mut v = vec!["OpenSansEmoji.ttf".to_string(), "ui/chat.webp".into()];
    v.extend(PLACES.iter().map(|p| format!("backgrounds/{}.webp", p.0)));
    v.extend(MOODS.iter().map(|m| format!("sprites/{m}.webp")));
    v
}

/// Pictures from a local folder, or downloaded once from the marketplace into the data folder.
async fn art(bot: &Bot) -> anyhow::Result<Arc<Art>> {
    let src = Some(s(&cfg(bot), "assets_url")).filter(|x| !x.is_empty()).unwrap_or_else(|| DEFAULT_ASSETS.into());
    let st = bot.state::<State>();
    if let Some((k, a)) = st.art.lock().unwrap().as_ref() {
        if *k == src {
            return Ok(a.clone());
        }
    }
    let root = if !src.starts_with("http") {
        PathBuf::from(&src)
    } else {
        let dest = data(bot).join("assets");
        let client = vector_sdk::net::build_http_client(Duration::from_secs(30)).map_err(|e| anyhow::anyhow!(e))?;
        for rel in asset_files() {
            let path = dest.join(&rel);
            if path.is_file() {
                continue;
            }
            std::fs::create_dir_all(path.parent().unwrap_or(&dest))?;
            let r = client
                .get(format!("{}/{rel}", src.trim_end_matches('/')))
                .header("user-agent", "vectiq-vn")
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            if !r.status().is_success() {
                anyhow::bail!("{rel}: HTTP {}", r.status().as_u16());
            }
            let bytes = r.bytes().await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
            std::fs::write(&path, &bytes[..bytes.len().min(3_000_000)])?;
        }
        dest
    };
    let a = Arc::new(tokio::task::spawn_blocking(move || Art::new(&root)).await?);
    *st.art.lock().unwrap() = Some((src, a.clone()));
    Ok(a)
}

async fn ollama(bot: &Bot, messages: Vec<Value>) -> anyhow::Result<String> {
    let c = cfg(bot);
    let host = Some(s(&c, "ollama_host")).filter(|x| !x.is_empty()).unwrap_or_else(|| "https://ollama.com".into());
    let env = Some(s(&c, "api_key_env")).filter(|x| !x.is_empty()).unwrap_or_else(|| "OLLAMA_API_KEY".into());
    let key = bot.config().env_var(&env);
    let model = Some(s(&c, "model")).filter(|x| !x.is_empty()).unwrap_or_else(|| "gpt-oss:120b".into());
    let body = json!({"model": model, "messages": messages, "stream": false, "options": {"temperature": c.get("temperature").and_then(Value::as_f64).unwrap_or(0.8)}});
    let client = vector_sdk::net::build_http_client(Duration::from_secs(n(&c, "timeout", 90).max(1) as u64))
        .map_err(|e| anyhow::anyhow!(e))?;
    let mut req = client
        .post(format!("{}/api/chat", host.trim_end_matches('/')))
        .header("content-type", "application/json")
        .header("user-agent", "vectiq-visualnovel");
    if !key.is_empty() {
        req = req.header("authorization", format!("Bearer {key}"));
    }
    let r = req.body(body.to_string()).send().await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    if !r.status().is_success() {
        anyhow::bail!("HTTP {}", r.status().as_u16());
    }
    let v: Value = serde_json::from_str(&r.text().await.map_err(|e| anyhow::anyhow!("{e:?}"))?)?;
    Ok(v["message"]["content"].as_str().unwrap_or("").trim().to_string())
}

fn key_of(m: &Incoming) -> String {
    format!("{}|{}", m.community_id.as_deref().unwrap_or("dm"), m.author)
}

fn status(bot: &Bot, s: &Scene) -> String {
    format!("{}  ♥  {}", name(bot), cap(&s.place))
}

async fn show(bot: &Bot, chat: &str, key: &str, user: &str, sc: &Scene) -> anyhow::Result<()> {
    let a = art(bot).await?;
    let pages = if sc.pages.is_empty() { vec!["…".to_string()] } else { sc.pages.clone() };
    let page = sc.page.min(pages.len() - 1);
    let (place, mood, text, st, who, count) =
        (sc.place.clone(), sc.mood.clone(), pages[page].clone(), status(bot, sc), name(bot), pages.len());
    let pic =
        tokio::task::spawn_blocking(move || screen(&a, &place, &mood, &text, &st, page + 1, count, &who)).await??;
    let file = format!("vn-{}-{}.jpg", sc.place, sc.mood);
    let mut hints = vec!["Visual Novel"];
    if pages.len() > 1 {
        hints.push("◀️ ▶️ pages");
    }
    hints.extend(["🗺️ map", "reply to keep talking"]);
    let card = Embed::new(format!("🎀 {} · {}", name(bot), cap(&sc.place)))
        .description(pages.join(" ").replace('\n', " "))
        .footer(hints.join(" · "));
    let ids = card_with_file(bot.vector.as_ref(), chat, &card, pic, &file).await?;
    let store = store(bot)?;
    for id in &ids {
        store.mark(id, key, "chat", user);
    }
    if let Some(last) = ids.last() {
        let mut marks = vec![];
        if page > 0 {
            marks.push(PREV);
        }
        if page < pages.len() - 1 {
            marks.push(NEXT);
        }
        marks.push(MAP);
        for e in marks {
            if bot.vector.react(chat, last, e).await.is_err() {
                break;
            }
        }
    }
    Ok(())
}

async fn show_map(bot: &Bot, chat: &str, key: &str, user: &str, sc: &Scene) -> anyhow::Result<()> {
    let a = art(bot).await?;
    let here = sc.place.clone();
    let pic = tokio::task::spawn_blocking(move || map_screen(&a, &here, "Where to? React with a number")).await??;
    let card = Embed::new("🗺️ Where to?").description(format!("You're at the {}.", sc.place)).footer(format!(
        "Visual Novel · react 1️⃣-{}️⃣ to go · or {}vngo <place>",
        PLACES.len(),
        bot.config().prefix()
    ));
    let ids = card_with_file(bot.vector.as_ref(), chat, &card, pic, "vn-map.jpg").await?;
    let store = store(bot)?;
    for id in &ids {
        store.mark(id, key, "map", user);
    }
    if let Some(last) = ids.last() {
        for e in NUMBERS.iter().take(PLACES.len()) {
            if bot.vector.react(chat, last, e).await.is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// One turn of the conversation: ask the model, then show her answer.
async fn talk(bot: &Bot, chat: &str, key: &str, user: &str, text: &str) -> anyhow::Result<()> {
    if !bot.state::<State>().busy.lock().unwrap().insert(key.to_string()) {
        return Ok(());
    }
    let r = talk_inner(bot, chat, key, user, text).await;
    bot.state::<State>().busy.lock().unwrap().remove(key);
    r
}

async fn talk_inner(bot: &Bot, chat: &str, key: &str, user: &str, text: &str) -> anyhow::Result<()> {
    let st = store(bot)?;
    let mut sc = st.scene(key, &start_place(bot));
    let who = bot.name_of(user).await;
    let who = if who.is_empty() { "Senpai".to_string() } else { who };
    let persona =
        Some(s(&cfg(bot), "persona")).filter(|p| !p.trim().is_empty()).unwrap_or_else(|| DEFAULT_PERSONA.into());
    let said: String = text.chars().take(1500).collect();
    let mut msgs = vec![json!({"role": "system", "content": system_prompt(&name(bot), &persona, &sc.place, &who)})];
    msgs.extend(st.history(key));
    msgs.push(json!({"role": "user", "content": said}));
    let reply = match ollama(bot, msgs).await {
        Ok(r) => r,
        Err(e) => {
            *bot.state::<State>().last_error.lock().unwrap() = e.to_string();
            tracing::warn!("visual novel: model call failed: {e}");
            bot.vector
                .send(chat, &format!("❌ {} is lost in thought: I couldn't reach the AI model. An owner can check the Visual Novel settings.", name(bot)))
                .await?;
            return Ok(());
        }
    };
    let (mood, line) = split_mood(&reply);
    let line = if line.is_empty() { "…".to_string() } else { line };
    let keep = n(&cfg(bot), "history_messages", 20);
    st.add(key, "user", &said, keep);
    st.add(key, "assistant", &format!("[{mood}] {line}"), keep);
    let a = art(bot).await?;
    sc.mood = mood;
    sc.pages = paginate(&line, &a);
    sc.page = 0;
    st.save_scene(key, &sc);
    show(bot, chat, key, user, &sc).await
}

async fn travel(bot: &Bot, chat: &str, key: &str, user: &str, place: &str) -> anyhow::Result<()> {
    let st = store(bot)?;
    let mut sc = st.scene(key, &start_place(bot));
    if sc.place == place {
        bot.vector.send(chat, &format!("❌ You're already at the {place}.")).await?;
        return Ok(());
    }
    sc.place = place.into();
    st.save_scene(key, &sc);
    talk(bot, chat, key, user, &format!("(We walk together to the {place}: {}.)", describe(place))).await
}

async fn allowed(bot: &Bot, m: &Incoming) -> bool {
    match m.community_id.as_deref() {
        None => b(&cfg(bot), "allow_dms", true),
        Some(g) => bot.serves(g).await,
    }
}

async fn chat_channel(bot: &Bot, m: &Incoming) -> bool {
    let c = cfg(bot);
    let wanted: Vec<String> = c
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|x| x.to_lowercase())
        .filter(|x| !x.trim().is_empty())
        .collect();
    let Some(gid) = m.community_id.as_deref() else { return false };
    if wanted.is_empty() {
        return false;
    }
    let ch = bot
        .vector
        .channels(gid)
        .await
        .into_iter()
        .find(|x| x.id == m.chat_id)
        .map(|x| x.name.to_lowercase())
        .unwrap_or_default();
    wanted.iter().any(|w| *w == m.chat_id.to_lowercase() || ch.contains(w.as_str()))
}

macro_rules! guard {
    ($ctx:expr) => {
        if !allowed(&$ctx.bot, &$ctx.msg).await {
            return Ok(());
        }
    };
}

pub struct VisualNovel;

#[async_trait]
impl Module for VisualNovel {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Visual Novel"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("vn").alias("novel").help("Talk to the visual-novel character: !vn <message>").run(
                |ctx: Ctx| async move {
                    guard!(ctx);
                    let (key, text) = (key_of(&ctx.msg), ctx.rest(0));
                    if text.trim().is_empty() {
                        let sc = store(&ctx.bot)?.scene(&key, &start_place(&ctx.bot));
                        if sc.pages.is_empty() {
                            talk(&ctx.bot, &ctx.msg.chat_id, &key, ctx.author(), "(You walk up and say hello.)")
                                .await?;
                        } else {
                            show(&ctx.bot, &ctx.msg.chat_id, &key, ctx.author(), &sc).await?;
                        }
                        return Ok(());
                    }
                    talk(&ctx.bot, &ctx.msg.chat_id, &key, ctx.author(), &text).await?;
                    Ok(())
                },
            ),
            Command::new("vnmap").help("Show the map to go somewhere else").run(|ctx: Ctx| async move {
                guard!(ctx);
                let key = key_of(&ctx.msg);
                let sc = store(&ctx.bot)?.scene(&key, &start_place(&ctx.bot));
                show_map(&ctx.bot, &ctx.msg.chat_id, &key, ctx.author(), &sc).await?;
                Ok(())
            }),
            Command::new("vngo").help("Go somewhere: !vngo <place or number>").run(|ctx: Ctx| async move {
                guard!(ctx);
                let Some(place) = place_from(&ctx.rest(0)) else {
                    let names: Vec<String> =
                        PLACES.iter().enumerate().map(|(i, p)| format!("{}. {}", i + 1, p.0)).collect();
                    ctx.send(format!("❌ Where to? {}", names.join(", "))).await?;
                    return Ok(());
                };
                travel(&ctx.bot, &ctx.msg.chat_id, &key_of(&ctx.msg), ctx.author(), place).await?;
                Ok(())
            }),
            Command::new("vnreset").help("Start over: she forgets your conversation").run(|ctx: Ctx| async move {
                guard!(ctx);
                store(&ctx.bot)?.forget(&key_of(&ctx.msg));
                ctx.send(format!(
                    "✅ {} has forgotten your conversation. `{}vn` to meet again.",
                    name(&ctx.bot),
                    ctx.p()
                ))
                .await?;
                Ok(())
            }),
            Command::new("vnface").help("Preview an expression: !vnface <mood>").run(|ctx: Ctx| async move {
                guard!(ctx);
                let mood = ctx.arg(0).unwrap_or("").to_lowercase();
                if !MOODS.contains(&mood.as_str()) {
                    ctx.send(format!("❌ Expressions: {}", MOODS.join(", "))).await?;
                    return Ok(());
                }
                let key = key_of(&ctx.msg);
                let mut sc = store(&ctx.bot)?.scene(&key, &start_place(&ctx.bot));
                sc.pages = vec![format!("(This is my {mood} face.)")];
                sc.mood = mood;
                sc.page = 0;
                show(&ctx.bot, &ctx.msg.chat_id, &key, ctx.author(), &sc).await?;
                Ok(())
            }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let r = match event {
            Event::Message(m) => on_message(bot, m).await,
            Event::Reaction { chat_id, message_id, emoji, by, .. } => {
                on_reaction(bot, chat_id, message_id, emoji, by).await
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            *bot.state::<State>().last_error.lock().unwrap() = e.to_string();
            tracing::warn!("visual novel: {e:#}");
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Visual Novel", "🎀", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let (people, lines) = store(bot)?.counts();
        let model = Some(s(&cfg(bot), "model")).filter(|x| !x.is_empty()).unwrap_or_else(|| "gpt-oss:120b".into());
        let mut sections = vec![json!({"type": "status", "items": [
            {"label": "Character", "value": name(bot)}, {"label": "People talking", "value": people},
            {"label": "Lines spoken", "value": lines}, {"label": "Model", "value": model}]})];
        let err = bot.state::<State>().last_error.lock().unwrap().clone();
        if !err.is_empty() {
            sections.push(json!({"type": "text", "text": format!("Last problem: {err}")}));
        }
        Ok(json!({"title": "Visual Novel", "refresh": 30, "sections": sections}))
    }
}

async fn on_message(bot: &Bot, m: &Incoming) -> anyhow::Result<()> {
    if m.mine || m.author == bot.vector.npub() || !allowed(bot, m).await {
        return Ok(());
    }
    let text = m.text.trim();
    if text.is_empty() || text.starts_with(&bot.config().prefix()) {
        return Ok(());
    }
    let shown = match &m.reply_to {
        Some(r) => store(bot)?.screen(r),
        None => None,
    };
    if shown.as_ref().is_some_and(|s| s.2 == m.author) || chat_channel(bot, m).await {
        talk(bot, &m.chat_id, &key_of(m), &m.author, text).await?;
    }
    Ok(())
}

async fn on_reaction(bot: &Bot, chat: &str, mid: &str, emoji: &str, by: &str) -> anyhow::Result<()> {
    if by == bot.vector.npub() {
        return Ok(());
    }
    let st = store(bot)?;
    let Some((key, kind, user)) = st.screen(mid) else { return Ok(()) };
    if user != by {
        return Ok(());
    }
    let mut sc = st.scene(&key, &start_place(bot));
    if kind == "map" {
        if let Some(i) = NUMBERS.iter().position(|n| *n == emoji) {
            if let Some((place, _)) = PLACES.get(i) {
                return travel(bot, chat, &key, &user, place).await;
            }
        }
        return Ok(());
    }
    if kind != "chat" {
        return Ok(());
    }
    if emoji == MAP {
        return show_map(bot, chat, &key, &user, &sc).await;
    }
    if (emoji == PREV || emoji == NEXT) && !sc.pages.is_empty() {
        let next = if emoji == NEXT { sc.page as i64 + 1 } else { sc.page as i64 - 1 };
        sc.page = next.clamp(0, sc.pages.len() as i64 - 1) as usize;
        st.save_scene(&key, &sc);
        return show(bot, chat, &key, &user, &sc).await;
    }
    Ok(())
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(VisualNovel)
}
