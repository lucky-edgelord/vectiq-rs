//! Write Vectiq plugins in Rust.
//!
//! A plugin is a WebAssembly component the Vectiq bot (the Rust version) runs in a sandbox. Its manifest, the
//! `wasm` section of its `.module.json`, declares its commands, the events it wants, its timers, its dashboard
//! page and its permissions; this crate is the code side. Implement [`Plugin`] (every method has a default) and
//! [`export!`] it:
//!
//! ```ignore
//! use vectiq_plugin::{host, CommandCall, Plugin};
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     fn command(call: CommandCall) -> Result<(), String> {
//!         let who = host::name_of(&call.message.author);
//!         vectiq_plugin::reply(&call, &format!("Hello, {who}!"))
//!     }
//! }
//!
//! vectiq_plugin::export!(Hello);
//! ```
//!
//! Build it with `cargo build --release --target wasm32-wasip2`; the `.wasm` in `target/wasm32-wasip2/release`
//! is the plugin. See docs/writing-plugins.md in the Vectiq repository for the manifest and publishing.

#[doc(hidden)]
#[allow(clippy::all)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "../wit",
        world: "plugin",
        pub_export_macro: true,
        export_macro_name: "__export_world",
        default_bindings_module: "vectiq_plugin::bindings",
    });
}

/// Everything the bot offers (see wit/plugin.wit for what each call needs).
pub use bindings::vectiq::plugin::host;
pub use bindings::vectiq::plugin::types::{
    Channel, CommandCall, Event, HttpRequest, HttpResponse, Member, Message, Reaction, ReactionRemoved, Role,
};
pub use serde_json::{self, json, Value};

/// A plugin. Implement what it needs; the rest does nothing.
pub trait Plugin {
    /// Once, after loading. An error keeps it off and shows on the dashboard.
    fn init() -> Result<(), String> {
        Ok(())
    }
    /// One of its declared commands. An error is posted as the bot's failure reply.
    fn command(call: CommandCall) -> Result<(), String> {
        let _ = call;
        Ok(())
    }
    /// An event its manifest asked for (`Event::Ready` always comes).
    fn event(event: Event) {
        let _ = event;
    }
    /// Its dashboard page, in the Python plugin API's shape: `{"title", "sections": [...]}`.
    fn dashboard(community_id: Option<String>, viewer: String) -> Result<Value, String> {
        let _ = (community_id, viewer);
        Err("this plugin has no dashboard page".into())
    }
    /// A button on that page was pressed; return what the person is told.
    fn action(action: String, community_id: Option<String>, viewer: String, data: Value) -> Result<String, String> {
        let _ = (community_id, viewer, data);
        Err(format!("unknown action {action}"))
    }
}

/// Export a [`Plugin`] as the component's entry points.
#[macro_export]
macro_rules! export {
    ($t:ty) => {
        #[doc(hidden)]
        pub struct __VectiqPlugin;
        impl $crate::bindings::Guest for __VectiqPlugin {
            fn init() -> Result<(), String> {
                <$t as $crate::Plugin>::init()
            }
            fn on_command(call: $crate::CommandCall) -> Result<(), String> {
                <$t as $crate::Plugin>::command(call)
            }
            fn on_event(e: $crate::Event) {
                <$t as $crate::Plugin>::event(e)
            }
            fn dashboard_panel(community_id: Option<String>, viewer: String) -> Result<String, String> {
                <$t as $crate::Plugin>::dashboard(community_id, viewer).map(|v| v.to_string())
            }
            fn dashboard_action(
                action: String,
                community_id: Option<String>,
                viewer: String,
                data_json: String,
            ) -> Result<String, String> {
                let data = $crate::serde_json::from_str(&data_json).unwrap_or($crate::Value::Null);
                <$t as $crate::Plugin>::action(action, community_id, viewer, data)
            }
        }
        $crate::bindings::__export_world!(__VectiqPlugin with_types_in $crate::bindings);
    };
}

/// Reply to the message that ran a command.
pub fn reply(call: &CommandCall, text: &str) -> Result<(), String> {
    host::reply(&call.message.chat_id, &call.message.id, text).map(|_| ())
}

/// The plugin's settings (defaults filled in).
pub fn settings() -> Value {
    serde_json::from_str(&host::settings()).unwrap_or(Value::Null)
}

/// One setting as text ("" when it's missing).
pub fn setting(key: &str) -> String {
    match &settings()[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

/// A GET request; the body as text.
pub fn get(url: &str) -> Result<(u16, String), String> {
    let r = host::http(&HttpRequest { method: "GET".into(), url: url.into(), headers: vec![], body: vec![] })?;
    Ok((r.status, String::from_utf8_lossy(&r.body).into_owned()))
}

/// Post a card: `json!({"title": "...", "description": "...", "fields": [{"name", "value", "inline"}]})`.
pub fn card(chat_id: &str, card: &Value) -> Result<String, String> {
    host::send_card(chat_id, &card.to_string())
}

/// Log a line in the bot's log.
pub fn log(text: &str) {
    host::log("info", text);
}
