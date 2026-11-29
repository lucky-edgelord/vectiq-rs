//! The test plugin: every part of the plugin API, for tests/wasm.rs.

use vectiq_plugin::{host, json, reply, setting, CommandCall, Event, Plugin, Value};

struct Kitchen;

fn bump(key: &str) -> u64 {
    let n =
        host::store_get(key).and_then(|v| String::from_utf8(v).ok()).and_then(|s| s.parse().ok()).unwrap_or(0u64) + 1;
    let _ = host::store_set(key, n.to_string().as_bytes());
    n
}

fn read(key: &str) -> String {
    host::store_get(key).map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_else(|| "0".into())
}

impl Plugin for Kitchen {
    fn init() -> Result<(), String> {
        if setting("refuse_to_start") == "true" {
            return Err("told not to start".into());
        }
        host::log("info", "kitchen is up");
        Ok(())
    }

    fn command(call: CommandCall) -> Result<(), String> {
        let m = &call.message;
        match call.name.as_str() {
            "khello" => {
                let who = call.args.first().cloned().unwrap_or_else(|| host::name_of(&m.author));
                let n = bump("visitors");
                reply(&call, &format!("{}, {who}! (visitor #{n})", setting("greeting")))
            }
            "kjoke" => {
                let (status, body) = vectiq_plugin::get(&setting("joke_url"))?;
                reply(&call, &format!("{status}: {body}"))
            }
            "kkick" => {
                let g = m.community_id.clone().ok_or("only in a community")?;
                let target = call.args.first().ok_or("who?")?;
                let reason = call.args[1..].join(" ");
                let done = host::moderate("kick", &g, target, &reason, 0)?;
                reply(&call, &format!("kicked ({done})"))
            }
            "kmembers" => {
                let g = m.community_id.clone().ok_or("only in a community")?;
                let n = host::members(&g)?.len();
                reply(&call, &format!("{n} members in {}", host::community_name(&g)))
            }
            "ksecret" => {
                let s = host::secret("KITCHEN_TOKEN");
                let other = host::secret("VECTOR_NSEC");
                reply(&call, &format!("token: {}, nsec: {}", s.map(|v| v.len()).unwrap_or(0), other.is_some()))
            }
            "kcard" => {
                vectiq_plugin::card(
                    &m.chat_id,
                    &json!({"title": "Kitchen", "description": "Hot and ready",
                    "fields": [{"name": "Dish", "value": "Soup", "inline": true}]}),
                )?;
                Ok(())
            }
            "kdm" => {
                host::dm(&m.author, "psst")?;
                Ok(())
            }
            "kspin" => loop {
                std::hint::black_box(0);
            },
            "kboom" => panic!("the kitchen is on fire"),
            other => Err(format!("unknown command {other}")),
        }
    }

    fn event(event: Event) {
        match event {
            Event::Message(m) if m.text == "ping" => {
                let _ = host::react(&m.chat_id, &m.id, "🏓");
                bump("pings");
            }
            Event::ReactionAdded(r) => {
                let _ = host::store_set("last_reaction", r.emoji.as_bytes());
            }
            Event::MemberJoined(_) => {
                bump("joined");
            }
            Event::Timer(id) => {
                bump(&format!("timer_{id}"));
            }
            _ => {}
        }
    }

    fn dashboard(community_id: Option<String>, viewer: String) -> Result<Value, String> {
        Ok(json!({"title": "Kitchen", "refresh": 10, "sections": [
            {"type": "status", "items": [
                {"label": "Visitors", "value": read("visitors")},
                {"label": "Pings", "value": read("pings")},
                {"label": "Community", "value": community_id.unwrap_or_default()},
                {"label": "Viewer", "value": viewer},
            ]},
            {"type": "actions", "items": [{"id": "reset", "label": "Reset", "kind": "danger", "owner": true}]},
        ]}))
    }

    fn action(action: String, _c: Option<String>, _v: String, data: Value) -> Result<String, String> {
        match action.as_str() {
            "reset" => {
                for k in host::store_keys("") {
                    host::store_delete(&k);
                }
                Ok(format!("Reset ({}).", data["why"].as_str().unwrap_or("no reason")))
            }
            a => Err(format!("unknown action {a}")),
        }
    }
}

vectiq_plugin::export!(Kitchen);
