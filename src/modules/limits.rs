//! Role-based command limits: only certain roles may use a command, or every command of a module
//! (Python `cogs/limits.py`, with the fixes from its live test).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use crate::bot::Bot;
use crate::embed::{fail, ok, Embed};
use crate::framework::{denied, Command, Ctx, GlobalCheck, Module};
use crate::vector::perm;

const KEY: &str = "command_limits";
/// Managing the limits can never be limited away.
const EXEMPT: [&str; 2] = ["limit", "limits"];

pub struct Limits;

/// Names a rule can use for this command, most specific first: `tickets list`, `tickets`, then its module.
pub fn names(cmd: &Command) -> Vec<String> {
    let mut out = vec![];
    let mut parts: Vec<&str> = cmd.qualified.split(' ').collect();
    while !parts.is_empty() {
        out.push(parts.join(" ").to_lowercase());
        parts.pop();
    }
    if !cmd.module.is_empty() {
        out.push(cmd.module.to_lowercase());
    }
    out
}

pub fn rule_for(cmd: &Command, limits: &Map<String, Value>) -> Option<(String, Vec<String>)> {
    for n in names(cmd) {
        if let Some((k, v)) = limits.iter().find(|(k, _)| k.to_lowercase() == n) {
            let roles = v
                .as_array()
                .map(|a| a.iter().map(|r| r.as_str().map(String::from).unwrap_or_else(|| r.to_string())).collect())
                .unwrap_or_default();
            return Some((k.clone(), roles));
        }
    }
    None
}

pub async fn get(bot: &Bot, gid: &str) -> Map<String, Value> {
    match bot.stores.settings.get(gid, KEY).await {
        Ok(Some(Value::Object(m))) => m,
        _ => Map::new(),
    }
}

pub async fn save(bot: &Bot, gid: &str, name: &str, role_ids: &[String]) -> anyhow::Result<()> {
    let mut limits = get(bot, gid).await;
    limits.retain(|k, _| !k.eq_ignore_ascii_case(name));
    if !role_ids.is_empty() {
        limits.insert(name.to_string(), Value::from(role_ids.to_vec()));
    }
    bot.stores.settings.set(gid, KEY, &Value::Object(limits)).await
}

/// What can be limited: every command (qualified) and every module title.
pub fn targets(bot: &Bot) -> (Vec<String>, Vec<String>) {
    let mut cmds: Vec<String> = bot
        .walk()
        .iter()
        .map(|c| c.qualified.clone())
        .filter(|q| !EXEMPT.contains(&q.split(' ').next().unwrap_or("")))
        .collect();
    cmds.sort();
    cmds.dedup();
    let mut mods: Vec<String> = bot.active().iter().map(|m| m.title().to_string()).filter(|t| t != "Limits").collect();
    mods.sort();
    (cmds, mods)
}

/// The proper name of a command or module, or None if it's unknown or exempt.
pub fn known(bot: &Bot, name: &str) -> Option<String> {
    let low = name.trim().to_lowercase();
    if EXEMPT.contains(&low.split(' ').next().unwrap_or("")) {
        return None;
    }
    let (cmds, mods) = targets(bot);
    cmds.into_iter().chain(mods).find(|x| x.to_lowercase() == low)
}

pub async fn role_names(bot: &Bot, gid: &str, ids: &[String]) -> String {
    let roles = bot.vector.roles(gid).await;
    ids.iter()
        .map(|i| {
            roles.iter().find(|r| &r.id == i).map(|r| r.name.clone()).unwrap_or_else(|| format!("(deleted role {i})"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

async fn check(ctx: Ctx, cmd: Arc<Command>) -> Result<(), crate::framework::CmdError> {
    let Some(gid) = ctx.guild().map(String::from) else { return Ok(()) };
    let root = cmd.qualified.split(' ').next().unwrap_or("");
    if EXEMPT.contains(&root) {
        return Ok(());
    }
    let Some((name, roles)) = rule_for(&cmd, &get(&ctx.bot, &gid).await) else { return Ok(()) };
    let me = ctx.author();
    if ctx.is_owner() || ctx.bot.vector.is_owner(&gid, me) || ctx.bot.vector.is_admin(&gid, me) {
        return Ok(());
    }
    let mine: HashSet<String> = ctx.bot.vector.member_roles(&gid, me).await.into_iter().collect();
    if roles.iter().any(|r| mine.contains(r)) {
        return Ok(());
    }
    let all = ctx.bot.vector.roles(&gid).await;
    let mut shown: Vec<String> = all.iter().filter(|r| roles.contains(&r.id)).map(|r| r.name.clone()).collect();
    if shown.is_empty() {
        shown.push("a role you don't have".into());
    }
    Err(denied(format!("`{name}` is limited to: {}.", shown.join(", "))))
}

#[async_trait]
impl Module for Limits {
    fn id(&self) -> &'static str {
        ""
    }
    fn title(&self) -> &'static str {
        "Limits"
    }
    fn global_check(&self) -> Option<GlobalCheck> {
        Some(Arc::new(|ctx, cmd| Box::pin(check(ctx, cmd))))
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("limit")
                .usage("<command or module> <roles>")
                .help("Limit a command or module to roles: `!limit ban Moderator, Admin`. `!limit clear ban` removes it.")
                .perm(perm::MANAGE_COMMUNITY)
                .run(|ctx: Ctx| async move {
                    let gid = ctx.gid()?;
                    let (Some(target), roles) = (ctx.arg(0).map(String::from), ctx.rest(1)) else {
                        ctx.send(fail(format!(
                            "Say what and who: `{p}limit <command or module> <role>, <role>`. `{p}limits` lists what is limited.",
                            p = ctx.p()
                        )))
                        .await?;
                        return Ok(());
                    };
                    if roles.trim().is_empty() {
                        ctx.send(fail(format!(
                            "Say what and who: `{p}limit <command or module> <role>, <role>`. `{p}limits` lists what is limited.",
                            p = ctx.p()
                        )))
                        .await?;
                        return Ok(());
                    }
                    let Some(name) = known(&ctx.bot, &target) else {
                        ctx.send(fail(format!("I don't know a command or module called `{target}`."))).await?;
                        return Ok(());
                    };
                    let refs: Vec<String> = if roles.contains(',') {
                        roles.split(',').map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect()
                    } else {
                        roles.split_whitespace().map(String::from).collect()
                    };
                    let (mut found, mut missing) = (vec![], vec![]);
                    for r in refs {
                        match ctx.bot.find_role(&gid, &r).await {
                            Some(role) => found.push(role),
                            None => missing.push(format!("`{r}`")),
                        }
                    }
                    if !missing.is_empty() {
                        ctx.send(fail(format!("No role called {}.", missing.join(", ")))).await?;
                        return Ok(());
                    }
                    save(&ctx.bot, &gid, &name, &found.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
                    let who = found.iter().map(|r| r.name.clone()).collect::<Vec<_>>().join(", ");
                    ctx.send(ok(format!("`{name}` is now limited to {who}. Admins and the owner can always use it."))).await?;
                    Ok(())
                })
                .sub(Command::new("clear").alias("remove").alias("off").usage("<target>").help("Remove a limit.").perm(perm::MANAGE_COMMUNITY).run(
                    |ctx: Ctx| async move {
                        let gid = ctx.gid()?;
                        let target = ctx.rest(0);
                        if target.is_empty() {
                            return Err(crate::framework::usage("target is a required argument that is missing."));
                        }
                        let limits = get(&ctx.bot, &gid).await;
                        let Some(name) = limits.keys().find(|k| k.eq_ignore_ascii_case(&target)).cloned() else {
                            ctx.send(fail(format!("`{target}` isn't limited."))).await?;
                            return Ok(());
                        };
                        save(&ctx.bot, &gid, &name, &[]).await?;
                        ctx.send(ok(format!("`{name}` is open to everyone again."))).await?;
                        Ok(())
                    },
                )),
            Command::new("limits").help("Everything that is limited to roles.").perm(perm::MANAGE_COMMUNITY).run(|ctx: Ctx| async move {
                let gid = ctx.gid()?;
                let limits = get(&ctx.bot, &gid).await;
                if limits.is_empty() {
                    ctx.send(ok("Nothing is limited. Use `!limit <command or module> <role>`.")).await?;
                    return Ok(());
                }
                let mut keys: Vec<&String> = limits.keys().collect();
                keys.sort();
                let mut lines = vec![];
                for k in keys {
                    let ids: Vec<String> =
                        limits[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                    lines.push(format!("`{k}`: {}", role_names(&ctx.bot, &gid, &ids).await));
                }
                ctx.embed(&Embed::new(format!("Command limits ({})", limits.len())).description(lines.join("\n"))).await?;
                Ok(())
            }),
        ]
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Limits)
}
