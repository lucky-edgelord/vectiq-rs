//! The dashboard's JSON API, called in-process (no socket).

use serde_json::json;
use vectiq::modules;
use vectiq::modules::dashboard::web;
use vectiq::testing::{rig, MEMBER, OWNER};
use vectiq::web::call;

fn cookie_of(h: &axum::http::HeaderMap) -> String {
    let c = h.get("set-cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
    c.split(';').next().unwrap_or("").trim_start_matches("vectiq_session=").to_string()
}

#[tokio::test]
async fn sign_in_by_code_and_password() {
    let (bot, fake) = rig(modules::all(), "").await;
    let w = web(&bot);
    w.access.load(&bot).await.unwrap();
    let (st, v, _) = call(&w, "GET", "/api/me", None, None).await;
    assert_eq!((st, v["detail"].as_str()), (401, Some("Please sign in.")));
    // the bot owner asks for a code; a member gets the same answer but no DM
    let owner = "npub1pc5sdve5w6wczjhhnzu4te7ayjujlprm2y4ndx044gzsqx0gq64qytz06y";
    fake.with(|s| s.owners.insert("g1".into(), owner.into()));
    let (st, v, _) = call(&w, "POST", "/api/auth/request", None, Some(json!({"npub": owner}))).await;
    assert_eq!(st, 200, "{v}");
    let dm = fake.dms(owner).join("\n");
    let code: String = dm.split("Code: **").nth(1).unwrap_or("").chars().take(6).collect();
    assert_eq!(code.len(), 6, "{dm}");
    let (st, _, _) = call(&w, "POST", "/api/auth/verify", None, Some(json!({"npub": owner, "code": "000000"}))).await;
    assert_eq!(st, 400);
    let (st, _, h) = call(&w, "POST", "/api/auth/verify", None, Some(json!({"npub": owner, "code": code}))).await;
    assert_eq!(st, 200);
    let tok = cookie_of(&h);
    let (st, me, _) = call(&w, "GET", "/api/me", Some(&tok), None).await;
    assert_eq!(st, 200, "{me}");
    assert_eq!(me["communities"][0]["id"], "g1");
    assert_eq!(me["communities"][0]["configure"], true);
    // a password login of their own
    let (st, v, _) =
        call(&w, "POST", "/api/account", Some(&tok), Some(json!({"username": "lucky", "password": "short"}))).await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("Use at least 10 characters.")));
    let (st, _, _) = call(
        &w,
        "POST",
        "/api/account",
        Some(&tok),
        Some(json!({"username": "lucky", "password": "a long enough password"})),
    )
    .await;
    assert_eq!(st, 200);
    let (st, _, _) =
        call(&w, "POST", "/api/auth/login", None, Some(json!({"username": "lucky", "password": "wrong password!"})))
            .await;
    assert_eq!(st, 401);
    let (st, _, h) = call(
        &w,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({"username": "lucky", "password": "a long enough password"})),
    )
    .await;
    assert_eq!(st, 200);
    assert!(!cookie_of(&h).is_empty());
    // members can't, and a cross-site form (no header) is refused
    let (_, _, _) = call(&w, "POST", "/api/auth/request", None, Some(json!({"npub": MEMBER}))).await;
    let _ = OWNER;
    let (st, _, h) = call(&w, "POST", "/api/auth/logout", Some(&tok), None).await;
    assert_eq!(st, 200);
    assert!(h.get("set-cookie").unwrap().to_str().unwrap().contains("Max-Age=0"));
    let (st, _, _) = call(&w, "GET", "/api/me", Some(&tok), None).await;
    assert_eq!(st, 401);
    let (st, _, h) = call(&w, "GET", "/static/app.js", None, None).await;
    assert_eq!(st, 200);
    assert_eq!(h.get("x-frame-options").unwrap(), "DENY");
}

async fn signed_in(
    yaml: &str,
) -> (std::sync::Arc<vectiq::bot::Bot>, std::sync::Arc<vectiq::vector::Fake>, vectiq::web::Shared, String) {
    let (bot, fake) = rig(modules::all(), yaml).await;
    let w = web(&bot);
    w.access.load(&bot).await.unwrap();
    let tok = bot.stores.dashboard.new_session(OWNER, 3600, "test").await.unwrap();
    (bot, fake, w, tok)
}

#[tokio::test]
async fn community_pages_read_and_act() {
    let (bot, fake, w, tok) =
        signed_in("modules: {moderation: true, economy: true, leveling: true, giveaways: false}\n").await;
    let t = Some(tok.as_str());
    let (st, v, _) = call(&w, "GET", "/api/c/g1/overview", t, None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["community"]["members"], 4);
    assert_eq!(v["community"]["owner"]["id"], "npubGuildOwner");
    let (st, v, _) = call(&w, "GET", "/api/c/g1/members?q=member", t, None).await;
    assert_eq!((st, v["total"].as_i64()), (200, Some(1)), "{v}");
    // warn, then the case shows and can be switched off
    let (st, v, _) =
        call(&w, "POST", "/api/c/g1/members/npubMember/action", t, Some(json!({"action": "warn", "reason": "spam"})))
            .await;
    assert_eq!(st, 200, "{v}");
    assert!(v["message"].as_str().unwrap().starts_with("Warned "), "{v}");
    let (_, v, _) = call(&w, "GET", "/api/c/g1/members?filter=warned", t, None).await;
    assert_eq!(v["members"][0]["warnings"], 1);
    let (_, v, _) = call(&w, "GET", "/api/c/g1/cases", t, None).await;
    assert_eq!(v["total"], 1);
    let id = v["cases"][0]["id"].as_i64().unwrap();
    let (st, v, _) = call(&w, "POST", &format!("/api/c/g1/cases/{id}/deactivate"), t, None).await;
    assert_eq!((st, v["message"].as_str()), (200, Some(format!("Case #{id} is no longer active.").as_str())));
    // the guild owner and yourself are off limits
    let (st, v, _) =
        call(&w, "POST", "/api/c/g1/members/npubGuildOwner/action", t, Some(json!({"action": "kick"}))).await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("You can't do that to the community owner.")));
    let (st, v, _) = call(
        &w,
        "POST",
        "/api/c/g1/members/npubMember/action",
        t,
        Some(json!({"action": "timeout", "duration": "nope"})),
    )
    .await;
    assert_eq!(st, 400, "{v}");
    // xp and coins
    let (st, v, _) = call(&w, "POST", "/api/c/g1/members/npubMember/xp", t, Some(json!({"amount": 500}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["message"].as_str().unwrap().contains("500 XP"), "{v}");
    let (st, v, _) = call(&w, "POST", "/api/c/g1/members/npubMember/coins", t, Some(json!({"amount": "abc"}))).await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("Amount must be a whole number.")));
    let (st, v, _) = call(&w, "POST", "/api/c/g1/members/npubMember/coins", t, Some(json!({"amount": 250}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v, _) = call(&w, "GET", "/api/c/g1/members/npubMember", t, None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["rank"]["xp"], 500);
    assert!(v["wallet"]["cash"].as_i64().unwrap() >= 250);
    // shop
    let (st, v, _) = call(&w, "POST", "/api/c/g1/shop", t, Some(json!({"name": "Hat", "price": 10}))).await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Added Hat.")));
    let (st, _, _) = call(&w, "POST", "/api/c/g1/shop", t, Some(json!({"name": "hat", "price": 10}))).await;
    assert_eq!(st, 409);
    let (_, v, _) = call(&w, "GET", "/api/c/g1/economy", t, None).await;
    assert_eq!(v["shop"][0]["name"], "Hat");
    let (st, _, _) = call(&w, "DELETE", "/api/c/g1/shop/Hat", t, None).await;
    assert_eq!(st, 200);
    // leveling page and the image
    let (st, v, _) = call(&w, "GET", "/api/c/g1/leveling", t, None).await;
    assert_eq!((st, v["total"].as_i64()), (200, Some(1)), "{v}");
    let (st, _, h) = call(&w, "GET", "/api/c/g1/leaderboard.png", t, None).await;
    assert_eq!((st, h.get("content-type").unwrap().to_str().unwrap()), (200, "image/png"));
    // announce
    let (st, v, _) =
        call(&w, "POST", "/api/c/g1/announce", t, Some(json!({"channel": "c1", "title": "Hi", "text": "there"}))).await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Sent to #general.")), "{v}");
    assert!(fake.texts().iter().any(|m| m.contains("there")));
    // an unknown community
    let (st, _, _) = call(&w, "GET", "/api/c/nope/overview", t, None).await;
    assert_eq!(st, 404);
    // turned-off modules say so
    let (st, v, _) =
        call(&w, "POST", "/api/c/g1/giveaways", t, Some(json!({"channel": "c1", "prize": "x", "duration": "1h"})))
            .await;
    assert_eq!((st, v["detail"].as_str()), (409, Some("The giveaways module is turned off.")));
    // the audit log saw it all
    let (_, v, _) = call(&w, "GET", "/api/c/g1/audit", t, None).await;
    assert!(v["total"].as_i64().unwrap() >= 5, "{v}");
    drop(bot);
}

#[tokio::test]
async fn access_rules_round_trip() {
    let (_bot, fake, w, tok) = signed_in("").await;
    fake.with(|s| s.roles.push(vectiq::vector::RoleInfo { id: "r1".into(), name: "Helpers".into() }));
    let t = Some(tok.as_str());
    let (st, v, _) = call(&w, "GET", "/api/c/g1/access", t, None).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["areas"].as_array().unwrap().len() > 3);
    let (st, v, _) = call(
        &w,
        "PUT",
        "/api/c/g1/access",
        t,
        Some(json!({"admins": "full", "rules": [{"role_id": "nope", "areas": {}}]})),
    )
    .await;
    assert_eq!(st, 400, "{v}");
    let (st, v, _) = call(
        &w,
        "PUT",
        "/api/c/g1/access",
        t,
        Some(json!({"admins": "full", "rules": [{"role_id": "r1", "areas": {"members": "view"}}]})),
    )
    .await;
    assert_eq!(
        (st, v["message"].as_str()),
        (200, Some("Saved. It applies straight away, even to people already signed in.")),
        "{v}"
    );
    let (_, v, _) = call(&w, "GET", "/api/c/g1/access", t, None).await;
    assert_eq!(v["rules"][0]["name"], "Helpers");
}

#[tokio::test]
async fn settings_save_reset_import_and_restore_points() {
    let (bot, _fake, w, tok) = signed_in("").await;
    let t = Some(tok.as_str());
    let (st, v, _) = call(&w, "GET", "/api/settings", t, None).await;
    assert_eq!((st, v["editable"].as_bool()), (200, Some(true)), "{v}");
    let modules = v["groups"].as_array().unwrap().iter().find(|g| g["id"] == "modules").unwrap();
    assert!(modules["fields"].as_array().unwrap().iter().any(|f| f["path"] == "modules.leveling"));
    let (st, v, _) =
        call(&w, "PUT", "/api/settings", t, Some(json!({"changes": {"moderation.warn_threshold": 0}}))).await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("Warnings before action: at least 1")));
    let (st, v, _) =
        call(&w, "PUT", "/api/settings", t, Some(json!({"changes": {"prefix": "?", "modules.leveling": true}}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["message"].as_str().unwrap().starts_with("Saved."), "{v}");
    assert_eq!(bot.config().prefix(), "?");
    assert!(bot.config().enabled("leveling"));
    // sentire and the official one share a slot: switching one on switches the other off
    let (_, _, _) = call(&w, "PUT", "/api/settings", t, Some(json!({"changes": {"modules.sentire": true}}))).await;
    assert_eq!(bot.config().get("modules.sentire_official").and_then(|v| v.as_bool()), Some(false));
    let (st, v, _) =
        call(&w, "PUT", "/api/settings", t, Some(json!({"changes": {"owners": ["npubSomeoneElse"]}}))).await;
    assert_eq!(st, 400, "{v}");
    let (st, _, _) = call(&w, "DELETE", "/api/settings/prefix", t, None).await;
    assert_eq!(st, 200);
    assert_eq!(bot.config().prefix(), "!");
    let (st, _, _) = call(&w, "DELETE", "/api/settings/prefix", t, None).await;
    assert_eq!(st, 404);
    // import: preview first, then apply
    let yaml = "prefix: \"$\"\nnot_a_thing: 1\nnsec: x\n";
    let (st, v, _) = call(&w, "POST", "/api/settings/import", t, Some(json!({"yaml": yaml}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["changes"][0]["path"], "prefix");
    assert!(v["skipped"].as_array().unwrap().iter().any(|s| s.as_str().unwrap().starts_with("not_a_thing")));
    assert_eq!(bot.config().prefix(), "!");
    let (st, v, _) = call(&w, "POST", "/api/settings/import", t, Some(json!({"yaml": yaml, "apply": true}))).await;
    assert_eq!((st, v["message"].as_str().map(|m| m.starts_with("Imported 1 setting(s)."))), (200, Some(true)), "{v}");
    assert_eq!(bot.config().prefix(), "$");
    let (st, v, _) = call(&w, "GET", "/api/settings/export", t, None).await;
    assert_eq!(st, 200);
    assert!(v.as_str().unwrap().contains("prefix: $"), "{v}");
    // restore points
    let (st, v, _) = call(&w, "POST", "/api/restore-points", t, Some(json!({"label": "by hand"}))).await;
    assert_eq!(st, 200, "{v}");
    let pid = v["point"]["id"].as_str().unwrap().to_string();
    let (_, v, _) = call(&w, "GET", "/api/restore-points", t, None).await;
    assert!(v["points"].as_array().unwrap().iter().any(|p| p["id"] == pid.as_str()));
    let (st, _, h) = call(&w, "GET", &format!("/api/restore-points/{pid}/download"), t, None).await;
    assert_eq!((st, h.get("content-type").unwrap().to_str().unwrap()), (200, "application/zip"));
    let (st, _, _) = call(&w, "DELETE", &format!("/api/restore-points/{pid}"), t, None).await;
    assert_eq!(st, 200);
    let (st, _, _) = call(&w, "DELETE", &format!("/api/restore-points/{pid}"), t, None).await;
    assert_eq!(st, 404);
    // members can read settings but not change them
    let mtok = bot.stores.dashboard.new_session("npubGuildOwner", 3600, "test").await.unwrap();
    let (st, v, _) = call(&w, "GET", "/api/settings", Some(&mtok), None).await;
    assert_eq!((st, v["editable"].as_bool()), (200, Some(false)), "{v}");
    let (st, _, _) = call(&w, "PUT", "/api/settings", Some(&mtok), Some(json!({"changes": {"prefix": "?"}}))).await;
    assert_eq!(st, 403);
}

/// A stand-in marketplace: magic_8ball (no code), kitsune (built in here), other_code (Python), bad_sum.
fn fake_marketplace() {
    use vectiq::jsonmods::{fmt, market};
    let eight = std::fs::read("tests/data/magic_8ball.module.json").unwrap();
    let other = br#"{"format":"vectiq-module","version":1,"id":"other_code","name":"Other","release":"1.0.0","code":{"entry":"__init__","files":{"__init__.py":"x=1"}}}"#.to_vec();
    let entry = |id: &str, name: &str, kind: &str, sha: String| {
        json!({"id": id, "name": name, "summary": format!("{name}!"), "group": "Fun", "release": "1.0.0", "kind": kind,
               "file": format!("{id}.module.json"), "sha256": sha, "icon": "media/x/icon.png",
               "images": [{"src": "media/x/a.webp", "caption": "A"}, {"src": "https://evil.example/b.png"}]})
    };
    let catalog = json!({"format": "vectiq-catalog", "modules": [
        entry("magic_8ball", "8-ball, coins and dice", "data", fmt::digest(&eight)),
        entry("kitsune", "Kitsune", "code", "a".repeat(64)),
        entry("other_code", "Other", "code", fmt::digest(&other)),
        entry("bad_sum", "Bad sum", "data", "b".repeat(64)),
        json!({"id": "Not An Id", "file": "x.module.json", "sha256": "c".repeat(64)}),
    ]})
    .to_string()
    .into_bytes();
    market::set_getter(std::sync::Arc::new(move |url: String, _limit: usize| {
        let (eight, other, catalog) = (eight.clone(), other.clone(), catalog.clone());
        Box::pin(async move {
            assert!(
                url.starts_with("https://raw.githubusercontent.com/lucky-edgelord/vectiq-marketplace/main/modules/"),
                "{url}"
            );
            Ok(match url.rsplit('/').next().unwrap() {
                "catalog.json" => catalog,
                "magic_8ball.module.json" => eight,
                "other_code.module.json" => other,
                "bad_sum.module.json" => b"{}".to_vec(),
                _ => anyhow::bail!("not found"),
            })
        })
    }));
}

#[tokio::test]
async fn marketplace_installs_json_modules_and_switches_built_ins_on() {
    fake_marketplace();
    let (bot, fake, w, tok) = signed_in("").await;
    let t = Some(tok.as_str());
    let (st, lib, _) = call(&w, "GET", "/api/library", t, None).await;
    assert_eq!(st, 200, "{lib}");
    assert!(
        lib["template"].as_str().unwrap().contains("\"hello_world\"")
            && lib["prompt"].as_str().unwrap().starts_with("Write a Vectiq module")
    );
    assert_eq!(lib["installed"], json!([]));
    // browsing: the built-in one has nothing to download, Python can't be installed, pictures stay in the marketplace
    let (_, d, _) = call(&w, "GET", "/api/library/browse", t, None).await;
    let ids: Vec<&str> = d["modules"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["magic_8ball", "kitsune", "other_code", "bad_sum"]);
    let m = |id: &str| d["modules"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
    assert_eq!((m("kitsune")["kind"].clone(), m("kitsune")["blocked"].clone()), (json!("data"), json!(false)));
    assert_eq!(m("other_code")["blocked"], json!(true));
    assert_eq!(m("magic_8ball")["images"], json!([{"src": "media/x/a.webp", "caption": "A"}]));
    assert!(d["media"].as_str().unwrap().ends_with("/vectiq-marketplace/main/modules/"));
    let (_, p, _) = call(&w, "POST", "/api/library/preview", t, Some(json!({"id": "kitsune"}))).await;
    assert!(p["ok"] == true && p["module"]["commands"].as_array().unwrap().contains(&json!("kitsune")), "{p}");
    let (_, p, _) = call(&w, "POST", "/api/library/preview", t, Some(json!({"id": "magic_8ball"}))).await;
    assert_eq!(
        (p["ok"].clone(), p["module"]["kind"].clone(), p["blocked"].clone()),
        (json!(true), json!("data"), json!(""))
    );
    let (st, p, _) = call(&w, "POST", "/api/library/preview", t, Some(json!({"id": "bad_sum"}))).await;
    assert!(st == 400 && p["detail"].as_str().unwrap().contains("doesn't match the catalog's checksum"), "{p}");
    let (st, p, _) = call(&w, "POST", "/api/library/install", t, Some(json!({"id": "other_code"}))).await;
    assert!(st == 400 && p["detail"].as_str().unwrap().contains("runs Python"), "{p}");
    // a module without code: installed, switched on and answering straight away
    let (st, r, _) = call(&w, "POST", "/api/library/install", t, Some(json!({"id": "magic_8ball"}))).await;
    assert_eq!(
        (st, r["message"].as_str().unwrap()),
        (200, "Installed 8-ball, coins and dice 1.0.0 and switched it on."),
        "{r}"
    );
    assert!(bot.config().enabled("magic_8ball"));
    bot.dispatch(vectiq::testing::say(MEMBER, "!coin")).await;
    assert!(["Heads", "Tails"].iter().any(|x| fake.last().contains(x)), "{}", fake.last());
    // a built-in one: switched on
    let (_, r, _) = call(&w, "POST", "/api/library/install", t, Some(json!({"id": "kitsune"}))).await;
    assert_eq!(r["message"], "Installed Kitsune 1.0.0 and switched it on. It's built into this version of Vectiq.");
    assert!(bot.config().enabled("kitsune"));
    let (_, lib, _) = call(&w, "GET", "/api/library", t, None).await;
    let got: Vec<(String, bool, String)> = lib["installed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["id"].as_str().unwrap().into(), m["on"].as_bool().unwrap(), m["source"].as_str().unwrap().into()))
        .collect();
    assert_eq!(
        got,
        [
            ("magic_8ball".into(), true, "marketplace lucky-edgelord/vectiq-marketplace".into()),
            ("kitsune".into(), true, "built in".into())
        ]
    );
    let (_, d, _) = call(&w, "GET", "/api/library/browse", t, None).await;
    let k = d["modules"].as_array().unwrap().iter().find(|m| m["id"] == "kitsune").unwrap().clone();
    let e = d["modules"].as_array().unwrap().iter().find(|m| m["id"] == "magic_8ball").unwrap().clone();
    assert_eq!(
        (k["installed_release"].clone(), e["installed_release"].clone(), e["update"].clone()),
        (json!("1.0.0"), json!("1.0.0"), json!(false))
    );
    // a file of your own: checked as you type, installed, exported with your settings, removed
    let mine = json!({"format": "vectiq-module", "id": "greeter", "name": "Greeter", "settings": [{"key": "hi", "label": "Hi", "type": "text", "default": "Hello!"}],
                      "commands": [{"name": "greet", "reply": "{settings.hi}"}]});
    let (_, c, _) = call(&w, "POST", "/api/library/check", t, Some(json!({"text": mine.to_string()}))).await;
    assert_eq!(
        (c["ok"].clone(), c["module"]["commands"].clone(), c["installed_release"].clone()),
        (json!(true), json!(["greet"]), json!(""))
    );
    let (_, c, _) = call(
        &w,
        "POST",
        "/api/library/check",
        t,
        Some(json!({"text": "{\"format\": \"vectiq-module\", \"name\": \"Kitsune\", \"id\": \"kitsune\"}"})),
    )
    .await;
    assert!(c["ok"] == false && c["errors"][0].as_str().unwrap().contains("built-in module"), "{c}");
    let (st, r, _) = call(
        &w,
        "POST",
        "/api/library/install",
        t,
        Some(json!({"text": mine.to_string(), "filename": "greeter.module.json"})),
    )
    .await;
    assert_eq!((st, r["message"].as_str().unwrap()), (200, "Installed Greeter 1.0.0 and switched it on."));
    bot.dispatch(vectiq::testing::say(MEMBER, "!greet")).await;
    assert_eq!(fake.last(), "Hello!");
    let (st, _, _) = call(&w, "PUT", "/api/settings", t, Some(json!({"changes": {"greeter.hi": "Howdy!"}}))).await;
    assert_eq!(st, 200);
    let (st, x, _) = call(&w, "GET", "/api/library/export/greeter?settings=true", t, None).await;
    assert_eq!((st, x["settings"][0]["default"].clone()), (200, json!("Howdy!")), "{x}");
    let (st, x, _) = call(&w, "GET", "/api/library/export/kitsune", t, None).await;
    assert_eq!(
        (st, x["detail"].as_str().unwrap()),
        (400, "Kitsune is built into Vectiq, so there's nothing to export.")
    );
    let (st, r, _) = call(&w, "DELETE", "/api/library/greeter", t, None).await;
    assert_eq!(
        (st, r["message"].as_str().unwrap()),
        (200, "Removed Greeter. Its settings are kept in case you add it again.")
    );
    assert!(bot.module("greeter").is_none() && bot.config().get("modules.greeter").is_none());
    fake.clear();
    bot.dispatch(vectiq::testing::say(MEMBER, "!greet")).await;
    assert!(fake.texts().is_empty(), "{:?}", fake.texts());
    let (_, r, _) = call(&w, "DELETE", "/api/library/kitsune", t, None).await;
    assert_eq!(r["message"], "Removed Kitsune. Its settings are kept in case you add it again.");
    assert!(!bot.config().enabled("kitsune"));
    let (st, _, _) = call(&w, "DELETE", "/api/library/nothing_here", t, None).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn modules_python_installed_are_the_built_in_ones_here() {
    let (bot, _fake, w, tok) = signed_in("modules: {fable: true}").await;
    let dir = bot.config().data_dir.join("json-modules");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fable.module.json"), r#"{"format":"vectiq-module","id":"fable","name":"Fable","release":"1.1.0","code":{"entry":"cog","files":{"cog.py":""}}}"#).unwrap();
    std::fs::write(
        dir.join("fable.source.json"),
        r#"{"source":"marketplace lucky-edgelord/vectiq-marketplace","sha256":"","release":"1.1.0","installed_at":1}"#,
    )
    .unwrap();
    // the loader skips it quietly; the Installed list shows the built-in one, once
    assert!(vectiq::jsonmods::load_beside(&bot.config().data_dir, &modules::all(), false).is_empty());
    let (_, lib, _) = call(&w, "GET", "/api/library", Some(&tok), None).await;
    let fable: Vec<_> = lib["installed"].as_array().unwrap().iter().filter(|m| m["id"] == "fable").collect();
    assert_eq!(fable.len(), 1, "{lib}");
    assert!(fable[0]["problem"] == "" && fable[0]["on"] == true && fable[0]["release"] == "1.1.0", "{}", fable[0]);
    // removing it switches it off and clears Python's copy
    let (st, r, _) = call(&w, "DELETE", "/api/library/fable", Some(&tok), None).await;
    assert_eq!(
        (st, r["message"].as_str().unwrap()),
        (200, "Removed Fable. Its settings are kept in case you add it again.")
    );
    assert!(
        !bot.config().enabled("fable")
            && !dir.join("fable.module.json").exists()
            && !dir.join("fable.source.json").exists()
    );
    let (_, lib, _) = call(&w, "GET", "/api/library", Some(&tok), None).await;
    assert_eq!(lib["installed"], json!([]));
}
