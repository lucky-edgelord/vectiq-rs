//! The event calendar: scheduled events with RSVPs, reminders, repeats, attendee roles, a month picture and
//! calendar files (Python `cogs/events.py`).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Datelike, NaiveDate, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::json;

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{CmdError, Command, Ctx, Event as Ev, Module};
use crate::ics::calendar_file;
use crate::render::calendar::{calendar_card, event_card, Banner, Slot};
use crate::stores::events::{Attendees, Change, Event, NewEvent};
use crate::util::{mention, now};
use crate::vector::{perm, ChannelInfo, Incoming};
use crate::when::{
    at, clock12, fmt_relative, fmt_span, fmt_when, localize, month as month_of, next_occurrence, parse_span,
    parse_when, zone, MONTH_NAMES, REPEATS,
};

pub const GOING: &str = "✅";
pub const MAYBE: &str = "🤔";
pub const NO: &str = "❌";
pub const TZ_KEY: &str = "events:timezone";
const SHOW_NAMES: usize = 15;
const MAX_IMAGE: u64 = 8_000_000;
const BANNER_FIELDS: [&str; 6] = ["title", "when", "length", "location", "repeat", "image"];
const FIELDS: [&str; 10] =
    ["title", "when", "length", "description", "location", "repeat", "remind", "capacity", "channel", "image"];
const ONLY: &str = "Events work inside a community.";

fn emoji_status(e: &str) -> Option<&'static str> {
    match e {
        GOING => Some("going"),
        MAYBE => Some("maybe"),
        NO => Some("no"),
        _ => None,
    }
}

/// `1h, 15m` -> [60, 15] (minutes before the start). `none` -> [].
pub fn parse_remind(text: &str) -> Result<Vec<i64>, String> {
    let t = text.trim().to_lowercase();
    if ["", "none", "off", "no"].contains(&t.as_str()) {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for part in t.split([',', ' ', '\t']).filter(|p| !p.is_empty()) {
        out.push((parse_span(part).map_err(|e| e.0)? / 60).max(1));
    }
    if out.iter().any(|m| *m > 60 * 24 * 14) {
        return Err("reminders can be at most 14 days before".into());
    }
    out.sort_unstable_by(|a, b| b.cmp(a));
    out.dedup();
    Ok(out)
}

/// Every (start, end) of `e` that touches [start, end). Repeating events are expanded forward.
pub fn occurrences(e: &Event, start: i64, end: i64, tz: Tz, limit: usize) -> Vec<(i64, i64)> {
    let length = e.ends_at - e.starts_at;
    let mut out = vec![];
    let mut s = e.start();
    for _ in 0..(if e.repeat != "none" { limit } else { 1 }) {
        let st = s.timestamp();
        if st >= end {
            break;
        }
        if st + length > start {
            out.push((st, st + length));
        }
        match next_occurrence(s, &e.repeat, tz) {
            Ok(n) if e.repeat != "none" => s = n,
            _ => break,
        }
    }
    out
}

#[derive(Default)]
struct Pending(Mutex<HashSet<i64>>);

pub async fn tz_name(bot: &Bot, gid: &str) -> String {
    let set = bot
        .stores
        .settings
        .get(gid, TZ_KEY)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default();
    if set.is_empty() {
        bot.config().str("events.timezone", "UTC")
    } else {
        set
    }
}

pub async fn tz(bot: &Bot, gid: &str) -> Tz {
    zone(&tz_name(bot, gid).await).unwrap_or(Tz::UTC)
}

fn ev_tz(e: &Event) -> Tz {
    zone(&e.tz).unwrap_or(Tz::UTC)
}

pub fn may_manage(bot: &Bot, gid: &str, npub: &str) -> bool {
    let v = &bot.vector;
    v.is_owner(gid, npub)
        || v.is_admin(gid, npub)
        || v.can(gid, npub, perm::MANAGE_MESSAGES)
        || v.can(gid, npub, perm::MANAGE_COMMUNITY)
}

fn may_create(bot: &Bot, gid: &str, npub: &str) -> bool {
    bot.config().str("events.who_can_create", "staff") == "everyone" || may_manage(bot, gid, npub)
}

fn may_edit(bot: &Bot, gid: &str, npub: &str, e: &Event) -> bool {
    may_manage(bot, gid, npub) || npub == e.creator_id
}

async fn names(bot: &Bot, gid: &str, ids: &[String]) -> String {
    if ids.is_empty() {
        return "-".into();
    }
    let members = bot.vector.members(gid).await;
    let shown: Vec<String> = ids
        .iter()
        .take(SHOW_NAMES)
        .map(|u| if members.contains(u) { mention(u) } else { format!("{}…", u.chars().take(12).collect::<String>()) })
        .collect();
    let more = ids.len().saturating_sub(SHOW_NAMES);
    shown.join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() }
}

pub async fn render(bot: &Bot, e: &Event, att: Option<Attendees>) -> anyhow::Result<Embed> {
    let tz = if e.tz.is_empty() { tz(bot, &e.guild_id).await } else { ev_tz(e) };
    let att = match att {
        Some(a) => a,
        None => bot.stores.events.attendees(e).await?,
    };
    let badge = match e.status.as_str() {
        "live" => " · 🔴 happening now",
        "ended" => " · ended",
        "cancelled" => " · ❌ cancelled",
        _ => "",
    };
    let mut when = fmt_when(e.start(), Some(e.end()), tz);
    if e.status == "scheduled" {
        when += &format!("\n{}", fmt_relative(e.start(), None));
    } else if e.status == "live" {
        when += &format!("\nends {}", fmt_relative(e.end(), None));
    }
    let mut card = Embed::new(format!("📅 {}{badge}", e.title)).description(&e.description).field("When", when, false);
    if !e.location.is_empty() {
        card = card.field("Where", &e.location, true);
    }
    if e.repeat != "none" {
        card = card.field("Repeats", &e.repeat, true);
    }
    let host = if bot.vector.members(&e.guild_id).await.contains(&e.creator_id) {
        mention(&e.creator_id)
    } else {
        format!("{}…", e.creator_id.chars().take(12).collect::<String>())
    };
    card = card.field("Host", host, true);
    let cap = if e.capacity > 0 { format!("/{}", e.capacity) } else { String::new() };
    card = card.field(
        format!("{GOING} Going ({}{cap})", att.going.len()),
        names(bot, &e.guild_id, &att.going).await,
        false,
    );
    if !att.waitlist.is_empty() {
        card = card.field(
            format!("⏳ Waitlist ({})", att.waitlist.len()),
            names(bot, &e.guild_id, &att.waitlist).await,
            false,
        );
    }
    card = card
        .field(format!("{MAYBE} Maybe ({})", att.maybe.len()), names(bot, &e.guild_id, &att.maybe).await, true)
        .field(format!("{NO} Can't go ({})", att.no.len()), att.no.len().to_string(), true);
    let tail =
        if e.open() { format!(" · react {GOING} going · {MAYBE} maybe · {NO} can't go") } else { String::new() };
    Ok(card.footer(format!("Event #{}{tail}", e.id)).timestamp(e.starts_at))
}

fn image_dir(bot: &Bot) -> PathBuf {
    bot.config().data_dir.join("event-images")
}

fn drop_files(bot: &Bot, id: i64) {
    if let Ok(rd) = std::fs::read_dir(image_dir(bot)) {
        for f in rd.flatten() {
            if f.file_name().to_string_lossy().starts_with(&format!("{id}.")) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

/// Keep a picture someone attached; it's posted above the event instead of the drawn banner.
async fn save_image(bot: &Bot, e: &Event, data: Vec<u8>, ext: &str) -> anyhow::Result<Event> {
    let dir = image_dir(bot);
    std::fs::create_dir_all(&dir)?;
    drop_files(bot, e.id);
    let name = format!("{}.{ext}", e.id);
    tokio::fs::write(dir.join(&name), data).await?;
    bot.stores.events.update(e.id, vec![Change::Text("image_path", name)]).await
}

async fn drop_image(bot: &Bot, e: &Event) -> anyhow::Result<Event> {
    drop_files(bot, e.id);
    bot.stores.events.update(e.id, vec![Change::Text("image_path", String::new())]).await
}

/// The picture shown with an event: the one attached, else the drawn banner. (bytes, filename)
async fn banner(bot: &Bot, e: &Event) -> Option<(Vec<u8>, String)> {
    if !e.image_path.is_empty() {
        let path = image_dir(bot).join(&e.image_path);
        if let Ok(b) = tokio::fs::read(&path).await {
            let ext = path.extension().map(|x| x.to_string_lossy().to_string()).unwrap_or_else(|| "png".into());
            return Some((b, format!("event-{}.{ext}", e.id)));
        }
    }
    if !bot.config().bool("events.banner_image", true) {
        return None;
    }
    let tz = ev_tz(e);
    let s = e.start().with_timezone(&tz);
    let day = format!("{} {} {}", s.format("%b"), s.day(), s.format("%a"));
    let full = fmt_when(e.start(), Some(e.end()), tz);
    let span = full.split_once(" · ").map(|x| x.1.to_string()).unwrap_or(full);
    let host = if bot.vector.members(&e.guild_id).await.contains(&e.creator_id) {
        bot.name_of(&e.creator_id).await
    } else {
        String::new()
    };
    let community = bot.vector.community_name(&e.guild_id).await;
    let (title, location, repeat, label) =
        (e.title.clone(), e.location.clone(), e.repeat.clone(), tz.name().to_string());
    let png = tokio::task::spawn_blocking(move || {
        event_card(&Banner {
            title: &title,
            day: &day,
            time_range: &span,
            location: &location,
            host: &host,
            community: &community,
            repeat: &repeat,
            tz_label: &label,
        })
    })
    .await
    .ok()?;
    match png {
        Ok(p) => Some((p, format!("event-{}.png", e.id))),
        Err(err) => {
            tracing::error!("event banner: {err:#}"); // the event still posts without a picture
            None
        }
    }
}

/// The first picture attached to a command message (bytes, extension).
async fn image_from(bot: &Bot, m: &Incoming) -> Result<Option<(Vec<u8>, String)>, String> {
    for f in &m.files {
        let name = f.name.to_lowercase();
        let ext = if f.extension.is_empty() {
            name.rsplit('.').next().unwrap_or("").to_string()
        } else {
            f.extension.trim_start_matches('.').to_lowercase()
        };
        let ext = match ext.as_str() {
            "png" | "gif" | "webp" => ext,
            "jpg" | "jpeg" => "jpg".into(),
            _ => continue,
        };
        if f.size > MAX_IMAGE {
            return Err("that picture is too big (8 MB max)".into());
        }
        return match bot.vector.download(f, &m.author).await {
            Ok(b) => Ok(Some((b, ext))),
            Err(e) => Err(format!("couldn't download that picture ({e})")),
        };
    }
    Ok(None)
}

/// `events.channel`: an exact name or id, else the first channel whose name contains it.
async fn default_channel(bot: &Bot, gid: &str, fallback: ChannelInfo) -> ChannelInfo {
    let reference = bot.config().str("events.channel", "announcements").trim().to_string();
    if reference.is_empty() {
        return fallback;
    }
    if let Some(c) = bot.find_channel(gid, &reference).await {
        return c;
    }
    let alnum = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let want = alnum(&reference);
    bot.vector
        .channels(gid)
        .await
        .into_iter()
        .find(|c| !want.is_empty() && alnum(&c.name).contains(&want))
        .unwrap_or(fallback)
}

fn unposted() -> Vec<Change> {
    vec![Change::Opt("message_id", None), Change::Opt("image_message_id", None), Change::Opt("footer_message_id", None)]
}

/// Three messages: the details, the picture, then the footer. The details are edited as people RSVP; the
/// reactions sit on the footer, right under the picture.
pub async fn post(bot: &Bot, e: &Event, channel: &str) -> anyhow::Result<Event> {
    let card = render(bot, e, None).await?;
    let body = bot.vector.send(channel, &card.body_markdown()).await?;
    let mut image = None;
    if let Some((bytes, name)) = banner(bot, e).await {
        match bot.vector.send_bytes(channel, bytes, &name, "").await {
            Ok(id) => image = Some(id),
            Err(err) => tracing::warn!("could not post the event picture: {err:#}"),
        }
    }
    let foot = bot.vector.send(channel, &card.footer_markdown()).await?;
    let e = bot
        .stores
        .events
        .update(
            e.id,
            vec![
                Change::Opt("message_id", Some(body)),
                Change::Opt("image_message_id", image),
                Change::Opt("footer_message_id", Some(foot.clone())),
                Change::Text("channel_id", channel.to_string()),
            ],
        )
        .await?;
    for em in [GOING, MAYBE, NO] {
        let _ = bot.vector.react(channel, &foot, em).await;
    }
    Ok(e)
}

/// Bring the event post up to date (edits it in place; reposts if it's gone).
pub async fn refresh(bot: &Bot, e: &Event) {
    let go = async {
        let Some(body) = &e.message_id else {
            if e.open() {
                post(bot, e, &e.channel_id).await?;
            }
            return anyhow::Ok(());
        };
        let card = render(bot, e, None).await?;
        if bot.vector.edit(&e.channel_id, body, &card.body_markdown()).await.is_err() {
            if e.open() {
                let fresh = bot.stores.events.update(e.id, unposted()).await?;
                post(bot, &fresh, &e.channel_id).await?;
            }
            return Ok(());
        }
        if let Some(f) = &e.footer_message_id {
            let _ = bot.vector.edit(&e.channel_id, f, &card.footer_markdown()).await;
        }
        Ok(())
    };
    if let Err(err) = go.await {
        tracing::warn!("could not update event #{}: {err:#}", e.id);
    }
}

/// Batch a burst of RSVPs into one edit.
fn refresh_soon(bot: &Arc<Bot>, id: i64) {
    if !bot.state::<Pending>().0.lock().unwrap().insert(id) {
        return;
    }
    let bot = bot.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        bot.state::<Pending>().0.lock().unwrap().remove(&id);
        if let Ok(Some(e)) = bot.stores.events.get(id).await {
            refresh(&bot, &e).await;
        }
    });
}

async fn delete_post(bot: &Bot, e: &Event) {
    for mid in [&e.message_id, &e.image_message_id, &e.footer_message_id].into_iter().flatten() {
        let _ = bot.vector.delete(&e.channel_id, mid).await;
    }
}

pub struct Spec<'a> {
    pub title: &'a str,
    pub start: i64,
    pub length: i64,
    pub description: &'a str,
    pub location: &'a str,
    pub repeat: &'a str,
    pub remind: Option<Vec<i64>>,
    pub capacity: i64,
    pub image: Option<(Vec<u8>, String)>,
}

/// Put an event on the calendar and post it. Shared with the dashboard.
pub async fn create(bot: &Bot, gid: &str, channel: &str, host: &str, s: Spec<'_>) -> Result<Event, String> {
    let title: String = s.title.trim().chars().take(120).collect();
    if title.is_empty() {
        return Err("give the event a title".into());
    }
    if s.start < now() - 60 {
        return Err("that time has already passed".into());
    }
    if !(60..=14 * 86400).contains(&s.length) {
        return Err("an event lasts between 1 minute and 14 days".into());
    }
    if !REPEATS.contains(&s.repeat) {
        return Err(format!("repeat must be one of: {}", REPEATS.join(", ")));
    }
    let max = bot.config().i64("events.max_per_community", 200);
    if max as usize <= bot.stores.events.upcoming(gid, 1000).await.map_err(|e| e.to_string())?.len() {
        return Err("this community has too many upcoming events".into());
    }
    let remind = s.remind.unwrap_or_else(|| {
        bot.config()
            .get("events.reminders")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
            .collect()
    });
    let tzname = tz_name(bot, gid).await;
    let mut role_id = String::new();
    if bot.config().bool("events.attendee_roles", false) {
        match bot.vector.create_role(gid, &format!("🎟 {title}").chars().take(90).collect::<String>()).await {
            Ok(r) => role_id = r.id,
            Err(e) => tracing::warn!("could not create an attendee role: {e:#}"), // the event still works without one
        }
    }
    let desc: String = s.description.chars().take(2000).collect();
    let loc: String = s.location.chars().take(200).collect();
    let mut e = bot
        .stores
        .events
        .create(NewEvent {
            guild_id: gid,
            channel_id: channel,
            creator_id: host,
            title: &title,
            starts_at: s.start,
            ends_at: s.start + s.length,
            tz: &tzname,
            description: &desc,
            location: &loc,
            repeat: s.repeat,
            remind,
            capacity: s.capacity.max(0),
            role_id: &role_id,
        })
        .await
        .map_err(|e| e.to_string())?;
    if let Some((data, ext)) = s.image {
        e = save_image(bot, &e, data, &ext).await.map_err(|e| e.to_string())?;
    }
    e = post(bot, &e, channel).await.map_err(|e| e.to_string())?;
    let t = tz(bot, gid).await;
    bot.emit(gid, "events", &format!("Event #{}: {title}", e.id), &fmt_when(e.start(), Some(e.end()), t));
    Ok(e)
}

/// Edit one thing about an event. `field` is one of FIELDS (or an alias).
pub async fn change(bot: &Bot, e: &Event, field: &str, value: &str) -> Result<Event, String> {
    let tz = ev_tz(e);
    let value = value.trim();
    let lower = field.to_lowercase();
    let field = match lower.as_str() {
        "name" => "title",
        "time" | "start" => "when",
        "duration" => "length",
        "desc" => "description",
        "where" | "place" => "location",
        "reminders" => "remind",
        "cap" | "limit" => "capacity",
        "picture" => "image",
        f => f,
    };
    let err = |e: anyhow::Error| e.to_string();
    let changes = match field {
        "title" => {
            if value.is_empty() {
                return Err("a title can't be empty".into());
            }
            vec![Change::Text("title", value.chars().take(120).collect())]
        }
        "when" => {
            let start = parse_when(value, tz, None).map_err(|e| e.0)?.timestamp();
            let status =
                if e.status == "live" || e.status == "ended" { "scheduled".to_string() } else { e.status.clone() };
            vec![
                Change::Int("starts_at", start),
                Change::Int("ends_at", start + (e.ends_at - e.starts_at)),
                Change::Text("status", status),
            ]
        }
        "length" => vec![Change::Int("ends_at", e.starts_at + parse_span(value).map_err(|e| e.0)?)],
        "description" => vec![Change::Text(
            "description",
            if value.eq_ignore_ascii_case("none") { String::new() } else { value.chars().take(2000).collect() },
        )],
        "location" => vec![Change::Text(
            "location",
            if value.eq_ignore_ascii_case("none") { String::new() } else { value.chars().take(200).collect() },
        )],
        "repeat" => {
            let v =
                value.to_lowercase().replace("every ", "").replace("fortnightly", "biweekly").replace("never", "none");
            let v = match v.as_str() {
                "day" => "daily".to_string(),
                "week" => "weekly".into(),
                "month" => "monthly".into(),
                "2 weeks" => "biweekly".into(),
                _ => v,
            };
            if !REPEATS.contains(&v.as_str()) {
                return Err(format!("repeat must be one of: {}", REPEATS.join(", ")));
            }
            vec![Change::Text("repeat", v)]
        }
        "remind" => vec![Change::Remind(parse_remind(value)?)],
        "capacity" => {
            let Ok(n) = value.parse::<i64>().map_err(|_| ()).and_then(|n| {
                if n >= 0 && value.chars().all(|c| c.is_ascii_digit()) {
                    Ok(n)
                } else {
                    Err(())
                }
            }) else {
                return Err("capacity is a number (0 = no limit)".into());
            };
            vec![Change::Int("capacity", n)]
        }
        "channel" => {
            let Some(ch) = bot.find_channel(&e.guild_id, value).await else {
                return Err(format!("no channel called '{value}'"));
            };
            delete_post(bot, e).await;
            let moved = bot
                .stores
                .events
                .update(e.id, vec![Change::Text("channel_id", ch.id.clone()), Change::Opt("message_id", None)])
                .await
                .map_err(err)?;
            return post(bot, &moved, &ch.id).await.map_err(err);
        }
        "image" => {
            if !["none", "default", "banner", "reset"].contains(&value.to_lowercase().as_str()) {
                return Err(
                    "attach a picture to the command, or say `image none` to go back to the drawn banner".into()
                );
            }
            drop_image(bot, e).await.map_err(err)?;
            vec![]
        }
        _ => return Err(format!("you can change: {}", FIELDS.join(", "))),
    };
    let e = bot.stores.events.update(e.id, changes).await.map_err(err)?;
    if BANNER_FIELDS.contains(&field) && e.open() {
        delete_post(bot, &e).await; // the picture shows these, so post afresh
        let fresh = bot.stores.events.update(e.id, unposted()).await.map_err(err)?;
        return post(bot, &fresh, &e.channel_id).await.map_err(err);
    }
    refresh(bot, &e).await;
    Ok(e)
}

pub async fn cancel(bot: &Bot, e: &Event, by: &str, reason: &str) -> anyhow::Result<Event> {
    let att = bot.stores.events.attendees(e).await?;
    let e = bot.stores.events.update(e.id, vec![Change::Text("status", "cancelled".into())]).await?;
    refresh(bot, &e).await;
    announce(bot, &e, &format!("❌ {} is cancelled", e.title), reason).await;
    let community = bot.vector.community_name(&e.guild_id).await;
    let tail = if reason.is_empty() { ".".to_string() } else { format!(": {reason}") };
    let all: Vec<String> = att.going.iter().chain(&att.waitlist).chain(&att.maybe).cloned().collect();
    dm(bot, &all, &format!("❌ **{}** in {community} has been cancelled{tail}", e.title)).await;
    drop_role(bot, &e, true).await;
    bot.emit(
        &e.guild_id,
        "events",
        &format!("Event #{} cancelled", e.id),
        &format!("{} · by {}", e.title, bot.name_of(by).await),
    );
    Ok(e)
}

pub async fn remove(bot: &Bot, e: &Event) -> anyhow::Result<()> {
    delete_post(bot, e).await;
    drop_files(bot, e.id);
    drop_role(bot, e, true).await;
    bot.stores.events.delete(e.id).await?;
    Ok(())
}

pub async fn set_rsvp(bot: &Arc<Bot>, e: &Event, uid: &str, status: Option<&str>) -> anyhow::Result<Attendees> {
    bot.stores.events.rsvp(e.id, uid, status).await?;
    let att = bot.stores.events.attendees(e).await?;
    sync_role(bot, e, &att).await;
    refresh_soon(bot, e.id);
    Ok(att)
}

async fn sync_role(bot: &Bot, e: &Event, att: &Attendees) {
    if e.role_id.is_empty() || !bot.vector.roles(&e.guild_id).await.iter().any(|r| r.id == e.role_id) {
        return;
    }
    for m in bot.vector.members(&e.guild_id).await {
        let has = bot.vector.member_roles(&e.guild_id, &m).await.contains(&e.role_id);
        let want = att.going.contains(&m);
        if has && !want {
            let _ = bot.vector.remove_role(&e.guild_id, &m, &e.role_id).await;
        } else if want && !has {
            let _ = bot.vector.add_role(&e.guild_id, &m, &e.role_id).await;
        }
    }
}

async fn drop_role(bot: &Bot, e: &Event, delete: bool) {
    if e.role_id.is_empty() {
        return;
    }
    if delete {
        if bot.vector.delete_role(&e.guild_id, &e.role_id).await.is_ok() {
            let _ = bot.stores.events.update(e.id, vec![Change::Text("role_id", String::new())]).await;
        }
    } else {
        sync_role(bot, e, &Attendees::default()).await;
    }
}

/// A general post in the event's channel: no one is pinged, and the event's picture sits between the text and
/// the footer.
async fn announce(bot: &Bot, e: &Event, title: &str, text: &str) {
    let card = Embed::new(title)
        .description(text)
        .footer(format!("Event #{} · {}", e.id, fmt_when(e.start(), Some(e.end()), ev_tz(e))))
        .timestamp(e.starts_at);
    let ch = &e.channel_id;
    let r = async {
        match banner(bot, e).await {
            Some((bytes, name)) => {
                bot.vector.send(ch, &card.body_markdown()).await?;
                bot.vector.send_bytes(ch, bytes, &name, "").await?;
                bot.vector.send(ch, &card.footer_markdown()).await?;
            }
            None => {
                bot.vector.send(ch, &card.to_markdown()).await?;
            }
        }
        anyhow::Ok(())
    };
    if let Err(err) = r.await {
        tracing::warn!("event announcement failed: {err:#}");
    }
}

/// Personal notes go by DM only. Returns how many were delivered.
async fn dm(bot: &Bot, ids: &[String], text: &str) -> usize {
    let mut seen = HashSet::new();
    let mut sent = 0;
    for u in ids {
        if seen.insert(u.clone()) && bot.vector.dm(u, text).await.is_ok() {
            sent += 1; // closed DMs are normal
        }
    }
    sent
}

fn place(e: &Event) -> String {
    if e.location.is_empty() {
        String::new()
    } else {
        format!("\n📍 {}", e.location)
    }
}

async fn remind(bot: &Bot, e: &Event, minutes: i64) -> anyhow::Result<()> {
    let att = bot.stores.events.attendees(e).await?;
    let when = fmt_span(minutes * 60);
    let maybe = if att.maybe.is_empty() { String::new() } else { format!(" · {MAYBE} {} maybe", att.maybe.len()) };
    let desc: String = e.description.chars().take(300).collect();
    let text =
        format!("{desc}{}\n\n{GOING} {} going{maybe}\nReact on the event post to join.", place(e), att.going.len());
    announce(bot, e, &format!("⏰ {} starts in {when}", e.title), &text).await;
    if bot.config().bool("events.dm_reminders", true) {
        let community = bot.vector.community_name(&e.guild_id).await;
        let all: Vec<String> = att.going.iter().chain(&att.maybe).cloned().collect();
        let note = format!(
            "⏰ Reminder: **{}** in {community} starts in **{when}** ({}).{}",
            e.title,
            fmt_when(e.start(), Some(e.end()), ev_tz(e)),
            place(e)
        );
        dm(bot, &all, &note).await;
    }
    bot.emit(&e.guild_id, "events", &format!("Reminder: {}", e.title), &format!("starts in {when}"));
    Ok(())
}

async fn announce_start(bot: &Bot, e: &Event) -> anyhow::Result<()> {
    let att = bot.stores.events.attendees(e).await?;
    let desc: String = e.description.chars().take(300).collect();
    announce(bot, e, &format!("🔴 {} is starting now!", e.title), &format!("{desc}{}", place(e))).await;
    if bot.config().bool("events.dm_reminders", true) {
        let community = bot.vector.community_name(&e.guild_id).await;
        let all: Vec<String> = att.going.iter().chain(&att.maybe).cloned().collect();
        dm(bot, &all, &format!("🔴 **{}** in {community} is starting now!{}", e.title, place(e))).await;
    }
    bot.emit(&e.guild_id, "events", &format!("Starting: {}", e.title), "");
    Ok(())
}

async fn finish(bot: &Bot, e: &Event, t: i64) -> anyhow::Result<()> {
    let ended = bot.stores.events.update(e.id, vec![Change::Text("status", "ended".into())]).await?;
    refresh(bot, &ended).await;
    if e.repeat == "none" {
        drop_role(bot, &ended, true).await;
        return Ok(());
    }
    // repeating: close this post as a record, then post the next one with fresh RSVPs
    let tz = ev_tz(e);
    let length = e.ends_at - e.starts_at;
    let mut start = next_occurrence(e.start(), &e.repeat, tz)?;
    while start.timestamp() + length <= t {
        start = next_occurrence(start, &e.repeat, tz)?; // catch up if the bot was off for a while
    }
    bot.stores.events.clear_rsvps(e.id).await?;
    drop_role(bot, e, false).await;
    let mut ch = unposted();
    ch.extend([
        Change::Text("status", "scheduled".into()),
        Change::Int("starts_at", start.timestamp()),
        Change::Int("ends_at", start.timestamp() + length),
    ]);
    let next = bot.stores.events.update(e.id, ch).await?;
    post(bot, &next, &next.channel_id).await?;
    Ok(())
}

/// One step of the clock for one event: reminders, going live, ending (and rolling a repeat forward).
pub async fn tick(bot: &Bot, e: &Event, t: i64) -> anyhow::Result<()> {
    if !bot.serves(&e.guild_id).await {
        return Ok(());
    }
    let mut e = e.clone();
    if e.status == "scheduled" {
        for m in e.remind.clone() {
            let when = e.starts_at - m * 60;
            // a reminder whose moment passed more than 10 minutes ago (the bot was off) is skipped
            if when <= t
                && t < e.starts_at
                && t - when < 600
                && bot.stores.events.mark_reminded(e.id, e.starts_at, m).await?
            {
                remind(bot, &e, m).await?;
            }
        }
        if e.starts_at <= t {
            e = bot.stores.events.update(e.id, vec![Change::Text("status", "live".into())]).await?;
            if t < e.ends_at {
                announce_start(bot, &e).await?;
            }
            refresh(bot, &e).await;
        }
    }
    if e.status == "live" && e.ends_at <= t {
        finish(bot, &e, t).await?;
    }
    Ok(())
}

pub async fn watch(bot: &Bot) {
    let t = now();
    for e in bot.stores.events.open_events().await.unwrap_or_default() {
        if let Err(err) = tick(bot, &e, t).await {
            tracing::error!("event #{}: {err:#}", e.id); // one broken event must not stop the others
        }
    }
}

async fn get(ctx: &Ctx, i: usize) -> Result<Option<Event>, CmdError> {
    let id = ctx.int(i, "event_id")?;
    match ctx.bot.stores.events.get(id).await? {
        Some(e) if e.guild_id == ctx.gid()? => Ok(Some(e)),
        _ => {
            ctx.send(fail(format!("No event #{id} here. `{}event list` shows them.", ctx.p()))).await?;
            Ok(None)
        }
    }
}

async fn here(ctx: &Ctx) -> Result<ChannelInfo, CmdError> {
    let g = ctx.gid()?;
    let id = ctx.msg.chat_id.clone();
    let name = ctx.bot.vector.channels(&g).await.into_iter().find(|c| c.id == id).map(|c| c.name).unwrap_or_default();
    Ok(ChannelInfo { id, name })
}

async fn list(ctx: Ctx) -> Result<(), CmdError> {
    let g = ctx.gid()?;
    let rows = ctx.bot.stores.events.upcoming(&g, 15).await?;
    if rows.is_empty() {
        ctx.send(format!("📅 Nothing on the calendar. `{}event create` to add something.", ctx.p())).await?;
        return Ok(());
    }
    let counts = ctx.bot.stores.events.counts(&rows.iter().map(|e| e.id).collect::<Vec<_>>()).await?;
    let t = tz(&ctx.bot, &g).await;
    let lines: Vec<String> = rows
        .iter()
        .map(|e| {
            let live = if e.status == "live" { "🔴 " } else { "" };
            let rep = if e.repeat != "none" { " 🔁" } else { "" };
            let rel = if e.status == "scheduled" { fmt_relative(e.start(), None) } else { "now".into() };
            let going = counts.get(&e.id).map(|c| c[0]).unwrap_or(0);
            format!(
                "`#{}` {live}**{}**{rep}\n{} · {rel} · {GOING} {going}",
                e.id,
                e.title,
                fmt_when(e.start(), Some(e.end()), t)
            )
        })
        .collect();
    let p = ctx.p();
    ctx.embed(
        &Embed::new("📅 Upcoming events")
            .description(lines.join("\n\n"))
            .footer(format!("{p}event info <id> · {p}calendar for the month")),
    )
    .await?;
    Ok(())
}

async fn rsvp(ctx: Ctx, answer: String) -> Result<(), CmdError> {
    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
    if !e.open() {
        ctx.send(fail("That event is over.")).await?;
        return Ok(());
    }
    let status = match answer.to_lowercase().as_str() {
        "yes" | "y" | "going" => Some(Some("going")),
        "maybe" => Some(Some("maybe")),
        "no" | "n" => Some(Some("no")),
        "leave" | "clear" | "none" => Some(None),
        _ => None,
    };
    let Some(status) = status else {
        ctx.send(fail("Answer going, maybe, no or leave.")).await?;
        return Ok(());
    };
    let att = set_rsvp(&ctx.bot, &e, ctx.author(), status).await?;
    let text = match att.status_of(ctx.author()) {
        Some("going") => "You're going",
        Some("waitlist") => "It's full, so you're on the waitlist",
        Some("maybe") => "Marked maybe",
        Some("no") => "Marked can't go",
        _ => "Your RSVP is cleared",
    };
    ctx.send(ok(format!("{text} for **{}**.", e.title))).await?;
    Ok(())
}

fn month_of_text(which: &str, today: NaiveDate) -> Result<(i32, u32), String> {
    let w = which.trim().to_lowercase();
    match w.as_str() {
        "" | "this" | "now" => return Ok((today.year(), today.month())),
        "next" => {
            return Ok(if today.month() == 12 { (today.year() + 1, 1) } else { (today.year(), today.month() + 1) })
        }
        "last" | "prev" | "previous" => {
            return Ok(if today.month() == 1 { (today.year() - 1, 12) } else { (today.year(), today.month() - 1) })
        }
        _ => {}
    }
    if let Some((y, m)) = w.split_once('-') {
        if let (Ok(y), Ok(m)) = (y.parse::<i32>(), m.parse::<u32>()) {
            if y >= 1000 && (1..=12).contains(&m) {
                return Ok((y, m));
            }
        }
    }
    let parts: Vec<&str> = w.split_whitespace().collect();
    if let Some(m) = parts.first().and_then(|p| month_of(p)) {
        let y = parts.get(1).and_then(|y| y.parse().ok()).unwrap_or(if m < today.month() {
            today.year() + 1
        } else {
            today.year()
        });
        return Ok((y, m));
    }
    Err("try `calendar`, `calendar next`, `calendar december` or `calendar 2027-01`".into())
}

async fn calendar(ctx: Ctx) -> Result<(), CmdError> {
    let g = ctx.gid()?;
    let which = ctx.rest(0);
    let community = ctx.bot.vector.community_name(&g).await;
    if ["ics", "file", "export"].contains(&which.trim().to_lowercase().as_str()) {
        let rows = ctx.bot.stores.events.upcoming(&g, 500).await?;
        if rows.is_empty() {
            ctx.send("📅 Nothing on the calendar yet.").await?;
            return Ok(());
        }
        let data = calendar_file(&rows, &format!("{community} events"), &community);
        let caption = format!("📎 {} upcoming event(s). Import this file into your calendar app:", rows.len());
        ctx.send(&caption).await?;
        ctx.bot.vector.send_bytes(&ctx.msg.chat_id, data, "events.ics", "").await?;
        return Ok(());
    }
    let t = tz(&ctx.bot, &g).await;
    let today = Utc::now().with_timezone(&t).date_naive();
    let (year, month) = match month_of_text(&which, today) {
        Ok(x) => x,
        Err(e) => {
            ctx.send(fail(e)).await?;
            return Ok(());
        }
    };
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(today).and_hms_opt(0, 0, 0).unwrap_or_default();
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let last = NaiveDate::from_ymd_opt(ny, nm, 1).unwrap_or(today).and_hms_opt(0, 0, 0).unwrap_or_default();
    let (lo, hi) = (localize(first, t).timestamp(), localize(last, t).timestamp());
    let events = ctx.bot.stores.events.between(&g, lo, hi).await?;
    let counts = ctx.bot.stores.events.counts(&events.iter().map(|e| e.id).collect::<Vec<_>>()).await?;
    let mut slots = vec![];
    let mut occ: Vec<(&Event, i64, i64)> = vec![];
    for e in &events {
        for (s, en) in occurrences(e, lo, hi, t, 100) {
            let local = at(s).with_timezone(&t);
            slots.push(Slot {
                day: local.date_naive(),
                time: clock12(local.hour(), local.minute()),
                title: e.title.clone(),
                going: counts.get(&e.id).map(|c| c[0]).unwrap_or(0),
                live: e.status == "live" && s == e.starts_at,
            });
            occ.push((e, s, en));
        }
    }
    occ.sort_by_key(|x| x.1);
    let mut lines: Vec<String> = occ
        .iter()
        .take(12)
        .map(|(e, s, en)| format!("`#{}` **{}** · {}", e.id, e.title, fmt_when(at(*s), Some(at(*en)), t)))
        .collect();
    if occ.len() > 12 {
        lines.push(format!("…and {} more", occ.len() - 12));
    }
    let title = format!("📅 {} {year}", MONTH_NAMES[(month - 1) as usize]);
    let body = if lines.is_empty() { "Nothing scheduled this month.".to_string() } else { lines.join("\n") };
    let card = Embed::new(title).description(body).footer(format!("{community} · times in {}", t.name())).now();
    let (cards, pic, sunday) = {
        let c = ctx.bot.config();
        (
            c.bool("leveling.cards", true),
            c.bool("events.calendar_image", true),
            c.str("events.week_starts", "monday") == "sunday",
        )
    };
    if cards && pic {
        let label = format!("Times in {}", t.name());
        let comm = community.clone();
        let made = tokio::task::spawn_blocking(move || {
            calendar_card(year, month, &slots, Some(today), &comm, &label, if sunday { 6 } else { 0 })
        })
        .await?;
        match made {
            Ok(png) => {
                ctx.embed_with_file(&card, png, "calendar.png").await?;
                return Ok(());
            }
            Err(e) => tracing::error!("calendar image: {e:#}"),
        }
    }
    ctx.embed(&card).await?;
    Ok(())
}

pub struct Events;

fn sub(name: &'static str) -> Command {
    Command::new(name)
}

#[async_trait]
impl Module for Events {
    fn id(&self) -> &'static str {
        "events"
    }
    fn title(&self) -> &'static str {
        "Events"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("event")
                .alias("events")
                .alias("ev")
                .guild_only_with(ONLY)
                .help("Upcoming events. Subcommands: create, list, info, edit, rsvp, who, cancel, delete, repost, ics, timezone.")
                .run(list)
                .sub(sub("create").alias("new").alias("add").alias("schedule").usage("<spec>").help("`event create Game night | friday 8pm | 2h | Bring snacks` (length and description are optional).").run(
                    |ctx: Ctx| async move {
                        let g = ctx.gid()?;
                        let b = ctx.bot.clone();
                        if !may_create(&b, &g, ctx.author()) {
                            ctx.send(fail("Only staff can create events here.")).await?;
                            return Ok(());
                        }
                        let spec = ctx.rest(0);
                        let parts: Vec<String> = spec.split('|').map(|p| p.trim().to_string()).collect();
                        if parts.len() < 2 || parts[0].is_empty() || parts[1].is_empty() {
                            let p = ctx.p();
                            ctx.send(format!(
                                "📅 **Create an event**\n`{p}event create Title | when | length | description`\ne.g. `{p}event create Game night | friday 8pm | 2h | Bring snacks`\nWhen: `friday 8pm`, `tomorrow 18:30`, `nov 20 7pm`, `2026-11-20 20:00`, `in 2h`. Times are in **{}**.\nAttach a picture to use it instead of the drawn banner. Then: `{p}event edit <id> location|repeat|remind|capacity <value>`",
                                tz_name(&b, &g).await
                            ))
                            .await?;
                            return Ok(());
                        }
                        let t = tz(&b, &g).await;
                        let start = match parse_when(&parts[1], t, None) {
                            Ok(s) => s,
                            Err(e) => {
                                ctx.send(fail(e.0)).await?;
                                return Ok(());
                            }
                        };
                        let secs = match parts.get(2).filter(|x| !x.is_empty()) {
                            Some(l) => match parse_span(l) {
                                Ok(s) => s,
                                Err(e) => {
                                    ctx.send(fail(e.0)).await?;
                                    return Ok(());
                                }
                            },
                            None => b.config().i64("events.default_minutes", 60) * 60,
                        };
                        let desc = if parts.len() > 3 { parts[3..].join(" | ") } else { String::new() };
                        let fallback = here(&ctx).await?;
                        let channel = default_channel(&b, &g, fallback.clone()).await;
                        let image = match image_from(&b, &ctx.msg).await {
                            Ok(i) => i,
                            Err(e) => {
                                ctx.send(fail(e)).await?;
                                return Ok(());
                            }
                        };
                        let spec = Spec { title: &parts[0], start: start.timestamp(), length: secs, description: &desc, location: "", repeat: "none", remind: None, capacity: 0, image };
                        let e = match create(&b, &g, &channel.id, ctx.author(), spec).await {
                            Ok(e) => e,
                            Err(m) => {
                                ctx.send(fail(m)).await?;
                                return Ok(());
                            }
                        };
                        let where_ = if channel.id == fallback.id { String::new() } else { format!(" in #{}", channel.name) };
                        ctx.send(ok(format!(
                            "Event #{} **{}** is on the calendar{where_}: {} ({}).",
                            e.id,
                            e.title,
                            fmt_when(e.start(), Some(e.end()), t),
                            fmt_relative(e.start(), None)
                        )))
                        .await?;
                        Ok(())
                    },
                ))
                .sub(sub("list").alias("upcoming").alias("ls").help("The next events.").run(list))
                .sub(sub("info").alias("show").alias("view").usage("<event_id>").help("One event's details and who's coming.").run(|ctx: Ctx| async move {
                    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                    let mut card = render(&ctx.bot, &e, None).await?;
                    if e.open() && e.channel_id != ctx.msg.chat_id {
                        let ch = ctx.bot.vector.channels(&e.guild_id).await.into_iter().find(|c| c.id == e.channel_id).map(|c| c.name).unwrap_or_else(|| "?".into());
                        card = card.footer(format!("Event #{} · RSVP on the post in #{ch} or with {}event rsvp {} going", e.id, ctx.p(), e.id));
                    }
                    ctx.embed(&card).await?;
                    Ok(())
                }))
                .sub(sub("edit").alias("set").alias("change").usage("<event_id> [field] [value]").help("`event edit 3 when saturday 7pm` · title when length description location repeat remind capacity channel image").run(
                    |ctx: Ctx| async move {
                        let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                        let g = ctx.gid()?;
                        if !may_edit(&ctx.bot, &g, ctx.author(), &e) {
                            ctx.send(fail("Only the host or staff can change this event.")).await?;
                            return Ok(());
                        }
                        let field = ctx.arg(1).unwrap_or_default().to_string();
                        let value = ctx.rest(2);
                        if ["image", "picture", "banner"].contains(&field.to_lowercase().as_str()) && value.is_empty() {
                            let pic = match image_from(&ctx.bot, &ctx.msg).await {
                                Ok(p) => p,
                                Err(m) => {
                                    ctx.send(fail(m)).await?;
                                    return Ok(());
                                }
                            };
                            let Some((data, ext)) = pic else {
                                ctx.send(fail("Attach a picture to that message, or use `image none` for the drawn banner.")).await?;
                                return Ok(());
                            };
                            let e = save_image(&ctx.bot, &e, data, &ext).await?;
                            let rep = e.repeat.clone();
                            let e = change(&ctx.bot, &e, "repeat", &rep).await.map_err(CmdError::Check)?; // reposts with the new picture
                            ctx.send(ok(format!("New picture for event #{}.", e.id))).await?;
                            return Ok(());
                        }
                        if field.is_empty() || (value.is_empty() && !["description", "location"].contains(&field.to_lowercase().as_str())) {
                            ctx.send(format!(
                                "`{}event edit {} <field> <value>` · fields: {}\ne.g. `location Voice lounge`, `repeat weekly`, `remind 1h, 10m`, `capacity 8`",
                                ctx.p(),
                                e.id,
                                FIELDS.join(", ")
                            ))
                            .await?;
                            return Ok(());
                        }
                        let v = if value.is_empty() { "none".to_string() } else { value };
                        match change(&ctx.bot, &e, &field, &v).await {
                            Ok(e) => ctx.send(ok(format!("Updated event #{}.", e.id))).await?,
                            Err(m) => ctx.send(fail(m)).await?,
                        };
                        Ok(())
                    },
                ))
                .sub(sub("rsvp").alias("join").alias("going").usage("<event_id> [answer]").help("`event rsvp 3 going|maybe|no|leave`").run(|ctx: Ctx| async move {
                    let a = ctx.arg(1).unwrap_or("going").to_string();
                    rsvp(ctx, a).await
                }))
                .sub(sub("leave").usage("<event_id>").help("Clear your RSVP.").run(|ctx: Ctx| async move { rsvp(ctx, "leave".into()).await }))
                .sub(sub("who").alias("attendees").alias("rsvps").usage("<event_id>").help("Everyone who answered.").run(|ctx: Ctx| async move {
                    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                    let att = ctx.bot.stores.events.attendees(&e).await?;
                    let members = ctx.bot.vector.members(&e.guild_id).await;
                    let list = |ids: &[String]| {
                        let ids = ids.to_vec();
                        let members = members.clone();
                        let bot = ctx.bot.clone();
                        async move {
                            let mut out = vec![];
                            for u in &ids {
                                out.push(if members.contains(u) { bot.name_of(u).await } else { u.chars().take(16).collect() });
                            }
                            if out.is_empty() { "-".to_string() } else { out.join("\n") }
                        }
                    };
                    let mut card = Embed::new(format!("Who's coming to {}", e.title)).field(format!("{GOING} Going ({})", att.going.len()), list(&att.going).await, true);
                    if !att.waitlist.is_empty() {
                        card = card.field(format!("⏳ Waitlist ({})", att.waitlist.len()), list(&att.waitlist).await, true);
                    }
                    card = card
                        .field(format!("{MAYBE} Maybe ({})", att.maybe.len()), list(&att.maybe).await, true)
                        .field(format!("{NO} Can't go ({})", att.no.len()), list(&att.no).await, true);
                    ctx.embed(&card).await?;
                    Ok(())
                }))
                .sub(sub("cancel").usage("<event_id> [reason]").help("Cancel an event (the post stays, marked cancelled, and attendees are told).").run(|ctx: Ctx| async move {
                    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                    if !may_edit(&ctx.bot, &ctx.gid()?, ctx.author(), &e) {
                        ctx.send(fail("Only the host or staff can cancel this event.")).await?;
                        return Ok(());
                    }
                    if !e.open() {
                        ctx.send(fail("That event is already over.")).await?;
                        return Ok(());
                    }
                    cancel(&ctx.bot, &e, ctx.author(), &ctx.rest(1)).await?;
                    if e.channel_id != ctx.msg.chat_id {
                        ctx.send(ok(format!("Cancelled **{}**.", e.title))).await?;
                    }
                    Ok(())
                }))
                .sub(sub("delete").alias("remove").alias("rm").usage("<event_id>").help("Delete an event and its post for good.").run(|ctx: Ctx| async move {
                    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                    if !may_manage(&ctx.bot, &ctx.gid()?, ctx.author()) {
                        ctx.send(fail("Only staff can delete events.")).await?;
                        return Ok(());
                    }
                    remove(&ctx.bot, &e).await?;
                    ctx.send(ok(format!("Deleted event #{} **{}**.", e.id, e.title))).await?;
                    Ok(())
                }))
                .sub(sub("repost").alias("bump").usage("<event_id>").help("Post the event again here (RSVPs carry over) and remove the old post.").run(|ctx: Ctx| async move {
                    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                    if !may_edit(&ctx.bot, &ctx.gid()?, ctx.author(), &e) {
                        ctx.send(fail("Only the host or staff can do that.")).await?;
                        return Ok(());
                    }
                    if !e.open() {
                        ctx.send(fail("That event is over.")).await?;
                        return Ok(());
                    }
                    delete_post(&ctx.bot, &e).await;
                    let fresh = ctx.bot.stores.events.update(e.id, unposted()).await?;
                    post(&ctx.bot, &fresh, &ctx.msg.chat_id).await?;
                    Ok(())
                }))
                .sub(sub("ics").alias("export").alias("file").usage("<event_id>").help("A calendar file for one event (opens in Google, Apple or Outlook calendars).").run(|ctx: Ctx| async move {
                    let Some(e) = get(&ctx, 0).await? else { return Ok(()) };
                    let community = ctx.bot.vector.community_name(&e.guild_id).await;
                    let data = calendar_file(std::slice::from_ref(&e), &e.title, &community);
                    ctx.send(format!("📎 Add **{}** to your calendar:", e.title)).await?;
                    ctx.bot.vector.send_bytes(&ctx.msg.chat_id, data, &format!("event-{}.ics", e.id), "").await?;
                    Ok(())
                }))
                .sub(sub("timezone").alias("tz").usage("[name]").help("Show or set the time zone events are typed and shown in (e.g. America/New_York).").run(|ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let name = ctx.rest(0);
                    if name.is_empty() {
                        ctx.send(format!("🕓 Event times are in **{}**. Change with `{}event timezone Europe/London`.", tz_name(&ctx.bot, &g).await, ctx.p())).await?;
                        return Ok(());
                    }
                    if !may_manage(&ctx.bot, &g, ctx.author()) {
                        ctx.send(fail("Only staff can change the time zone.")).await?;
                        return Ok(());
                    }
                    let t = match zone(&name) {
                        Ok(t) => t,
                        Err(e) => {
                            ctx.send(fail(e.0)).await?;
                            return Ok(());
                        }
                    };
                    ctx.bot.stores.settings.set(&g, TZ_KEY, &json!(t.name())).await?;
                    let local = Utc::now().with_timezone(&t);
                    ctx.send(ok(format!("Event times are now in **{}** (it's {} there). Existing events keep their time.", t.name(), local.format("%H:%M")))).await?;
                    Ok(())
                })),
            Command::new("calendar").alias("cal").guild_only_with(ONLY).usage("[which]").help("This month's events as a picture. `calendar next`, `calendar december`, `calendar 2027-01`, `calendar ics`.").run(calendar),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Ev) {
        let (mid, by) = match event {
            Ev::Reaction { message_id, by, community_id: Some(_), emoji, .. } if emoji_status(emoji).is_some() => {
                (message_id, by)
            }
            Ev::ReactionRemoved { message_id, by, .. } => (message_id, by),
            _ => return,
        };
        if *by == bot.vector.npub() {
            return;
        }
        let Ok(Some(e)) = bot.stores.events.by_message(mid).await else { return };
        if !e.open() {
            return;
        }
        let r = match event {
            Ev::Reaction { emoji, .. } => set_rsvp(bot, &e, by, emoji_status(emoji)).await.map(|_| ()),
            Ev::ReactionRemoved { still, .. } => {
                // taking a reaction back only clears the answer if it was the current one
                match bot.stores.events.attendees(&e).await {
                    Ok(att) => {
                        let mark = match att.status_of(by) {
                            Some("going") | Some("waitlist") => Some(GOING),
                            Some("maybe") => Some(MAYBE),
                            Some("no") => Some(NO),
                            _ => None,
                        };
                        match mark {
                            Some(m) if !still.iter().any(|s| s == m) => set_rsvp(bot, &e, by, None).await.map(|_| ()),
                            _ => Ok(()),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            _ => Ok(()),
        };
        if let Err(err) = r {
            tracing::warn!("event RSVP: {err:#}");
        }
    }
    async fn start(&self, bot: &Arc<Bot>) {
        let bot = bot.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                watch(&bot).await;
            }
        });
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminders_and_months() {
        assert_eq!(parse_remind("1h, 15m").unwrap(), vec![60, 15]);
        assert_eq!(parse_remind("none").unwrap(), Vec::<i64>::new());
        assert!(parse_remind("20d").is_err());
        let today = NaiveDate::from_ymd_opt(2026, 11, 28).unwrap();
        assert_eq!(month_of_text("next", today).unwrap(), (2026, 12));
        assert_eq!(month_of_text("jan", today).unwrap(), (2027, 1));
        assert_eq!(month_of_text("2027-03", today).unwrap(), (2027, 3));
        assert!(month_of_text("blah", today).is_err());
    }
}
