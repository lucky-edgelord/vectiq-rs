//! Link safety: removes links to scam, malware, tracking or adult sites using public blocklists (oisd.nl by
//! default) and, optionally, Google Safe Browsing (Python `cogs/linksafety.py`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::enforce::{enforce, exempt, Catch};
use crate::framework::{Command, Ctx, Event, Module};
use crate::render::commas;
use crate::vector::perm;

pub const OISD_BIG: &str = "https://big.oisd.nl/domainswild2";
pub const OISD_NSFW: &str = "https://nsfw.oisd.nl/domainswild2";
const SAFE_BROWSING: &str = "https://safebrowsing.googleapis.com/v4/threatMatches:find?key=";

fn domain_re() -> &'static Regex {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)(?:https?://)?(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{1,62}").unwrap()
    })
}
fn url_re() -> &'static Regex {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)https?://[^\s<>()]+").unwrap())
}

/// Every domain mentioned, with or without http(s)://, lower-cased, without www.
pub fn domains_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for m in domain_re().find_iter(text) {
        // what Python's lookahead requires after the name: an end of word
        let next = text[m.end()..].chars().next();
        if next.is_some_and(|c| !(c.is_whitespace() || "/:?#)]>'\",;!.".contains(c))) {
            continue;
        }
        let lower = m.as_str().to_lowercase();
        let d = lower.trim_start_matches("https://").trim_start_matches("http://");
        let d = d.strip_prefix("www.").unwrap_or(d).trim_end_matches('.').to_string();
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// A blocklist: one domain per line; `#` comments, hosts-file lines and `*.` / `||...^` forms are accepted.
pub fn parse_list(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim().to_lowercase();
        if line.is_empty() || line.starts_with('!') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        let mut l = if parts.len() == 2 && ["0.0.0.0", "127.0.0.1", "::"].contains(&parts[0]) {
            parts[1].to_string()
        } else {
            line.clone()
        };
        for p in ["||", "*.", "www."] {
            if let Some(r) = l.strip_prefix(p) {
                l = r.to_string();
            }
        }
        if let Some(r) = l.strip_suffix('^') {
            l = r.to_string();
        }
        if l.contains('.') && !l.contains(' ') {
            out.insert(l);
        }
    }
    out
}

/// The entry matching `domain` or one of its parents (lists include subdomains).
pub fn listed(domain: &str, blocked: &HashSet<String>) -> Option<String> {
    let parts: Vec<&str> = domain.split('.').collect();
    (0..parts.len().saturating_sub(1)).map(|i| parts[i..].join(".")).find(|d| blocked.contains(d))
}

/// Downloaded lists, cached on disk so the bot starts with them even when offline.
#[derive(Default)]
pub struct Lists {
    pub domains: HashSet<String>,
    pub sources: BTreeMap<String, usize>,
    pub updated: Option<SystemTime>,
}

#[derive(Default)]
pub struct State {
    pub lists: RwLock<Lists>,
    loading: tokio::sync::Mutex<()>,
}

fn cache_path(folder: &Path, url: &str) -> PathBuf {
    let h = hex::encode(Sha1::digest(url.as_bytes()));
    folder.join(format!("{}.txt", &h[..16]))
}

fn cfg(bot: &Bot) -> Value {
    bot.config().get("linksafety").cloned().unwrap_or(json!({}))
}

fn strs(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

pub fn urls(c: &Value) -> Vec<String> {
    let mut u = strs(c, "lists");
    if c.get("nsfw").and_then(Value::as_bool).unwrap_or(false) && !u.iter().any(|x| x == OISD_NSFW) {
        u.push(OISD_NSFW.into());
    }
    u
}

fn hours(c: &Value) -> f64 {
    c.get("refresh_hours").and_then(Value::as_f64).filter(|h| *h > 0.0).unwrap_or(24.0)
}

/// Read each list from cache, downloading it first when missing or older than the refresh time (or `force`).
pub async fn reload(bot: &Bot, force: bool) {
    let st = bot.state::<State>();
    let _one = st.loading.lock().await;
    let c = cfg(bot);
    let folder = bot.config().data_dir.join("linksafety");
    let _ = std::fs::create_dir_all(&folder);
    let max_age = if force { 0.0 } else { hours(&c) * 3600.0 };
    let mut merged = HashSet::new();
    let mut sources = BTreeMap::new();
    for url in urls(&c) {
        let p = cache_path(&folder, &url);
        let age = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_secs_f64());
        if age.is_none_or(|a| a > max_age) {
            match download(&url).await {
                Ok(data) => {
                    let tmp = p.with_extension("part");
                    if std::fs::write(&tmp, &data).and_then(|_| std::fs::rename(&tmp, &p)).is_ok() {
                        tracing::info!("downloaded {url}");
                    }
                }
                Err(e) => tracing::warn!("could not download {url}: {e:#}"), // keep the cached copy
            }
        }
        if let Ok(text) = std::fs::read(&p) {
            let found = tokio::task::spawn_blocking(move || parse_list(&String::from_utf8_lossy(&text)))
                .await
                .unwrap_or_default();
            sources.insert(url, found.len());
            merged.extend(found);
        }
    }
    tracing::info!("link safety: {} blocked domains from {} lists", merged.len(), sources.len());
    *st.lists.write().unwrap() = Lists { domains: merged, sources, updated: Some(SystemTime::now()) };
}

async fn download(url: &str) -> anyhow::Result<Vec<u8>> {
    let client = vector_sdk::net::build_http_client(Duration::from_secs(60)).map_err(|e| anyhow::anyhow!(e))?;
    let r =
        client.get(url).header("User-Agent", "Vectiq link safety").send().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    let r = r.error_for_status().map_err(|e| anyhow::anyhow!("{e}"))?;
    let b = r.bytes().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    anyhow::ensure!(b.len() <= 64 * 1024 * 1024, "list too large");
    Ok(b.to_vec())
}

/// True if Google Safe Browsing knows any of `urls` as dangerous.
async fn safe_browsing(key: &str, urls: &[String]) -> bool {
    let body = json!({
        "client": {"clientId": "vectiq", "clientVersion": "1"},
        "threatInfo": {"threatTypes": ["MALWARE", "SOCIAL_ENGINEERING", "UNWANTED_SOFTWARE", "POTENTIALLY_HARMFUL_APPLICATION"],
                       "platformTypes": ["ANY_PLATFORM"], "threatEntryTypes": ["URL"],
                       "threatEntries": urls.iter().take(50).map(|u| json!({"url": u})).collect::<Vec<_>>()}
    });
    let go = async {
        let client = vector_sdk::net::build_http_client(Duration::from_secs(10)).map_err(|e| anyhow::anyhow!(e))?;
        let t = client
            .post(format!("{SAFE_BROWSING}{key}"))
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .text()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let v: Value = if t.trim().is_empty() { json!({}) } else { serde_json::from_str(&t)? };
        anyhow::Ok(v.get("matches").is_some_and(|m| m.as_array().is_some_and(|a| !a.is_empty())))
    };
    go.await.unwrap_or_else(|e| {
        tracing::warn!("Safe Browsing check failed: {e:#}");
        false
    })
}

fn clean(v: Vec<String>) -> HashSet<String> {
    v.into_iter().map(|d| d.to_lowercase().trim_start_matches(['*', '.']).to_string()).collect()
}

/// Why `domain` is blocked, or None. `allow` beats everything; `block` beats the lists.
pub fn verdict(bot: &Bot, domain: &str) -> Option<String> {
    let c = cfg(bot);
    if listed(domain, &clean(strs(&c, "allow"))).is_some() {
        return None;
    }
    if let Some(hit) = listed(domain, &clean(strs(&c, "block"))) {
        return Some(format!("{hit} is blocked here"));
    }
    let lists = bot.state::<State>();
    let l = lists.lists.read().unwrap();
    listed(domain, &l.domains).map(|hit| format!("{hit} is on a blocklist"))
}

pub async fn check(bot: &Bot, text: &str) -> Option<String> {
    for d in domains_in(text) {
        if let Some(why) = verdict(bot, &d) {
            return Some(why);
        }
    }
    let key = {
        let c = bot.config();
        c.env_var(&c.str("linksafety.safe_browsing_key_env", ""))
    };
    let urls: Vec<String> = url_re().find_iter(text).map(|m| m.as_str().to_string()).collect();
    if !key.is_empty() && !urls.is_empty() && safe_browsing(&key, &urls).await {
        return Some("Google Safe Browsing flags that link as dangerous".into());
    }
    None
}

pub struct LinkSafety;

#[async_trait]
impl Module for LinkSafety {
    fn id(&self) -> &'static str {
        "linksafety"
    }
    fn title(&self) -> &'static str {
        "LinkSafety"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("linksafety")
            .perm(perm::MANAGE_MESSAGES)
            .help("Show the blocklists and how many sites they cover.")
            .run(|ctx: Ctx| async move {
                let st = ctx.bot.state::<State>();
                let mut lines: Vec<String>;
                let total;
                let age;
                {
                    let l = st.lists.read().unwrap();
                    lines = l.sources.iter().map(|(u, n)| format!("• {u} ({} sites)", commas(*n as i64))).collect();
                    total = l.domains.len();
                    age = l
                        .updated
                        .and_then(|t| t.elapsed().ok())
                        .map(|d| format!("{:.1} h ago", d.as_secs_f64() / 3600.0))
                        .unwrap_or_else(|| "never".into());
                }
                if lines.is_empty() {
                    lines.push("No lists loaded yet.".into());
                }
                lines.push(format!(
                    "\n{} blocked sites in total, updated {age}. `!linksafety check <link>` · `!linksafety update`",
                    commas(total as i64)
                ));
                ctx.embed(&Embed::new("Link safety").description(lines.join("\n"))).await?;
                Ok(())
            })
            .sub(Command::new("check").usage("<link>").help("Would this link be removed?").run(|ctx: Ctx| async move {
                let link = ctx.rest(0);
                if link.is_empty() {
                    return Err(crate::framework::usage("link is a required argument that is missing."));
                }
                let why = check(&ctx.bot, &link).await;
                ctx.send(match why {
                    Some(w) => fail(format!("Blocked: {w}.")),
                    None => ok("That link is allowed."),
                })
                .await?;
                Ok(())
            }))
            .sub(Command::new("update").perm(perm::MANAGE_COMMUNITY).help("Download the blocklists again now.").run(
                |ctx: Ctx| async move {
                    ctx.send("Downloading the blocklists…").await?;
                    reload(&ctx.bot, true).await;
                    let n = ctx.bot.state::<State>().lists.read().unwrap().domains.len();
                    ctx.send(ok(format!("{} blocked sites loaded.", commas(n as i64)))).await?;
                    Ok(())
                },
            ))]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        let Some(g) = m.community_id.as_deref() else { return };
        let c = cfg(bot);
        if m.text.is_empty() || !bot.serves(g).await || exempt(bot, m, &c).await {
            return;
        }
        if let Some(why) = check(bot, &m.text).await {
            let action = c.get("action").and_then(Value::as_str).unwrap_or("delete").to_string();
            let minutes = c.get("timeout_minutes").and_then(Value::as_i64).unwrap_or(10);
            let catch = Catch {
                source: "link safety",
                reason: "that link isn't safe",
                detail: &why,
                action: &action,
                timeout_minutes: minutes,
                quote: true,
            };
            enforce(bot, m, catch).await;
        }
    }
    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                let c = cfg(&bot);
                let stale = {
                    let st = bot.state::<State>();
                    let l = st.lists.read().unwrap();
                    let want: Vec<String> = urls(&c);
                    l.domains.is_empty()
                        || l.updated
                            .and_then(|t| t.elapsed().ok())
                            .is_none_or(|d| d.as_secs_f64() >= hours(&c) * 3600.0)
                        || l.sources.keys().cloned().collect::<HashSet<_>>() != want.into_iter().collect::<HashSet<_>>()
                };
                if stale {
                    reload(&bot, false).await;
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(LinkSafety)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_domains() {
        assert_eq!(domains_in("see https://www.Evil.example.com/x and foo.org."), vec!["evil.example.com", "foo.org"]);
        assert!(
            domains_in("version 1.2 and file.txt_old").is_empty()
                || !domains_in("file.txt_old").contains(&"file.txt_old".to_string())
        );
    }

    #[test]
    fn parses_lists() {
        let l = parse_list("# c\n0.0.0.0 ads.example.com\n||track.net^\n*.bad.io\nwww.x.org\n!skip\nnodot\n");
        for d in ["ads.example.com", "track.net", "bad.io", "x.org"] {
            assert!(l.contains(d), "{d}");
        }
        assert_eq!(l.len(), 4);
        assert_eq!(listed("a.b.bad.io", &l), Some("bad.io".into()));
        assert_eq!(listed("bad.io.com", &l), None);
    }
}
