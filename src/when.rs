//! Reading and writing event times the way people type them, in a community's time zone (Python
//! `utils/when.py`): `friday 8pm`, `tomorrow at 18:30`, `nov 20 7:30pm`, `2026-11-20 20:00`, `11/20`, `in 2h`,
//! `tonight`, `noon`. Everything returns a UTC instant.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use regex::Regex;

pub const REPEATS: [&str; 5] = ["none", "daily", "weekly", "biweekly", "monthly"];

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct WhenError(pub String);

fn err<T>(m: impl Into<String>) -> Result<T, WhenError> {
    Err(WhenError(m.into()))
}

pub fn zone(name: &str) -> Result<Tz, WhenError> {
    let n = if name.trim().is_empty() { "UTC" } else { name.trim() };
    n.parse::<Tz>().or_else(|_| err(format!("unknown time zone '{n}' (try America/New_York, Europe/London, UTC)")))
}

fn weekday(tok: &str) -> Option<u32> {
    Some(match tok {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "weds" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => return None,
    })
}

pub fn month(tok: &str) -> Option<u32> {
    Some(match tok {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return None,
    })
}

pub const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn unit(u: &str) -> Option<i64> {
    Some(match u {
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86400,
        "w" | "week" | "weeks" => 604800,
        _ => return None,
    })
}

macro_rules! re {
    ($s:expr) => {{
        static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
        R.get_or_init(|| Regex::new($s).unwrap())
    }};
}

fn clock_of(tok: &str) -> Option<(u32, u32)> {
    match tok {
        "noon" | "midday" => return Some((12, 0)),
        "midnight" => return Some((0, 0)),
        _ => {}
    }
    let c = re!(r"^(\d{1,2})(?::(\d{2}))?\s*(am|pm|a|p)?$").captures(tok)?;
    let mut h: u32 = c[1].parse().ok()?;
    let mi: u32 = c.get(2).map(|m| m.as_str().parse().unwrap_or(99)).unwrap_or(0);
    if mi > 59 {
        return None;
    }
    if let Some(ap) = c.get(3) {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + if ap.as_str().starts_with('p') { 12 } else { 0 };
    } else if h > 23 {
        return None;
    }
    Some((h, mi))
}

/// `2h`, `90m`, `1h30m`, `1.5 hours`, `45` (minutes) -> seconds.
pub fn parse_span(text: &str) -> Result<i64, WhenError> {
    let t = text.trim().to_lowercase();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return Ok(t.parse::<i64>().unwrap_or(0) * 60);
    }
    let span = re!(r"(\d+(?:\.\d+)?)\s*([a-z]+)");
    let parts: Vec<(f64, String)> =
        span.captures_iter(&t).map(|c| (c[1].parse().unwrap_or(0.0), c[2].to_string())).collect();
    let rest = span.replace_all(&t, "").replace("and", "").replace(',', "");
    if parts.is_empty() || !rest.trim().is_empty() {
        return err(format!("can't read '{text}' as a length of time (try 30m, 2h, 1h30m)"));
    }
    let mut total = 0.0;
    for (n, u) in parts {
        let Some(s) = unit(&u) else { return err(format!("unknown unit '{u}'")) };
        total += n * s as f64;
    }
    if total <= 0.0 {
        return err("must be longer than zero");
    }
    Ok(total as i64)
}

/// A wall-clock time in `tz` as an instant. A time in a DST gap reads with the offset from before the gap
/// (2:30 on spring-forward day becomes 3:30), and an ambiguous one takes the first, as Python's zoneinfo does.
pub fn localize(naive: NaiveDateTime, tz: Tz) -> DateTime<Utc> {
    match tz.from_local_datetime(&naive) {
        chrono::LocalResult::Single(t) => t.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(a, _) => a.with_timezone(&Utc),
        chrono::LocalResult::None => {
            let before = tz.offset_from_utc_datetime(&(naive - Duration::days(1))).fix();
            Utc.from_utc_datetime(&(naive - Duration::seconds(before.local_minus_utc() as i64)))
        }
    }
}

fn date(y: i32, m: u32, d: u32, raw: &str) -> Result<NaiveDate, WhenError> {
    NaiveDate::from_ymd_opt(y, m, d).ok_or_else(|| WhenError(format!("'{raw}' isn't a real date")))
}

fn day_num(tok: &str) -> Option<u32> {
    re!(r"^(\d{1,2})(st|nd|rd|th)?$").captures(tok).and_then(|c| c[1].parse().ok())
}

/// The regexes are compiled once (a `OnceLock` each), not per loop turn.
#[allow(clippy::regex_creation_in_loops)]
pub fn parse_when(text: &str, tz: Tz, now: Option<DateTime<Utc>>) -> Result<DateTime<Utc>, WhenError> {
    let now_utc = now.unwrap_or_else(Utc::now);
    let now = now_utc.with_timezone(&tz);
    let raw = text;
    let squashed = text.trim().to_lowercase().replace(',', " ");
    let text = re!(r"\s+").replace_all(&squashed, " ").trim().to_string();
    if text.is_empty() {
        return err("say when, e.g. `friday 8pm`, `tomorrow 18:30`, `nov 20 7pm` or `in 2h`");
    }
    if text == "now" {
        return Ok(now_utc.with_nanosecond(0).unwrap_or(now_utc));
    }
    if let Some(c) = re!(r"^in\s+(.+)$").captures(&text) {
        let t = now_utc + Duration::seconds(parse_span(&c[1])?);
        return Ok(t.with_second(0).and_then(|t| t.with_nanosecond(0)).unwrap_or(t));
    }
    let glued =
        re!(r"(\d)\s+(am|pm|a\.m\.|p\.m\.)\b").replace_all(&text, "$1$2").replace("a.m.", "am").replace("p.m.", "pm");
    let toks: Vec<&str> = glued.split(' ').filter(|t| !["at", "on", "the", "@", "this"].contains(t)).collect();
    let today = now.date_naive();
    let mut day: Option<NaiveDate> = None;
    let mut clock: Option<(u32, u32)> = None;
    let mut year_given = false;
    let mut next = false;
    let mut i = 0;
    while i < toks.len() {
        let tok = toks[i];
        if tok == "next" {
            next = true;
        } else if tok == "today" {
            day = Some(today);
        } else if tok == "tonight" {
            day = Some(today);
            clock = clock.or(Some((20, 0)));
        } else if tok == "tomorrow" || tok == "tmrw" {
            day = Some(today + Duration::days(1));
        } else if let Some(c) = match tok {
            "morning" => Some((9, 0)),
            "afternoon" => Some((15, 0)),
            "evening" => Some((19, 0)),
            _ => None,
        } {
            clock = clock.or(Some(c));
        } else if let Some(wd) = weekday(tok) {
            let mut ahead = (wd as i64 - now.weekday().num_days_from_monday() as i64).rem_euclid(7);
            if next && ahead == 0 {
                ahead = 7;
            }
            day = Some(today + Duration::days(ahead));
        } else if let Some(c) = re!(r"^(\d{4})-(\d{1,2})-(\d{1,2})(?:t(\d{1,2}):(\d{2}))?$").captures(tok) {
            if let (Some(h), Some(m)) = (c.get(4), c.get(5)) {
                clock = Some((h.as_str().parse().unwrap_or(0), m.as_str().parse().unwrap_or(0)));
            }
            day = Some(date(c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0), raw)?);
            year_given = true;
        } else if let Some(c) = re!(r"^(\d{1,2})/(\d{1,2})(?:/(\d{2,4}))?$").captures(tok) {
            let year = match c.get(3) {
                Some(y) => y.as_str().parse::<i32>().unwrap_or(0) + if y.as_str().len() == 2 { 2000 } else { 0 },
                None => now.year(),
            };
            day = Some(date(year, c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0), raw)?);
            year_given = c.get(3).is_some();
        } else if let Some(m) = month(tok) {
            let mut d = None;
            if i + 1 < toks.len() && day_num(toks[i + 1]).is_some() {
                d = day_num(toks[i + 1]);
                i += 1;
            } else if i > 0 && day.is_none() && day_num(toks[i - 1]).is_some() {
                d = day_num(toks[i - 1]);
                if clock == clock_of(toks[i - 1]) {
                    clock = None;
                }
            }
            let Some(d) = d else { return err(format!("which day of {tok}? e.g. `{tok} 20 7pm`")) };
            let mut year = now.year();
            if i + 1 < toks.len() && re!(r"^\d{4}$").is_match(toks[i + 1]) {
                year = toks[i + 1].parse().unwrap_or(year);
                year_given = true;
                i += 1;
            }
            day = Some(date(year, m, d, raw)?);
        } else if re!(r"^\d{1,2}(st|nd|rd|th)$").is_match(tok) {
            // handled by the month that follows ("20th nov")
        } else if let Some(c) = clock_of(tok) {
            // a bare number right before a month name is a day, not a time ("20 nov")
            let before_month = i + 1 < toks.len() && month(toks[i + 1]).is_some() && re!(r"^\d{1,2}$").is_match(tok);
            if !before_month {
                clock = Some(c);
            }
        } else {
            return err(format!(
                "I don't understand '{tok}' in '{raw}'. Try `friday 8pm`, `tomorrow 18:30`, `nov 20 7pm`, `2026-11-20 20:00` or `in 2h`."
            ));
        }
        i += 1;
    }
    if day.is_none() && clock.is_none() {
        return err(format!("can't find a date or time in '{raw}'"));
    }
    let day = match day {
        Some(d) => d,
        None => {
            let (h, m) = clock.unwrap_or((12, 0));
            if (h, m) <= (now.hour(), now.minute()) {
                today + Duration::days(1) // "8pm" after 8pm means tomorrow
            } else {
                today
            }
        }
    };
    let (h, m) = clock.unwrap_or((12, 0)); // a date alone means midday
    let mut naive =
        day.and_time(NaiveTime::from_hms_opt(h, m, 0).ok_or_else(|| WhenError(format!("'{raw}' isn't a real time")))?);
    let mut when = localize(naive, tz);
    if when < now_utc - Duration::minutes(1) {
        if !year_given && day.year() == now.year() && (day.month(), day.day()) < (now.month(), now.day()) {
            if let Some(n) = naive.with_year(now.year() + 1) {
                naive = n; // "jan 3" in December means next year
            }
            when = localize(naive, tz);
        } else if day == today && toks.iter().any(|t| weekday(t).is_some()) {
            when = localize(naive + Duration::days(7), tz); // "friday 8pm" late on a Friday means next week
        }
    }
    Ok(when)
}

/// The next start of a repeating event, keeping the same local wall-clock time across DST changes.
pub fn next_occurrence(start: DateTime<Utc>, repeat: &str, tz: Tz) -> Result<DateTime<Utc>, WhenError> {
    let naive = start.with_timezone(&tz).naive_local();
    let next = match repeat {
        "daily" => naive + Duration::days(1),
        "weekly" => naive + Duration::days(7),
        "biweekly" => naive + Duration::days(14),
        "monthly" => {
            let (y, m) = if naive.month() == 12 { (naive.year() + 1, 1) } else { (naive.year(), naive.month() + 1) };
            let last = days_in_month(y, m);
            NaiveDate::from_ymd_opt(y, m, naive.day().min(last)).unwrap_or(naive.date()).and_time(naive.time())
        }
        _ => return err(format!("'{repeat}' doesn't repeat")),
    };
    Ok(localize(next, tz))
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    NaiveDate::from_ymd_opt(ny, nm, 1).and_then(|d| d.pred_opt()).map(|d| d.day()).unwrap_or(28)
}

pub fn clock12(h: u32, m: u32) -> String {
    format!("{}:{m:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "AM" } else { "PM" })
}

/// `Fri, Nov 20 · 8:00 PM – 10:00 PM EST` (the end shows its date only when it's another day).
pub fn fmt_when(start: DateTime<Utc>, end: Option<DateTime<Utc>>, tz: Tz) -> String {
    let s = start.with_timezone(&tz);
    let mut out = format!("{} {} · {}", s.format("%a, %b"), s.day(), clock12(s.hour(), s.minute()));
    if let Some(e) = end {
        let e = e.with_timezone(&tz);
        if e.date_naive() == s.date_naive() {
            out += &format!(" – {}", clock12(e.hour(), e.minute()));
        } else {
            out += &format!(" – {} {} · {}", e.format("%a, %b"), e.day(), clock12(e.hour(), e.minute()));
        }
    }
    format!("{out} {}", s.format("%Z"))
}

/// `in 3 days`, `in 2h 15m`, `5m ago`.
pub fn fmt_relative(when: DateTime<Utc>, now: Option<DateTime<Utc>>) -> String {
    let secs = (when - now.unwrap_or_else(Utc::now)).num_seconds();
    let (past, secs) = (secs < 0, secs.abs());
    let text = if secs < 60 {
        "under a minute".to_string()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        let (h, m) = (secs / 3600, (secs / 60) % 60);
        if m > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{h}h")
        }
    } else {
        let (d, rest) = (secs / 86400, secs % 86400);
        let extra = if d < 3 && rest >= 3600 { format!(" {}h", rest / 3600) } else { String::new() };
        format!("{d} day{}{extra}", if d != 1 { "s" } else { "" })
    };
    if past {
        format!("{text} ago")
    } else {
        format!("in {text}")
    }
}

pub fn fmt_span(seconds: i64) -> String {
    let (h, m) = (seconds / 3600, (seconds / 60) % 60);
    match (h, m) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

pub fn at(ts: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(ts, 0).single().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ny() -> Tz {
        zone("America/New_York").unwrap()
    }
    // Wednesday 2026-11-18 15:00 in New York (20:00 UTC)
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 18, 20, 0, 0).unwrap()
    }
    fn local(s: &str) -> String {
        parse_when(s, ny(), Some(now())).unwrap().with_timezone(&ny()).format("%Y-%m-%d %H:%M").to_string()
    }

    #[test]
    fn reads_what_people_type() {
        assert_eq!(local("friday 8pm"), "2026-11-20 20:00");
        assert_eq!(local("tomorrow at 18:30"), "2026-11-19 18:30");
        assert_eq!(local("nov 20 7:30pm"), "2026-11-20 19:30");
        assert_eq!(local("20th nov 7 pm"), "2026-11-20 19:00");
        assert_eq!(local("2026-12-01 09:15"), "2026-12-01 09:15");
        assert_eq!(local("12/24"), "2026-12-24 12:00");
        assert_eq!(local("tonight"), "2026-11-18 20:00");
        assert_eq!(local("noon"), "2026-11-19 12:00");
        assert_eq!(local("2pm"), "2026-11-19 14:00");
        assert_eq!(local("jan 3"), "2027-01-03 12:00");
        assert_eq!(local("wednesday 9am"), "2026-11-25 09:00");
        assert_eq!(local("next wednesday 5pm"), "2026-11-25 17:00");
        assert_eq!(parse_when("in 2h", ny(), Some(now())).unwrap(), now() + Duration::hours(2));
        assert!(parse_when("blorp", ny(), Some(now())).unwrap_err().0.contains("I don't understand 'blorp'"));
        assert!(parse_when("feb 30", ny(), Some(now())).is_err());
    }

    #[test]
    fn spans_and_formats() {
        assert_eq!(parse_span("1h30m").unwrap(), 5400);
        assert_eq!(parse_span("45").unwrap(), 2700);
        assert_eq!(parse_span("1.5 hours").unwrap(), 5400);
        assert!(parse_span("soon").is_err());
        let s = Utc.with_ymd_and_hms(2026, 11, 21, 1, 0, 0).unwrap();
        assert_eq!(fmt_when(s, Some(s + Duration::hours(2)), ny()), "Fri, Nov 20 · 8:00 PM – 10:00 PM EST");
        assert_eq!(fmt_relative(now() + Duration::minutes(135), Some(now())), "in 2h 15m");
        assert_eq!(fmt_relative(now() - Duration::minutes(5), Some(now())), "5m ago");
        assert_eq!(fmt_relative(now() + Duration::hours(50), Some(now())), "in 2 days 2h");
        assert_eq!(fmt_span(5400), "1h 30m");
    }

    #[test]
    fn repeats_keep_wall_clock() {
        // weekly across the November DST change keeps 8 PM local
        let s = localize(NaiveDate::from_ymd_opt(2026, 10, 30).unwrap().and_hms_opt(20, 0, 0).unwrap(), ny());
        let n = next_occurrence(s, "weekly", ny()).unwrap();
        assert_eq!(n.with_timezone(&ny()).format("%m-%d %H:%M").to_string(), "11-06 20:00");
        let j = localize(NaiveDate::from_ymd_opt(2027, 1, 31).unwrap().and_hms_opt(9, 0, 0).unwrap(), ny());
        assert_eq!(next_occurrence(j, "monthly", ny()).unwrap().with_timezone(&ny()).day(), 28);
        // spring-forward gap: 2:30 becomes 3:30
        let gap = localize(NaiveDate::from_ymd_opt(2027, 3, 14).unwrap().and_hms_opt(2, 30, 0).unwrap(), ny());
        assert_eq!(gap.with_timezone(&ny()).format("%H:%M").to_string(), "03:30");
    }
}
