//! Managing a community: channels, categories, roles, permissions, members, messages (Python `manage.py`).
//!
//! One place for every action, so the dashboard and the MCP server behave the same. Functions take plain
//! values (names or ids), return JSON, and fail with [`ManageError`] (a message a person can read) or,
//! when Vector itself refuses, any other error ([`explain`] words it).

use serde_json::{json, Value};

use crate::bot::Bot;
use crate::vector::{ChannelEdit, ChannelLayout, Layout, RoleEdit, RoleLayout, Rule};

/// Every permission, in the order people think about them: (name, label, group, bit).
pub const PERMISSIONS: [(&str, &str, &str, u64); 26] = [
    ("view_channel", "See channels", "General", 1 << 13),
    ("send_messages", "Send messages", "Text", 1 << 14),
    ("send_messages_in_threads", "Send in threads", "Text", 1 << 15),
    ("attach_files", "Attach files", "Text", 1 << 16),
    ("add_reactions", "Add reactions", "Text", 1 << 17),
    ("read_message_history", "Read history", "Text", 1 << 18),
    ("mention_everyone", "Mention @everyone", "Text", 1 << 9),
    ("pin_messages", "Pin messages", "Text", 1 << 11),
    ("connect", "Join voice", "Voice", 1 << 19),
    ("speak", "Speak", "Voice", 1 << 20),
    ("stream", "Video and screen share", "Voice", 1 << 21),
    ("priority_speaker", "Priority speaker", "Voice", 1 << 22),
    ("mute_members", "Mute members", "Voice", 1 << 23),
    ("deafen_members", "Deafen members", "Voice", 1 << 24),
    ("move_members", "Move members", "Voice", 1 << 25),
    ("create_instant_invite", "Create invites", "Members", 1 << 6),
    ("change_nickname", "Change own nickname", "Members", 1 << 29),
    ("manage_nicknames", "Manage nicknames", "Moderation", 1 << 28),
    ("manage_messages", "Manage messages", "Moderation", 1 << 5),
    ("moderate_members", "Time out members", "Moderation", 1 << 26),
    ("kick_members", "Kick", "Moderation", 1 << 3),
    ("ban_members", "Ban", "Moderation", 1 << 4),
    ("view_audit_log", "View audit log", "Admin", 1 << 8),
    ("manage_channels", "Manage channels", "Admin", 1 << 1),
    ("manage_roles", "Manage roles and permissions", "Admin", 1 << 0),
    ("manage_guild", "Manage the community", "Admin", 1 << 2),
];

/// Something a person asked for can't be done; the message says why.
#[derive(Debug)]
pub struct ManageError(pub String);

impl std::fmt::Display for ManageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ManageError {}

pub type R<T> = anyhow::Result<T>;

fn no<T>(msg: impl Into<String>) -> R<T> {
    Err(ManageError(msg.into()).into())
}

/// Is this a [`ManageError`] (the person's mistake) rather than Vector refusing?
pub fn is_mistake(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ManageError>().is_some()
}

/// Vector's own refusals, in words a community admin can act on.
pub fn explain(e: &anyhow::Error) -> String {
    let text = e.to_string();
    if text.contains("legacy roster") {
        return "this community still uses Vector's legacy roster, which can't do this (per-channel permissions, deleting roles). \
                Upgrading the community in Vector removes the limit"
            .into();
    }
    let l = text.to_lowercase();
    if l.contains("permission") && (l.contains("denied") || l.contains("needs")) {
        return format!("the bot isn't allowed to do that here; give its role more permissions ({text})");
    }
    text
}

pub fn perms_list(bits: u64) -> Vec<&'static str> {
    PERMISSIONS.iter().filter(|p| bits & p.3 != 0).map(|p| p.0).collect()
}

pub fn perms_value(names: &[String]) -> R<u64> {
    let bad: Vec<&str> = names.iter().map(String::as_str).filter(|n| !PERMISSIONS.iter().any(|p| p.0 == *n)).collect();
    if !bad.is_empty() {
        let known: Vec<&str> = PERMISSIONS.iter().map(|p| p.0).collect();
        return no(format!("unknown permission: {} (known: {})", bad.join(", "), known.join(", ")));
    }
    Ok(names.iter().map(|n| PERMISSIONS.iter().find(|p| p.0 == n).map(|p| p.3).unwrap_or(0)).fold(0, |a, b| a | b))
}

pub fn permissions_json() -> Value {
    json!(PERMISSIONS.iter().map(|(n, l, g, _)| json!({"name": n, "label": l, "group": g})).collect::<Vec<_>>())
}

pub fn norm(text: &str) -> String {
    text.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// `#1abc9c` → 0x1abc9c; empty → None.
pub fn colour(value: &Value) -> R<Option<u32>> {
    match value {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(n.as_u64().map(|x| x as u32)),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => {
            let h = s.trim().trim_start_matches('#');
            if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
                Ok(u32::from_str_radix(h, 16).ok())
            } else {
                no("colour must look like #1abc9c")
            }
        }
        _ => no("colour must look like #1abc9c"),
    }
}

// -- finding things ------------------------------------------------------------------------

/// Served communities: id, name, members.
pub async fn communities(bot: &Bot) -> Vec<Value> {
    let mut out = vec![];
    for g in bot.vector.communities().await {
        if bot.serves(&g).await {
            out.push(json!({"id": g, "name": bot.vector.community_name(&g).await, "members": bot.vector.members(&g).await.len()}));
        }
    }
    out
}

/// A served community by id, name or a loose name; blank picks the only one.
pub async fn community(bot: &Bot, reference: &str) -> R<String> {
    let reference = reference.trim();
    let mut served = vec![];
    for g in bot.vector.communities().await {
        if bot.serves(&g).await {
            let name = bot.vector.community_name(&g).await;
            served.push((g, name));
        }
    }
    if reference.is_empty() && served.len() == 1 {
        return Ok(served[0].0.clone());
    }
    if let Some((g, _)) = served.iter().find(|(g, n)| g == reference || n == reference) {
        return Ok(g.clone());
    }
    let loose: Vec<&(String, String)> =
        served.iter().filter(|(_, n)| !norm(reference).is_empty() && norm(n).contains(&norm(reference))).collect();
    if loose.len() == 1 {
        return Ok(loose[0].0.clone());
    }
    if reference.is_empty() {
        no(format!(
            "several communities: say which ({})",
            served.iter().map(|s| s.1.as_str()).collect::<Vec<_>>().join(", ")
        ))
    } else {
        no(format!("no community called '{reference}'"))
    }
}

/// A channel by id, name, #name or a loose name ("mod-log" finds "🛡┊mod-log").
pub fn channel<'a>(l: &'a Layout, reference: &str) -> R<&'a ChannelLayout> {
    let r = reference.trim().trim_start_matches('#');
    if let Some(c) = l.channels.iter().find(|c| c.id == r || c.name == r) {
        return Ok(c);
    }
    if let Some(c) = l.channels.iter().find(|c| c.name.to_lowercase() == r.to_lowercase()) {
        return Ok(c);
    }
    let n = norm(r);
    let loose: Vec<&ChannelLayout> =
        l.channels.iter().filter(|c| !n.is_empty() && norm(&c.name).contains(&n)).collect();
    match loose.len() {
        1 => Ok(loose[0]),
        0 => no(format!("no channel called '{r}'")),
        k => {
            let exact: Vec<&&ChannelLayout> = loose.iter().filter(|c| norm(&c.name) == n).collect();
            if exact.len() == 1 {
                return Ok(exact[0]);
            }
            no(format!(
                "{k} channels match '{r}': {}",
                loose.iter().take(6).map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
            ))
        }
    }
}

pub fn category<'a>(l: &'a Layout, reference: &str) -> R<&'a crate::vector::CategoryLayout> {
    if let Some(c) = l.categories.iter().find(|c| c.id == reference || c.name == reference) {
        return Ok(c);
    }
    match l.categories.iter().find(|c| !norm(reference).is_empty() && norm(reference) == norm(&c.name)) {
        Some(c) => Ok(c),
        None => no(format!("no category called '{reference}'")),
    }
}

pub fn role<'a>(l: &'a Layout, reference: &str) -> R<&'a RoleLayout> {
    let r = reference.trim_start_matches('@');
    if let Some(x) = l.roles.iter().find(|x| x.id == r || x.name == r) {
        return Ok(x);
    }
    match l.roles.iter().find(|x| !norm(r).is_empty() && norm(r) == norm(&x.name)) {
        Some(x) => Ok(x),
        None => no(format!("no role called '{r}'")),
    }
}

fn is_everyone(r: &str) -> bool {
    matches!(r.trim().to_lowercase().as_str(), "everyone" | "@everyone")
}

/// A member by npub or a loose name.
pub async fn member(bot: &Bot, gid: &str, reference: &str) -> R<String> {
    let r = reference.trim().trim_start_matches("nostr:");
    let members = bot.vector.members(gid).await;
    if members.iter().any(|m| m == r) {
        return Ok(r.to_string());
    }
    let n = norm(r);
    let mut matches = vec![];
    for m in &members {
        if !n.is_empty() && norm(&bot.name_of(m).await).contains(&n) {
            matches.push(m.clone());
        }
    }
    match matches.len() {
        1 => Ok(matches.remove(0)),
        0 => no(format!("no member called '{r}'")),
        k => no(format!("{k} members match '{r}'; use their npub")),
    }
}

// -- reading -------------------------------------------------------------------------------

async fn rules_json(bot: &Bot, l: &Layout, rules: &[Rule]) -> Vec<Value> {
    let mut out = vec![];
    for r in rules {
        let (target, name) = match r.kind.as_str() {
            "everyone" => ("everyone".to_string(), "@everyone".to_string()),
            "member" => (r.id.clone(), bot.name_of(&r.id).await),
            _ => (
                r.id.clone(),
                l.roles
                    .iter()
                    .find(|x| x.id == r.id)
                    .map(|x| x.name.clone())
                    .unwrap_or_else(|| "(deleted role)".into()),
            ),
        };
        out.push(json!({"target": target, "name": name, "kind": r.kind, "allow": perms_list(r.allow), "deny": perms_list(r.deny)}));
    }
    out
}

fn read_only(c: &ChannelLayout) -> bool {
    c.rules.iter().any(|r| r.kind == "everyone" && r.deny & (1 << 14) != 0)
}

pub async fn channel_json(bot: &Bot, l: &Layout, c: &ChannelLayout) -> Value {
    json!({"id": c.id, "name": c.name, "kind": if c.view == "chat" || c.view.is_empty() { "text" } else { c.view.as_str() },
           "topic": c.topic, "private": c.private, "read_only": read_only(c), "category": c.category,
           "overwrites": rules_json(bot, l, &c.rules).await})
}

pub fn role_json(r: &RoleLayout) -> Value {
    json!({"id": r.id, "name": r.name, "colour": if r.color != 0 { format!("#{:06x}", r.color) } else { String::new() },
           "permissions": perms_list(r.permissions), "hoist": r.hoist, "mentionable": r.mentionable, "members": r.members, "managed": false})
}

pub async fn structure(bot: &Bot, gid: &str) -> R<Value> {
    let l = bot.vector.layout(gid).await?;
    let mut cats = vec![];
    for k in &l.categories {
        let mut chans = vec![];
        for c in l.channels.iter().filter(|c| c.category == k.id) {
            chans.push(channel_json(bot, &l, c).await);
        }
        cats.push(json!({"id": k.id, "name": k.name, "overwrites": [], "channels": chans}));
    }
    let mut loose = vec![];
    for c in l.channels.iter().filter(|c| c.category.is_empty() || !l.categories.iter().any(|k| k.id == c.category)) {
        loose.push(channel_json(bot, &l, c).await);
    }
    Ok(
        json!({"community": {"id": gid, "name": bot.vector.community_name(gid).await}, "categories": cats, "channels": loose,
              "roles": l.roles.iter().map(role_json).collect::<Vec<_>>(), "everyone": perms_list(l.everyone), "permissions": permissions_json()}),
    )
}

// -- channels and categories ---------------------------------------------------------------

pub async fn create_channel(
    bot: &Bot,
    gid: &str,
    name: &str,
    kind: &str,
    category_ref: &str,
    topic: &str,
    private: bool,
) -> R<Value> {
    let view = match kind.trim().to_lowercase().as_str() {
        "" | "text" | "chat" => "chat",
        "voice" => "voice",
        "forum" => "forum",
        _ => return no("kind must be text, voice or forum"),
    };
    let name = name.trim();
    if name.is_empty() {
        return no("give the channel a name");
    }
    let l = bot.vector.layout(gid).await?;
    let cat = if category_ref.is_empty() { None } else { Some(category(&l, category_ref)?.id.clone()) };
    let id = bot.vector.make_channel(gid, name, view, cat.as_deref(), topic, private).await?;
    let l = bot.vector.layout(gid).await?;
    let c = l.channels.iter().find(|c| c.id == id).cloned().unwrap_or(ChannelLayout {
        id,
        name: name.into(),
        view: view.into(),
        private,
        ..Default::default()
    });
    Ok(channel_json(bot, &l, &c).await)
}

#[derive(Default)]
pub struct ChannelChanges {
    pub name: Option<String>,
    pub topic: Option<String>,
    pub category: Option<String>,
    pub private: Option<bool>,
    pub read_only: Option<bool>,
    pub position: Option<i64>,
}

pub async fn edit_channel(bot: &Bot, gid: &str, reference: &str, ch: ChannelChanges) -> R<Value> {
    let l = bot.vector.layout(gid).await?;
    let c = channel(&l, reference)?.clone();
    let mut e = ChannelEdit::default();
    if let Some(n) = ch.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && *n != c.name) {
        e.name = Some(n);
    }
    if let Some(t) = ch.topic.filter(|t| *t != c.topic) {
        e.topic = Some(t);
    }
    if let Some(k) = ch.category {
        e.category = Some(if k.is_empty() { String::new() } else { category(&l, &k)?.id.clone() });
    }
    if let Some(p) = ch.position {
        e.position = Some(p.max(0) as usize);
    }
    if ch.private.is_some_and(|p| p != c.private) {
        return no("Vector can't make a channel private or public after it's made; make a new one instead");
    }
    if let Some(ro) = ch.read_only.filter(|ro| *ro != read_only(&c)) {
        e.read_only = Some(ro);
    }
    let changed =
        e.name.is_some() || e.topic.is_some() || e.category.is_some() || e.position.is_some() || e.read_only.is_some();
    if changed {
        bot.vector.edit_channel(gid, &c.id, e).await?;
    }
    let l = bot.vector.layout(gid).await?;
    let c = l.channels.iter().find(|x| x.id == c.id).cloned().unwrap_or(c);
    Ok(channel_json(bot, &l, &c).await)
}

pub async fn delete_channel(bot: &Bot, gid: &str, reference: &str) -> R<String> {
    let l = bot.vector.layout(gid).await?;
    let c = channel(&l, reference)?;
    bot.vector.delete_channel(gid, &c.id).await?;
    Ok(c.name.clone())
}

pub async fn create_category(bot: &Bot, gid: &str, name: &str) -> R<Value> {
    let name = name.trim();
    if name.is_empty() {
        return no("give the category a name");
    }
    let id = bot.vector.make_category(gid, name).await?;
    Ok(json!({"id": id, "name": name}))
}

pub async fn rename_category(bot: &Bot, gid: &str, reference: &str, name: &str) -> R<Value> {
    let l = bot.vector.layout(gid).await?;
    let k = category(&l, reference)?;
    let name = name.trim();
    if name.is_empty() {
        return no("give the category a name");
    }
    bot.vector.rename_category(gid, &k.id, name).await?;
    Ok(json!({"id": k.id, "name": name}))
}

pub async fn delete_category(bot: &Bot, gid: &str, reference: &str) -> R<String> {
    let l = bot.vector.layout(gid).await?;
    let k = category(&l, reference)?;
    bot.vector.delete_category(gid, &k.id).await?;
    Ok(k.name.clone())
}

/// Per-channel (or per-category) permissions for @everyone, a role or a member. Both empty clears it.
pub async fn set_overwrite(
    bot: &Bot,
    gid: &str,
    place: &str,
    target: &str,
    allow: &[String],
    deny: &[String],
) -> R<Value> {
    let mut both: Vec<&String> = allow.iter().filter(|a| deny.contains(a)).collect();
    both.sort();
    if !both.is_empty() {
        return no(format!(
            "can't both allow and deny: {}",
            both.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    let l = bot.vector.layout(gid).await?;
    let (place_id, place_name, is_cat) = match category(&l, place) {
        Ok(k) => (k.id.clone(), k.name.clone(), true),
        Err(_) => {
            let c = channel(&l, place)?;
            (c.id.clone(), c.name.clone(), false)
        }
    };
    let (kind, id, name) = if is_everyone(target) {
        ("everyone", String::new(), "@everyone".to_string())
    } else if target.trim().starts_with("npub1") {
        let m = member(bot, gid, target).await?;
        let n = bot.name_of(&m).await;
        ("member", m, n)
    } else {
        let r = role(&l, target)?;
        ("role", r.id.clone(), r.name.clone())
    };
    let (a, d) = (perms_value(allow)?, perms_value(deny)?);
    bot.vector.set_rule(gid, &place_id, is_cat, Rule { kind: kind.into(), id, allow: a, deny: d }).await?;
    let (mut sa, mut sd) = (allow.to_vec(), deny.to_vec());
    sa.sort();
    sd.sort();
    Ok(json!({"where": place_name, "target": name, "allow": sa, "deny": sd}))
}

// -- roles ---------------------------------------------------------------------------------

pub async fn create_role(
    bot: &Bot,
    gid: &str,
    name: &str,
    permissions: &[String],
    colour_v: &Value,
    hoist: bool,
    mentionable: bool,
) -> R<Value> {
    let name = name.trim();
    if name.is_empty() {
        return no("give the role a name");
    }
    let spec = RoleEdit {
        name: Some(name.into()),
        permissions: Some(perms_value(permissions)?),
        color: colour(colour_v)?,
        hoist: Some(hoist),
        mentionable: Some(mentionable),
    };
    let id = bot.vector.make_role(gid, spec).await?;
    Ok(json!({"id": id, "name": name}))
}

#[derive(Default)]
pub struct RoleChanges {
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
    pub colour: Option<Value>,
    pub hoist: Option<bool>,
    pub mentionable: Option<bool>,
}

pub async fn edit_role(bot: &Bot, gid: &str, reference: &str, ch: RoleChanges) -> R<Value> {
    if is_everyone(reference) {
        return no("@everyone is changed with everyone_permissions");
    }
    let l = bot.vector.layout(gid).await?;
    let r = role(&l, reference)?.clone();
    let mut e = RoleEdit {
        name: ch.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
        hoist: ch.hoist,
        mentionable: ch.mentionable,
        ..Default::default()
    };
    if let Some(p) = ch.permissions {
        e.permissions = Some(perms_value(&p)?);
    }
    if let Some(c) = ch.colour {
        e.color = Some(colour(&c)?.unwrap_or(0));
    }
    if e.name.is_some() || e.permissions.is_some() || e.color.is_some() || e.hoist.is_some() || e.mentionable.is_some()
    {
        bot.vector.edit_role(gid, &r.id, e).await?;
    }
    let l = bot.vector.layout(gid).await?;
    let r = l.roles.iter().find(|x| x.id == r.id).cloned().unwrap_or(r);
    Ok(json!({"id": r.id, "name": r.name, "permissions": perms_list(r.permissions)}))
}

pub async fn delete_role(bot: &Bot, gid: &str, reference: &str) -> R<String> {
    if is_everyone(reference) {
        return no("@everyone can't be deleted");
    }
    let l = bot.vector.layout(gid).await?;
    let r = role(&l, reference)?;
    bot.vector.delete_role(gid, &r.id).await?;
    Ok(r.name.clone())
}

/// Roles from highest to lowest.
pub async fn order_roles(bot: &Bot, gid: &str, order: &[String]) -> R<Vec<String>> {
    let l = bot.vector.layout(gid).await?;
    let roles = order.iter().map(|r| role(&l, r).cloned()).collect::<R<Vec<_>>>()?;
    bot.vector.order_roles(gid, &roles.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    Ok(roles.into_iter().map(|r| r.name).collect())
}

pub async fn everyone_permissions(bot: &Bot, gid: &str, permissions: &[String]) -> R<Vec<&'static str>> {
    let bits = perms_value(permissions)?;
    bot.vector.set_everyone(gid, bits).await?;
    Ok(perms_list(bot.vector.layout(gid).await.map(|l| l.everyone).unwrap_or(bits)))
}

// -- members -------------------------------------------------------------------------------

pub async fn members(bot: &Bot, gid: &str, query: &str, limit: usize) -> Vec<Value> {
    let roles = bot.vector.roles(gid).await;
    let mut out = vec![];
    for m in bot.vector.members(gid).await {
        let name = bot.name_of(&m).await;
        if !query.is_empty() && !norm(&name).contains(&norm(query)) && !m.contains(query) {
            continue;
        }
        let mine: Vec<String> = bot
            .vector
            .member_roles(gid, &m)
            .await
            .iter()
            .filter_map(|id| roles.iter().find(|r| &r.id == id).map(|r| r.name.clone()))
            .collect();
        out.push(json!({"npub": m, "name": name, "bot": m == bot.vector.npub(), "roles": mine}));
        if out.len() >= limit {
            break;
        }
    }
    out
}

pub async fn give_role(bot: &Bot, gid: &str, who: &str, role_ref: &str, give: bool) -> R<String> {
    let m = member(bot, gid, who).await?;
    let l = bot.vector.layout(gid).await?;
    let r = role(&l, role_ref)?;
    if give {
        bot.vector.add_role(gid, &m, &r.id).await?;
    } else {
        bot.vector.remove_role(gid, &m, &r.id).await?;
    }
    let name = bot.name_of(&m).await;
    Ok(format!("{} {} {} {name}", if give { "gave" } else { "took" }, r.name, if give { "to" } else { "from" }))
}

/// kick, ban, unban, timeout or warn, recorded as a moderation case like the commands do.
pub async fn moderate(
    bot: &Bot,
    gid: &str,
    who: &str,
    action: &str,
    reason: &str,
    minutes: i64,
    by: &str,
) -> R<String> {
    let action = action.to_lowercase();
    let reason = if reason.is_empty() { "no reason given" } else { reason };
    if action == "unban" {
        bot.vector.unban(gid, who.trim()).await?;
        return Ok(format!("unbanned {who}"));
    }
    let m = member(bot, gid, who).await?;
    match action.as_str() {
        "kick" => bot.vector.kick(gid, &m).await?,
        "ban" => bot.vector.ban(gid, &m).await?,
        "timeout" => {
            if minutes <= 0 {
                return no("timeout needs minutes");
            }
            bot.vector.timeout(gid, &m, minutes as u64 * 60).await?;
        }
        "warn" => {}
        _ => return no("action must be warn, timeout, kick, ban or unban"),
    }
    let why = if by.is_empty() { reason.to_string() } else { format!("{reason} (by {by})") };
    let expires = (action == "timeout").then(|| crate::util::now() + minutes * 60);
    crate::modules::moderation::record(bot, gid, &m, &bot.vector.npub(), &action, &why, expires).await?;
    Ok(format!("{action}: {}", bot.name_of(&m).await))
}

// -- messages ------------------------------------------------------------------------------

pub async fn send(bot: &Bot, gid: &str, channel_ref: &str, text: &str) -> R<Value> {
    if text.trim().is_empty() {
        return no("nothing to send");
    }
    let l = bot.vector.layout(gid).await.unwrap_or_default();
    let (id, name) = match channel(&l, channel_ref) {
        Ok(c) => (c.id.clone(), c.name.clone()),
        Err(e) => match bot.find_channel(gid, channel_ref).await {
            Some(c) => (c.id, c.name),
            None => return Err(e),
        },
    };
    let t: String = text.chars().take(4000).collect();
    let mid = bot.vector.send(&id, &t).await?;
    Ok(json!({"channel": name, "id": mid}))
}

pub async fn history(bot: &Bot, gid: &str, channel_ref: &str, limit: usize) -> R<Vec<Value>> {
    let id = match bot.find_channel(gid, channel_ref).await {
        Some(c) => c.id,
        None => channel(&bot.vector.layout(gid).await?, channel_ref)?.id.clone(),
    };
    let mut out = vec![];
    for (mid, author) in bot.vector.history(&id, limit.clamp(1, 100)).await {
        out.push(json!({"id": mid, "author": bot.name_of(&author).await, "npub": author}));
    }
    Ok(out)
}
