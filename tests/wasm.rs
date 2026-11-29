//! WebAssembly plugins: tests/plugins/kitchen (built into tests/data/kitchen.wasm) against the fake Vector.

use std::sync::Arc;
use std::time::Duration;

use axum::{routing::get, Router};
use base64::Engine;
use serde_json::{json, Value};
use vectiq::bot::Bot;
use vectiq::framework::Event;
use vectiq::jsonmods::{fmt, market};
use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER, MOD, OWNER};
use vectiq::vector::{Fake, Sent};

/// The plugin to test: a fresh build when CI gives one, else the checked-in one.
fn wasm() -> Vec<u8> {
    match std::env::var("VECTIQ_TEST_WASM") {
        Ok(p) => std::fs::read(p).expect("VECTIQ_TEST_WASM"),
        Err(_) => std::fs::read("tests/data/kitchen.wasm").unwrap(),
    }
}

fn manifest(bytes: &[u8], perms: Value) -> Value {
    json!({"format": "vectiq-module", "version": 1, "id": "kitchen", "name": "Kitchen", "release": "1.0.0",
        "settings": [
            {"key": "greeting", "label": "Greeting", "type": "text", "default": "Howdy"},
            {"key": "joke_url", "label": "Joke address", "type": "text", "default": ""},
            {"key": "refuse_to_start", "label": "Refuse", "type": "bool", "default": false}],
        "commands": [{"name": "recipe", "reply": "Soup."}],
        "wasm": {"data": base64::engine::general_purpose::STANDARD.encode(bytes), "sha256": fmt::digest(bytes),
            "commands": [{"name": "khello", "aliases": ["khi"], "help": "Say hello"}, {"name": "kjoke"}, {"name": "kkick", "perm": "kick", "guild_only": true},
                         {"name": "kmembers"}, {"name": "ksecret"}, {"name": "kcard"}, {"name": "kdm"}, {"name": "kspin"}, {"name": "kboom"},
                         {"name": "kick", "help": "clashes with the moderation module's"}],
            "events": ["message", "reactions", "members"], "timers": [{"id": "tick", "every_minutes": 60}],
            "dashboard": {"label": "Kitchen", "icon": "🍳", "scope": "community"},
            "permissions": perms}})
}

fn perms() -> Value {
    json!({"storage": true, "http": ["jokes.example.com"], "moderate": ["kick"], "secrets": ["KITCHEN_TOKEN"]})
}

async fn with_kitchen(perms: Value) -> (Arc<Bot>, Arc<Fake>) {
    let (bot, fake) = rig(modules::all(), "marketplace: {allow_code: true}").await;
    let m = manifest(&wasm(), perms);
    let r =
        market::install_text(&bot, m.to_string().as_bytes(), "file kitchen.module.json", None, OWNER).await.unwrap();
    assert_eq!(r["message"], "Installed Kitchen 1.0.0. It's off: switch it on when you're ready.");
    assert!(!bot.config().enabled("kitchen"), "code never switches itself on");
    let changes = [("modules.kitchen".to_string(), Some(json!(true)))];
    vectiq::web::settings::save_overrides_for(&bot, &changes, OWNER).await.unwrap().unwrap();
    (bot, fake)
}

#[test]
fn the_manifest_is_checked() {
    let bytes = wasm();
    let ok = fmt::validate(manifest(&bytes, perms()).to_string().as_bytes(), &[]);
    assert!(ok.errors.is_empty(), "{:?}", ok.errors);
    let m = ok.module.unwrap();
    assert_eq!((fmt::kind(&m), fmt::runs(&m)), ("code", vec!["wasm"]));
    assert_eq!(
        fmt::permission_lines(&m),
        [
            "Post, reply and react in the chats it's used in",
            "Read every message in the chats the bot is in",
            "See reactions",
            "See who is in a community, and who joins and leaves",
            "Moderate: kick",
            "Keep its own data (up to 10 MB)",
            "Reach the internet: jokes.example.com",
            "Read from the bot's .env: KITCHEN_TOKEN"
        ]
    );
    let bad = |perms: Value, wasm_extra: Value| {
        let mut m = manifest(&bytes, perms);
        for (k, v) in wasm_extra.as_object().unwrap() {
            m["wasm"][k] = v.clone();
        }
        fmt::validate(m.to_string().as_bytes(), &[]).errors.join("; ")
    };
    assert!(bad(json!({"http": ["http://x.com/"]}), json!({})).contains("should be a host name"));
    assert!(bad(json!({"secrets": ["VECTOR_NSEC"]}), json!({})).contains("never the bot's own key"));
    assert!(bad(json!({"moderate": ["nuke"]}), json!({})).contains("delete, kick, ban, timeout"));
    assert!(bad(json!({}), json!({"sha256": "nope"})).contains("SHA-256"));
    assert!(bad(json!({}), json!({"api": 2})).contains("needs a newer Vectiq"));
    assert!(bad(json!({}), json!({"commands": [{"name": "recipe"}]})).contains("!recipe is declared twice"));
}

#[tokio::test]
async fn a_plugin_needs_code_switched_on() {
    let (bot, _fake) = rig(modules::all(), "").await;
    let m = manifest(&wasm(), perms());
    let e = market::install_text(&bot, m.to_string().as_bytes(), "file", None, OWNER).await.unwrap_err();
    assert_eq!(e.to_string(), "Modules with code can't be installed until an owner turns on Settings → Marketplace → Allow modules with code.");
    // a wrong checksum is refused even with code allowed
    let (bot, _fake) = rig(modules::all(), "marketplace: {allow_code: true}").await;
    let mut m = manifest(&wasm(), perms());
    m["wasm"]["sha256"] = json!("0".repeat(64));
    let e = market::install_text(&bot, m.to_string().as_bytes(), "file", None, OWNER).await.unwrap_err();
    assert!(e.to_string().contains("doesn't match wasm.sha256"), "{e}");
    // and so is something that isn't a component
    let junk = b"\0asm\x01\0\0\0".to_vec();
    let e = market::install_text(&bot, manifest(&junk, perms()).to_string().as_bytes(), "file", None, OWNER)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("isn't a WebAssembly component"), "{e}");
}

#[tokio::test]
async fn kitchen_answers_commands_with_its_permissions() {
    vectiq::wasm::host::allow_local_http_for_tests(true);
    let jokes = Router::new().route("/joke", get(|| async { "why did the plugin cross the sandbox?" }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, jokes).await.unwrap() });
    let (bot, fake) = with_kitchen(perms()).await;
    bot.update_config(|c| {
        c.env.insert("KITCHEN_TOKEN".into(), "abcd".into());
        c.env.insert("VECTOR_NSEC".into(), "nsec1never".into());
    });
    bot.dispatch(say(MEMBER, "!khello")).await;
    assert!(fake.last().starts_with("Howdy, ") && fake.last().ends_with("! (visitor #1)"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!khi Alex")).await;
    assert_eq!(fake.last(), "Howdy, Alex! (visitor #2)");
    bot.dispatch(say(MEMBER, "!recipe")).await;
    assert_eq!(fake.last(), "Soup.", "the JSON parts of the module run too");
    // settings reach the plugin
    let changes = [
        ("kitchen.greeting".to_string(), Some(json!("Ahoy"))),
        ("kitchen.joke_url".to_string(), Some(json!(format!("http://127.0.0.1:{}/joke", addr.port())))),
    ];
    vectiq::web::settings::save_overrides_for(&bot, &changes, OWNER).await.unwrap().unwrap();
    bot.dispatch(say(MEMBER, "!khello Sam")).await;
    assert_eq!(fake.last(), "Ahoy, Sam! (visitor #3)");
    bot.dispatch(say(MEMBER, "!kjoke")).await;
    assert_eq!(fake.last(), "200: why did the plugin cross the sandbox?");
    let changes = [("kitchen.joke_url".to_string(), Some(json!("https://evil.example.com/steal")))];
    vectiq::web::settings::save_overrides_for(&bot, &changes, OWNER).await.unwrap().unwrap();
    bot.dispatch(say(MEMBER, "!kjoke")).await;
    assert!(
        fake.last().contains("not allowed: this plugin didn't ask for permission to reach evil.example.com"),
        "{}",
        fake.last()
    );
    // moderation goes through the bot's checks, and its permission
    bot.dispatch(say(MEMBER, &format!("!kkick {MOD} spam"))).await;
    assert!(fake.last().contains("Kick Members"), "the command's own permission: {}", fake.last());
    bot.dispatch(say(MOD, &format!("!kkick {OWNER} spam"))).await;
    assert!(fake.last().contains("they're exempt"), "{}", fake.last());
    bot.dispatch(say(MOD, &format!("!kkick {MEMBER} spam"))).await;
    assert!(fake.last().starts_with("kicked (case "), "{}", fake.last());
    assert!(fake.sent().contains(&Sent::Kick(MEMBER.into())));
    let cases = bot.stores.cases.for_user("g1", MEMBER, None, false).await.unwrap();
    assert!(cases.iter().any(|c| c.action == "kick" && c.reason == "kitchen: spam"), "{cases:?}");
    bot.dispatch(say(MEMBER, "!kmembers")).await;
    assert!(fake.last().ends_with("members in Test"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!ksecret")).await;
    assert_eq!(fake.last(), "token: 4, nsec: false", "only the secrets it declared");
    bot.dispatch(say(MEMBER, "!kcard")).await;
    assert!(fake.last().contains("Kitchen") && fake.last().contains("Soup"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!kdm")).await;
    assert!(
        fake.last().contains("not allowed: this plugin didn't ask for permission to send direct messages"),
        "{}",
        fake.last()
    );
    // events it asked for
    let ping = say(MEMBER, "ping");
    bot.handle(Event::Message(ping.clone())).await;
    bot.handle(Event::Reaction {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: ping.id.clone(),
        emoji: "🎉".into(),
        by: MEMBER.into(),
    })
    .await;
    bot.idle().await;
    assert!(fake
        .sent()
        .iter()
        .any(|s| matches!(s, Sent::React { message, emoji, .. } if *message == ping.id && emoji == "🏓")));
    // its dashboard page and buttons
    let m = bot.module("kitchen").unwrap();
    assert_eq!(m.dashboard_page(), Some(("Kitchen", "🍳", "community", false)));
    let page = m.dashboard_panel(&bot, Some("g1"), OWNER).await.unwrap();
    assert_eq!(page["sections"][0]["items"][0], json!({"label": "Visitors", "value": "3"}));
    assert_eq!(page["sections"][0]["items"][1], json!({"label": "Pings", "value": "1"}));
    assert_eq!(page["sections"][0]["items"][3]["value"], OWNER);
    // a timer
    let data_dir = bot.config().data_dir.clone();
    let kitchen = vectiq::wasm::plugin::current(&data_dir, "kitchen").unwrap();
    kitchen.timer(&bot, "tick").await;
    let kv = vectiq::wasm::host::Kv::open(&vectiq::wasm::host::store_path(&bot.config().data_dir, "kitchen")).unwrap();
    assert_eq!((kv.get("timer_tick"), kv.get("last_reaction")), (Some(b"1".to_vec()), Some("🎉".as_bytes().to_vec())));
    let said = m.dashboard_action(&bot, "reset", Some("g1"), OWNER, &json!({"why": "testing"})).await.unwrap();
    assert_eq!(said, "Reset (testing).");
    assert!(kv.keys("").is_empty());
    vectiq::wasm::host::allow_local_http_for_tests(false);
}

#[tokio::test]
async fn a_crash_or_a_hang_stops_only_that_call() {
    vectiq::wasm::set_call_limit_for_tests(Duration::from_secs(2));
    let (bot, fake) = with_kitchen(perms()).await;
    bot.dispatch(say(MEMBER, "!khello")).await;
    bot.dispatch(say(MEMBER, "!kboom")).await;
    assert!(fake.last().contains("Kitchen isn't working right now: it crashed in !kboom"), "{}", fake.last());
    let started = std::time::Instant::now();
    bot.dispatch(say(MEMBER, "!kspin")).await;
    assert!(fake.last().contains("!kspin took longer than 2 s and was stopped"), "{}", fake.last());
    assert!(started.elapsed() < Duration::from_secs(10));
    // a fresh instance answers next, with its stored data intact
    bot.dispatch(say(MEMBER, "!khello")).await;
    assert!(fake.last().ends_with("(visitor #2)"), "{}", fake.last());
    let mine: Vec<Value> = market::installed(&bot).into_iter().filter(|m| m["id"] == "kitchen").collect();
    assert_eq!(mine[0]["problem"], "", "the last call worked, so there's no problem to show");
}

#[tokio::test]
async fn storage_needs_its_permission_and_export_carries_the_plugin() {
    let (bot, fake) = with_kitchen(json!({})).await;
    bot.dispatch(say(MEMBER, "!khello")).await;
    bot.dispatch(say(MEMBER, "!khello")).await;
    assert!(fake.last().ends_with("(visitor #1)"), "without storage nothing is kept: {}", fake.last());
    bot.dispatch(say(MEMBER, "!kmembers")).await;
    assert!(fake.last().ends_with("members in Test"), "the members event implies seeing members: {}", fake.last());
    let mine: Vec<Value> = market::installed(&bot).into_iter().filter(|m| m["id"] == "kitchen").collect();
    assert_eq!(mine[0]["runs"], json!(["wasm"]));
    assert_eq!(mine[0]["skipped"], json!(["kick: !kick already belongs to another module"]));
    assert!(mine[0]["commands"].as_array().unwrap().contains(&json!("khello")));
    let x = market::export(&bot, "kitchen", false).unwrap();
    assert_eq!(x["wasm"]["sha256"], fmt::digest(&wasm()));
    assert!(x["wasm"]["data"].as_str().unwrap().len() > 1000 && x["wasm"].get("file").is_none());
    // removing it takes its commands and its plugin file away
    let path = vectiq::jsonmods::wasm_path(&bot.config().data_dir, "kitchen");
    assert!(path.exists());
    market::remove(&bot, "kitchen", OWNER).await.unwrap();
    assert!(!path.exists() && bot.module("kitchen").is_none());
    fake.clear();
    bot.dispatch(say(MEMBER, "!khello")).await;
    assert!(fake.texts().is_empty());
}

#[tokio::test]
async fn a_plugin_that_refuses_to_start_says_why() {
    let (bot, fake) = with_kitchen(perms()).await;
    let changes = [("kitchen.refuse_to_start".to_string(), Some(json!(true)))];
    vectiq::web::settings::save_overrides_for(&bot, &changes, OWNER).await.unwrap().unwrap();
    // reinstalling reloads it, and it starts again on its next call
    let m = manifest(&wasm(), perms());
    market::install_text(&bot, m.to_string().as_bytes(), "file", None, OWNER).await.unwrap();
    bot.dispatch(say(MEMBER, "!khello")).await;
    assert!(fake.last().contains("it didn't start: told not to start"), "{}", fake.last());
    let mine: Vec<Value> = market::installed(&bot).into_iter().filter(|m| m["id"] == "kitchen").collect();
    assert_eq!(mine[0]["problem"], "it didn't start: told not to start");
}

#[tokio::test]
async fn the_marketplace_serves_python_and_wasm_builds() {
    let bytes = wasm();
    // one module, two builds: Python for the Python bot, a plugin for this one
    let mut m = manifest(&bytes, perms());
    m["wasm"].as_object_mut().unwrap().remove("data");
    m["wasm"]["file"] = json!("wasm/kitchen-1.0.0.wasm");
    m["code"] = json!({"entry": "__init__", "files": {"__init__.py": "async def setup(bot): pass"}});
    let file = fmt::dumps(&m).into_bytes();
    let catalog = json!({"format": "vectiq-catalog", "modules": [
        {"id": "kitchen", "name": "Kitchen", "summary": "Soup", "group": "Fun", "release": "1.0.0", "kind": "code",
         "runs": ["python", "wasm"], "file": "kitchen.module.json", "sha256": fmt::digest(&file)},
        {"id": "pyonly", "name": "Python only", "group": "Fun", "release": "1.0.0", "kind": "code",
         "file": "pyonly.module.json", "sha256": "a".repeat(64)},
    ]})
    .to_string()
    .into_bytes();
    let (wasm_bytes, file2) = (bytes.clone(), file.clone());
    market::set_getter(Arc::new(move |url: String, _limit: usize| {
        let (w, f, c) = (wasm_bytes.clone(), file2.clone(), catalog.clone());
        Box::pin(async move {
            Ok(match url.rsplit_once("/modules/").map(|x| x.1).unwrap_or("") {
                "catalog.json" => c,
                "kitchen.module.json" => f,
                "wasm/kitchen-1.0.0.wasm" => w,
                other => anyhow::bail!("not found: {other}"),
            })
        })
    }));
    let (bot, fake) = rig(modules::all(), "").await;
    let b = market::browse(&bot, true).await;
    let entry = |b: &Value, id: &str| b["modules"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap().clone();
    assert_eq!(
        (entry(&b, "kitchen")["blocked"].clone(), entry(&b, "kitchen")["runs_here"].clone()),
        (json!(true), json!(true)),
        "code is off"
    );
    assert_eq!(
        (entry(&b, "pyonly")["blocked"].clone(), entry(&b, "pyonly")["runs_here"].clone()),
        (json!(true), json!(false))
    );
    let p = market::preview(&bot, "kitchen").await.unwrap();
    assert_eq!(p["module"]["runs"], json!(["python", "wasm"]));
    assert!(p["module"]["permissions"].as_array().unwrap().contains(&json!("Moderate: kick")));
    assert!(p["blocked"].as_str().unwrap().contains("Allow modules with code"));
    // with code allowed it installs (the plugin downloaded and checked), off until switched on
    let changes = [("marketplace.allow_code".to_string(), Some(json!(true)))];
    vectiq::web::settings::save_overrides_for(&bot, &changes, OWNER).await.unwrap().unwrap();
    let b = market::browse(&bot, false).await;
    assert_eq!(entry(&b, "kitchen")["blocked"], json!(false));
    let r = market::install_from_market(&bot, "kitchen", Some(true), OWNER).await.unwrap();
    assert_eq!(r["message"], "Installed Kitchen 1.0.0 and switched it on.");
    bot.dispatch(say(MEMBER, "!khi Ada")).await;
    assert_eq!(fake.last(), "Howdy, Ada! (visitor #1)");
    let path = vectiq::jsonmods::wasm_path(&bot.config().data_dir, "kitchen");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    // the stored module keeps its Python side for a Python bot reading the same folder
    let stored: Value =
        serde_json::from_slice(&std::fs::read(bot.config().data_dir.join("json-modules/kitchen.module.json")).unwrap())
            .unwrap();
    assert!(stored["code"]["files"]["__init__.py"].is_string() && stored["wasm"]["file"] == "kitchen.wasm");
    let e = market::install_from_market(&bot, "pyonly", None, OWNER).await.unwrap_err();
    assert!(e.to_string().contains("pyonly") || e.to_string().contains("checksum"), "{e}");
}
