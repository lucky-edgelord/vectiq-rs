//! Media cards: "Now playing" with cover art and a progress bar, and the queue (Python `render/media.py`).

use image::RgbImage;

use super::cards::{hue, motif, ACCENT, BG, CARD, DIM, LINE, TEXT};
use super::{Anchor, Canvas, Rgb, Weight};
use crate::media::clock;

const RED: Rgb = (236, 72, 88);

#[derive(Clone, Debug, Default)]
pub struct CardTrack {
    pub title: String,
    pub artist: String,
    pub duration: i64,
    pub live: bool,
    pub requester: String,
    pub cover: Option<Vec<u8>>,
    pub ident: String,
}

impl CardTrack {
    pub fn length(&self) -> String {
        if self.live {
            "LIVE".into()
        } else if self.duration > 0 {
            clock(self.duration as f64)
        } else {
            "–:––".into()
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub position: f64,
    pub paused: bool,
    pub volume: u32,
    pub loop_mode: String,
    pub filter: String,
    pub up_next: usize,
    pub queue_seconds: i64,
    pub next_title: String,
    /// The visualizer look showing, if it's on.
    pub visualizer: String,
}

/// The cover cropped to a square, or a coloured tile with a note when there is none.
pub fn cover_image(t: &CardTrack, size: u32) -> RgbImage {
    if let Some(img) = t.cover.as_deref().and_then(|b| image::load_from_memory(b).ok()) {
        let (w, h) = (img.width(), img.height());
        let side = w.min(h); // YouTube thumbnails are 16:9: take the middle square
        return img
            .crop_imm((w - side) / 2, (h - side) / 2, side, side)
            .resize_exact(size, size, image::imageops::FilterType::Lanczos3)
            .to_rgb8();
    }
    let base = hue(if t.ident.is_empty() { &t.title } else { &t.ident });
    let light = (base.0.saturating_add(90), base.1.saturating_add(90), base.2.saturating_add(90));
    let mut c = Canvas::new(size, size, base);
    let u = size as f32 / 10.0;
    // a quaver: two heads, two stems and a beam
    c.circle(u * 3.6, u * 6.7, u * 1.0, Some(light), None);
    c.circle(u * 6.6, u * 5.9, u * 1.0, Some(light), None);
    let stem = (u * 0.45).max(1.5); // thin rectangles trip tiny-skia's hairline path
    for (x, y) in [(u * 4.15, u * 2.6), (u * 7.15, u * 1.8)] {
        c.polygon(&[(x, y), (x + stem, y), (x + stem, y + u * 4.1), (x, y + u * 4.1)], light);
    }
    c.polygon(&[(u * 4.15, u * 2.6), (u * 7.6, u * 1.8), (u * 7.6, u * 2.7), (u * 4.15, u * 3.5)], light);
    c.to_rgb()
}

/// A heavily blurred, darkened copy of the cover behind everything, like a phone's lock-screen player.
fn backdrop(c: &mut Canvas, t: &CardTrack, w: u32, h: u32) {
    let Some(img) = t.cover.as_deref().and_then(|b| image::load_from_memory(b).ok()) else { return };
    let small = img.resize_exact((w / 8).max(1), (h / 8).max(1), image::imageops::FilterType::Triangle).to_rgb8();
    let blurred = image::imageops::blur(&small, 1.5);
    let mut big = image::imageops::resize(&blurred, w, h, image::imageops::FilterType::Triangle);
    for p in big.pixels_mut() {
        for (c, bg) in p.0.iter_mut().zip([BG.0, BG.1, BG.2]) {
            *c = (*c as f32 * 0.22 + bg as f32 * 0.78) as u8;
        }
    }
    c.paste_rounded(&big, 0.0, 0.0, 0.0);
}

fn chip(c: &mut Canvas, x: f32, y: f32, label: &str, on: bool) -> f32 {
    let w = Canvas::text_width(label, Weight::Semi, 14.0) + 22.0;
    c.rounded((x, y, x + w, y + 28.0), 14.0, Some(if on { (30, 52, 44) } else { (32, 32, 36) }), None, 1.0);
    c.text(x + 11.0, y + 6.0, label, Weight::Semi, 14.0, if on { ACCENT } else { DIM }, Anchor::LeftTop);
    x + w + 8.0
}

pub fn now_playing_card(t: &CardTrack, st: &PlayerState, community: &str) -> anyhow::Result<Vec<u8>> {
    let (w, h) = (900u32, 300u32);
    let mut c = Canvas::new(w, h, BG);
    backdrop(&mut c, t, w, h);
    c.paste_rounded(&cover_image(t, 236), 32.0, 32.0, 18.0);
    let (x0, right) = (296.0f32, w as f32 - 36.0);
    motif(&mut c, x0, 38.0, 11.0, ACCENT);
    let community = crate::render::calendar::plain(community);
    let label = format!(
        "{}{}",
        if st.paused { "PAUSED" } else { "NOW PLAYING" },
        if community.is_empty() { String::new() } else { format!("  ·  {}", community.to_uppercase()) }
    );
    c.text(
        x0 + 56.0,
        35.0,
        &Canvas::fit(&label, Weight::Bold, 15.0, right - x0 - 56.0),
        Weight::Bold,
        15.0,
        ACCENT,
        Anchor::LeftTop,
    );
    let mut lines: Vec<String> = vec![];
    let mut cur = String::new();
    for word in t.title.split_whitespace() {
        let trial = format!("{cur} {word}").trim().to_string();
        if Canvas::text_width(&trial, Weight::Bold, 32.0) <= right - x0 || cur.is_empty() {
            cur = trial;
        } else {
            lines.push(std::mem::replace(&mut cur, word.to_string()));
        }
    }
    lines.push(cur);
    if lines.len() > 2 {
        lines = vec![lines[0].clone(), lines[1..].join(" ")];
    }
    let mut y = 64.0;
    for ln in &lines {
        c.text(x0, y, &Canvas::fit(ln, Weight::Bold, 32.0, right - x0), Weight::Bold, 32.0, TEXT, Anchor::LeftTop);
        y += 40.0;
    }
    if !t.artist.is_empty() {
        c.text(
            x0,
            y + 2.0,
            &Canvas::fit(&t.artist, Weight::Regular, 19.0, right - x0),
            Weight::Regular,
            19.0,
            DIM,
            Anchor::LeftTop,
        );
    }
    let by = 214.0;
    let pos = if t.duration > 0 { st.position.min(t.duration as f64) } else { st.position };
    c.rounded((x0, by, right, by + 8.0), 4.0, Some((48, 48, 54)), None, 1.0);
    if t.live {
        c.rounded((x0, by, right, by + 8.0), 4.0, Some(RED), None, 1.0);
        c.text(x0, by + 16.0, &clock(pos), Weight::Semi, 15.0, DIM, Anchor::LeftTop);
        c.text(right, by + 16.0, "● LIVE", Weight::Bold, 15.0, RED, Anchor::RightTop);
    } else {
        let prog = if t.duration > 0 { (pos / t.duration as f64).clamp(0.0, 1.0) as f32 } else { 0.0 };
        if prog > 0.0 {
            c.rounded((x0, by, x0 + ((right - x0) * prog).max(8.0), by + 8.0), 4.0, Some(ACCENT), None, 1.0);
        }
        c.circle(x0 + (right - x0) * prog, by + 4.0, 8.0, Some(TEXT), None);
        c.text(x0, by + 16.0, &clock(pos), Weight::Semi, 15.0, DIM, Anchor::LeftTop);
        c.text(right, by + 16.0, &t.length(), Weight::Semi, 15.0, DIM, Anchor::RightTop);
    }
    let cy = 262.0;
    let mut cx = chip(&mut c, x0, cy, &format!("Vol {}%", st.volume), false);
    if st.loop_mode != "off" && !st.loop_mode.is_empty() {
        cx = chip(&mut c, cx, cy, &format!("Loop {}", st.loop_mode), true);
    }
    if !st.filter.is_empty() {
        cx = chip(&mut c, cx, cy, &st.filter, true);
    }
    if !st.visualizer.is_empty() {
        cx = chip(&mut c, cx, cy, &st.visualizer, true);
    }
    if st.up_next > 0 {
        cx = chip(&mut c, cx, cy, &format!("{} up next", st.up_next), false);
    }
    if !t.requester.is_empty() && cx < right - 120.0 {
        chip(
            &mut c,
            cx,
            cy,
            &Canvas::fit(&format!("by {}", t.requester), Weight::Semi, 14.0, right - cx - 24.0),
            false,
        );
    }
    c.png()
}

pub fn queue_card(
    current: Option<&CardTrack>,
    st: &PlayerState,
    rows: &[(usize, CardTrack)],
    page: usize,
    pages: usize,
    community: &str,
) -> anyhow::Result<Vec<u8>> {
    let w = 900u32;
    let head_h = if current.is_some() { 150.0 } else { 84.0 };
    let row_h = 58.0;
    let h = head_h + rows.len().max(1) as f32 * row_h + 70.0;
    let mut c = Canvas::new(w, h as u32, BG);
    let wf = w as f32;
    motif(&mut c, 32.0, 30.0, 12.0, ACCENT);
    let community = crate::render::calendar::plain(community);
    let title = format!(
        "QUEUE{}",
        if community.is_empty() { String::new() } else { format!("  ·  {}", community.to_uppercase()) }
    );
    c.text(92.0, 26.0, &title, Weight::Bold, 18.0, TEXT, Anchor::LeftTop);
    if pages > 1 {
        c.text(wf - 32.0, 28.0, &format!("Page {page}/{pages}"), Weight::Semi, 16.0, DIM, Anchor::RightTop);
    }
    let mut y = 66.0;
    if let Some(cur) = current {
        c.rounded((24.0, y, wf - 24.0, y + 70.0), 14.0, Some((24, 30, 28)), Some((44, 80, 66)), 1.0);
        c.paste_rounded(&cover_image(cur, 50), 36.0, y + 10.0, 10.0);
        c.text(
            100.0,
            y + 12.0,
            if st.paused { "Paused" } else { "Now playing" },
            Weight::Semi,
            13.0,
            ACCENT,
            Anchor::LeftTop,
        );
        c.text(
            100.0,
            y + 32.0,
            &Canvas::fit(&cur.title, Weight::Bold, 19.0, 600.0),
            Weight::Bold,
            19.0,
            TEXT,
            Anchor::LeftTop,
        );
        c.text(
            wf - 40.0,
            y + 26.0,
            &format!("{} / {}", clock(st.position), cur.length()),
            Weight::Semi,
            16.0,
            DIM,
            Anchor::RightTop,
        );
        y += 84.0;
    }
    if rows.is_empty() {
        c.text(40.0, y + 18.0, "Nothing up next. Add songs with play.", Weight::Regular, 18.0, DIM, Anchor::LeftTop);
    }
    for (i, (n, t)) in rows.iter().enumerate() {
        let ry = y + i as f32 * row_h;
        if i % 2 == 0 {
            c.rounded((24.0, ry, wf - 24.0, ry + row_h - 6.0), 12.0, Some(CARD), None, 1.0);
        }
        c.text(52.0, ry + 26.0, &n.to_string(), Weight::Bold, 18.0, DIM, Anchor::Middle);
        c.paste_rounded(&cover_image(t, 38), 80.0, ry + 7.0, 8.0);
        c.text(
            132.0,
            ry + 7.0,
            &Canvas::fit(&t.title, Weight::Semi, 18.0, 560.0),
            Weight::Semi,
            18.0,
            TEXT,
            Anchor::LeftTop,
        );
        let by = if t.requester.is_empty() { String::new() } else { format!("by {}", t.requester) };
        let sub: Vec<&str> = [t.artist.as_str(), by.as_str()].into_iter().filter(|x| !x.is_empty()).collect();
        c.text(
            132.0,
            ry + 30.0,
            &Canvas::fit(&sub.join(" · "), Weight::Regular, 14.0, 560.0),
            Weight::Regular,
            14.0,
            DIM,
            Anchor::LeftTop,
        );
        c.text(wf - 40.0, ry + 16.0, &t.length(), Weight::Semi, 16.0, DIM, Anchor::RightTop);
    }
    let fy = h - 52.0;
    c.polygon(&[(24.0, fy), (wf - 24.0, fy), (wf - 24.0, fy + 1.5), (24.0, fy + 1.5)], LINE);
    let lp = if st.loop_mode != "off" && !st.loop_mode.is_empty() {
        format!(" · loop {}", st.loop_mode)
    } else {
        String::new()
    };
    c.text(
        32.0,
        fy + 16.0,
        &format!("{} songs · {}{lp}", st.up_next, clock(st.queue_seconds as f64)),
        Weight::Semi,
        16.0,
        DIM,
        Anchor::LeftTop,
    );
    if !st.next_title.is_empty() {
        c.text(
            wf - 32.0,
            fy + 16.0,
            &Canvas::fit(&format!("Next: {}", st.next_title), Weight::Semi, 16.0, 420.0),
            Weight::Semi,
            16.0,
            DIM,
            Anchor::RightTop,
        );
    }
    c.png()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn look() {
        let t = CardTrack {
            title: "A rather long song title that wraps onto two lines".into(),
            artist: "Some Band".into(),
            duration: 215,
            requester: "Lucky".into(),
            ident: "x".into(),
            ..Default::default()
        };
        let st = PlayerState {
            position: 80.0,
            volume: 80,
            loop_mode: "queue".into(),
            up_next: 3,
            queue_seconds: 600,
            next_title: "Next one".into(),
            ..Default::default()
        };
        std::fs::write("/tmp/np.png", now_playing_card(&t, &st, "Vector Bot").unwrap()).unwrap();
        let rows = vec![(1, t.clone()), (2, CardTrack { title: "Second".into(), duration: 100, ..Default::default() })];
        std::fs::write("/tmp/q.png", queue_card(Some(&t), &st, &rows, 1, 2, "Vector Bot").unwrap()).unwrap();
    }

    #[test]
    fn draws_without_art() {
        let t = CardTrack { title: "Song".into(), live: true, ..Default::default() };
        assert!(now_playing_card(&t, &PlayerState::default(), "").unwrap().starts_with(b"\x89PNG"));
        assert!(queue_card(None, &PlayerState::default(), &[], 1, 1, "").unwrap().starts_with(b"\x89PNG"));
    }
}
