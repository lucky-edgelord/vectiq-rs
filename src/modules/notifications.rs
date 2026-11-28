//! Stream & video alerts: post when a YouTube channel uploads, a Twitch channel goes live, or an RSS/Atom feed has
//! something new (Python `cogs/notifications.py`). Feeds come from config.yaml (`notifications.feeds`) and from
//! `!notify add`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use regex::Regex;
use serde_json::Value;

use crate::bot::Bot;
use crate::db::{i, s};
use crate::embed::{fail, ok, table, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::perm;

pub const KINDS: [&str; 3] = ["youtube", "twitch", "rss"];
const YT_FEED: &str = "https://www.youtube.com/feeds/videos.xml?channel_id=";
const ATOM: &str = "http://www.w3.org/2005/Atom";
const YT: &str = "http://www.youtube.com/xml/schemas/2015";

fn default_message(kind: &str) -> &'static str {
    match kind {
        "youtube" => "📺 **{author}** posted a new video: {title}\n{url}",
        "twitch" => "🔴 **{author}** is live on Twitch: {title}\n{url}",
        _ => "📰 **{author}**: {title}\n{url}",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub url: String,
    pub author: String,
}

#[derive(Clone, Debug)]
pub struct Feed {
    pub kind: String,
    pub source: String,
    pub channel_ref: String,
    pub guild_id: String,
    pub message: String,
    pub role: String,
    pub db_id: Option<i64>,
}

impl Feed {
    pub fn key(&self) -> String {
        format!("{}:{}:{}:{}", self.guild_id, self.kind, self.source.to_lowercase(), self.channel_ref)
    }
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name && c.tag_name().namespace().is_none())
}

fn a<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name && c.tag_name().namespace() == Some(ATOM))
}

fn token_form(cid: &str, secret: &str) -> String {
    form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", cid)
        .append_pair("client_secret", secret)
        .append_pair("grant_type", "client_credentials")
        .finish()
}

fn logins_query(chunk: &[String]) -> String {
    let mut q = form_urlencoded::Serializer::new(String::new());
    for u in chunk {
        q.append_pair("user_login", u);
    }
    q.finish()
}

fn text_of(n: Option<roxmltree::Node>) -> String {
    n.and_then(|n| n.text()).unwrap_or("").trim().to_string()
}

/// Items of an RSS 2.0 or Atom feed (YouTube's included), as the feed lists them.
pub fn parse_feed(xml: &str) -> anyhow::Result<Vec<Item>> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    let mut items = vec![];
    let channel =
        if root.tag_name().name() == "rss" { child(root, "channel") } else { None }.or_else(|| child(root, "channel"));
    if root.tag_name().name() == "rss" || channel.is_some() {
        let Some(ch) = channel else { return Ok(items) };
        let author = text_of(child(ch, "title"));
        for it in ch.children().filter(|c| c.is_element() && c.tag_name().name() == "item") {
            let link = text_of(child(it, "link"));
            let guid = text_of(child(it, "guid"));
            let title = text_of(child(it, "title"));
            let id = [guid, link.clone(), title.clone()].into_iter().find(|x| !x.is_empty()).unwrap_or_default();
            items.push(Item { id, title, url: link, author: author.clone() });
        }
        return Ok(items);
    }
    let author_name = |n: roxmltree::Node| a(n, "author").map(|au| text_of(a(au, "name"))).unwrap_or_default();
    let feed_author = Some(author_name(root)).filter(|x| !x.is_empty()).unwrap_or_else(|| text_of(a(root, "title")));
    for e in root
        .children()
        .filter(|c| c.is_element() && c.tag_name().name() == "entry" && c.tag_name().namespace() == Some(ATOM))
    {
        let links: Vec<roxmltree::Node> = e
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "link" && c.tag_name().namespace() == Some(ATOM))
            .collect();
        let link = links
            .iter()
            .find(|l| l.attribute("rel") == Some("alternate"))
            .or(links.first())
            .and_then(|l| l.attribute("href"))
            .unwrap_or("")
            .to_string();
        let vid = text_of(
            e.children()
                .find(|c| c.is_element() && c.tag_name().name() == "videoId" && c.tag_name().namespace() == Some(YT)),
        );
        let id = [vid, text_of(a(e, "id")), link.clone()].into_iter().find(|x| !x.is_empty()).unwrap_or_default();
        let author = Some(author_name(e)).filter(|x| !x.is_empty()).unwrap_or_else(|| feed_author.clone());
        items.push(Item { id, title: text_of(a(e, "title")), url: link, author });
    }
    Ok(items)
}

async fn fetch(url: &str, headers: &[(&str, String)], form: Option<String>) -> anyhow::Result<Vec<u8>> {
    let client = vector_sdk::net::build_http_client(Duration::from_secs(20)).map_err(|e| anyhow::anyhow!(e))?;
    let mut req = match &form {
        Some(_) => client.post(url).header("Content-Type", "application/x-www-form-urlencoded"),
        None => client.get(url),
    }
    .header("User-Agent", "Vectiq notifications");
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    if let Some(f) = form {
        req = req.body(f);
    }
    let r =
        req.send().await.map_err(|e| anyhow::anyhow!("{e}"))?.error_for_status().map_err(|e| anyhow::anyhow!("{e}"))?;
    let b = r.bytes().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(b[..b.len().min(5 * 1024 * 1024)].to_vec())
}

fn yt_id(text: &str) -> Option<String> {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| Regex::new(r"\b(UC[\w-]{22})\b").unwrap()).captures(text).map(|c| c[1].to_string())
}

/// A channel id from an id, a /channel/ URL, or (by reading the page) an @handle or channel URL.
pub async fn youtube_channel_id(source: &str) -> Option<String> {
    if let Some(id) = yt_id(source) {
        return Some(id);
    }
    let s = source.trim();
    let url = if s.starts_with('@') {
        format!("https://www.youtube.com/{s}")
    } else if !s.starts_with("http") {
        format!("https://www.youtube.com/@{s}")
    } else {
        s.to_string()
    };
    let page =
        String::from_utf8_lossy(&fetch(&url, &[("Accept-Language", "en".into())], None).await.ok()?).into_owned();
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r#""(?:channelId|externalId)":"(UC[\w-]{22})"|youtube\.com/channel/(UC[\w-]{22})"#).unwrap()
    });
    r.captures(&page).and_then(|c| c.get(1).or(c.get(2))).map(|m| m.as_str().to_string())
}

#[derive(Default)]
struct State {
    token: Mutex<(String, Option<Instant>)>,
    yt_ids: Mutex<HashMap<String, String>>,
    last: Mutex<Option<Instant>>,
}

fn cfg(bot: &Bot) -> Value {
    bot.config().get("notifications").cloned().unwrap_or(Value::Null)
}

/// Who is live right now among `logins`, by login (Twitch Helix with an app access token).
async fn twitch_live(bot: &Bot, logins: &[String]) -> anyhow::Result<HashMap<String, Item>> {
    let (cid, secret) = {
        let c = bot.config();
        let id_env = c.str("notifications.twitch.client_id_env", "TWITCH_CLIENT_ID");
        let sec_env = c.str("notifications.twitch.client_secret_env", "TWITCH_CLIENT_SECRET");
        (c.env_var(&id_env), c.env_var(&sec_env))
    };
    anyhow::ensure!(
        !cid.is_empty() && !secret.is_empty(),
        "Twitch alerts need TWITCH_CLIENT_ID and TWITCH_CLIENT_SECRET in .env"
    );
    let st = bot.state::<State>();
    let cached = st.token.lock().unwrap().clone();
    let token = match cached {
        (t, Some(exp)) if !t.is_empty() && Instant::now() + Duration::from_secs(60) < exp => t,
        _ => {
            let form = token_form(&cid, &secret);
            let v: Value = serde_json::from_slice(&fetch("https://id.twitch.tv/oauth2/token", &[], Some(form)).await?)?;
            let t = v["access_token"].as_str().unwrap_or_default().to_string();
            let secs = v["expires_in"].as_f64().unwrap_or(3600.0);
            *st.token.lock().unwrap() = (t.clone(), Some(Instant::now() + Duration::from_secs_f64(secs)));
            t
        }
    };
    let mut out = HashMap::new();
    for chunk in logins.chunks(100) {
        let url = format!("https://api.twitch.tv/helix/streams?{}", logins_query(chunk));
        let data: Value = serde_json::from_slice(
            &fetch(&url, &[("Client-Id", cid.clone()), ("Authorization", format!("Bearer {token}"))], None).await?,
        )?;
        for s in data["data"].as_array().cloned().unwrap_or_default() {
            let login = s["user_login"].as_str().unwrap_or("").to_lowercase();
            let item = Item {
                id: s["id"].as_str().map(String::from).unwrap_or_else(|| s["id"].to_string()),
                title: s["title"].as_str().unwrap_or("").into(),
                url: format!("https://twitch.tv/{login}"),
                author: s["user_name"].as_str().map(String::from).unwrap_or_else(|| login.clone()),
            };
            out.insert(login, item);
        }
    }
    Ok(out)
}

/// Every feed: config.yaml's, for each community it applies to, then the ones added with `!notify add`.
pub async fn feeds(bot: &Bot) -> Vec<Feed> {
    let mut out = vec![];
    let listed = cfg(bot).get("feeds").and_then(Value::as_array).cloned().unwrap_or_default();
    for f in listed {
        let kind = f["type"].as_str().unwrap_or("").to_lowercase();
        let source = f["source"].as_str().map(String::from).unwrap_or_else(|| {
            if f["source"].is_null() {
                String::new()
            } else {
                f["source"].to_string()
            }
        });
        if !KINDS.contains(&kind.as_str()) || source.is_empty() {
            continue;
        }
        let want = f["community"].as_str().unwrap_or("").to_lowercase();
        for g in bot.vector.communities().await {
            if !bot.serves(&g).await {
                continue;
            }
            if !want.is_empty()
                && want != g.to_lowercase()
                && want != bot.vector.community_name(&g).await.to_lowercase()
            {
                continue;
            }
            let get = |k: &str| f[k].as_str().unwrap_or("").to_string();
            out.push(Feed {
                kind: kind.clone(),
                source: source.clone(),
                channel_ref: get("channel"),
                guild_id: g,
                message: get("message"),
                role: get("role"),
                db_id: None,
            });
        }
    }
    for r in bot.stores.notify.feeds(None).await.unwrap_or_default() {
        out.push(Feed {
            kind: s(&r, "kind"),
            source: s(&r, "source"),
            channel_ref: s(&r, "channel_id"),
            guild_id: s(&r, "guild_id"),
            message: s(&r, "message"),
            role: s(&r, "role"),
            db_id: Some(i(&r, "id")),
        });
    }
    out
}

async fn items(bot: &Bot, f: &Feed, live: &HashMap<String, Item>) -> anyhow::Result<Vec<Item>> {
    if f.kind == "twitch" {
        return Ok(live.get(f.source.to_lowercase().trim_start_matches('@')).cloned().into_iter().collect());
    }
    let url = if f.kind == "youtube" {
        let known = bot.state::<State>().yt_ids.lock().unwrap().get(&f.source).cloned();
        let id = match known {
            Some(id) => id,
            None => youtube_channel_id(&f.source)
                .await
                .ok_or_else(|| anyhow::anyhow!("couldn't find the YouTube channel {}", f.source))?,
        };
        bot.state::<State>().yt_ids.lock().unwrap().insert(f.source.clone(), id.clone());
        format!("{YT_FEED}{id}")
    } else {
        f.source.clone()
    };
    parse_feed(&String::from_utf8_lossy(&fetch(&url, &[], None).await?))
}

/// Look at every feed once and post what is new. Returns how many posts were made.
pub async fn check(bot: &Bot, only: Option<Vec<Feed>>) -> usize {
    let all = match only {
        Some(f) => f,
        None => feeds(bot).await,
    };
    let mut logins: Vec<String> = all
        .iter()
        .filter(|f| f.kind == "twitch")
        .map(|f| f.source.to_lowercase().trim_start_matches('@').to_string())
        .collect();
    logins.sort();
    logins.dedup();
    let mut live = HashMap::new();
    if !logins.is_empty() {
        match twitch_live(bot, &logins).await {
            Ok(l) => live = l,
            Err(e) => tracing::warn!("twitch: {e:#}"),
        }
    }
    let max = cfg(bot).get("max_per_check").and_then(Value::as_i64).unwrap_or(3).max(0) as usize;
    let mut posted = 0;
    for f in &all {
        let got = match items(bot, f, &live).await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("{} {}: {e:#}", f.kind, f.source); // one broken feed must not stop the others
                continue;
            }
        };
        let key = f.key();
        let seen = bot.stores.notify.seen(&key).await.unwrap_or_default();
        let fresh: Vec<&Item> = got.iter().filter(|x| !x.id.is_empty() && !seen.contains(&x.id)).collect();
        if seen.is_empty() && f.kind != "twitch" {
            // first look: remember, don't post
            let mut ids: Vec<String> = got.iter().map(|x| x.id.clone()).collect();
            if ids.is_empty() {
                ids.push("-".into());
            }
            let _ = bot.stores.notify.mark(&key, &ids).await;
            continue;
        }
        for item in fresh.iter().take(max).rev() {
            if post(bot, f, item).await {
                posted += 1;
            }
        }
        let mut ids: Vec<String> = fresh.iter().map(|x| x.id.clone()).collect();
        if ids.is_empty() && seen.is_empty() {
            ids.push("-".into());
        }
        let _ = bot.stores.notify.mark(&key, &ids).await;
    }
    posted
}

pub fn fill(template: &str, item: &Item, f: &Feed) -> String {
    let author = if item.author.is_empty() { f.source.as_str() } else { item.author.as_str() };
    template
        .replace("{title}", &item.title)
        .replace("{url}", &item.url)
        .replace("{author}", author)
        .replace("{kind}", &f.kind)
}

async fn post(bot: &Bot, f: &Feed, item: &Item) -> bool {
    let fallback = bot.config().str("notifications.channel", "announcements");
    let reference = if f.channel_ref.is_empty() { fallback } else { f.channel_ref.clone() };
    let Some(ch) = bot.find_channel(&f.guild_id, &reference).await else {
        tracing::warn!("notifications: no channel '{}' in {}", f.channel_ref, f.guild_id);
        return false;
    };
    let template = if !f.message.is_empty() {
        f.message.clone()
    } else {
        bot.config()
            .get(&format!("notifications.messages.{}", f.kind))
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| default_message(&f.kind).into())
    };
    let mut text = fill(&template, item, f);
    if !f.role.is_empty() {
        if let Some(r) = bot.find_role(&f.guild_id, &f.role).await {
            text = format!("@{} {text}", r.name);
        }
    }
    if bot.vector.send(&ch.id, &text).await.is_err() {
        return false;
    }
    bot.emit(&f.guild_id, "notifications", &format!("{}: {}", f.kind, item.author), &item.title);
    true
}

pub struct Notifications;

#[async_trait]
impl Module for Notifications {
    fn id(&self) -> &'static str {
        "notifications"
    }
    fn title(&self) -> &'static str {
        "Notifications"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("notify")
            .alias("alerts")
            .guild_only()
            .perm(perm::MANAGE_COMMUNITY)
            .help("List the alerts in this community.")
            .run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let mine: Vec<Feed> = feeds(&ctx.bot).await.into_iter().filter(|f| f.guild_id == g).collect();
                if mine.is_empty() {
                    ctx.send("No alerts yet. `!notify add youtube <channel link or @handle> [#channel]`, `!notify add twitch <name> [#channel]`, `!notify add rss <feed link> [#channel]`.").await?;
                    return Ok(());
                }
                let mut rows = vec![];
                for f in &mine {
                    let found = if f.channel_ref.is_empty() { None } else { ctx.bot.find_channel(&g, &f.channel_ref).await };
                    let where_ = found.map(|c| format!("#{}", c.name)).unwrap_or_else(|| if f.channel_ref.is_empty() { "default".into() } else { f.channel_ref.clone() });
                    rows.push(vec![f.db_id.map(|x| x.to_string()).unwrap_or_else(|| "yaml".into()), f.kind.clone(), f.source.chars().take(40).collect(), where_]);
                }
                let body = table(&rows, Some(&["#", "type", "source", "channel"])) + "\n`!notify remove <#>` · `!notify check`";
                ctx.embed(&Embed::new("Alerts").description(body)).await?;
                Ok(())
            })
            .sub(Command::new("add").usage("<kind> <source> [channel] [role]").help("Add an alert: `!notify add youtube @handle #videos`, `!notify add twitch name #live @Viewers`.").run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let kind = ctx.need(0, "kind")?.to_lowercase();
                    let source = ctx.need(1, "source")?;
                    if !KINDS.contains(&kind.as_str()) {
                        ctx.send(fail(format!("Pick one of: {}.", KINDS.join(", ")))).await?;
                        return Ok(());
                    }
                    let channel = ctx.arg(2).unwrap_or("").to_string();
                    let ch = if channel.is_empty() {
                        let id = ctx.msg.chat_id.clone();
                        ctx.bot.vector.channels(&g).await.into_iter().find(|c| c.id == id).or(Some(crate::vector::ChannelInfo { id, name: String::new() }))
                    } else {
                        ctx.bot.find_channel(&g, &channel).await
                    };
                    let Some(ch) = ch else {
                        ctx.send(fail(format!("I can't find a channel called {channel}."))).await?;
                        return Ok(());
                    };
                    if kind == "youtube" && youtube_channel_id(&source).await.is_none() {
                        ctx.send(fail("I couldn't find that YouTube channel. Try its link or @handle.")).await?;
                        return Ok(());
                    }
                    let role = ctx.rest(3).trim_start_matches('@').to_string();
                    let src = source.trim_matches(['<', '>']).to_string();
                    let id = ctx.bot.stores.notify.add(&g, &kind, &src, &ch.id, "", &role, ctx.author()).await?;
                    let feed: Vec<Feed> = feeds(&ctx.bot).await.into_iter().filter(|f| f.db_id == Some(id)).collect();
                    check(&ctx.bot, Some(feed)).await; // remember what's already there so it isn't posted
                    ctx.send(ok(format!("Alert #{id} added. New {kind} posts will go to #{}.", ch.name))).await?;
                    Ok(())
                },
            ))
            .sub(Command::new("remove").usage("<feed_id>").help("Remove an alert.").run(|ctx: Ctx| async move {
                let id = ctx.int(0, "feed_id")?;
                let done = ctx.bot.stores.notify.remove(&ctx.gid()?, id).await?;
                ctx.send(if done { ok(format!("Alert #{id} removed.")) } else { fail(format!("No alert #{id} here.")) }).await?;
                Ok(())
            }))
            .sub(Command::new("check").help("Check every alert now.").run(|ctx: Ctx| async move {
                let g = ctx.gid()?;
                let mine: Vec<Feed> = feeds(&ctx.bot).await.into_iter().filter(|f| f.guild_id == g).collect();
                let n = check(&ctx.bot, Some(mine)).await;
                ctx.send(ok(format!("Checked. {n} new post(s)."))).await?;
                Ok(())
            }))]
    }
    async fn on_event(&self, _bot: &Arc<Bot>, _event: &Event) {}
    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let every =
                    cfg(&bot).get("check_minutes").and_then(Value::as_f64).filter(|m| *m > 0.0).unwrap_or(5.0).max(2.0)
                        * 60.0;
                let due = {
                    let st = bot.state::<State>();
                    let mut last = st.last.lock().unwrap();
                    let due = last.is_none_or(|l| l.elapsed().as_secs_f64() >= every);
                    if due {
                        *last = Some(Instant::now());
                    }
                    due
                };
                if due {
                    check(&bot, None).await;
                    let _ = bot.stores.notify.prune(90).await;
                }
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Notifications)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rss_and_atom() {
        let rss = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Blog</title>
            <item><title>Two</title><link>https://b.example/2</link><guid>g2</guid></item>
            <item><title>One</title><link>https://b.example/1</link></item></channel></rss>"#;
        let items = parse_feed(rss).unwrap();
        assert_eq!(
            items[0],
            Item { id: "g2".into(), title: "Two".into(), url: "https://b.example/2".into(), author: "Blog".into() }
        );
        assert_eq!(items[1].id, "https://b.example/1");
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:yt="http://www.youtube.com/xml/schemas/2015">
            <title>Chan</title><author><name>Creator</name></author>
            <entry><id>yt:video:abc</id><yt:videoId>abc</yt:videoId><title>New video</title>
            <link rel="alternate" href="https://www.youtube.com/watch?v=abc"/></entry></feed>"#;
        let a = parse_feed(atom).unwrap();
        assert_eq!(
            a,
            vec![Item {
                id: "abc".into(),
                title: "New video".into(),
                url: "https://www.youtube.com/watch?v=abc".into(),
                author: "Creator".into()
            }]
        );
        assert_eq!(
            yt_id("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"),
            Some("UCabcdefghijklmnopqrstuv".into())
        );
        let f = Feed {
            kind: "rss".into(),
            source: "src".into(),
            channel_ref: String::new(),
            guild_id: "g".into(),
            message: String::new(),
            role: String::new(),
            db_id: None,
        };
        assert_eq!(
            fill(default_message("rss"), &a[0], &f),
            "📰 **Creator**: New video\nhttps://www.youtube.com/watch?v=abc"
        );
    }
}
