//! The MCP server module: lets Claude or any MCP client manage your communities through Vectiq
//! (Python `cogs/mcp.py`). The server itself is [`crate::mcp`].

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{Command, Ctx, Event, Module};

#[derive(Default)]
pub struct State {
    stop: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    pub error: Mutex<String>,
    started: std::sync::atomic::AtomicBool,
}

pub fn url(bot: &Bot) -> String {
    let c = bot.config();
    let host = c.str("mcp.host", "127.0.0.1");
    let host = if host == "0.0.0.0" || host == "::" { "127.0.0.1".to_string() } else { host };
    format!("http://{host}:{}{}", c.i64("mcp.port", 8770), c.str("mcp.path", "/mcp"))
}

pub fn running(bot: &Bot) -> bool {
    bot.state::<State>().stop.lock().unwrap().as_ref().is_some_and(|s| !s.is_closed())
}

/// Start (or restart) the server.
pub async fn start(bot: &Arc<Bot>) {
    let st = bot.state::<State>();
    if let Some(stop) = st.stop.lock().unwrap().take() {
        let _ = stop.send(());
        // give the old listener a moment to let go of the port
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let token = match crate::mcp::token_for(bot) {
        Ok(t) => t,
        Err(e) => {
            *st.error.lock().unwrap() = format!("Couldn't make a token: {e}");
            tracing::error!("mcp: couldn't make a token: {e}");
            return;
        }
    };
    let (host, port, path, read_only, env, dir) = {
        let c = bot.config();
        (
            c.str("mcp.host", "127.0.0.1"),
            c.i64("mcp.port", 8770),
            c.str("mcp.path", "/mcp"),
            c.bool("mcp.read_only", false),
            c.str("mcp.token_env", "VECTIQ_MCP_TOKEN"),
            c.data_dir.clone(),
        )
    };
    let listener = match tokio::net::TcpListener::bind((host.as_str(), port as u16)).await {
        Ok(l) => l,
        Err(e) => {
            *st.error.lock().unwrap() = format!("Couldn't listen on {host}:{port}: {e}");
            tracing::error!("mcp: couldn't listen on {host}:{port}: {e}");
            return;
        }
    };
    let srv = Arc::new(crate::mcp::Server { bot: bot.clone(), token, read_only });
    let app = crate::mcp::router(srv, &path);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    *st.stop.lock().unwrap() = Some(tx);
    st.error.lock().unwrap().clear();
    tokio::spawn(async move {
        let r = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await;
        if let Err(e) = r {
            tracing::error!("MCP server stopped: {e}");
        }
    });
    tracing::info!("MCP server on {} (token in {}/mcp-token or ${env})", url(bot), dir.display());
}

fn how_to(bot: &Bot) -> String {
    let c = bot.config();
    format!(
        "**Address:** `{}`\n**Token:** sent as `Authorization: Bearer <token>`. It's in `{}/mcp-token` on the bot's computer (or ${}).\n\
         **Claude Desktop and other stdio apps:** add a server that runs `vectiq --mcp` in the bot's folder.\n**Mode:** {}",
        url(bot),
        c.data_dir.display(),
        c.str("mcp.token_env", "VECTIQ_MCP_TOKEN"),
        if c.bool("mcp.read_only", false) { "read-only" } else { "can change things" }
    )
}

pub struct Mcp;

#[async_trait]
impl Module for Mcp {
    fn id(&self) -> &'static str {
        "mcp"
    }
    fn title(&self) -> &'static str {
        "MCP"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("mcp").help("How to connect an AI assistant to Vectiq over MCP.").owner().run(
            |ctx: Ctx| async move {
                let state = if running(&ctx.bot) {
                    "🟢 running".to_string()
                } else {
                    format!("🔴 not running {}", ctx.bot.state::<State>().error.lock().unwrap())
                };
                let text = format!("**State:** {state}\n{}", how_to(&ctx.bot));
                ctx.send(Embed::new("MCP").description(text).to_markdown()).await?;
                Ok(())
            },
        )]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if matches!(event, Event::Ready)
            && bot.vector.sdk().is_some()
            && !bot.state::<State>().started.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            start(bot).await;
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("MCP", "⌘", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let on = running(bot);
        let (read_only, dir) = {
            let c = bot.config();
            (c.bool("mcp.read_only", false), c.data_dir.display().to_string())
        };
        let err = bot.state::<State>().error.lock().unwrap().clone();
        Ok(
            json!({"title": "MCP", "subtitle": "Let Claude or another AI assistant manage your communities.", "sections": [
            {"type": "status", "items": [
                {"label": "Server", "value": if on { "Running" } else { "Not running" }, "tone": if on { "green" } else { "red" }},
                {"label": "Tools", "value": crate::mcp::list(read_only).len()},
                {"label": "Mode", "value": if read_only { "Read-only" } else { "Can change things" }},
                {"label": "Address", "value": url(bot), "mono": true}]},
            {"type": "text", "title": "Connect", "text": format!(
                "Remote clients: use the address above with the header Authorization: Bearer <token>. The token is in {dir}/mcp-token on the bot's computer.\n\
                 Claude Desktop: add a server whose command is `vectiq --mcp`, run in the bot's folder; it reads the token itself.\n\
                 Everything an assistant changes is in the audit log as 'mcp'.{}", if err.is_empty() { String::new() } else { format!("\n⚠️ {err}") })},
            {"type": "actions", "items": [{"id": "rotate", "label": "New token", "kind": "danger",
                "confirm": "Connected assistants stop working until they get the new token.", "owner": true}]}]}),
        )
    }
    async fn dashboard_action(
        &self,
        bot: &Arc<Bot>,
        action: &str,
        _gid: Option<&str>,
        _viewer: &str,
        _data: &Value,
    ) -> anyhow::Result<String> {
        if action != "rotate" {
            anyhow::bail!("unknown action");
        }
        let dir = bot.config().data_dir.clone();
        let _ = std::fs::remove_file(dir.join("mcp-token"));
        start(bot).await;
        Ok(format!("New token written to {}/mcp-token.", dir.display()))
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Mcp)
}
