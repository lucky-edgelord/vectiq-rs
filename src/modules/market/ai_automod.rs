//! AI automod: an LLM judges each message against the community's rules (marketplace `ai_automod`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::{bounded, choices, field, n, s, section};
use crate::bot::Bot;
use crate::embed::Embed;
use crate::enforce::{enforce, exempt, Catch};
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::perm;

pub const ID: &str = "ai_automod";

const PROMPT: &str = "You moderate a chat community. Its rules:
{rules}

Decide whether the message below breaks a rule. Answer with JSON only, like
{\"flag\": false, \"rule\": \"\", \"reason\": \"\"}
Set \"flag\" to true only for a clear break. Jokes, disagreement and swearing that isn't aimed at someone are fine.";

pub fn defaults() -> Value {
    json!({"base_url": "http://localhost:11434/v1", "model": "llama3.2", "api_key_env": "",
           "rules": "No harassment or hate. No spam or scams. No sexual content. No sharing personal information.",
           "action": "delete", "timeout_minutes": 10, "min_chars": 12, "max_per_minute": 30, "exempt_roles": [], "exempt_channels": []})
}

pub fn meta() -> Value {
    json!({"name": ID, "label": "AI automod", "help": "An AI model reads each message against your rules and removes what breaks them",
           "group": "Safety", "slot": "automod", "fields": [
        field(ID, "base_url", "API address", "text", "An OpenAI-compatible /v1 address (OpenAI, OpenRouter, Ollama, LM Studio...)"),
        field(ID, "model", "Model", "text", ""),
        field(ID, "api_key_env", "API key variable", "text", "Name of the .env variable with the key"),
        field(ID, "rules", "Your rules", "longtext", "Plain words; the model judges messages against them"),
        choices(field(ID, "action", "What to do", "enum", ""), &["delete", "warn", "timeout", "log"]),
        bounded(field(ID, "min_chars", "Shortest message to check", "int", ""), 1, 2000),
        bounded(field(ID, "max_per_minute", "Most checks per minute", "int", ""), 1, 10000),
    ]})
}

#[derive(Debug, Default, PartialEq)]
pub struct Verdict {
    pub flag: bool,
    pub rule: String,
    pub reason: String,
}

/// The model's answer: the first `{...}` in it, read as JSON.
pub fn parse(reply: &str) -> Verdict {
    let data = match (reply.find('{'), reply.rfind('}')) {
        (Some(a), Some(z)) if z > a => serde_json::from_str::<Value>(&reply[a..=z]).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let text = |k: &str| match &data[k] {
        Value::String(t) => t.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    let flag = match &data["flag"] {
        Value::Bool(b) => *b,
        Value::Number(x) => x.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(t) => !t.is_empty(),
        _ => false,
    };
    Verdict { flag, rule: text("rule"), reason: text("reason") }
}

/// Ask the model about one message.
pub async fn ask(bot: &Bot, cfg: &Map<String, Value>, text: &str) -> anyhow::Result<Verdict> {
    let key = bot.config().env_var(&s(cfg, "api_key_env"));
    let body = json!({"model": s(cfg, "model"), "temperature": 0, "messages": [
        {"role": "system", "content": PROMPT.replace("{rules}", &s(cfg, "rules"))},
        {"role": "user", "content": text.chars().take(2000).collect::<String>()}]});
    let client = vector_sdk::net::build_http_client(Duration::from_secs(30)).map_err(|e| anyhow::anyhow!(e))?;
    let mut req = client
        .post(format!("{}/chat/completions", s(cfg, "base_url").trim_end_matches('/')))
        .header("content-type", "application/json");
    if !key.is_empty() {
        req = req.header("authorization", format!("Bearer {key}"));
    }
    let r = req.body(body.to_string()).send().await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let v: Value = serde_json::from_str(&r.text().await.map_err(|e| anyhow::anyhow!("{e:?}"))?)?;
    let reply =
        v["choices"][0]["message"]["content"].as_str().ok_or_else(|| anyhow::anyhow!("no answer in the reply"))?;
    Ok(parse(reply))
}

#[derive(Default)]
struct Budget(Mutex<VecDeque<Instant>>);

impl Budget {
    fn take(&self, per_minute: i64) -> bool {
        let now = Instant::now();
        let mut q = self.0.lock().unwrap();
        while q.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60)) {
            q.pop_front();
        }
        if q.len() as i64 >= per_minute {
            return false;
        }
        q.push_back(now);
        true
    }
}

pub struct AiAutomod;

#[async_trait]
impl Module for AiAutomod {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "AI automod"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("aicheck")
            .usage("<text>")
            .help("Ask the AI about a message without removing anything.")
            .perm(perm::MANAGE_MESSAGES)
            .run(|ctx: Ctx| async move {
                let text = ctx.need_rest(0, "text")?;
                let cfg = section(&ctx.bot, ID, &defaults());
                match ask(&ctx.bot, &cfg, &text).await {
                    Err(e) => {
                        ctx.send(format!("❌ The model didn't answer: {e}")).await?;
                    }
                    Ok(v) => {
                        let mut t = if v.flag { "🚫 Would remove".to_string() } else { "✅ Fine".to_string() };
                        if !v.rule.is_empty() {
                            t += &format!("\n**Rule:** {}", v.rule);
                        }
                        if !v.reason.is_empty() {
                            t += &format!("\n**Why:** {}", v.reason);
                        }
                        ctx.embed(&Embed::new("AI automod").description(t)).await?;
                    }
                }
                Ok(())
            })]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        let Event::Message(m) = event else { return };
        let Some(gid) = m.community_id.as_deref() else { return };
        if m.mine || m.author == bot.vector.npub() || !bot.serves(gid).await {
            return;
        }
        let cfg = section(bot, ID, &defaults());
        if exempt(bot, m, &Value::Object(cfg.clone())).await {
            return;
        }
        if (m.text.trim().chars().count() as i64) < n(&cfg, "min_chars", 12)
            || !bot.state::<Budget>().take(n(&cfg, "max_per_minute", 30))
        {
            return;
        }
        let v = match ask(bot, &cfg, &m.text).await {
            Ok(v) => v,
            Err(e) => {
                // the model being down must never remove messages
                tracing::warn!("AI automod: the model didn't answer: {e}");
                return;
            }
        };
        if v.flag {
            let reason = if v.rule.is_empty() { "that breaks a rule".to_string() } else { v.rule.clone() };
            let action = s(&cfg, "action");
            enforce(
                bot,
                m,
                Catch {
                    source: "AI automod",
                    reason: &reason,
                    detail: &v.reason,
                    action: &action,
                    timeout_minutes: n(&cfg, "timeout_minutes", 10),
                    quote: false,
                },
            )
            .await;
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(AiAutomod)
}
