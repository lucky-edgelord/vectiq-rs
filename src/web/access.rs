//! Who may sign in to the dashboard and what they may see and change (Python `dashboard/access.py`).
//!
//! Bot owners and a community's owner can do everything. Community admins can too, unless the owner says
//! otherwise. On top of that, a community's owner (or a bot owner) can give Vector roles access to parts of
//! the dashboard: for each area, nothing, looking, or changing things. Everything is checked live against
//! Vector on every request, so taking someone's role away takes effect at once.

use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;

use serde_json::{json, Value};

use crate::bot::Bot;
use crate::vector::perm;

pub const AREAS: [(&str, &str, &str); 15] = [
    ("overview", "Overview", "the community at a glance"),
    ("members", "Members", "the member list and profiles; giving and taking roles"),
    ("moderation", "Moderation", "cases and bans; warning, timing out, kicking and banning members"),
    ("tickets", "Tickets", "reading, claiming and closing tickets"),
    ("structure", "Channels & roles", "channels, categories, roles and their permissions"),
    ("rolemenus", "Role menus", "reaction role menus"),
    ("onboarding", "Onboarding", "who has finished onboarding; reposting the menu"),
    ("leveling", "Leveling", "levels, rewards, and members' XP"),
    ("economy", "Economy", "the shop and members' coins"),
    ("giveaways", "Giveaways", "starting, ending and rerolling giveaways"),
    ("games", "Games", "starting mini games"),
    ("securitycam", "Security cam", "the security cam settings"),
    ("announce", "Announce", "posting announcements as the bot"),
    ("modules", "Module pages", "pages that modules add, like Sentire's"),
    ("audit", "Audit log", "what was changed on the dashboard, and by whom"),
];
pub const LEVELS: [&str; 3] = ["none", "view", "manage"];

pub type Levels = BTreeMap<String, String>;

pub fn full() -> Levels {
    AREAS.iter().map(|a| (a.0.to_string(), "manage".to_string())).collect()
}

pub fn preset(name: &str) -> Option<Levels> {
    let pick = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, l)| (a.to_string(), l.to_string())).collect();
    Some(match name {
        "full" => full(),
        "moderator" => pick(&[
            ("overview", "view"),
            ("members", "manage"),
            ("moderation", "manage"),
            ("tickets", "manage"),
            ("onboarding", "view"),
            ("audit", "view"),
        ]),
        "helper" => pick(&[("overview", "view"), ("members", "view"), ("tickets", "manage")]),
        "viewer" => AREAS.iter().map(|a| (a.0.to_string(), "view".to_string())).collect(),
        "none" => Levels::new(),
        _ => return None,
    })
}

pub fn presets_json() -> Value {
    let mut m = serde_json::Map::new();
    for p in ["full", "moderator", "helper", "viewer", "none"] {
        m.insert(p.into(), json!(preset(p).unwrap_or_default()));
    }
    Value::Object(m)
}

fn route_area(head: &str) -> Option<&'static str> {
    Some(match head {
        "overview" | "setup-check" => "overview",
        "members" => "members",
        "cases" | "bans" => "moderation",
        "tickets" => "tickets",
        "structure" | "channels" | "categories" | "overwrites" | "roles" | "roles-order" | "everyone"
        | "command-limits" => "structure",
        "rolemenus" => "rolemenus",
        "onboarding" => "onboarding",
        "leveling" | "leaderboard.png" | "rewards" => "leveling",
        "economy" | "shop" => "economy",
        "giveaways" => "giveaways",
        "games" => "games",
        "securitycam" => "securitycam",
        "announce" => "announce",
        "audit" => "audit",
        _ => return None,
    })
}

/// "npub1…" or "nostr:npub1…" -> the bare npub.
pub fn clean_npub(value: &str) -> Option<String> {
    let lower = value.trim().to_lowercase();
    let v = lower.trim_start_matches("nostr:").trim_start_matches('@');
    let chars = "023456789acdefghjklmnpqrstuvwxyz";
    (v.starts_with("npub1") && (59..=70).contains(&v.len()) && v[5..].chars().all(|c| chars.contains(c)))
        .then(|| v.to_string())
}

/// A role's areas: a preset name or {area: "view"|"manage"}; unknown areas and levels are dropped.
pub fn clean_levels(raw: &Value) -> Levels {
    if let Some(name) = raw.as_str() {
        return preset(name).unwrap_or_default();
    }
    let Some(o) = raw.as_object() else { return Levels::new() };
    o.iter()
        .filter(|(a, l)| AREAS.iter().any(|x| x.0 == a.as_str()) && matches!(l.as_str(), Some("view") | Some("manage")))
        .map(|(a, l)| (a.clone(), l.as_str().unwrap_or("").to_string()))
        .collect()
}

pub fn merge(grants: &[&Levels]) -> Levels {
    let rank = |l: &str| LEVELS.iter().position(|x| *x == l).unwrap_or(0);
    let mut out = Levels::new();
    for g in grants {
        for (a, l) in g.iter() {
            if rank(l) > rank(out.get(a).map(String::as_str).unwrap_or("none")) {
                out.insert(a.clone(), l.clone());
            }
        }
    }
    out
}

/// (area, changes something) for a community API call. Area None = only full access may do it; "" = any.
pub fn area_of(method: &str, rest: &[&str]) -> (Option<&'static str>, bool) {
    let write = !matches!(method.to_uppercase().as_str(), "GET" | "HEAD" | "OPTIONS");
    let Some(head) = rest.first() else { return (None, write) };
    if *head == "channels" && !write {
        return (Some(""), false); // the channel list feeds every page's pickers
    }
    if *head == "members" && rest.len() >= 3 && write {
        let a = match rest[2] {
            "action" => Some("moderation"),
            "xp" => Some("leveling"),
            "coins" => Some("economy"),
            "roles" => Some("members"),
            _ => None,
        };
        return (a, true);
    }
    (route_area(head), write)
}

#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub admins: Levels,
    /// (role id, name, areas)
    pub roles: Vec<(String, String, Levels)>,
}

impl Rules {
    pub fn clean(raw: &Value) -> Rules {
        let admins = clean_levels(raw.get("admins").unwrap_or(&json!("full")));
        let roles = raw
            .get("roles")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        let id = r
                            .get("role_id")
                            .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))
                            .unwrap_or_default();
                        if id.trim().is_empty() {
                            return None;
                        }
                        let name: String =
                            r.get("name").and_then(Value::as_str).unwrap_or("").chars().take(100).collect();
                        Some((id, name, clean_levels(r.get("areas").unwrap_or(&Value::Null))))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Rules { admins, roles }
    }
    pub fn to_json(&self) -> Value {
        json!({"admins": self.admins, "roles": self.roles.iter().map(|(id, n, a)| json!({"role_id": id, "name": n, "areas": a})).collect::<Vec<_>>()})
    }
}

#[derive(Default)]
pub struct Access {
    pub rules: RwLock<HashMap<String, Rules>>,
}

impl Access {
    pub async fn load(&self, bot: &Bot) -> anyhow::Result<()> {
        let raw = bot.stores.dashboard.access_rules().await?;
        *self.rules.write().unwrap() = raw.iter().map(|(g, r)| (g.clone(), Rules::clean(r))).collect();
        Ok(())
    }

    /// Bot owners from config.yaml; with none set, the owner of any served community counts.
    pub async fn is_owner(&self, bot: &Bot, npub: &str) -> bool {
        let owners: Vec<String> = bot.config().owners().iter().map(|o| o.to_lowercase()).collect();
        if !owners.is_empty() {
            return owners.contains(&npub.to_lowercase());
        }
        for g in communities(bot).await {
            if bot.vector.is_owner(&g, npub) {
                return true;
            }
        }
        false
    }

    pub async fn can_configure(&self, bot: &Bot, gid: &str, npub: &str) -> bool {
        bot.vector.is_owner(gid, npub) || self.is_owner(bot, npub).await
    }

    /// What `npub` may do in `gid`'s dashboard ({} = nothing).
    pub async fn levels(&self, bot: &Bot, gid: &str, npub: &str) -> Levels {
        if self.can_configure(bot, gid, npub).await {
            return full();
        }
        if !bot.vector.members(gid).await.iter().any(|m| m == npub) {
            return Levels::new();
        }
        let rules = self.rules.read().unwrap().get(gid).cloned().unwrap_or(Rules { admins: full(), roles: vec![] });
        let mut grants: Vec<&Levels> = vec![];
        let admin = bot.vector.is_admin(gid, npub) || bot.vector.can(gid, npub, perm::MANAGE_COMMUNITY);
        if admin {
            grants.push(&rules.admins);
        }
        let have = bot.vector.member_roles(gid, npub).await;
        for (id, _, areas) in &rules.roles {
            if have.contains(id) {
                grants.push(areas);
            }
        }
        merge(&grants)
    }

    pub async fn allows(&self, bot: &Bot, gid: &str, npub: &str, area: Option<&str>, write: bool) -> bool {
        let lv = self.levels(bot, gid, npub).await;
        match area {
            None => lv == full(),
            Some("") => !lv.is_empty(),
            Some(a) => {
                lv.get(a).map(String::as_str) == Some("manage")
                    || (!write && lv.get(a).map(String::as_str) == Some("view"))
            }
        }
    }

    pub async fn manageable(&self, bot: &Bot, npub: &str) -> Vec<String> {
        let mut out = vec![];
        for g in communities(bot).await {
            if !self.levels(bot, &g, npub).await.is_empty() {
                out.push(g);
            }
        }
        out
    }

    pub async fn may_sign_in(&self, bot: &Bot, npub: &str) -> bool {
        self.is_owner(bot, npub).await || !self.manageable(bot, npub).await.is_empty()
    }

    /// The community if `npub` may manage it.
    pub async fn guild(&self, bot: &Bot, npub: &str, gid: &str) -> Option<String> {
        if !communities(bot).await.iter().any(|g| g == gid) {
            return None;
        }
        (!self.levels(bot, gid, npub).await.is_empty()).then(|| gid.to_string())
    }
}

pub async fn communities(bot: &Bot) -> Vec<String> {
    let mut out = vec![];
    for g in bot.vector.communities().await {
        if bot.serves(&g).await {
            out.push(g);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_and_levels() {
        assert_eq!(area_of("GET", &["channels"]), (Some(""), false));
        assert_eq!(area_of("POST", &["members", "npub1x", "xp"]), (Some("leveling"), true));
        assert_eq!(area_of("PUT", &["access"]), (None, true));
        assert_eq!(clean_levels(&json!("helper")).get("tickets").map(String::as_str), Some("manage"));
        assert!(clean_levels(&json!({"tickets": "own", "nope": "view"})).is_empty());
        let a = preset("helper").unwrap();
        let b = preset("moderator").unwrap();
        assert_eq!(merge(&[&a, &b]).get("members").map(String::as_str), Some("manage"));
        assert!(clean_npub("nostr:NPUB1pc5sdve5w6wczjhhnzu4te7ayjujlprm2y4ndx044gzsqx0gq64qytz06y").is_some());
        assert!(clean_npub("npub1bad!").is_none());
    }
}
