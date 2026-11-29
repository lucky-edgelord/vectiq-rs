//! The CAPTCHA verification page (`verification.mode: captcha`), Python `dashboard/verify_page.py`.
//!
//! Served by the dashboard when it's on, or by a small server of its own when it isn't. The flow is
//! GateBot's (https://gitworkshop.dev/henk.tech/Gatebot, MIT): a personal one-time link, an optional
//! age, a CAPTCHA, and a device check.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};
use serde_json::{json, Value};

use super::{ClientIp, Shared};
use crate::db::i;
use crate::modules::verification as ver;

pub const DEVICE_COOKIE: &str = "vq_device";
const JS: &str = include_str!("../../assets/dashboard/verify.js");

const STYLE: &str = r#"
:root{color-scheme:light dark;--ink:#1d2330;--soft:#5b6476;--bg:#f3f5f8;--card:#fff;--line:#d9dee7;--go:#3b5bdb;--good:#2b8a3e;--bad:#c92a2a}
@media (prefers-color-scheme:dark){:root{--ink:#e8ebf1;--soft:#9aa3b5;--bg:#12151c;--card:#1b2029;--line:#2c3340;--go:#748ffc;--good:#69db7c;--bad:#ff8787}}
*{box-sizing:border-box}body{margin:0;min-height:100vh;display:grid;place-items:center;background:var(--bg);color:var(--ink);
font:16px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;padding:24px}
main{width:min(420px,100%);background:var(--card);border:1px solid var(--line);border-radius:14px;padding:28px}
h1{font-size:1.35rem;margin:0 0 4px}p{margin:0 0 18px;color:var(--soft)}label{display:block;font-weight:600;margin-bottom:6px}
input{width:100%;font:inherit;padding:10px 12px;border:1px solid var(--line);border-radius:8px;background:transparent;color:inherit;margin-bottom:18px}
#captcha{min-height:70px;margin-bottom:18px}
button{width:100%;font:inherit;font-weight:600;padding:11px;border:0;border-radius:8px;background:var(--go);color:#fff;cursor:pointer}
button:disabled{opacity:.45;cursor:default}button:focus-visible,input:focus-visible{outline:3px solid var(--go);outline-offset:2px}
.status{margin:16px 0 0;min-height:1.5em}.good{color:var(--good);font-weight:600}.bad{color:var(--bad)}
small{display:block;margin-top:18px;color:var(--soft);font-size:.82rem}
"#;

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// Extra hosts each provider loads frames and assets from.
fn extra(host: &str) -> &'static str {
    match host {
        "www.google.com" => "https://www.google.com https://www.gstatic.com",
        "www.recaptcha.net" => "https://www.recaptcha.net https://www.gstatic.com",
        "hcaptcha.com" | "js.hcaptcha.com" => "https://*.hcaptcha.com",
        _ => "",
    }
}

pub fn csp_for(script_url: &str) -> String {
    let host = script_url.split("://").nth(1).and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or("");
    let origin = if host.is_empty() { String::new() } else { format!("https://{host}") };
    let allowed = format!("{origin} {}", extra(host)).trim().to_string();
    format!(
        "default-src 'self'; script-src 'self' {allowed}; frame-src {allowed}; connect-src 'self' {allowed}; \
         style-src 'self' 'unsafe-inline' {allowed}; img-src 'self' data: {allowed}; \
         frame-ancestors 'none'; base-uri 'none'; form-action 'self'"
    )
}

fn page(status: u16, title: &str, body: &str, csp: &str) -> Response {
    let doc = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
         <meta name=robots content=noindex><title>{}</title><style>{STYLE}</style></head><body><main>{body}</main></body></html>",
        escape(title)
    );
    let mut r = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        doc,
    )
        .into_response();
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn device_ok(d: &str) -> bool {
    d.len() == 32 && d.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn device_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().strip_prefix(&format!("{DEVICE_COOKIE}=")).map(String::from))
        .next()
}

fn json_reply(status: u16, message: &str) -> Response {
    let mut r = (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), axum::Json(json!({"message": message})))
        .into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn script() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript"), (header::CACHE_CONTROL, "no-cache")], JS).into_response()
}

async fn show(State(web): State<Shared>, headers: HeaderMap, Path(token): Path<String>) -> Response {
    let bot = &web.bot;
    let (provider, site_key, script_url) = {
        let c = bot.config();
        (
            c.str("verification.captcha.provider", "CAPTCHA"),
            c.str("verification.captcha.site_key", ""),
            c.str("verification.captcha.script_url", ""),
        )
    };
    let csp = csp_for(&script_url);
    if !bot.config().enabled("verification") || ver::mode(bot) != "captcha" {
        return page(
            404,
            "Verification",
            "<h1>Verification is off</h1><p>This community doesn't use web verification.</p>",
            &csp,
        );
    }
    let minutes = ver::vi(bot, "link_minutes", 10);
    let link = bot.stores.gate.link(&token, minutes).await.unwrap_or_default();
    let Some(link) = link.filter(|l| i(l, "used") == 0) else {
        let used = matches!(bot.stores.gate.link(&token, minutes).await, Ok(Some(_)));
        let what = if used { "already been used" } else { "expired" };
        return page(
            if used { 400 } else { 404 },
            "Link not valid",
            &format!(
                "<h1>This link has {what}</h1><p>Type <b>!verify</b> in the community to get a new one by DM.</p>"
            ),
            &csp,
        );
    };
    let gid = crate::db::s(&link, "guild_id");
    let scope = ver::scope(bot, &gid).await;
    let name = bot.vector.community_name(&scope).await;
    let name = escape(if name.is_empty() { "the community" } else { &name });
    let min_age = ver::vi(bot, "min_age", 0);
    let age = if ver::needs_age(bot) {
        let hint = if min_age > 0 {
            format!("You must be at least {min_age} to join.")
        } else {
            "Used only to offer the adults-only role.".into()
        };
        format!("<label for=age>Your age</label><input id=age name=age type=number inputmode=numeric min=1 max=120 required aria-describedby=agehint><p id=agehint>{hint}</p>")
    } else {
        String::new()
    };
    let privacy = if bot.config().bool("verification.device_check", true) {
        format!(
            " To stop one person verifying many accounts, a scrambled marker of this device is kept for {} days. It isn't linked to your account.",
            ver::vi(bot, "device_check_days", 30)
        )
    } else {
        String::new()
    };
    let conf = escape(&json!({"siteKey": site_key, "scriptUrl": script_url}).to_string());
    let body = format!(
        "<div id=verify data-config=\"{conf}\"><h1>Verify for {name}</h1>\
         <p>Complete the check below to start talking. No sign-in, key or download is needed.</p>\
         <form id=form>{age}<div id=captcha></div><button id=go type=submit disabled>Verify</button></form>\
         <p id=status class=status role=status aria-live=polite></p>\
         <small>{} checks you're human.{privacy}</small></div><script src=/verify-assets/verify.js></script>",
        escape(&provider)
    );
    let mut r = page(200, &format!("Verify for {name}"), &body, &csp);
    let device = device_of(&headers).filter(|d| device_ok(d)).unwrap_or_else(|| {
        use rand::Rng;
        let b: [u8; 16] = rand::thread_rng().gen();
        b.iter().map(|x| format!("{x:02x}")).collect()
    });
    let secure = if ver::public_url(bot).starts_with("https://") { "; Secure" } else { "" };
    if let Ok(v) = HeaderValue::from_str(&format!(
        "{DEVICE_COOKIE}={device}; Max-Age={}; Path=/verify; HttpOnly; SameSite=Lax{secure}",
        400 * 86400
    )) {
        r.headers_mut().insert(header::SET_COOKIE, v);
    }
    r
}

async fn submit(
    State(web): State<Shared>,
    Extension(ip): Extension<ClientIp>,
    headers: HeaderMap,
    Path(token): Path<String>,
    raw: Bytes,
) -> Response {
    let bot = &web.bot;
    let off = !bot.config().enabled("verification") || ver::mode(bot) != "captcha";
    if off {
        return json_reply(404, "Verification is off.");
    }
    if !headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("application/json"))
    {
        return json_reply(415, "Send JSON.");
    }
    let Ok(Value::Object(data)) = serde_json::from_slice::<Value>(&raw) else { return json_reply(400, "Send JSON.") };
    let raw_fp = data.get("fingerprint").and_then(Value::as_str).unwrap_or("");
    let Some(fp) = crate::stores::members::canonical_fingerprint(raw_fp) else {
        return json_reply(400, "Verification couldn't finish. Reload the page and try again.");
    };
    let age = match data.get("age") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_i64().filter(|a| v.is_i64() && (1..=120).contains(a)) {
            Some(a) => Some(a),
            None => return json_reply(400, "Enter your age as a number from 1 to 120."),
        },
    };
    let device = device_of(&headers).filter(|d| device_ok(d));
    let captcha: String = data
        .get("captcha")
        .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))
        .unwrap_or_default()
        .chars()
        .take(4096)
        .collect();
    let ip = Some(ip.0).filter(|x| x != "?");
    match ver::finish(bot, &token, &captcha, age, ip.as_deref(), device.as_deref(), Some(&fp)).await {
        Ok((code, message)) => json_reply(code, &message),
        Err(e) => {
            tracing::warn!("web verification failed: {e}");
            json_reply(500, "Verification couldn't finish. Try again in a minute.")
        }
    }
}

pub fn routes(r: Router<Shared>) -> Router<Shared> {
    r.route("/verify-assets/verify.js", get(script)).route("/verify/{token}", get(show).post(submit))
}
