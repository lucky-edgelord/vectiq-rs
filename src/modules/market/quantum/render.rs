//! Pictures of circuits and their results for phones, in the Quantum Web Lab look with a cyberpunk edge: the
//! circuit with the lab's gate colours and a dial on every wire, a "Chances" chart and a neon Bloch sphere per
//! qubit. Portrait, 1080 by 1440; drawn at twice the size and scaled down, so edges are smooth.

use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::path::Path;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use tiny_skia::{Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

use super::qtext::layout;
use super::sim::{angle_text, bloch_vectors, p_one, Circuit, Op, C};

type Rgb = (u8, u8, u8);
const S: f32 = 2.0;
const U: f32 = 2.0;
const K: f32 = S * U;
const BG: Rgb = (12, 8, 20);
const PANEL: Rgb = (27, 20, 41);
const LINE: Rgb = (58, 45, 85);
const TEXT: Rgb = (241, 235, 255);
const MUTED: Rgb = (169, 157, 199);
const FAINT: Rgb = (120, 108, 150);
const ACC: Rgb = (178, 107, 255);
const PINK: Rgb = (255, 92, 184);
const BLUE: Rgb = (107, 182, 255);
const CYAN: Rgb = (0, 240, 255);
const WIRE: Rgb = (90, 74, 128);
const DARK: Rgb = (26, 10, 42);

fn color_of(name: &str) -> Rgb {
    match name {
        "h" => (224, 106, 168),
        "x" | "y" | "z" => (107, 182, 255),
        "s" | "sdg" | "t" | "tdg" | "p" => (143, 211, 255),
        "rz" | "rx" | "ry" | "sx" | "sxdg" => (178, 107, 255),
        "id" => (138, 127, 168),
        "swap" => (217, 172, 255),
        "measure" => (107, 93, 140),
        _ => BLUE,
    }
}

fn label(name: &str) -> &'static str {
    match name {
        "id" => "I",
        "h" => "H",
        "x" => "X",
        "y" => "Y",
        "z" => "Z",
        "s" => "S",
        "sdg" => "S†",
        "t" => "T",
        "tdg" => "T†",
        "sx" => "√X",
        "sxdg" => "√X†",
        "rx" => "RX",
        "ry" => "RY",
        "rz" => "RZ",
        "p" => "P",
        _ => "?",
    }
}

fn ctrl_base(name: &str) -> Option<&'static str> {
    Some(match name {
        "cx" | "ccx" => "x",
        "cy" => "y",
        "cz" | "ccz" => "z",
        "ch" => "h",
        "cp" => "p",
        _ => return None,
    })
}

/// The lab's fonts (IBM Plex) when they were downloaded, Inter otherwise; symbols fall back per character.
pub struct Fonts {
    sans: Vec<FontArc>,
    bold: Vec<FontArc>,
    mono: Vec<FontArc>,
    monob: Vec<FontArc>,
}

impl Fonts {
    pub fn load(root: Option<&Path>) -> Fonts {
        let read = |name: &str| -> Option<FontArc> {
            root.and_then(|r| std::fs::read(r.join(name)).ok()).and_then(|b| FontArc::try_from_vec(b).ok())
        };
        let sys = |name: &str| -> Option<FontArc> {
            std::fs::read(format!("/usr/share/fonts/truetype/dejavu/{name}"))
                .ok()
                .and_then(|b| FontArc::try_from_vec(b).ok())
        };
        let inter = |i: usize| FontArc::try_from_slice(crate::render::FONT_FILES[i].1).expect("Inter");
        let chain = |first: Option<FontArc>, fallback: FontArc, symbols: Option<FontArc>| -> Vec<FontArc> {
            first.into_iter().chain([fallback]).chain(symbols).collect()
        };
        Fonts {
            sans: chain(read("IBMPlexSans-Regular.ttf"), inter(0), sys("DejaVuSans.ttf")),
            bold: chain(read("IBMPlexSans-SemiBold.ttf"), inter(1), sys("DejaVuSans-Bold.ttf")),
            mono: chain(
                read("IBMPlexMono-Regular.ttf"),
                inter(0),
                sys("DejaVuSansMono.ttf").or_else(|| sys("DejaVuSans.ttf")),
            ),
            monob: chain(
                read("IBMPlexMono-SemiBold.ttf"),
                inter(1),
                sys("DejaVuSansMono-Bold.ttf").or_else(|| sys("DejaVuSans-Bold.ttf")),
            ),
        }
    }
    fn get(&self, kind: &str) -> &[FontArc] {
        match kind {
            "bold" | "symb" => &self.bold,
            "mono" => &self.mono,
            "monob" => &self.monob,
            _ => &self.sans,
        }
    }
}

struct Pic {
    px: Pixmap,
}

fn paint(c: Rgb, a: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(c.0, c.1, c.2, a));
    p.anti_alias = true;
    p
}

fn round_rect(x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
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

impl Pic {
    fn rrect(&mut self, b: [f32; 4], r: f32, fill: Option<(Rgb, u8)>, outline: Option<(Rgb, f32)>) {
        let Some(path) = round_rect(b[0], b[1], b[2], b[3], r) else { return };
        if let Some((c, a)) = fill {
            self.px.fill_path(&path, &paint(c, a), FillRule::Winding, Transform::identity(), None);
        }
        if let Some((c, w)) = outline {
            self.px.stroke_path(
                &path,
                &paint(c, 255),
                &Stroke { width: w, ..Default::default() },
                Transform::identity(),
                None,
            );
        }
    }
    fn line(&mut self, pts: &[(f32, f32)], c: Rgb, a: u8, w: f32) {
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0, pts[0].1);
        for p in &pts[1..] {
            pb.line_to(p.0, p.1);
        }
        if let Some(path) = pb.finish() {
            self.px.stroke_path(
                &path,
                &paint(c, a),
                &Stroke { width: w.max(1.0), line_cap: LineCap::Round, ..Default::default() },
                Transform::identity(),
                None,
            );
        }
    }
    fn ellipse(&mut self, b: [f32; 4], fill: Option<(Rgb, u8)>, outline: Option<(Rgb, f32)>) {
        let Some(path) = PathBuilder::from_oval(
            tiny_skia::Rect::from_ltrb(b[0], b[1], b[2], b[3])
                .unwrap_or(tiny_skia::Rect::from_xywh(0.0, 0.0, 1.0, 1.0).unwrap()),
        ) else {
            return;
        };
        if let Some((c, a)) = fill {
            self.px.fill_path(&path, &paint(c, a), FillRule::Winding, Transform::identity(), None);
        }
        if let Some((c, w)) = outline {
            self.px.stroke_path(
                &path,
                &paint(c, 255),
                &Stroke { width: w, ..Default::default() },
                Transform::identity(),
                None,
            );
        }
    }
    fn polygon(&mut self, pts: &[(f32, f32)], c: Rgb) {
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0, pts[0].1);
        for p in &pts[1..] {
            pb.line_to(p.0, p.1);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            self.px.fill_path(&path, &paint(c, 255), FillRule::Winding, Transform::identity(), None);
        }
    }
    /// A pie slice from `start` degrees (0 is 3 o'clock, clockwise), like Pillow's.
    fn pie(&mut self, cx: f32, cy: f32, r: f32, start: f32, sweep: f32, c: Rgb) {
        let mut pb = PathBuilder::new();
        pb.move_to(cx, cy);
        let steps = (sweep.abs() / 4.0).ceil().max(2.0) as usize;
        for i in 0..=steps {
            let a = (start + sweep * i as f32 / steps as f32).to_radians();
            pb.line_to(cx + r * a.cos(), cy + r * a.sin());
        }
        pb.close();
        if let Some(path) = pb.finish() {
            self.px.fill_path(&path, &paint(c, 255), FillRule::Winding, Transform::identity(), None);
        }
    }
    fn arc(&mut self, b: [f32; 4], start: f32, end: f32, c: Rgb, w: f32) {
        let (cx, cy, rx, ry) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0, (b[2] - b[0]) / 2.0, (b[3] - b[1]) / 2.0);
        let pts: Vec<(f32, f32)> = (0..=24)
            .map(|i| {
                let a = (start + (end - start) * i as f32 / 24.0).to_radians();
                (cx + rx * a.cos(), cy + ry * a.sin())
            })
            .collect();
        self.line(&pts, c, 255, w);
    }
    /// A soft halo: the shape drawn a few times, wider and fainter.
    fn glow_rect(&mut self, b: [f32; 4], c: Rgb, radius: f32, alpha: u8) {
        for k in 1..=3 {
            let g = radius * k as f32 / 3.0;
            self.rrect([b[0] - g, b[1] - g, b[2] + g, b[3] + g], 6.0 * K + g, Some((c, alpha / 6)), None);
        }
    }
    fn glow_ellipse(&mut self, b: [f32; 4], c: Rgb, radius: f32, alpha: u8) {
        for k in 1..=3 {
            let g = radius * k as f32 / 3.0;
            self.ellipse([b[0] - g, b[1] - g, b[2] + g, b[3] + g], Some((c, alpha / 6)), None);
        }
    }
    fn glow_line(&mut self, pts: &[(f32, f32)], c: Rgb, radius: f32, width: f32, alpha: u8) {
        for k in 1..=3 {
            self.line(pts, c, alpha / 5, width + radius * k as f32);
        }
    }

    fn glyphs<'a>(fonts: &'a [FontArc], text: &str) -> Vec<(&'a FontArc, ab_glyph::GlyphId)> {
        text.chars()
            .map(|ch| {
                let f = fonts.iter().find(|f| f.glyph_id(ch).0 != 0).unwrap_or(&fonts[0]);
                (f, f.glyph_id(ch))
            })
            .collect()
    }
    fn width(fonts: &[FontArc], text: &str, size: f32) -> f32 {
        Self::glyphs(fonts, text).iter().map(|(f, g)| f.as_scaled(PxScale::from(size)).h_advance(*g)).sum()
    }
    /// Text with its top-left at (x, y) (`size` in drawing pixels).
    fn text(&mut self, x: f32, y: f32, text: &str, fonts: &[FontArc], size: f32, c: Rgb) {
        let base = fonts[0].as_scaled(PxScale::from(size)).ascent();
        let (pw, ph) = (self.px.width() as i32, self.px.height() as i32);
        let data = self.px.data_mut();
        let mut pen = x;
        for (f, g) in Self::glyphs(fonts, text) {
            let sf = f.as_scaled(PxScale::from(size));
            if let Some(o) =
                f.outline_glyph(g.with_scale_and_position(PxScale::from(size), ab_glyph::point(pen, y + base)))
            {
                let bb = o.px_bounds();
                o.draw(|gx, gy, cov| {
                    let (px, py) = (bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32);
                    if px < 0 || py < 0 || px >= pw || py >= ph || cov <= 0.0 {
                        return;
                    }
                    let i = ((py * pw + px) * 4) as usize;
                    let a = cov.min(1.0);
                    for (k, v) in [c.0, c.1, c.2].into_iter().enumerate() {
                        data[i + k] = (v as f32 * a + data[i + k] as f32 * (1.0 - a)).round() as u8;
                    }
                });
            }
            pen += sf.h_advance(g);
        }
    }
    fn center(&mut self, cx: f32, cy: f32, text: &str, fonts: &[FontArc], size: f32, c: Rgb) {
        let w = Self::width(fonts, text, size);
        let sf = fonts[0].as_scaled(PxScale::from(size));
        let h = sf.ascent() - sf.descent();
        self.text(cx - w / 2.0, cy - h / 2.0 + sf.descent() * 0.15, text, fonts, size, c);
    }

    fn panel(&mut self, b: [f32; 4], title: &str, fonts: &Fonts, note: &str) {
        self.rrect(b, 14.0 * K, Some((PANEL, 255)), Some((LINE, K)));
        let (c, w) = (14.0 * K, 2.0 * K);
        let (x0, y0, x1, y1) = (b[0], b[1], b[2], b[3]);
        self.line(
            &[(x0 + 4.0 * K, y0 + 4.0 * K + c), (x0 + 4.0 * K, y0 + 4.0 * K), (x0 + 4.0 * K + c, y0 + 4.0 * K)],
            CYAN,
            255,
            w,
        );
        self.line(
            &[(x1 - 4.0 * K, y1 - 4.0 * K - c), (x1 - 4.0 * K, y1 - 4.0 * K), (x1 - 4.0 * K - c, y1 - 4.0 * K)],
            PINK,
            255,
            w,
        );
        if !title.is_empty() {
            self.text(x0 + 16.0 * K, y0 + 10.0 * K, title, fonts.get("bold"), 17.0 * K, TEXT);
            if !note.is_empty() {
                let tw = Self::width(fonts.get("bold"), title, 17.0 * K);
                self.text(x0 + 16.0 * K + tw + 10.0 * K, y0 + 14.0 * K, note, fonts.get("mono"), 12.0 * K, FAINT);
            }
        }
    }
}

fn gate_text(op: &Op) -> (String, String) {
    let name = op.name.as_str();
    if op.has_angle() {
        let l = if name == "cp" { "P" } else { label(name) };
        return (l.into(), angle_text(op.angle).replace("pi", "π"));
    }
    let base = ctrl_base(name).unwrap_or(name);
    let l = label(base);
    (if l == "?" { base.to_uppercase() } else { l.into() }, String::new())
}

/// Like `layout`, but a measurement's line runs down to c: other gates can't sit below it in that step.
fn picture_layout(qc: &Circuit) -> Vec<(usize, Op)> {
    let n = qc.num_qubits;
    let (mut free, mut gates, mut out) = (vec![0usize; n], vec![0usize; n], vec![]);
    for op in &qc.data {
        let qs = &op.qubits;
        if qs.is_empty() {
            let top = *free.iter().max().unwrap_or(&0);
            free = vec![top; n];
            gates = free.clone();
            continue;
        }
        let col = if op.name == "measure" {
            let q = qs[0];
            let col = gates[q + 1..].iter().copied().chain([free[q]]).max().unwrap_or(0);
            free[q] = col + 1;
            col
        } else {
            let (lo, hi) = (*qs.iter().min().unwrap(), *qs.iter().max().unwrap());
            let col = *free[lo..=hi].iter().max().unwrap_or(&0);
            for k in lo..=hi {
                free[k] = col + 1;
                gates[k] = col + 1;
            }
            col
        };
        out.push((col, op.clone()));
    }
    out
}

fn draw_circuit(im: &mut Pic, b: [f32; 4], qc: &Circuit, fonts: &Fonts, p1: &[f64]) {
    let (x0, y0, x1, y1) = (b[0], b[1], b[2], b[3]);
    let placed = picture_layout(qc);
    let n = qc.num_qubits;
    let has_c = qc.data.iter().any(|o| o.name == "measure");
    let cols = placed.iter().map(|p| p.0 + 1).max().unwrap_or(0).max(1);
    let (left, right) = (x0 + 52.0 * K, x1 - 46.0 * K);
    let (mut gate_size, mut angle_size) = (16.0 * K, 10.0 * K);
    let mut widths = vec![44.0 * K; cols];
    for (c, op) in &placed {
        let (sym, ang) = gate_text(op);
        widths[*c] = widths[*c].max(
            Pic::width(fonts.get("symb"), &sym, gate_size).max(Pic::width(fonts.get("mono"), &ang, angle_size))
                + 18.0 * K,
        );
    }
    let scale = ((right - left - 10.0 * K) / widths.iter().sum::<f32>().max(1.0)).min(1.0);
    for w in widths.iter_mut() {
        *w *= scale;
    }
    let row = (y1 - y0 - if has_c { 24.0 * K } else { 0.0 }) / n.max(1) as f32;
    let box_h = (40.0 * K * scale.max(0.7)).min(row * 0.78);
    if box_h < 30.0 * K {
        gate_size = (16.0 * box_h / (40.0 * K)).max(9.0) * K;
        angle_size = (10.0 * box_h / (40.0 * K)).max(7.0) * K;
    }
    let ys: Vec<f32> = (0..n).map(|q| y0 + row * q as f32 + row / 2.0).collect();
    let cy = y1 - 18.0 * K;
    let mut xs = vec![];
    let mut x = left + 6.0 * K;
    for w in &widths {
        xs.push(x + w / 2.0);
        x += w;
    }
    for (q, y) in ys.iter().enumerate() {
        let ls = if row > 30.0 * K { 13.0 * K } else { (row / K * 0.42).max(8.0) * K };
        let label = format!("q[{q}]");
        im.text(x0 + 12.0 * K, y - ls * 0.6, &label, fonts.get("mono"), ls, MUTED);
        im.line(&[(left, *y), (right, *y)], WIRE, 255, 1.6 * K);
        let (r, dx) = ((14.0 * K).min(row * 0.32), right + 22.0 * K);
        im.ellipse([dx - r, y - r, dx + r, y + r], None, Some((MUTED, 1.3 * K)));
        if p1[q] > 0.004 {
            im.pie(dx, *y, r - K, -90.0, 360.0 * p1[q] as f32, ACC);
        }
    }
    if has_c {
        im.text(x0 + 14.0 * K, cy - 8.0 * K, "c", fonts.get("mono"), 11.0 * K, MUTED);
        for dy in [-2.0 * K, 2.0 * K] {
            im.line(&[(left, cy + dy), (right, cy + dy)], LINE, 255, K);
        }
    }
    let tile = |im: &mut Pic, xc: f32, y: f32, name: &str, sym: &str, ang: &str| {
        let color = color_of(name);
        let w = box_h.max(
            Pic::width(fonts.get("symb"), sym, gate_size).max(Pic::width(fonts.get("mono"), ang, angle_size))
                + 14.0 * K,
        );
        let shape = [xc - w / 2.0, y - box_h / 2.0, xc + w / 2.0, y + box_h / 2.0];
        im.glow_rect(shape, color, 7.0 * K, 110);
        im.rrect(shape, 8.0 * K, Some((color, 255)), None);
        if ang.is_empty() {
            im.center(xc, y, sym, fonts.get("symb"), gate_size, DARK);
        } else {
            im.center(xc, y - 5.0 * K, sym, fonts.get("symb"), gate_size, DARK);
            im.center(xc, y + 10.0 * K, ang, fonts.get("mono"), angle_size, DARK);
        }
    };
    for (c, op) in &placed {
        let (xc, name, qs) = (xs[*c], op.name.as_str(), &op.qubits);
        if name == "measure" {
            let y = ys[qs[0]];
            for off in [-1.5 * K, 1.5 * K] {
                im.line(&[(xc + off, y + box_h / 2.0), (xc + off, cy - 5.0 * K)], LINE, 255, K);
            }
            im.polygon(&[(xc - 5.0 * K, cy - 7.0 * K), (xc + 5.0 * K, cy - 7.0 * K), (xc, cy - K)], MUTED);
            tile(im, xc, y, "measure", "", "");
            im.arc([xc - 10.0 * K, y - 6.0 * K, xc + 10.0 * K, y + 14.0 * K], 200.0, 340.0, (255, 255, 255), 1.8 * K);
            im.line(&[(xc, y + 5.0 * K), (xc + 7.0 * K, y - 7.0 * K)], (255, 255, 255), 255, 1.8 * K);
            continue;
        }
        if name == "swap" {
            let (a, b) = (ys[qs[0]], ys[qs[1]]);
            let col = color_of("swap");
            im.glow_line(&[(xc, a), (xc, b)], col, 4.0 * K, 6.0 * K, 150);
            im.line(&[(xc, a), (xc, b)], col, 255, 2.0 * K);
            for y in [a, b] {
                let k = 7.0 * K;
                im.line(&[(xc - k, y - k), (xc + k, y + k)], col, 255, 3.0 * K);
                im.line(&[(xc - k, y + k), (xc + k, y - k)], col, 255, 3.0 * K);
            }
            continue;
        }
        if let Some(base) = ctrl_base(name) {
            let (ctrls, target) = (&qs[..qs.len() - 1], qs[qs.len() - 1]);
            let lo = qs.iter().map(|q| ys[*q]).fold(f32::MAX, f32::min);
            let hi = qs.iter().map(|q| ys[*q]).fold(f32::MIN, f32::max);
            im.glow_line(&[(xc, lo), (xc, hi)], CYAN, 4.0 * K, 6.0 * K, 120);
            im.line(&[(xc, lo), (xc, hi)], CYAN, 255, 2.0 * K);
            let dots: Vec<usize> = ctrls.iter().copied().chain((base == "z").then_some(target)).collect();
            for q in dots {
                let r = 6.0 * K;
                im.glow_ellipse([xc - r, ys[q] - r, xc + r, ys[q] + r], CYAN, 4.0 * K, 150);
                im.ellipse([xc - r, ys[q] - r, xc + r, ys[q] + r], Some((CYAN, 255)), None);
            }
            if base == "x" {
                let (r, y) = (14.0 * K, ys[target]);
                im.glow_ellipse([xc - r, y - r, xc + r, y + r], CYAN, 6.0 * K, 150);
                im.ellipse([xc - r, y - r, xc + r, y + r], Some((PANEL, 255)), Some((CYAN, 2.4 * K)));
                im.line(&[(xc - 8.0 * K, y), (xc + 8.0 * K, y)], CYAN, 255, 2.4 * K);
                im.line(&[(xc, y - 8.0 * K), (xc, y + 8.0 * K)], CYAN, 255, 2.4 * K);
            } else if base != "z" {
                let (sym, ang) = gate_text(op);
                tile(im, xc, ys[target], base, &sym, &ang);
            }
            continue;
        }
        let (sym, ang) = gate_text(op);
        tile(im, xc, ys[qs[0]], name, &sym, &ang);
    }
}

fn pct(p: f64) -> String {
    if p >= 0.0995 || p == 0.0 {
        format!("{:.0}%", p * 100.0)
    } else {
        format!("{:.1}%", p * 100.0)
    }
}

fn draw_chart(im: &mut Pic, b: [f32; 4], dist: &BTreeMap<String, f64>, fonts: &Fonts, most: usize) {
    let (x0, y0, x1, y1) = (b[0], b[1], b[2], b[3]);
    let total: f64 = dist.values().sum::<f64>().max(1e-12);
    let mut items: Vec<(String, f64)> = dist.iter().map(|(k, v)| (k.clone(), *v)).collect();
    let mut more = 0;
    if items.len() > most {
        let mut by: Vec<(String, f64)> = items.clone();
        by.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        by.truncate(most);
        by.sort_by(|a, b| a.0.cmp(&b.0));
        more = items.len() - most;
        items = by;
    }
    let (inner_l, inner_r) = (x0 + 16.0 * K, x1 - 16.0 * K);
    let count = items.len().max(1) as f32;
    let slot = (inner_r - inner_l) / count;
    let bar_w = (42.0 * K).min(slot * 0.62);
    let (top, base) = (y0 + 56.0 * K, y1 - if more > 0 { 46.0 * K } else { 32.0 * K });
    let nbits = items.first().map(|i| i.0.len()).unwrap_or(1).max(1) as f32;
    let lab_size = (slot / K / nbits * 1.55).clamp(7.0, 14.0) * K;
    let pct_size = (slot / K * 0.3).clamp(7.0, 14.0) * K;
    let peak = items.iter().map(|i| i.1 / total).fold(1e-9, f64::max);
    for (i, (k, v)) in items.iter().enumerate() {
        let p = v / total;
        let xc = inner_l + slot * (i as f32 + 0.5);
        let h = ((base - top - 18.0 * K) * (p / peak) as f32).max(2.0 * K);
        let shape = [xc - bar_w / 2.0, base - h, xc + bar_w / 2.0, base];
        if p > 0.001 {
            im.glow_rect(shape, PINK, 6.0 * K, 90);
        }
        // pink at the top to purple at the bottom, like the lab
        let rows = h.max(1.0) as i32;
        for yy in 0..rows {
            let t = yy as f32 / (rows - 1).max(1) as f32;
            let c = (
                (PINK.0 as f32 * (1.0 - t) + ACC.0 as f32 * t) as u8,
                (PINK.1 as f32 * (1.0 - t) + ACC.1 as f32 * t) as u8,
                (PINK.2 as f32 * (1.0 - t) + ACC.2 as f32 * t) as u8,
            );
            let y = shape[1] + yy as f32;
            // rounded top corners
            let inset = if (yy as f32) < 5.0 * K {
                5.0 * K - ((5.0 * K).powi(2) - (5.0 * K - yy as f32).powi(2)).max(0.0).sqrt()
            } else {
                0.0
            };
            if let Some(r) = tiny_skia::Rect::from_ltrb(shape[0] + inset, y, shape[2] - inset, y + 1.0) {
                im.px.fill_rect(r, &paint(c, 255), Transform::identity(), None);
            }
        }
        im.center(xc, base - h - 10.0 * K, &pct(p), fonts.get("monob"), pct_size, TEXT);
        im.center(xc, base + 14.0 * K, k, fonts.get("mono"), lab_size, MUTED);
    }
    im.line(&[(inner_l, base), (inner_r, base)], LINE, 255, K);
    if more > 0 {
        im.text(
            inner_l,
            y1 - 24.0 * K,
            &format!("+ {more} more outcomes (the {most} most likely are shown)"),
            fonts.get("sans"),
            10.5 * K,
            FAINT,
        );
    }
}

const AZ: f32 = 35.0 * PI / 180.0;
const EL: f32 = 18.0 * PI / 180.0;

fn project(v: (f32, f32, f32), cx: f32, cy: f32, r: f32) -> (f32, f32, f32) {
    let (x, y, z) = v;
    let sx = y * AZ.cos() - x * AZ.sin();
    let depth = x * AZ.cos() + y * AZ.sin();
    let sy = -z * EL.cos() + depth * EL.sin();
    (cx + r * sx, cy + r * sy, depth)
}

fn draw_bloch(im: &mut Pic, cx: f32, cy: f32, r: f32, v: (f64, f64, f64), label: &str, fonts: &Fonts) {
    im.glow_ellipse([cx - r, cy - r, cx + r, cy + r], ACC, 10.0 * K, 70);
    // the ball: dark glass with a neon rim
    let (pw, ph) = (im.px.width() as i32, im.px.height() as i32);
    let data = im.px.data_mut();
    let size = (2.0 * r) as i32;
    for yy in 0..size {
        for xx in 0..size {
            let (dx, dy) = ((xx as f32 - r) / r, (yy as f32 - r) / r);
            let dd = dx * dx + dy * dy;
            if dd > 1.0 {
                continue;
            }
            let (hx, hy) = (dx + 0.42, dy + 0.48);
            let light = (1.0 - (hx * hx + hy * hy) / 2.0).max(0.0);
            let rim = dd.powi(4);
            let edge = ((1.0 - dd.sqrt()) * r / (K / 2.0)).clamp(0.0, 1.0);
            let (px, py) = ((cx - r) as i32 + xx, (cy - r) as i32 + yy);
            if px < 0 || py < 0 || px >= pw || py >= ph {
                continue;
            }
            let i = ((py * pw + px) * 4) as usize;
            for (j, (base, l, rr)) in
                [(30.0, 80.0, 178.0), (20.0, 60.0, 107.0), (52.0, 140.0, 255.0)].into_iter().enumerate()
            {
                let c = (base + l * light * 0.6 + rr * rim * 0.55).min(255.0);
                data[i + j] = (c * edge + data[i + j] as f32 * (1.0 - edge)).round() as u8;
            }
        }
    }
    let curve = |im: &mut Pic, pts: &[(f32, f32, f32)], front: Rgb, back: Rgb, w: f32| {
        for p in pts.windows(2) {
            let c = if (p[0].2 + p[1].2) / 2.0 >= 0.0 { front } else { back };
            im.line(&[(p[0].0, p[0].1), (p[1].0, p[1].1)], c, 255, w);
        }
    };
    let ts: Vec<f32> = (0..=120).map(|i| i as f32 * PI / 60.0).collect();
    let eq: Vec<_> = ts.iter().map(|t| project((t.cos(), t.sin(), 0.0), cx, cy, r)).collect();
    curve(im, &eq, (0, 200, 220), (40, 70, 100), 1.4 * K);
    let mer: Vec<_> = ts.iter().map(|t| project((0.0, t.sin(), t.cos()), cx, cy, r)).collect();
    curve(im, &mer, (120, 90, 180), (60, 45, 95), 0.9 * K);
    for (vec, name) in
        [((1.0, 0.0, 0.0), "x"), ((0.0, 1.0, 0.0), "y"), ((0.0, 0.0, 1.0), "|0⟩"), ((0.0, 0.0, -1.0), "|1⟩")]
    {
        let (a, b) = (project((0.0, 0.0, 0.0), cx, cy, r), project(vec, cx, cy, r));
        im.line(&[(a.0, a.1), (b.0, b.1)], (90, 74, 128), 255, 0.8 * K);
        let l = project((vec.0 * 1.2, vec.1 * 1.2, vec.2 * 1.2), cx, cy, r);
        if name.contains('⟩') {
            im.center(l.0, l.1, name, fonts.get("sans"), 12.0 * K, MUTED);
        } else {
            im.center(l.0, l.1, name, fonts.get("mono"), 10.0 * K, FAINT);
        }
    }
    let (x, y, z) = (v.0 as f32, v.1 as f32, v.2 as f32);
    let length = (x * x + y * y + z * z).sqrt();
    let base = project((0.0, 0.0, 0.0), cx, cy, r);
    if length > 0.02 {
        let tip = project((x, y, z), cx, cy, r);
        im.glow_line(&[(base.0, base.1), (tip.0, tip.1)], PINK, 5.0 * K, 9.0 * K, 170);
        im.line(&[(base.0, base.1), (tip.0, tip.1)], PINK, 255, 3.0 * K);
        let rr = 5.5 * K;
        im.glow_ellipse([tip.0 - rr * 2.0, tip.1 - rr * 2.0, tip.0 + rr * 2.0, tip.1 + rr * 2.0], PINK, 5.0 * K, 150);
        im.ellipse(
            [tip.0 - rr, tip.1 - rr, tip.0 + rr, tip.1 + rr],
            Some(((255, 235, 248), 255)),
            Some((PINK, 1.6 * K)),
        );
    }
    let rr = 2.5 * K;
    im.ellipse([base.0 - rr, base.1 - rr, base.0 + rr, base.1 + rr], Some((MUTED, 255)), None);
    let theta = if length > 1e-6 { (z / length).clamp(-1.0, 1.0).acos().to_degrees() } else { 0.0 };
    let phi = if x.hypot(y) > 1e-6 { y.atan2(x).to_degrees().rem_euclid(360.0) } else { 0.0 };
    im.center(cx, cy + r * 1.25 + 16.0 * K, label, fonts.get("bold"), 15.0 * K, TEXT);
    let stats = if length > 0.98 {
        format!("θ {theta:.0}°  φ {phi:.0}°")
    } else if length < 0.02 {
        "entangled".into()
    } else {
        format!("partly · {length:.2}")
    };
    im.center(cx, cy + r * 1.25 + 34.0 * K, &stats, fonts.get("sans"), 11.5 * K, FAINT);
}

/// The card: always 1080 by 1440 (3:4), so every answer shows at the same size. Everything scales to fit.
pub fn card(
    qc: &Circuit,
    dist: &BTreeMap<String, f64>,
    state: &[C],
    fonts: &Fonts,
    title: &str,
    chart_title: &str,
    max_spheres: usize,
) -> anyhow::Result<Vec<u8>> {
    let (w, h) = (540.0 * K, 720.0 * K);
    let pad = 14.0 * K;
    let n = qc.num_qubits;
    let mut im = Pic { px: Pixmap::new(w as u32, h as u32).ok_or_else(|| anyhow::anyhow!("no canvas"))? };
    im.px.fill(Color::from_rgba8(BG.0, BG.1, BG.2, 255));
    let mut yy = 0.0;
    while yy < h {
        im.line(&[(0.0, yy), (w, yy)], (18, 12, 30), 255, 1.0);
        yy += 4.0 * K;
    }
    let mut ts = 26.0 * K;
    while Pic::width(fonts.get("bold"), title, ts) > w - 2.0 * pad && ts > 14.0 * K {
        ts -= 2.0 * K;
    }
    im.text(pad + 2.0 * K, 12.0 * K, title, fonts.get("bold"), ts, TEXT);
    let gates = qc.data.iter().filter(|o| o.name != "barrier" && o.name != "measure").count();
    let depth = layout(qc).iter().map(|p| p.0 + 1).max().unwrap_or(0);
    let meta = format!(
        "{n} QUBIT{} // {gates} GATE{} // DEPTH {depth}",
        if n != 1 { "S" } else { "" },
        if gates != 1 { "S" } else { "" }
    );
    im.text(pad + 2.0 * K, 46.0 * K, &meta, fonts.get("mono"), 12.0 * K, CYAN);
    im.glow_line(&[(pad, 68.0 * K), (w - pad, 68.0 * K)], PINK, 3.0 * K, 3.0 * K, 200);
    im.line(&[(pad, 68.0 * K), (w * 0.55, 68.0 * K)], PINK, 255, 1.5 * K);
    im.line(&[(w * 0.55, 68.0 * K), (w - pad, 68.0 * K)], CYAN, 255, 1.5 * K);
    let (c0, c1) = (78.0 * K, 290.0 * K);
    im.panel([pad, c0, w - pad, c1], "Circuit", fonts, "dial = chance of 1");
    draw_circuit(&mut im, [pad, c0 + 42.0 * K, w - pad, c1 - 10.0 * K], qc, fonts, &p_one(state, n));
    let (h0, h1) = (300.0 * K, 494.0 * K);
    im.panel([pad, h0, w - pad, h1], "Chances", fonts, chart_title);
    draw_chart(&mut im, [pad, h0, w - pad, h1], dist, fonts, if n > 3 { 8 } else { 16 });
    let (b0, b1) = (504.0 * K, 706.0 * K);
    let vecs: Vec<_> = bloch_vectors(state, n).into_iter().take(max_spheres.max(1)).collect();
    let note = if n > vecs.len() {
        format!("before measurement · {} of {n}", vecs.len())
    } else {
        "before measurement".into()
    };
    im.panel([pad, b0, w - pad, b1], "Bloch spheres", fonts, &note);
    if !vecs.is_empty() {
        let cell = (w - 2.0 * pad - 16.0 * K) / vecs.len() as f32;
        let r = (48.0 * K).min(cell / 2.0 - 14.0 * K).min((b1 - b0 - 44.0 * K - 52.0 * K) / 2.5);
        let cy = b0 + 44.0 * K + r * 1.25;
        for (i, v) in vecs.iter().enumerate() {
            draw_bloch(&mut im, pad + 8.0 * K + cell * (i as f32 + 0.5), cy, r, *v, &format!("q[{i}]"), fonts);
        }
    }
    let rgb = image::RgbaImage::from_raw(im.px.width(), im.px.height(), im.px.data().to_vec())
        .ok_or_else(|| anyhow::anyhow!("bad canvas"))?;
    let small = image::imageops::resize(&rgb, (w / S) as u32, (h / S) as u32, image::imageops::FilterType::Lanczos3);
    let mut out = vec![];
    image::DynamicImage::ImageRgba8(small)
        .to_rgb8()
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok(out)
}
