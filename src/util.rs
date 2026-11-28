//! Small helpers shared by modules: durations, npubs, time.

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    crate::embed::chrono_now()
}

#[derive(Debug, PartialEq)]
pub struct DurationError(pub String);

impl std::fmt::Display for DurationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `90m`, `1h30m`, `2d` -> seconds. A bare number means minutes (as Python Vectiq).
pub fn parse_duration(text: &str) -> Result<i64, DurationError> {
    let t = text.trim().to_lowercase();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse::<i64>().map(|n| n * 60).map_err(|_| DurationError("that number is too big".into()));
    }
    let bad = || DurationError(format!("can't read '{t}' as a duration (try 30m, 2h, 1d12h)"));
    let mut total: i64 = 0;
    let mut num = String::new();
    let mut parts = 0;
    for c in t.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else if c.is_whitespace() {
            continue;
        } else {
            let unit = match c {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                'w' => 604800,
                _ => return Err(bad()),
            };
            if num.is_empty() {
                return Err(bad());
            }
            total = total.saturating_add(num.parse::<i64>().map_err(|_| bad())?.saturating_mul(unit));
            num.clear();
            parts += 1;
        }
    }
    if parts == 0 || !num.is_empty() {
        return Err(bad());
    }
    if total <= 0 {
        return Err(DurationError("duration must be positive".into()));
    }
    Ok(total)
}

/// `59s`, `1h30m`, `2d5h`: two units at most, like Python Vectiq.
pub fn format_duration(seconds: i64) -> String {
    let mut s = seconds.max(0);
    if s < 60 {
        return format!("{s}s");
    }
    let mut out = Vec::new();
    for (name, size) in [("d", 86400), ("h", 3600), ("m", 60)] {
        let n = s / size;
        s %= size;
        if n > 0 {
            out.push(format!("{n}{name}"));
        }
    }
    let joined: String = out.into_iter().take(2).collect();
    if joined.is_empty() {
        "0m".into()
    } else {
        joined
    }
}

/// The first `npub1…` in `text` (with or without a `nostr:` prefix), like the Python SDK's converter.
pub fn find_npub(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(pos) = text[i..].find("npub1") {
        let start = i + pos;
        let body = &bytes[start + 5..];
        let n = body.iter().take_while(|b| b.is_ascii_digit() || b.is_ascii_lowercase()).count();
        if n >= 58 {
            return Some(text[start..start + 63].to_string());
        }
        i = start + 5;
    }
    None
}

/// How a mention of someone is written in a Vector message.
pub fn mention(npub: &str) -> String {
    format!("nostr:{npub}")
}

/// Lower-case letters and digits only, for loose name matching (`🛡┊mod-log` ~ `modlog`).
pub fn alnum(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_like_python() {
        assert_eq!(parse_duration("30"), Ok(1800));
        assert_eq!(parse_duration("90m"), Ok(5400));
        assert_eq!(parse_duration("1h30m"), Ok(5400));
        assert_eq!(parse_duration("1d 12h"), Ok(129600));
        assert_eq!(parse_duration("2W"), Ok(1209600));
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("5x").is_err());
        assert!(parse_duration("h").is_err());
        assert!(parse_duration("0m").unwrap_err().0.contains("positive"));
        assert_eq!(format_duration(42), "42s");
        assert_eq!(format_duration(5400), "1h30m");
        assert_eq!(format_duration(2 * 86400 + 5 * 3600 + 7 * 60), "2d5h");
        assert_eq!(format_duration(3600), "1h");
    }

    #[test]
    fn npubs_are_found_in_mentions() {
        let n = format!("npub1{}", "q".repeat(58));
        assert_eq!(find_npub(&format!("hey nostr:{n} you")), Some(n.clone()));
        assert_eq!(find_npub(&n), Some(n.clone()));
        assert_eq!(find_npub("npub1short"), None);
        assert_eq!(alnum("🛡┊Mod-Log"), "modlog");
    }
}
