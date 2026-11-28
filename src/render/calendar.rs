//! The month calendar image (`!calendar`) and an event's banner (Python `render/calendar.py`).

use chrono::{Datelike, Duration, NaiveDate};

use super::cards::{motif, ACCENT, ACCENT_DK, BG, CARD, CARD_HI, DIM, LINE, TEXT, TRACK};
use super::{Anchor, Canvas, Rgb, Weight};
use crate::when::MONTH_NAMES;

const MUTED: Rgb = (62, 64, 70);
const TODAY: Rgb = (18, 40, 32);
const INK: Rgb = (12, 12, 13);
const FOOT: Rgb = (90, 92, 98);
const DAY_ABBR: [&str; 7] = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];

/// One event occurrence on one local day.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub day: NaiveDate,
    /// "8:00 PM" (local), "" for an all-day continuation
    pub time: String,
    pub title: String,
    pub going: i64,
    pub live: bool,
}

/// Python's `calendar.Calendar(first).monthdatescalendar`: whole weeks covering the month.
pub fn weeks(year: i32, month: u32, first_weekday: u32) -> Vec<Vec<NaiveDate>> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_default();
    let back = (first.weekday().num_days_from_monday() + 7 - first_weekday) % 7;
    let mut d = first - Duration::days(back as i64);
    let mut out = vec![];
    loop {
        let week: Vec<NaiveDate> = (0..7).map(|i| d + Duration::days(i)).collect();
        d += Duration::days(7);
        out.push(week);
        if (d.month() != month || d.year() != year) && d > first {
            break;
        }
    }
    out
}

fn sort_time(t: &str) -> (u32, u32) {
    let Some((hm, ap)) = t.split_once(' ') else { return (0, 0) };
    let Some((h, m)) = hm.split_once(':') else { return (0, 0) };
    let (h, m): (u32, u32) = (h.parse().unwrap_or(0), m.parse().unwrap_or(0));
    (h % 12 + if ap == "PM" { 12 } else { 0 }, m)
}

/// `8:00 PM` -> `8p`, `8:30 AM` -> `8:30a`.
pub fn short(t: &str) -> String {
    let Some((hm, ap)) = t.split_once(' ') else { return String::new() };
    let (h, m) = hm.split_once(':').unwrap_or((hm, "00"));
    format!(
        "{h}{}{}",
        if m == "00" { String::new() } else { format!(":{m}") },
        ap.chars().next().unwrap_or('a').to_ascii_lowercase()
    )
}

/// A month grid in Vector's colours: up to three events per day (two and "+N more" when busier).
pub fn calendar_card(
    year: i32,
    month: u32,
    slots: &[Slot],
    today: Option<NaiveDate>,
    community: &str,
    tz_label: &str,
    first_weekday: u32,
) -> anyhow::Result<Vec<u8>> {
    let (w, head, pad) = (1120.0f32, 150.0f32, 28.0f32);
    let weeks = weeks(year, month, first_weekday);
    let cell_w = (w - 2.0 * pad) / 7.0;
    let cell_h = 132.0;
    let h = head + 40.0 + weeks.len() as f32 * cell_h + 60.0;
    let mut c = Canvas::new(w as u32, h as u32, BG);
    motif(&mut c, 40.0, 38.0, 18.0, ACCENT);
    let name = MONTH_NAMES[(month as usize).saturating_sub(1) % 12].to_uppercase();
    c.text(40.0, 70.0, &format!("{name} {year}"), Weight::Bold, 38.0, TEXT, Anchor::LeftTop);
    let mut seen = std::collections::HashSet::new();
    for s in slots.iter().filter(|s| s.day.month() == month) {
        seen.insert((s.day, s.time.clone(), s.title.clone()));
    }
    let n = seen.len();
    let community = plain(community);
    let who = if community.is_empty() { "Vectiq" } else { community.as_str() };
    c.text(
        40.0,
        116.0,
        &format!("{who}  ·  {n} event{}", if n != 1 { "s" } else { "" }),
        Weight::Regular,
        20.0,
        DIM,
        Anchor::LeftTop,
    );
    if !tz_label.is_empty() {
        c.rounded((w - 300.0, 52.0, w - 40.0, 92.0), 20.0, Some(CARD), Some(LINE), 1.0);
        c.text(
            w - 170.0,
            72.0,
            &Canvas::fit(tz_label, Weight::Semi, 15.0, 240.0),
            Weight::Semi,
            15.0,
            DIM,
            Anchor::Middle,
        );
    }
    for i in 0..7 {
        let label = DAY_ABBR[((first_weekday + i) % 7) as usize];
        c.text(pad + cell_w * i as f32 + cell_w / 2.0, head + 16.0, label, Weight::Semi, 15.0, DIM, Anchor::Middle);
    }
    let mut sorted: Vec<&Slot> = slots.iter().collect();
    sorted.sort_by_key(|s| (s.day, s.time.is_empty(), sort_time(&s.time)));
    let top = head + 40.0;
    for (wi, week) in weeks.iter().enumerate() {
        for (ci, day) in week.iter().enumerate() {
            let (x0, y0) = (pad + cell_w * ci as f32 + 4.0, top + cell_h * wi as f32 + 4.0);
            let (x1, y1) = (x0 + cell_w - 8.0, y0 + cell_h - 8.0);
            let inside = day.month() == month;
            let is_today = Some(*day) == today;
            let fill = if is_today {
                TODAY
            } else if inside {
                CARD
            } else {
                BG
            };
            let outline = if is_today {
                ACCENT_DK
            } else if inside {
                LINE
            } else {
                (24, 24, 27)
            };
            c.rounded((x0, y0, x1, y1), 16.0, Some(fill), Some(outline), if is_today { 2.0 } else { 1.0 });
            if is_today {
                c.circle(x0 + 25.0, y0 + 23.0, 15.0, Some(ACCENT), None);
                c.text(x0 + 25.0, y0 + 23.0, &day.day().to_string(), Weight::Bold, 16.0, INK, Anchor::Middle);
            } else {
                c.text(
                    x0 + 14.0,
                    y0 + 12.0,
                    &day.day().to_string(),
                    Weight::Semi,
                    16.0,
                    if inside { TEXT } else { MUTED },
                    Anchor::LeftTop,
                );
            }
            let items: Vec<&&Slot> = if inside { sorted.iter().filter(|s| s.day == *day).collect() } else { vec![] };
            let shown = if items.len() <= 3 { items.len() } else { 2 };
            for (k, ev) in items.iter().take(shown).enumerate() {
                let cy = y0 + 44.0 + k as f32 * 26.0;
                let f = if ev.live {
                    ACCENT
                } else if inside {
                    CARD_HI
                } else {
                    TRACK
                };
                c.rounded(
                    (x0 + 8.0, cy, x1 - 8.0, cy + 22.0),
                    8.0,
                    Some(f),
                    if ev.live { None } else { Some(ACCENT_DK) },
                    1.0,
                );
                let label = format!("{} {}", short(&ev.time), ev.title).trim().to_string();
                let fitted = Canvas::fit(&label, Weight::Semi, 13.0, cell_w - 34.0);
                c.text(
                    x0 + 15.0,
                    cy + 11.0,
                    &fitted,
                    Weight::Semi,
                    13.0,
                    if ev.live { INK } else { TEXT },
                    Anchor::LeftMiddle,
                );
            }
            if items.len() > 3 {
                c.text(
                    x0 + 15.0,
                    y0 + 44.0 + 2.0 * 26.0 + 11.0,
                    &format!("+{} more", items.len() - 2),
                    Weight::Semi,
                    13.0,
                    ACCENT,
                    Anchor::LeftMiddle,
                );
            }
        }
    }
    c.text(
        w / 2.0,
        h - 30.0,
        "Vectiq  ·  !event list for details  ·  react on an event post to RSVP",
        Weight::Regular,
        15.0,
        FOOT,
        Anchor::Middle,
    );
    c.png()
}

/// Drop emoji and box-drawing decorations the bundled font can't draw ("🤖┊Bot Test" -> "Bot Test").
pub fn plain(v: &str) -> String {
    let kept: String = v
        .chars()
        .filter(|&ch| (ch as u32) < 0x2190 || (0x2010..=0x2027).contains(&(ch as u32)) || "€£¥".contains(ch))
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct Banner<'a> {
    pub title: &'a str,
    /// "Nov 20 Fri"
    pub day: &'a str,
    pub time_range: &'a str,
    pub location: &'a str,
    pub host: &'a str,
    pub community: &'a str,
    pub repeat: &'a str,
    pub tz_label: &'a str,
}

/// The banner posted above an event: big date tile, title, time, place.
pub fn event_card(b: &Banner) -> anyhow::Result<Vec<u8>> {
    let (title, location, host, community) = (plain(b.title), plain(b.location), plain(b.host), plain(b.community));
    let (w, h) = (1120.0f32, 420.0f32);
    let mut c = Canvas::new(w as u32, h as u32, BG);
    c.rounded((24.0, 24.0, w - 24.0, h - 24.0), 34.0, Some(CARD), Some(LINE), 1.0);
    let parts: Vec<&str> = b.day.split(' ').collect();
    let get = |i: usize| parts.get(i).copied().unwrap_or("");
    c.rounded((64.0, 72.0, 304.0, 348.0), 30.0, Some(TODAY), Some(ACCENT_DK), 2.0);
    c.rounded((64.0, 72.0, 304.0, 140.0), 30.0, Some(ACCENT), None, 1.0);
    c.rect(64.0, 110.0, 240.0, 30.0, ACCENT);
    c.text(184.0, 106.0, &get(0).to_uppercase(), Weight::Bold, 30.0, INK, Anchor::Middle);
    c.text(184.0, 228.0, get(1), Weight::Bold, 110.0, TEXT, Anchor::Middle);
    c.text(184.0, 316.0, &get(2).to_uppercase(), Weight::Semi, 24.0, ACCENT, Anchor::Middle);
    let x = 348.0;
    let room = w - x - 70.0;
    motif(&mut c, x, 74.0, 16.0, ACCENT);
    let who = if community.is_empty() { "Vectiq".to_string() } else { community };
    c.text(
        x,
        104.0,
        &Canvas::fit(&format!("{}  ·  EVENT", who.to_uppercase()), Weight::Semi, 18.0, room),
        Weight::Semi,
        18.0,
        DIM,
        Anchor::LeftTop,
    );
    let mut lines: Vec<String> = vec![];
    let mut cur = String::new();
    for word in title.split_whitespace() {
        let trial = format!("{cur} {word}").trim().to_string();
        if Canvas::text_width(&trial, Weight::Bold, 50.0) <= room || cur.is_empty() {
            cur = trial;
        } else {
            lines.push(std::mem::replace(&mut cur, word.to_string()));
        }
    }
    lines.push(cur);
    if lines.len() > 2 {
        let rest = lines[1..].join(" ");
        lines = vec![lines[0].clone(), Canvas::fit(&rest, Weight::Bold, 50.0, room)];
    }
    let mut y = 140.0;
    for ln in &lines {
        c.text(x, y, &Canvas::fit(ln, Weight::Bold, 50.0, room), Weight::Bold, 50.0, TEXT, Anchor::LeftTop);
        y += 62.0;
    }
    y += 10.0;
    c.text(x, y, b.time_range, Weight::Semi, 26.0, ACCENT, Anchor::LeftTop);
    y += 40.0;
    let mut extra = vec![];
    if !location.is_empty() {
        extra.push(format!("at {location}"));
    }
    if !b.repeat.is_empty() && b.repeat != "none" {
        extra.push(format!("repeats {}", b.repeat));
    }
    if !host.is_empty() {
        extra.push(format!("hosted by {host}"));
    }
    if !extra.is_empty() {
        c.text(
            x,
            y,
            &Canvas::fit(&extra.join("  ·  "), Weight::Regular, 22.0, room),
            Weight::Regular,
            22.0,
            DIM,
            Anchor::LeftTop,
        );
    }
    if !b.tz_label.is_empty() {
        let t = format!("Times in {}  ·  react on the post below to RSVP", b.tz_label);
        c.text(
            x,
            h - 78.0,
            &Canvas::fit(&t, Weight::Regular, 16.0, room),
            Weight::Regular,
            16.0,
            FOOT,
            Anchor::LeftTop,
        );
    }
    c.png()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_grid_and_labels() {
        let w = weeks(2026, 11, 0);
        assert_eq!(w[0][0], NaiveDate::from_ymd_opt(2026, 10, 26).unwrap());
        assert_eq!(w.len(), 6);
        assert_eq!(weeks(2026, 2, 6)[0][0], NaiveDate::from_ymd_opt(2026, 2, 1).unwrap());
        assert_eq!(weeks(2026, 2, 6).len(), 4);
        assert_eq!(short("8:00 PM"), "8p");
        assert_eq!(short("8:30 AM"), "8:30a");
        assert_eq!(plain("🤖┊Bot Test"), "Bot Test");
    }
}

#[cfg(test)]
mod look {
    use super::*;

    /// `cargo test -- --ignored look` writes both pictures to /tmp to look at.
    #[test]
    #[ignore]
    fn look() {
        let d = |n| NaiveDate::from_ymd_opt(2026, 11, n).unwrap();
        let slots = vec![
            Slot { day: d(20), time: "8:00 PM".into(), title: "Game night".into(), going: 4, live: false },
            Slot { day: d(28), time: "6:30 PM".into(), title: "Movie club".into(), going: 2, live: true },
            Slot { day: d(28), time: "9:00 PM".into(), title: "Late raid".into(), going: 1, live: false },
            Slot { day: d(3), time: "9:00 AM".into(), title: "Standup".into(), going: 0, live: false },
        ];
        std::fs::write(
            "/tmp/cal.png",
            calendar_card(2026, 11, &slots, Some(d(28)), "🤖┊Bot Test", "Times in UTC", 0).unwrap(),
        )
        .unwrap();
        let b = Banner {
            title: "Game night with a rather long title that wraps",
            day: "Nov 20 Fri",
            time_range: "8:00 PM – 10:00 PM EST",
            location: "Voice lounge",
            host: "Lucky",
            community: "Vector Bot",
            repeat: "weekly",
            tz_label: "America/New_York",
        };
        std::fs::write("/tmp/banner.png", event_card(&b).unwrap()).unwrap();
    }
}
