//! Managing channels, categories and roles: the dashboard routes, the MCP server, the CAPTCHA page and the
//! Discord-compatible webhook endpoint, all in-process.

use serde_json::{json, Value};
use vectiq::modules;
use vectiq::modules::dashboard::web;
use vectiq::testing::{rig, OWNER};
use vectiq::web::call;

#[tokio::test]
async fn structure_routes_build_a_community() {
    let (bot, fake) = rig(modules::all(), "").await;
    let w = web(&bot);
    w.access.load(&bot).await.unwrap();
    let tok = bot.stores.dashboard.new_session(OWNER, 3600, "t").await.unwrap();
    let t = Some(tok.as_str());
    let (st, v, _) = call(&w, "POST", "/api/c/g1/categories", t, Some(json!({"name": "Staff"}))).await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Created Staff.")), "{v}");
    let (st, v, _) = call(
        &w,
        "POST",
        "/api/c/g1/channels",
        t,
        Some(json!({"name": "mod-log", "category": "staff", "private": true})),
    )
    .await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Created #mod-log.")), "{v}");
    let cid = v["channel"]["id"].as_str().unwrap().to_string();
    let (st, v, _) = call(&w, "POST", "/api/c/g1/channels", t, Some(json!({"name": "x", "kind": "stage"}))).await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("kind must be text, voice or forum")));
    let (st, v, _) = call(
        &w,
        "PATCH",
        &format!("/api/c/g1/channels/{cid}"),
        t,
        Some(json!({"topic": "staff only", "read_only": true})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["channel"]["read_only"], true);
    let (st, v, _) = call(
        &w,
        "POST",
        "/api/c/g1/roles",
        t,
        Some(json!({"name": "Mods", "permissions": ["kick_members", "ban_members"], "colour": "#1abc9c"})),
    )
    .await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Created Mods.")), "{v}");
    let (st, v, _) = call(&w, "POST", "/api/c/g1/roles", t, Some(json!({"name": "Bad", "permissions": ["fly"]}))).await;
    assert_eq!(st, 400);
    assert!(v["detail"].as_str().unwrap().starts_with("unknown permission: fly"), "{v}");
    let (st, v, _) = call(
        &w,
        "PUT",
        "/api/c/g1/overwrites",
        t,
        Some(json!({"where": "mod-log", "target": "Mods", "allow": ["send_messages"]})),
    )
    .await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Saved Mods in mod-log.")), "{v}");
    let (st, v, _) = call(
        &w,
        "PUT",
        "/api/c/g1/overwrites",
        t,
        Some(json!({"where": "mod-log", "target": "Mods", "allow": ["kick_members"], "deny": ["kick_members"]})),
    )
    .await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("can't both allow and deny: kick_members")));
    let (st, v, _) =
        call(&w, "PUT", "/api/c/g1/everyone", t, Some(json!({"permissions": ["view_channel", "send_messages"]}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v, _) = call(&w, "GET", "/api/c/g1/structure", t, None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["categories"][0]["name"], "Staff");
    let ch = &v["categories"][0]["channels"][0];
    assert_eq!(
        (ch["name"].as_str(), ch["topic"].as_str(), ch["private"].as_bool()),
        (Some("mod-log"), Some("staff only"), Some(true))
    );
    assert!(
        ch["overwrites"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["name"] == "Mods" && o["allow"] == json!(["send_messages"])),
        "{ch}"
    );
    let mods = v["roles"].as_array().unwrap().iter().find(|r| r["name"] == "Mods").unwrap();
    assert_eq!(
        (mods["colour"].as_str(), mods["permissions"].clone()),
        (Some("#1abc9c"), json!(["kick_members", "ban_members"]))
    );
    assert_eq!(v["everyone"], json!(["view_channel", "send_messages"]));
    assert_eq!(v["permissions"].as_array().unwrap().len(), 26);
    // edit, reorder and delete
    let rid = mods["id"].as_str().unwrap().to_string();
    let (st, _, _) = call(&w, "PATCH", &format!("/api/c/g1/roles/{rid}"), t, Some(json!({"name": "Moderators"}))).await;
    assert_eq!(st, 200);
    let (st, v, _) = call(&w, "PUT", "/api/c/g1/roles-order", t, Some(json!({"order": ["Moderators"]}))).await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Role order saved.")));
    let (st, v, _) = call(&w, "DELETE", "/api/c/g1/categories/Staff", t, None).await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Deleted Staff. Its channels moved out of it.")));
    let (st, v, _) = call(&w, "DELETE", &format!("/api/c/g1/channels/{cid}"), t, None).await;
    assert_eq!((st, v["message"].as_str()), (200, Some("Deleted #mod-log.")));
    let (st, v, _) = call(&w, "DELETE", "/api/c/g1/roles/everyone", t, None).await;
    assert_eq!((st, v["detail"].as_str()), (400, Some("@everyone can't be deleted")));
    let (st, _, _) = call(&w, "DELETE", &format!("/api/c/g1/roles/{rid}"), t, None).await;
    assert_eq!(st, 200);
    assert!(fake.with(|s| s.roles.iter().all(|r| r.id != rid)));
    let (_, v, _) = call(&w, "GET", "/api/c/g1/audit", t, None).await;
    assert!(v["entries"].as_array().unwrap().iter().any(|e| e["action"] == "created channel"));
}

async fn rpc(srv: &vectiq::mcp::Server, method: &str, params: Value) -> Value {
    vectiq::mcp::answer(srv, &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).await.unwrap()
}

fn tool_text(v: &Value) -> (bool, String) {
    (v["result"]["isError"].as_bool().unwrap(), v["result"]["content"][0]["text"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn mcp_tools_list_and_call() {
    let (bot, fake) = rig(modules::all(), "").await;
    let srv = vectiq::mcp::Server { bot: bot.clone(), token: "t".into(), read_only: false };
    let v = rpc(&srv, "initialize", json!({"protocolVersion": "2025-03-26"})).await;
    assert_eq!(v["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(v["result"]["serverInfo"]["name"], "Vectiq");
    assert!(vectiq::mcp::answer(&srv, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await
        .is_none());
    let v = rpc(&srv, "tools/list", json!({})).await;
    let names: Vec<&str> =
        v["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"create_channel") && names.contains(&"list_communities"), "{names:?}");
    let v = rpc(&srv, "tools/call", json!({"name": "list_communities", "arguments": {}})).await;
    let (bad, text) = tool_text(&v);
    assert!(!bad);
    assert!(text.contains("\"id\":\"g1\""), "{text}");
    let v = rpc(
        &srv,
        "tools/call",
        json!({"name": "send_message", "arguments": {"channel": "general", "text": "hello from mcp"}}),
    )
    .await;
    assert!(!tool_text(&v).0, "{v}");
    assert_eq!(fake.last(), "hello from mcp");
    let v =
        rpc(&srv, "tools/call", json!({"name": "send_message", "arguments": {"channel": "nope", "text": "x"}})).await;
    assert_eq!(tool_text(&v), (true, "no channel called 'nope'".into()));
    let v = rpc(
        &srv,
        "tools/call",
        json!({"name": "moderate", "arguments": {"member": "npubMember", "action": "warn", "reason": "spam"}}),
    )
    .await;
    assert!(!tool_text(&v).0, "{v}");
    assert_eq!(bot.stores.cases.warnings("g1", "npubMember").await.unwrap().len(), 1);
    let v =
        rpc(&srv, "tools/call", json!({"name": "change_setting", "arguments": {"path": "prefix", "value": "?"}})).await;
    assert!(!tool_text(&v).0, "{v}");
    assert_eq!(bot.config().prefix(), "?");
    let v = rpc(&srv, "tools/call", json!({"name": "set_module", "arguments": {"name": "sentire", "on": true}})).await;
    assert!(!tool_text(&v).0, "{v}");
    assert!(bot.config().enabled("sentire"));
    let v = rpc(&srv, "tools/call", json!({"name": "create_channel", "arguments": {}})).await;
    assert_eq!(tool_text(&v), (true, "name: Field required".into()));
    let (_, n) = bot.stores.dashboard.audit_log(None, 50, 0).await.map(|r| ((), r.len())).unwrap();
    assert!(n >= 3);
    // read-only leaves only the tools that look
    let ro = vectiq::mcp::Server { bot: bot.clone(), token: "t".into(), read_only: true };
    let v = rpc(&ro, "tools/list", json!({})).await;
    assert!(v["result"]["tools"].as_array().unwrap().iter().all(|t| t["name"] != "send_message"));
    let v =
        rpc(&ro, "tools/call", json!({"name": "send_message", "arguments": {"channel": "general", "text": "x"}})).await;
    assert!(tool_text(&v).0);
    // the HTTP side wants the token
    use tower::ServiceExt;
    let app = vectiq::mcp::router(std::sync::Arc::new(srv), "/mcp");
    let req = |auth: &str| {
        axum::http::Request::post("/mcp")
            .header("authorization", auth)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"jsonrpc": "2.0", "id": 7, "method": "ping"}).to_string()))
            .unwrap()
    };
    assert_eq!(app.clone().oneshot(req("Bearer wrong")).await.unwrap().status(), 401);
    let r = app.oneshot(req("Bearer t")).await.unwrap();
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn captcha_page_shows_and_refuses_bad_input() {
    let (bot, _fake) = rig(modules::all(), "modules: {verification: true}\nverification: {mode: captcha}\n").await;
    let w = web(&bot);
    let token = bot.stores.gate.new_link("g1", "npubMember", "c1").await.unwrap();
    let (st, page, h) = call(&w, "GET", &format!("/verify/{token}"), None, None).await;
    assert_eq!(st, 200);
    let page = page.as_str().unwrap();
    assert!(page.contains("Verify for "), "{page}");
    assert!(h.get("set-cookie").unwrap().to_str().unwrap().starts_with("vq_device="));
    assert!(h.get("content-security-policy").unwrap().to_str().unwrap().contains("https://challenges.cloudflare.com"));
    let (st, _, _) = call(&w, "GET", "/verify/nope", None, None).await;
    assert_eq!(st, 404);
    let (st, v, _) = call(&w, "POST", &format!("/verify/{token}"), None, Some(json!({"fingerprint": "junk"}))).await;
    assert_eq!(
        (st, v["message"].as_str()),
        (400, Some("Verification couldn't finish. Reload the page and try again."))
    );
    let fp = json!(["v1", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]).to_string();
    let (st, v, _) =
        call(&w, "POST", &format!("/verify/{token}"), None, Some(json!({"fingerprint": fp, "age": 500}))).await;
    assert_eq!((st, v["message"].as_str()), (400, Some("Enter your age as a number from 1 to 120.")));
    let (st, _, h) = call(&w, "GET", "/verify-assets/verify.js", None, None).await;
    assert_eq!((st, h.get("content-type").unwrap().to_str().unwrap()), (200, "text/javascript"));
}

#[tokio::test]
async fn discord_webhooks_post_into_a_channel() {
    use tower::ServiceExt;
    let (bot, fake) = rig(modules::all(), "").await;
    let path = std::env::temp_dir().join(format!("vq-hooks-{}.db", std::process::id()));
    let store = std::sync::Arc::new(vectiq::webhooks::Store::open(&path).unwrap());
    let (wh, token) = store.create("ci", "c1", Some("g1"), None).unwrap();
    let app =
        vectiq::web::hooks::router(bot.clone(), store.clone(), Some("adminkey".into()), "https://hooks.example".into());
    let post = |uri: String, body: Value, extra: Option<(&'static str, &'static str)>| {
        let mut r = axum::http::Request::post(uri).header("content-type", "application/json");
        if let Some((k, v)) = extra {
            r = r.header(k, v);
        }
        r.body(axum::body::Body::from(body.to_string())).unwrap()
    };
    let base = format!("/api/webhooks/{}/{token}", wh.id);
    let r = app
        .clone()
        .oneshot(post(
            format!("{base}?wait=true"),
            json!({"content": "build passed", "username": "CI", "embeds": [{"title": "main", "color": 5814783}]}),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!((body["content"].as_str(), body["author"]["username"].as_str()), (Some("build passed"), Some("CI")));
    assert_eq!(body["embeds"][0]["title"], "main");
    let last = fake.last();
    assert!(last.starts_with("**CI**\nbuild passed") && last.contains("main"), "{last}");
    // wrong token, empty message, slack, github
    let r = app
        .clone()
        .oneshot(post(format!("/api/v10/webhooks/{}/nope", wh.id), json!({"content": "x"}), None))
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = app.clone().oneshot(post(base.clone(), json!({}), None)).await.unwrap();
    assert_eq!(r.status(), 400);
    let r = app.clone().oneshot(post(format!("{base}/slack"), json!({"text": "deploy done"}), None)).await.unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(fake.last(), "deploy done");
    let gh = json!({"repository": {"full_name": "a/b"}, "sender": {"login": "me"}, "action": "opened", "issue": {"number": 4, "title": "Bug", "body": "it broke"}});
    let r = app.clone().oneshot(post(format!("{base}/github"), gh, Some(("x-github-event", "issues")))).await.unwrap();
    assert_eq!(r.status(), 204);
    assert!(fake.last().contains("[a/b] Issue opened: #4 Bug"), "{}", fake.last());
    // admin API
    let r = app
        .clone()
        .oneshot(post(
            "/admin/webhooks".into(),
            json!({"channel_id": "c1", "name": "x"}),
            Some(("authorization", "Bearer adminkey")),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert!(body["url"].as_str().unwrap().starts_with("https://hooks.example/api/webhooks/"));
    let r = app
        .clone()
        .oneshot(post("/admin/webhooks".into(), json!({"channel_id": "c1"}), Some(("authorization", "Bearer wrong"))))
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // rate limit: 5 per 2 seconds
    let mut last = 0;
    for _ in 0..6 {
        last =
            app.clone().oneshot(post(base.clone(), json!({"content": "spam"}), None)).await.unwrap().status().as_u16();
    }
    assert_eq!(last, 429);
    let _ = std::fs::remove_file(path);
}
