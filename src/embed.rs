//! Embeds rendered as Vector markdown, exactly like the Python SDK's `Embed.to_markdown`, so replies look the same
//! from either bot: a quoted block with a mint title, fields (inline ones share a table row, three at most), then
//! the footer and timestamp in a quote of their own.

pub const VECTOR_ACCENT: &str = "#59fcb3";

#[derive(Clone, Debug, Default)]
pub struct Field {
    pub name: String,
    pub value: String,
    pub inline: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Embed {
    pub title: String,
    pub url: Option<String>,
    pub description: String,
    pub author: Option<(String, Option<String>)>,
    pub fields: Vec<Field>,
    pub footer: String,
    pub timestamp: Option<i64>,
    pub images: Vec<String>,
}

fn link(text: &str, url: Option<&str>) -> String {
    match url {
        Some(u) if !u.is_empty() => format!("[{text}](<{u}>)"),
        _ => text.to_string(),
    }
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', "<br>")
}

fn quote(lines: &[String]) -> String {
    lines.iter().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect::<Vec<_>>().join("\n")
}

impl Embed {
    pub fn new(title: impl Into<String>) -> Self {
        Embed { title: title.into(), ..Default::default() }
    }
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = d.into();
        self
    }
    pub fn field(mut self, name: impl Into<String>, value: impl Into<String>, inline: bool) -> Self {
        self.fields.push(Field { name: name.into(), value: value.into(), inline });
        self
    }
    pub fn footer(mut self, f: impl Into<String>) -> Self {
        self.footer = f.into();
        self
    }
    pub fn timestamp(mut self, unix: i64) -> Self {
        self.timestamp = Some(unix);
        self
    }
    pub fn now(self) -> Self {
        self.timestamp(chrono_now())
    }
    pub fn url(mut self, u: impl Into<String>) -> Self {
        self.url = Some(u.into());
        self
    }
    pub fn author(mut self, name: impl Into<String>, url: Option<String>) -> Self {
        self.author = Some((name.into(), url));
        self
    }
    pub fn image(mut self, url: impl Into<String>) -> Self {
        self.images.push(url.into());
        self
    }

    /// Everything above the footer (an attached picture goes between this and [`footer_markdown`](Self::footer_markdown)).
    pub fn body_markdown(&self) -> String {
        Embed { footer: String::new(), timestamp: None, ..self.clone() }.to_markdown()
    }

    /// Just the footer and timestamp, in their own quote ("" when there's neither).
    pub fn footer_markdown(&self) -> String {
        Embed { footer: self.footer.clone(), timestamp: self.timestamp, ..Default::default() }.to_markdown()
    }

    pub fn to_markdown(&self) -> String {
        let paint = |t: String| format!("<color {VECTOR_ACCENT}>{t}</color>");
        let mut lines: Vec<String> = Vec::new();
        if let Some((name, url)) = &self.author {
            lines.push(format!("-# {}", link(name, url.as_deref())));
        }
        if !self.title.is_empty() {
            lines.push(format!("### {}", paint(format!("**{}**", link(&self.title, self.url.as_deref())))));
        }
        if !self.description.is_empty() {
            lines.extend(self.description.split('\n').map(String::from));
        }
        let mut rows: Vec<Vec<&Field>> = Vec::new();
        for f in &self.fields {
            match rows.last_mut() {
                Some(row) if f.inline && row.last().is_some_and(|l| l.inline) && row.len() < 3 => row.push(f),
                _ => rows.push(vec![f]),
            }
        }
        for row in rows {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            if row.len() == 1 {
                lines.push(format!("**{}**", row[0].name));
                lines.extend(row[0].value.split('\n').map(String::from));
            } else {
                lines.push(format!("| {} |", row.iter().map(|f| cell(&f.name)).collect::<Vec<_>>().join(" | ")));
                lines.push(format!("|{}", "---|".repeat(row.len())));
                lines.push(format!("| {} |", row.iter().map(|f| cell(&f.value)).collect::<Vec<_>>().join(" | ")));
            }
        }
        let mut footer_bits = Vec::new();
        if !self.footer.is_empty() {
            footer_bits.push(self.footer.clone());
        }
        if let Some(ts) = self.timestamp {
            footer_bits.push(format!("<t:{ts}:f>"));
        }
        let mut blocks = Vec::new();
        if !lines.is_empty() {
            blocks.push(quote(&lines));
        }
        blocks.extend(self.images.iter().cloned());
        if !footer_bits.is_empty() {
            blocks.push(quote(&[format!("-# {}", footer_bits.join(" • "))]));
        }
        blocks.join("\n\n")
    }
}

pub fn chrono_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `✅ text`, the house style for a success line.
pub fn ok(text: impl AsRef<str>) -> String {
    format!("✅ {}", text.as_ref())
}

/// `❌ text`, the house style for a refusal or error.
pub fn fail(text: impl AsRef<str>) -> String {
    format!("❌ {}", text.as_ref())
}

/// `npub1abcdefg…`: short enough to read, long enough to tell apart (as Python's `short`).
pub fn short(id: &str) -> String {
    if id.chars().count() <= 14 {
        id.to_string()
    } else {
        format!("{}…", id.chars().take(12).collect::<String>())
    }
}

/// A plain-text table in a code block, padded column by column (as Python's `table`).
pub fn table(rows: &[Vec<String>], header: Option<&[&str]>) -> String {
    let mut data: Vec<Vec<String>> = Vec::new();
    if let Some(h) = header {
        data.push(h.iter().map(|s| s.to_string()).collect());
    }
    data.extend(rows.iter().cloned());
    if data.is_empty() {
        return String::new();
    }
    let cols = data[0].len();
    let widths: Vec<usize> =
        (0..cols).map(|i| data.iter().map(|r| r.get(i).map_or(0, |c| c.chars().count())).max().unwrap_or(0)).collect();
    let pad = |r: &Vec<String>| {
        (0..cols)
            .map(|i| {
                let c = r.get(i).cloned().unwrap_or_default();
                format!("{c}{}", " ".repeat(widths[i].saturating_sub(c.chars().count())))
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut lines: Vec<String> = data.iter().map(pad).collect();
    if header.is_some() {
        lines.insert(1, widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("  "));
    }
    format!("```\n{}\n```", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_like_the_python_sdk() {
        let e = Embed::new("Ban appeal #2")
            .description("From npub1…")
            .field("What happened?", "I posted a link.", false)
            .field("Now", "0.1.0", true)
            .field("Newest", "17e917f", true)
            .footer("React ✅ to lift")
            .timestamp(1700000000);
        let md = e.to_markdown();
        assert_eq!(
            md,
            "> ### <color #59fcb3>**Ban appeal #2**</color>\n> From npub1…\n>\n> **What happened?**\n> I posted a link.\n>\n\
             > | Now | Newest |\n> |---|---|\n> | 0.1.0 | 17e917f |\n\n> -# React ✅ to lift • <t:1700000000:f>"
        );
    }

    #[test]
    fn inline_rows_hold_three_and_cells_are_escaped() {
        let mut e = Embed::new("");
        for i in 0..4 {
            e = e.field(format!("n{i}"), "a|b\nc", true);
        }
        let md = e.to_markdown();
        assert!(md.contains("| n0 | n1 | n2 |") && md.contains("> **n3**"));
        assert!(md.contains("a\\|b<br>c"));
    }

    #[test]
    fn helpers() {
        assert_eq!(short("npub1hdedmxu7dmpqq78q"), "npub1hdedmxu…");
        assert_eq!(short("abc"), "abc");
        assert_eq!(short("exactly14chars"), "exactly14chars");
        let t = table(&[vec!["ping".into(), "1".into()], vec!["ban".into(), "20".into()]], Some(&["cmd", "n"]));
        assert_eq!(t, "```\ncmd   n\n----  --\nping  1\nban   20\n```");
        assert_eq!(ok("done"), "✅ done");
        assert_eq!(fail("no"), "❌ no");
    }
}
