//! A small Vectiq plugin: `!hello` greets people and remembers how often, `!dadjoke` fetches a joke, and a
//! dashboard page shows the counts with a button to reset them. Its manifest is hello.module.json.

use vectiq_plugin::{host, json, reply, setting, CommandCall, HttpRequest, Plugin, Value};

struct Hello;

/// How many times someone was greeted (kept in the plugin's own storage).
fn greeted(npub: &str) -> u64 {
    host::store_get(&format!("greeted:{npub}"))
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

impl Plugin for Hello {
    fn command(call: CommandCall) -> Result<(), String> {
        let who = &call.message.author;
        match call.name.as_str() {
            "hello" => {
                let n = greeted(who) + 1;
                host::store_set(&format!("greeted:{who}"), n.to_string().as_bytes())?;
                let name = host::name_of(who);
                let times = if n == 1 { "first time".to_string() } else { format!("{n} times now") };
                reply(&call, &format!("{}, {name}! ({times})", setting("greeting")))
            }
            "dadjoke" => {
                let r = host::http(&HttpRequest {
                    method: "GET".into(),
                    url: "https://icanhazdadjoke.com/".into(),
                    headers: vec![("accept".into(), "application/json".into())],
                    body: vec![],
                })?;
                let joke: Value =
                    vectiq_plugin::serde_json::from_slice(&r.body).map_err(|_| "the joke site answered oddly")?;
                reply(&call, joke["joke"].as_str().unwrap_or("I forgot the punchline."))
            }
            _ => Ok(()),
        }
    }

    fn dashboard(_community: Option<String>, _viewer: String) -> Result<Value, String> {
        let keys = host::store_keys("greeted:");
        let total: u64 = keys.iter().map(|k| greeted(k.trim_start_matches("greeted:"))).sum();
        Ok(json!({"title": "Hello", "refresh": 30, "sections": [
            {"type": "status", "items": [
                {"label": "People greeted", "value": keys.len()},
                {"label": "Hellos", "value": total, "tone": "green"},
            ]},
            {"type": "actions", "items": [{"id": "reset", "label": "Forget everyone", "kind": "danger",
                                           "confirm": "Start counting again?", "owner": true}]},
        ]}))
    }

    fn action(action: String, _c: Option<String>, _v: String, _data: Value) -> Result<String, String> {
        if action != "reset" {
            return Err(format!("unknown action {action}"));
        }
        for k in host::store_keys("greeted:") {
            host::store_delete(&k);
        }
        Ok("Forgotten. Everyone gets a first hello again.".into())
    }
}

vectiq_plugin::export!(Hello);
