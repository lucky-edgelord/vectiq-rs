//! Pictures the bot sends (rank cards, leaderboards, calendars), drawn the way the Python bot draws them with
//! Pillow: tiny-skia for shapes, ab_glyph for text, the bundled Inter font.

pub mod calendar;
pub mod cards;
pub mod music;

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

pub type Rgb = (u8, u8, u8);

static REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.otf");
static SEMI: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.otf");
static BOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-Bold.otf");

/// The fonts, for the dashboard to serve.
pub static FONT_FILES: [(&str, &[u8]); 3] =
    [("Inter-Regular.otf", REGULAR), ("Inter-SemiBold.otf", SEMI), ("Inter-Bold.otf", BOLD)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weight {
    Regular,
    Semi,
    Bold,
}

fn font(w: Weight) -> &'static FontRef<'static> {
    static F: OnceLock<[FontRef<'static>; 3]> = OnceLock::new();
    let all = F.get_or_init(|| {
        [
            FontRef::try_from_slice(REGULAR).expect("Inter Regular"),
            FontRef::try_from_slice(SEMI).expect("Inter SemiBold"),
            FontRef::try_from_slice(BOLD).expect("Inter Bold"),
        ]
    });
    &all[w as usize]
}

/// Where a text's (x, y) is: Pillow's anchors `la` (left, top of the ascender), `mm` (centre) and `ra` (right).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    LeftTop,
    Middle,
    RightTop,
    /// Pillow's `lm`: left edge, vertically centred.
    LeftMiddle,
}

pub struct Canvas {
    pub px: Pixmap,
}

fn paint(c: Rgb) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(c.0, c.1, c.2, 255));
    p.anti_alias = true;
    p
}

impl Canvas {
    pub fn new(w: u32, h: u32, bg: Rgb) -> Canvas {
        let mut px = Pixmap::new(w, h).expect("a non-empty canvas");
        px.fill(Color::from_rgba8(bg.0, bg.1, bg.2, 255));
        Canvas { px }
    }

    fn round_rect_path(x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> Option<tiny_skia::Path> {
        let r = r.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        let k = 0.552_284_8 * r; // circle by cubic Béziers
        let mut pb = PathBuilder::new();
        pb.move_to(x0 + r, y0);
        pb.line_to(x1 - r, y0);
        pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
        pb.line_to(x1, y1 - r);
        pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
        pb.line_to(x0 + r, y1);
        pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
        pb.line_to(x0, y0 + r);
        pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
        pb.close();
        pb.finish()
    }

    /// A rounded rectangle, filled and/or outlined (as Pillow's `rounded_rectangle`).
    pub fn rounded(
        &mut self,
        b: (f32, f32, f32, f32),
        radius: f32,
        fill: Option<Rgb>,
        outline: Option<Rgb>,
        width: f32,
    ) {
        if let Some(path) = Self::round_rect_path(b.0, b.1, b.2, b.3, radius) {
            if let Some(f) = fill {
                self.px.fill_path(&path, &paint(f), FillRule::Winding, Transform::identity(), None);
            }
            if let Some(o) = outline {
                let inset = width / 2.0;
                if let Some(p2) =
                    Self::round_rect_path(b.0 + inset, b.1 + inset, b.2 - inset, b.3 - inset, (radius - inset).max(0.0))
                {
                    let stroke = Stroke { width, ..Stroke::default() };
                    self.px.stroke_path(&p2, &paint(o), &stroke, Transform::identity(), None);
                }
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, fill: Option<Rgb>, outline: Option<(Rgb, f32)>) {
        if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
            if let Some(f) = fill {
                self.px.fill_path(&path, &paint(f), FillRule::Winding, Transform::identity(), None);
            }
            if let Some((c, w)) = outline {
                self.px.stroke_path(
                    &path,
                    &paint(c),
                    &Stroke { width: w, ..Stroke::default() },
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    pub fn polygon(&mut self, pts: &[(f32, f32)], fill: Rgb) {
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 {
                pb.move_to(*x, *y);
            } else {
                pb.line_to(*x, *y);
            }
        }
        pb.close();
        if let Some(path) = pb.finish() {
            self.px.fill_path(&path, &paint(fill), FillRule::Winding, Transform::identity(), None);
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Rgb) {
        if let Some(r) = Rect::from_xywh(x, y, w, h) {
            self.px.fill_rect(r, &paint(fill), Transform::identity(), None);
        }
    }

    /// Width of `text` in pixels at `size`.
    pub fn text_width(text: &str, w: Weight, size: f32) -> f32 {
        let f = font(w).as_scaled(PxScale::from(size));
        let mut width = 0.0;
        let mut prev = None;
        for ch in text.chars() {
            let id = f.glyph_id(ch);
            if let Some(p) = prev {
                width += f.kern(p, id);
            }
            width += f.h_advance(id);
            prev = Some(id);
        }
        width
    }

    /// Shorten `text` with "…" until it fits `max_w` (as the Python `fit`).
    pub fn fit(text: &str, w: Weight, size: f32, max_w: f32) -> String {
        if Self::text_width(text, w, size) <= max_w {
            return text.to_string();
        }
        let mut t: Vec<char> = text.chars().collect();
        while !t.is_empty() && Self::text_width(&format!("{}…", t.iter().collect::<String>()), w, size) > max_w {
            t.pop();
        }
        format!("{}…", t.into_iter().collect::<String>())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, x: f32, y: f32, text: &str, w: Weight, size: f32, color: Rgb, anchor: Anchor) {
        let f = font(w).as_scaled(PxScale::from(size));
        let width = Self::text_width(text, w, size);
        let (ascent, descent) = (f.ascent(), f.descent());
        let x0 = match anchor {
            Anchor::LeftTop | Anchor::LeftMiddle => x,
            Anchor::Middle => x - width / 2.0,
            Anchor::RightTop => x - width,
        };
        let baseline = match anchor {
            Anchor::Middle | Anchor::LeftMiddle => y + (ascent + descent) / 2.0,
            _ => y + ascent,
        };
        let (pw, ph) = (self.px.width() as i32, self.px.height() as i32);
        let data = self.px.data_mut();
        let mut pen = x0;
        let mut prev = None;
        for ch in text.chars() {
            let id = f.glyph_id(ch);
            if let Some(p) = prev {
                pen += f.kern(p, id);
            }
            let glyph = id.with_scale_and_position(PxScale::from(size), ab_glyph::point(pen, baseline));
            if let Some(outlined) = font(w).outline_glyph(glyph) {
                let bb = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    let (px, py) = (bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32);
                    if px < 0 || py < 0 || px >= pw || py >= ph || cov <= 0.0 {
                        return;
                    }
                    let i = ((py * pw + px) * 4) as usize;
                    let a = cov.min(1.0);
                    for (k, c) in [color.0, color.1, color.2].into_iter().enumerate() {
                        data[i + k] = (c as f32 * a + data[i + k] as f32 * (1.0 - a)).round() as u8;
                    }
                    data[i + 3] = 255;
                });
            }
            pen += f.h_advance(id);
            prev = Some(id);
        }
    }

    /// Paste an RGB image as a circle of diameter `size` at (x, y).
    pub fn paste_circle(&mut self, img: &image::RgbImage, x: f32, y: f32, size: u32) {
        let r = size as f32 / 2.0;
        let (pw, ph) = (self.px.width() as i32, self.px.height() as i32);
        let data = self.px.data_mut();
        for (ix, iy, p) in img.enumerate_pixels() {
            let (dx, dy) = (ix as f32 + 0.5 - r, iy as f32 + 0.5 - r);
            let d = (dx * dx + dy * dy).sqrt();
            let a = (r - d + 0.5).clamp(0.0, 1.0); // soft edge, one pixel wide
            if a <= 0.0 {
                continue;
            }
            let (px, py) = (x as i32 + ix as i32, y as i32 + iy as i32);
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let i = ((py * pw + px) * 4) as usize;
            for k in 0..3 {
                data[i + k] = (p[k] as f32 * a + data[i + k] as f32 * (1.0 - a)).round() as u8;
            }
        }
    }

    /// The picture so far, as RGB.
    pub fn to_rgb(&self) -> image::RgbImage {
        let (w, h) = (self.px.width(), self.px.height());
        let d = self.px.data();
        image::RgbImage::from_fn(w, h, |x, y| {
            let i = ((y * w + x) * 4) as usize;
            image::Rgb([d[i], d[i + 1], d[i + 2]])
        })
    }

    /// Paste a picture with rounded corners (radius 0 = square), with soft one-pixel edges.
    pub fn paste_rounded(&mut self, img: &image::RgbImage, x: f32, y: f32, radius: f32) {
        let (w, h) = (img.width() as f32, img.height() as f32);
        let (pw, ph) = (self.px.width() as i32, self.px.height() as i32);
        let data = self.px.data_mut();
        for (ix, iy, p) in img.enumerate_pixels() {
            let (fx, fy) = (ix as f32 + 0.5, iy as f32 + 0.5);
            // distance outside the rounded rectangle, measured from the nearest corner centre
            let cx = fx.clamp(radius, w - radius);
            let cy = fy.clamp(radius, h - radius);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let a = if radius <= 0.0 { 1.0 } else { (radius - d + 0.5).clamp(0.0, 1.0) };
            if a <= 0.0 {
                continue;
            }
            let (px, py) = (x as i32 + ix as i32, y as i32 + iy as i32);
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let i = ((py * pw + px) * 4) as usize;
            for k in 0..3 {
                data[i + k] = (p[k] as f32 * a + data[i + k] as f32 * (1.0 - a)).round() as u8;
            }
        }
    }

    pub fn png(&self) -> anyhow::Result<Vec<u8>> {
        self.px.encode_png().map_err(|e| anyhow::anyhow!("{e}"))
    }
}

/// Group digits in threes, like Python's `f"{n:,}"`.
pub fn commas(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commas_like_python() {
        assert_eq!(commas(0), "0");
        assert_eq!(commas(999), "999");
        assert_eq!(commas(1234567), "1,234,567");
        assert_eq!(commas(-1000), "-1,000");
    }

    #[test]
    fn text_fits_and_draws() {
        let long = "A very long member name that will not fit";
        let short = Canvas::fit(long, Weight::Semi, 26.0, 200.0);
        assert!(short.ends_with('…') && Canvas::text_width(&short, Weight::Semi, 26.0) <= 200.0);
        let mut c = Canvas::new(200, 60, (0, 0, 0));
        c.text(10.0, 10.0, "Hi", Weight::Bold, 30.0, (255, 255, 255), Anchor::LeftTop);
        assert!(c.px.data().chunks(4).any(|p| p[0] > 200), "something white was drawn");
        assert!(c.png().unwrap().starts_with(b"\x89PNG"));
    }
}
