//! Rank and leaderboard images in a Vector-messenger look: near-black canvas, soft cards, one green accent
//! (the same layout as the Python bot's `render/cards.py`).

use sha2::{Digest, Sha256};

use super::{commas, Anchor, Canvas, Rgb, Weight};

pub const BG: Rgb = (11, 11, 12);
pub const CARD: Rgb = (21, 21, 23);
pub const CARD_HI: Rgb = (24, 30, 28);
pub const LINE: Rgb = (38, 38, 42);
pub const TEXT: Rgb = (242, 242, 243);
pub const DIM: Rgb = (140, 142, 148);
pub const TRACK: Rgb = (36, 36, 40);
pub const ACCENT: Rgb = (89, 252, 179);
pub const ACCENT_DK: Rgb = (34, 160, 112);
const PILL: Rgb = (18, 40, 32);

fn medal(position: i64) -> Option<Rgb> {
    match position {
        1 => Some((245, 196, 81)),
        2 => Some((196, 203, 214)),
        3 => Some((208, 138, 84)),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub position: i64,
    pub name: String,
    pub level: i64,
    pub xp: i64,
    /// XP gained inside the current level, and what the level needs in total.
    pub into: i64,
    pub span: i64,
    pub messages: i64,
    pub avatar: Option<Vec<u8>>,
    /// A stable id, to colour the initials badge.
    pub ident: String,
}

impl Entry {
    pub fn progress(&self) -> f32 {
        if self.span <= 0 {
            0.0
        } else {
            (self.into as f32 / self.span as f32).clamp(0.0, 1.0)
        }
    }
}

/// The ◤◢ strip Vector's community names use.
pub fn motif(c: &mut Canvas, x: f32, y: f32, size: f32, color: Rgb) {
    for i in 0..4 {
        let ox = x + i as f32 * size * 1.05;
        let pts = if i % 2 == 0 {
            [(ox, y), (ox + size, y), (ox, y + size)]
        } else {
            [(ox + size, y), (ox + size, y + size), (ox, y + size)]
        };
        c.polygon(&pts, color);
    }
}

pub fn initials(name: &str) -> String {
    let cleaned = name.replace('…', " ");
    let words: Vec<&str> =
        cleaned.split_whitespace().filter(|w| w.chars().next().is_some_and(char::is_alphanumeric)).collect();
    let out: String = words.iter().take(2).filter_map(|w| w.chars().next()).collect();
    let out = if out.is_empty() { name.chars().next().map(String::from).unwrap_or_else(|| "?".into()) } else { out };
    out.to_uppercase()
}

pub fn hue(ident: &str) -> Rgb {
    let h = Sha256::digest(ident.as_bytes());
    let n = ((h[0] as usize) << 16 | (h[1] as usize) << 8 | h[2] as usize) % 6;
    let palette = [(52, 120, 246), (160, 90, 230), (240, 120, 90), (60, 190, 170), (225, 170, 60), (220, 90, 150)];
    let (r, g, b): (u16, u16, u16) = palette[n];
    ((r * 6 / 10) as u8, (g * 6 / 10) as u8, (b * 6 / 10) as u8)
}

fn avatar(c: &mut Canvas, e: &Entry, x: f32, y: f32, size: f32, ring: Option<Rgb>, ring_w: f32) {
    if let Some(r) = ring {
        let rr = size / 2.0 + ring_w / 2.0 + 2.0;
        c.circle(x + size / 2.0, y + size / 2.0, rr, None, Some((r, ring_w)));
    }
    let px = size.round() as u32;
    let pic = e.avatar.as_deref().and_then(|b| image::load_from_memory(b).ok()).map(|img| {
        let (w, h) = (img.width(), img.height());
        let side = w.min(h);
        img.crop_imm((w - side) / 2, (h - side) / 2, side, side)
            .resize_exact(px, px, image::imageops::FilterType::Lanczos3)
            .to_rgb8()
    });
    match pic {
        Some(p) => c.paste_circle(&p, x, y, px),
        None => {
            c.circle(
                x + size / 2.0,
                y + size / 2.0,
                size / 2.0,
                Some(hue(if e.ident.is_empty() { &e.name } else { &e.ident })),
                None,
            );
            c.text(
                x + size / 2.0,
                y + size / 2.0,
                &initials(&e.name),
                Weight::Bold,
                size * 0.42,
                (255, 255, 255),
                Anchor::Middle,
            );
        }
    }
}

fn bar(c: &mut Canvas, x: f32, y: f32, w: f32, h: f32, progress: f32) {
    c.rounded((x, y, x + w, y + h), h / 2.0, Some(TRACK), None, 0.0);
    if progress > 0.0 {
        c.rounded((x, y, x + (w * progress).max(h), y + h), h / 2.0, Some(ACCENT), None, 0.0);
    }
}

/// A ranked list: position badge, avatar, name, level pill and a progress bar to the next level.
pub fn leaderboard(entries: &[Entry], community: &str, page: i64) -> anyhow::Result<Vec<u8>> {
    let (w, row, gap, head, foot) = (960.0, 92.0, 12.0, 148.0, 56.0);
    let h = head + entries.len() as f32 * (row + gap) + foot;
    let mut c = Canvas::new(w as u32, h as u32, BG);
    motif(&mut c, 40.0, 38.0, 18.0, ACCENT);
    c.text(40.0, 70.0, "LEADERBOARD", Weight::Bold, 38.0, TEXT, Anchor::LeftTop);
    let sub = format!("{}  ·  by XP", if community.is_empty() { "Vectiq" } else { community });
    c.text(40.0, 116.0, &sub, Weight::Regular, 20.0, DIM, Anchor::LeftTop);
    c.rounded((w - 170.0, 52.0, w - 40.0, 92.0), 20.0, Some(CARD), Some(LINE), 1.0);
    c.text(w - 105.0, 72.0, &format!("PAGE {page}"), Weight::Semi, 16.0, DIM, Anchor::Middle);
    let mut y = head;
    for e in entries {
        let top = e.position == 1;
        c.rounded(
            (28.0, y, w - 28.0, y + row),
            26.0,
            Some(if top { CARD_HI } else { CARD }),
            Some(if top { ACCENT_DK } else { LINE }),
            if top { 2.0 } else { 1.0 },
        );
        let (cx, cy) = (80.0, y + row / 2.0);
        match medal(e.position) {
            Some(m) => {
                c.circle(cx, cy, 22.0, Some(m), None);
                c.text(cx, cy + 1.0, &e.position.to_string(), Weight::Bold, 24.0, (20, 20, 22), Anchor::Middle);
            }
            None => {
                c.circle(cx, cy, 22.0, Some(TRACK), None);
                c.text(cx, cy + 1.0, &e.position.to_string(), Weight::Semi, 20.0, DIM, Anchor::Middle);
            }
        }
        avatar(&mut c, e, 124.0, y + 15.0, 62.0, medal(e.position), 3.0);
        let name = Canvas::fit(&e.name, Weight::Semi, 26.0, 380.0);
        c.text(208.0, y + 18.0, &name, Weight::Semi, 26.0, TEXT, Anchor::LeftTop);
        c.text(
            208.0,
            y + 52.0,
            &format!("{} XP  ·  {} msgs", commas(e.xp), commas(e.messages)),
            Weight::Regular,
            17.0,
            DIM,
            Anchor::LeftTop,
        );
        bar(&mut c, 208.0, y + row - 17.0, 400.0, 7.0, e.progress());
        c.rounded((w - 232.0, y + 22.0, w - 52.0, y + row - 22.0), 24.0, Some(PILL), Some(ACCENT_DK), 1.0);
        c.text(w - 142.0, y + row / 2.0 - 12.0, "LEVEL", Weight::Semi, 13.0, ACCENT_DK, Anchor::Middle);
        c.text(w - 142.0, y + row / 2.0 + 11.0, &e.level.to_string(), Weight::Bold, 28.0, ACCENT, Anchor::Middle);
        y += row + gap;
    }
    c.text(w / 2.0, h - 28.0, "Vectiq  ·  chat to earn XP", Weight::Regular, 15.0, (90, 92, 98), Anchor::Middle);
    c.png()
}

/// One member's card: big avatar, level, rank and a progress bar.
pub fn rank(e: &Entry, community: &str) -> anyhow::Result<Vec<u8>> {
    let (w, h) = (960.0, 316.0);
    let mut c = Canvas::new(w as u32, h as u32, BG);
    c.rounded((24.0, 24.0, w - 24.0, h - 24.0), 34.0, Some(CARD), Some(LINE), 1.0);
    motif(&mut c, w - 150.0, 46.0, 14.0, ACCENT_DK);
    avatar(&mut c, e, 62.0, 62.0, 176.0, Some(ACCENT), 4.0);
    c.text(282.0, 66.0, &Canvas::fit(&e.name, Weight::Bold, 40.0, 520.0), Weight::Bold, 40.0, TEXT, Anchor::LeftTop);
    c.text(
        282.0,
        118.0,
        if community.is_empty() { "Vectiq" } else { community },
        Weight::Regular,
        20.0,
        DIM,
        Anchor::LeftTop,
    );
    let chips =
        [("RANK", format!("#{}", e.position)), ("LEVEL", e.level.to_string()), ("MESSAGES", commas(e.messages))];
    let mut x = 282.0;
    for (label, value) in chips {
        let cw = if label == "MESSAGES" { 190.0 } else { 150.0 };
        let lvl = label == "LEVEL";
        c.rounded(
            (x, 154.0, x + cw, 214.0),
            20.0,
            Some(if lvl { PILL } else { (28, 28, 31) }),
            Some(if lvl { ACCENT_DK } else { LINE }),
            1.0,
        );
        c.text(x + 18.0, 168.0, label, Weight::Semi, 12.0, if lvl { ACCENT_DK } else { DIM }, Anchor::LeftTop);
        c.text(x + 18.0, 186.0, &value, Weight::Bold, 24.0, if lvl { ACCENT } else { TEXT }, Anchor::LeftTop);
        x += cw + 14.0;
    }
    bar(&mut c, 282.0, 232.0, 600.0, 14.0, e.progress());
    let to_next = format!("{} / {} XP to level {}", commas(e.into), commas(e.span), e.level + 1);
    c.text(282.0, 266.0, &to_next, Weight::Regular, 16.0, DIM, Anchor::LeftTop);
    c.text(882.0, 266.0, &format!("{} XP total", commas(e.xp)), Weight::Semi, 16.0, TEXT, Anchor::RightTop);
    c.png()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_render() {
        let e = Entry {
            position: 1,
            name: "Ann Lee".into(),
            level: 3,
            xp: 900,
            into: 120,
            span: 400,
            messages: 1234,
            avatar: None,
            ident: "npub1".into(),
        };
        let r = rank(&e, "Test").unwrap();
        let img = image::load_from_memory(&r).unwrap();
        assert_eq!((img.width(), img.height()), (960, 316));
        let lb = leaderboard(&[e.clone(), Entry { position: 2, ..e.clone() }], "Test", 1).unwrap();
        assert_eq!(image::load_from_memory(&lb).unwrap().height(), 148 + 2 * 104 + 56);
        assert_eq!(initials("ann lee"), "AL");
        assert_eq!(initials("…"), "…");
    }

    #[test]
    #[ignore = "writes sample pictures to /tmp for a look"]
    fn samples() {
        let e = Entry {
            position: 1,
            name: "Lucky".into(),
            level: 12,
            xp: 23456,
            into: 300,
            span: 1000,
            messages: 4321,
            avatar: None,
            ident: "x".into(),
        };
        std::fs::write("/tmp/rank.png", rank(&e, "Vector Bot And Webxdc dev").unwrap()).unwrap();
        let many: Vec<Entry> = (1..=5)
            .map(|i| Entry { position: i, name: format!("Member {i}"), ident: format!("m{i}"), ..e.clone() })
            .collect();
        std::fs::write("/tmp/leaderboard.png", leaderboard(&many, "Vector Bot And Webxdc dev", 1).unwrap()).unwrap();
    }
}
