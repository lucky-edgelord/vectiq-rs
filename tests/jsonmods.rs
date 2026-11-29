//! JSON modules: the marketplace's data modules run by the Rust runtime.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use vectiq::framework::{Event, Module};
use vectiq::jsonmods::{fill, fmt, heard, DataModule, Runner};
use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER};
use vectiq::vector::Sent;

fn module(name: &str) -> serde_json::Value {
    let raw = std::fs::read(format!("tests/data/{name}.module.json")).unwrap();
    let c = fmt::validate(&raw, &["moderation"]);
    assert!(c.errors.is_empty(), "{:?}", c.errors);
    c.module.unwrap()
}

async fn with(names: &[&str], yaml: &str) -> (Arc<vectiq::bot::Bot>, Arc<vectiq::vector::Fake>) {
    let mut all = modules::all();
    for n in names {
        all.push(Arc::new(Runner(DataModule::new(module(n), &[]))) as Arc<dyn Module>);
    }
    let on: Vec<String> = names.iter().map(|n| format!("{n}: true")).collect();
    rig(all, &format!("modules: {{{}}}\n{yaml}", on.join(", "))).await
}

#[test]
fn placeholders_and_matching() {
    let mut v = HashMap::new();
    v.insert("user", "Ann".to_string());
    let mut s = serde_json::Map::new();
    s.insert("rules".into(), json!(["a", "b"]));
    assert_eq!(
        fill("{user} {settings.rules} {nope} {settings.missing} {", &v, &s),
        "Ann a, b {nope} {settings.missing} {"
    );
    let p = vec!["gm".to_string()];
    assert!(heard("word", &p, "GM everyone"));
    assert!(!heard("word", &p, "gmail is down"));
    assert!(heard("contains", &["invite link".into()], "where is the  Invite   link?"));
    assert!(heard("exact", &["hi".into()], " hi "));
}

#[test]
fn checker_skips_broken_parts() {
    let raw = json!({"format": "vectiq-module", "version": 1, "name": "My Thing!", "commands": [
        {"name": "ok", "reply": "fine"}, {"name": "Bad Name", "reply": "x"}, {"name": "silent"}],
        "timers": [{"channel": "general", "at": "25:00", "replies": ["x"]}]})
    .to_string();
    let c = fmt::validate(raw.as_bytes(), &[]);
    let m = c.module.unwrap();
    assert_eq!(m["id"], "my_thing");
    assert_eq!(m["commands"].as_array().unwrap().len(), 1);
    assert_eq!(m["commands"][0]["help"], "The ok command");
    assert!(m.get("timers").is_none());
    assert!(c.warnings.len() >= 3, "{:?}", c.warnings);
    let bad = fmt::validate(br#"{"format": "nope"}"#, &[]);
    assert!(bad.module.is_none());
    let taken = fmt::validate(br#"{"format": "vectiq-module", "id": "moderation", "name": "x"}"#, &["moderation"]);
    assert!(taken.errors[0].contains("built-in"));
}

#[tokio::test]
async fn magic_8ball_and_rules_commands_reply() {
    let (bot, fake) = with(&["magic_8ball", "server_rules", "good_vibes"], "").await;
    bot.dispatch(say(MEMBER, "!8ball will it work?")).await;
    assert!(!fake.last().is_empty());
    bot.dispatch(say(MEMBER, "!rules")).await;
    let rules = fake.last();
    assert!(rules.contains("Be kind") && rules.contains("Rules of"), "{rules}");
    bot.dispatch(say(MEMBER, "!hug Bob")).await;
    assert!(fake.last().contains("hugs Bob") || fake.last().contains("gives Bob a big hug"), "{}", fake.last());
    // a cooldown keeps the second one quiet
    let before = fake.sent().len();
    bot.dispatch(say(MEMBER, "!hug Bob")).await;
    assert_eq!(fake.sent().len(), before);
}

#[tokio::test]
async fn autoresponders_react_and_reply_once_per_cooldown() {
    let (bot, fake) = with(&["good_vibes", "server_rules"], "").await;
    bot.handle(Event::Message(say(MEMBER, "good morning all"))).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(fake.sent().iter().any(|s| matches!(s, Sent::React { emoji, .. } if emoji == "☀️")));
    bot.handle(Event::Message(say(MEMBER, "what are the rules here"))).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(fake.last(), "The rules are one command away: !rules");
    let n = fake.texts().len();
    bot.handle(Event::Message(say(MEMBER, "rules again"))).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(fake.texts().len(), n);
}

#[tokio::test]
async fn switched_off_modules_stay_quiet_and_settings_apply() {
    let mut all = modules::all();
    all.push(Arc::new(Runner(DataModule::new(module("faq_helper"), &[]))));
    let (bot, fake) = rig(all, "faq_helper: {invite: \"Use the link in #welcome\"}\n").await;
    bot.dispatch(say(MEMBER, "!invite")).await;
    assert!(fake.texts().is_empty());
    bot.update_config(|c| {
        let mut o = c.overrides.clone();
        o.insert("modules.faq_helper".into(), json!(true));
        c.apply_overrides(o).unwrap();
    });
    bot.dispatch(say(MEMBER, "!invite")).await;
    assert_eq!(fake.last(), "Use the link in #welcome");
}

#[tokio::test]
async fn loads_installed_files_and_skips_code_and_clashes() {
    let dir = std::env::temp_dir().join(format!("vq-json-{}", std::process::id()));
    let folder = dir.join("json-modules");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::copy("tests/data/magic_8ball.module.json", folder.join("magic_8ball.module.json")).unwrap();
    std::fs::write(folder.join("coded.module.json"), json!({"format": "vectiq-module", "id": "coded", "name": "Coded", "code": {"entry": "cog", "files": {"cog.py": ""}}}).to_string()).unwrap();
    std::fs::write(folder.join("clash.module.json"), json!({"format": "vectiq-module", "id": "clash", "name": "Clash", "commands": [{"name": "ping", "reply": "pong!"}, {"name": "pong", "reply": "ping!"}]}).to_string()).unwrap();
    let loaded = vectiq::jsonmods::load_beside(&dir, &modules::all(), false);
    let ids: Vec<&str> = loaded.iter().map(|m| m.id()).collect();
    assert_eq!(ids, vec!["clash", "magic_8ball"]);
    let clash = loaded.iter().find(|m| m.id() == "clash").unwrap();
    assert_eq!(clash.commands().iter().map(|c| c.name).collect::<Vec<_>>(), vec!["pong"]);
    let meta = vectiq::jsonmods::loaded();
    assert!(meta.iter().any(|m| m["name"] == "clash" && m["skipped"][0].as_str().unwrap().contains("!ping")));
    let _ = std::fs::remove_dir_all(dir);
}
