//! iCalendar (.ics) files, so members can add events to Google Calendar, Apple Calendar or Outlook
//! (Python `utils/ics.py`).

use crate::stores::events::Event;
use crate::when::at;

fn rrule(repeat: &str) -> Option<&'static str> {
    Some(match repeat {
        "daily" => "FREQ=DAILY",
        "weekly" => "FREQ=WEEKLY",
        "biweekly" => "FREQ=WEEKLY;INTERVAL=2",
        "monthly" => "FREQ=MONTHLY",
        _ => return None,
    })
}

fn esc(t: &str) -> String {
    t.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

fn stamp(ts: i64) -> String {
    at(ts).format("%Y%m%dT%H%M%SZ").to_string()
}

/// RFC 5545 lines are at most 75 octets; longer ones continue on lines starting with a space.
fn fold(line: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut raw = line.as_bytes();
    while raw.len() > 75 {
        let mut cut = if out.is_empty() { 75 } else { 74 };
        while cut > 0 && (raw[cut] & 0xC0) == 0x80 {
            cut -= 1; // don't split a UTF-8 character
        }
        out.push(String::from_utf8_lossy(&raw[..cut]).into_owned());
        raw = &raw[cut..];
    }
    out.push(String::from_utf8_lossy(raw).into_owned());
    out.iter().enumerate().map(|(i, l)| if i == 0 { l.clone() } else { format!(" {l}") }).collect()
}

pub fn vevent(e: &Event, community: &str, host: &str) -> Vec<String> {
    let mut lines = vec![
        "BEGIN:VEVENT".to_string(),
        format!("UID:event-{}@{host}", e.id),
        format!("DTSTAMP:{}", stamp(if e.created_at != 0 { e.created_at } else { e.starts_at })),
        format!("DTSTART:{}", stamp(e.starts_at)),
        format!("DTEND:{}", stamp(e.ends_at)),
        format!("SUMMARY:{}", esc(&e.title)),
    ];
    let desc =
        format!("{}{}", e.description, if community.is_empty() { String::new() } else { format!("\n\n{community}") });
    if !desc.trim().is_empty() {
        lines.push(format!("DESCRIPTION:{}", esc(desc.trim())));
    }
    if !e.location.is_empty() {
        lines.push(format!("LOCATION:{}", esc(&e.location)));
    }
    if let Some(r) = rrule(&e.repeat) {
        lines.push(format!("RRULE:{r}"));
    }
    if e.status == "cancelled" {
        lines.push("STATUS:CANCELLED".into());
    }
    for m in &e.remind {
        lines.extend([
            "BEGIN:VALARM".to_string(),
            "ACTION:DISPLAY".into(),
            format!("DESCRIPTION:{}", esc(&e.title)),
            format!("TRIGGER:-PT{m}M"),
            "END:VALARM".into(),
        ]);
    }
    lines.push("END:VEVENT".into());
    lines
}

pub fn calendar_file(events: &[Event], name: &str, community: &str) -> Vec<u8> {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//Vectiq//Events//EN".into(),
        "CALSCALE:GREGORIAN".into(),
        format!("X-WR-CALNAME:{}", esc(name)),
    ];
    for e in events {
        lines.extend(vevent(e, community, "vectiq"));
    }
    lines.push("END:VCALENDAR".into());
    let folded: Vec<String> = lines.iter().flat_map(|l| fold(l)).collect();
    (folded.join("\r\n") + "\r\n").into_bytes()
}

#[cfg(test)]
mod tests {
    #[test]
    fn folds_long_lines() {
        let l = format!("DESCRIPTION:{}", "é".repeat(60));
        let f = super::fold(&l);
        assert!(f.len() > 1 && f.iter().all(|x| x.len() <= 75) && f[1].starts_with(' '));
        assert_eq!(super::esc("a,b;c\nd"), "a\\,b\\;c\\nd");
    }
}
