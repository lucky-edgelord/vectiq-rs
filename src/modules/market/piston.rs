//! Run code: piston-bot (engineer-man, MIT) for Vectiq (marketplace `piston`). `!run python` and a code block runs
//! it on a Piston server and answers with the output. Edit your message and the answer updates; delete it and the
//! answer goes too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::{b, bounded, field, n, s, section};
use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::Incoming;

pub const ID: &str = "piston";
pub const DEFAULT_URL: &str = "https://emkc.org/api/v2/piston";
const WHITELIST_HINT: &str = "Piston's public server only runs code for whitelisted bots since February 2026. An owner can \
run their own Piston (one Docker command, see the module page) and set its address under Run code → Piston server, or put a \
whitelisted key in .env.";
const MAX_SOURCE: usize = 65535;

pub fn defaults() -> Value {
    json!({"piston_url": DEFAULT_URL, "api_key_env": "PISTON_API_KEY", "channels": [], "allow_dms": true, "edit_to_rerun": true,
           "runs_per_minute": 6, "max_lines": 30, "run_timeout_ms": 3000, "compile_timeout_ms": 10000, "request_timeout": 30})
}

pub fn meta() -> Value {
    json!({"name": ID, "label": "Run code", "help": "!run code in 80+ languages right in chat, on a Piston server. Edit your message to run it again.",
           "group": "Utility", "slot": ID, "fields": [
        field(ID, "piston_url", "Piston server", "text", "Your own Piston, like http://localhost:2000/api/v2/piston. The public one needs a whitelisted key."),
        field(ID, "api_key_env", "Key variable in .env", "text", "Only needed for a server that asks for a key"),
        field(ID, "channels", "Only in these channels", "list", "Channel names or ids. Empty means everywhere."),
        field(ID, "allow_dms", "Also in DMs", "bool", ""),
        field(ID, "edit_to_rerun", "Edit a message to run it again", "bool", ""),
        bounded(field(ID, "runs_per_minute", "Runs per person per minute", "int", ""), 0, 120),
        bounded(field(ID, "max_lines", "Lines of output shown", "int", ""), 5, 80),
        bounded(field(ID, "run_timeout_ms", "Run time limit (ms)", "int", ""), 500, 60000),
        bounded(field(ID, "compile_timeout_ms", "Compile time limit (ms)", "int", ""), 1000, 60000),
        bounded(field(ID, "request_timeout", "Seconds to wait for the server", "int", ""), 5, 300),
    ]})
}

// -- boilerplate (codeswap.py) ------------------------------------------------------------------------------

fn split_imports(source: &str, word: &str, semis: bool) -> (Vec<String>, Vec<String>) {
    let src = if semis { source.replace(';', ";\n") } else { source.to_string() };
    let (mut imports, mut code) = (vec![], vec![]);
    for line in src.split('\n') {
        if line.trim_start().starts_with(word) {
            imports.push(line.to_string());
        } else {
            code.push(line.to_string());
        }
    }
    (imports, code)
}

/// Wrap a snippet in the main function a compiled language needs.
pub fn add_boilerplate(language: &str, source: &str) -> String {
    match language {
        "java" => {
            if source.contains("class") {
                return source.into();
            }
            let (imports, code) = split_imports(source, "import", true);
            let mut all = imports;
            all.push("public class temp extends Object {public static void main(String[] args) {".into());
            all.extend(code);
            all.push("}}".into());
            all.join("\n").replace(";\n", ";")
        }
        "scala" => {
            if ["extends App", "def main", "@main def", "@main() def"].iter().any(|k| source.contains(k)) {
                return source.into();
            }
            let indented = format!("  {}\n", source.replace('\n', "\n  ").trim_end());
            format!("@main def run(): Unit = {{\n{indented}}}\n")
        }
        "rust" => {
            if source.contains("fn main") {
                return source.into();
            }
            let (imports, code) = split_imports(source, "use", true);
            let mut all = imports;
            all.push("fn main() {".into());
            all.extend(code);
            all.push("}".into());
            all.join("\n")
        }
        "c" | "c++" => {
            if source.contains("main") {
                return source.into();
            }
            let (imports, code) = split_imports(source, "#include", true);
            let mut all = imports;
            all.push("int main() {".into());
            all.extend(code);
            all.push("}".into());
            all.join("\n")
        }
        "go" => {
            if source.contains("main") {
                return source.into();
            }
            let (imports, code) = split_imports(source, "import", false);
            let mut all = vec!["package main".to_string()];
            all.extend(imports);
            all.push("func main() {".into());
            all.extend(code);
            all.push("}".into());
            all.join("\n")
        }
        "csharp" | "dotnet" | "c#.net" => {
            if source.contains("class") {
                return source.into();
            }
            let main = source.contains("static void Main");
            let (imports, code) = split_imports(source, "using", true);
            let mut body = vec!["class Program{".to_string()];
            if !main {
                body.push("static void Main(string[] args){".into());
            }
            body.extend(code);
            if !main {
                body.push("}".into());
            }
            body.push("}".into());
            let mut all = imports;
            all.extend(body);
            all.join("\n").replace(";\n", ";")
        }
        _ => source.into(),
    }
}

// -- reading a !run message (parse.py) ----------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct Job {
    pub language: String,
    pub source: String,
    pub args: Vec<String>,
    pub stdin: String,
    pub output_syntax: String,
}

/// The first ``` block: (start, end, syntax, source).
fn fence(text: &str) -> Option<(usize, usize, String, String)> {
    let start = text.find("```")?;
    let after = &text[start + 3..];
    // ```syntax\n...``` or ```\n...``` or ```...```
    let (syntax, body_at) = match after.find(|c: char| c.is_whitespace() || c == '`') {
        Some(i) if i > 0 && after[i..].starts_with('\n') => (after[..i].to_string(), i + 1),
        _ => (String::new(), if after.starts_with('\n') { 1 } else { 0 }),
    };
    let rest = &after[body_at..];
    let close = rest.find("```")?;
    let end = start + 3 + body_at + close + 3;
    Some((start, end, syntax, rest[..close].to_string()))
}

/// `text` is everything after `!run`; `attachment` is (file name, its text) for a source file.
pub fn parse(text: &str, attachment: Option<(&str, &str)>) -> Result<Job, String> {
    let text = text.trim_matches('\n');
    let (head, rest) = text.split_once('\n').unwrap_or((text, ""));
    let head = head.trim();
    let (mut language, output_syntax) = match head.split_once("->") {
        Some((l, o)) => (l.trim().to_string(), o.trim().to_string()),
        None => (head.to_string(), String::new()),
    };
    if language.contains(' ') && !language.contains("```") {
        language = language.split_whitespace().next().unwrap_or("").to_string();
    }
    if let Some((name, source)) = attachment {
        if source.chars().count() > MAX_SOURCE {
            return Err(format!(
                "That file is too big ({} characters; the limit is {}).",
                crate::render::commas(source.chars().count() as i64),
                crate::render::commas(MAX_SOURCE as i64)
            ));
        }
        if language.is_empty() || language.starts_with("```") {
            match name.rsplit_once('.') {
                Some((_, ext)) => language = ext.to_string(),
                None => return Err("Give the language (`!run python`) or a file name with an extension.".into()),
            }
        }
        let args = if rest.is_empty() {
            vec![]
        } else {
            rest.split('\n').filter(|l| !l.trim().is_empty()).map(String::from).collect()
        };
        return Ok(Job {
            language: language.to_lowercase(),
            source: source.into(),
            args,
            stdin: String::new(),
            output_syntax,
        });
    }
    let Some((start, end, syntax, source)) = fence(text) else {
        return Err("Put your code in a code block: three backticks before and after it.".into());
    };
    if language.starts_with("```") {
        language.clear();
    }
    let mut language = if language.is_empty() { syntax } else { language }.to_lowercase();
    if language.contains(' ') {
        language = language.split_whitespace().next().unwrap_or("").to_string();
    }
    if language.is_empty() {
        return Err("Which language? `!run python` and then the code block, or start the block with ```python.".into());
    }
    let args: Vec<String> =
        text[..start].split('\n').skip(1).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    if source.trim().is_empty() {
        return Err("The code block is empty.".into());
    }
    Ok(Job { language, source, args, stdin: text[end..].trim_matches('\n').to_string(), output_syntax })
}

/// (kind, text): kind is ok, stderr, compile or empty; text is ready for a code block.
pub fn format_output(result: &Value, max_lines: usize, max_chars: usize) -> (&'static str, String) {
    let comp = &result["compile"];
    let mut comp_err = comp["stderr"].as_str().unwrap_or("").to_string();
    if !matches!(comp["code"].as_i64(), None | Some(0)) && comp_err.is_empty() {
        comp_err = comp["output"].as_str().unwrap_or("").to_string();
    }
    let run = &result["run"];
    let output = format!("{comp_err}{}", run["output"].as_str().unwrap_or("")).replace('\0', "");
    if output.trim().is_empty() {
        return ("empty", String::new());
    }
    let lines: Vec<&str> = output.trim_end_matches('\n').split('\n').collect();
    let mut cut = lines.len() > max_lines;
    let mut out = lines[..lines.len().min(max_lines)].join("\n");
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect();
        cut = true;
    }
    out = out.replace("```", "`\u{200b}``");
    if cut {
        out += "\n[...]";
    }
    let kind = if !comp_err.is_empty() {
        "compile"
    } else if run["stdout"].as_str().unwrap_or("").is_empty() && !run["stderr"].as_str().unwrap_or("").is_empty() {
        "stderr"
    } else {
        "ok"
    };
    (kind, out)
}

fn version_key(v: &str) -> Vec<u64> {
    v.split(['.', '-', '+']).map(|p| p.parse().unwrap_or(0)).collect()
}

// -- the module -------------------------------------------------------------------------------------------

/// alias -> language, language -> newest version, and when they were loaded
type Languages = (HashMap<String, String>, HashMap<String, String>, Option<Instant>);

#[derive(Default)]
pub struct State {
    languages: Mutex<Languages>,
    /// user -> (their message, chat, our answer)
    last: Mutex<HashMap<String, (String, String, String)>>,
    recent: Mutex<HashMap<String, Vec<Instant>>>,
    runs: std::sync::atomic::AtomicU64,
    last_error: Mutex<String>,
}

fn url(cfg: &Map<String, Value>) -> String {
    let u = s(cfg, "piston_url");
    (if u.is_empty() { DEFAULT_URL.to_string() } else { u }).trim_end_matches('/').to_string()
}

async fn call(bot: &Bot, cfg: &Map<String, Value>, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let st = bot.state::<State>();
    let env = Some(s(cfg, "api_key_env")).filter(|e| !e.is_empty()).unwrap_or_else(|| "PISTON_API_KEY".into());
    let key = bot.config().env_var(&env);
    let client = vector_sdk::net::build_http_client(Duration::from_secs(n(cfg, "request_timeout", 30).max(1) as u64))
        .map_err(|e| e.to_string())?;
    let target = format!("{}{path}", url(cfg));
    let mut req = match body {
        Some(b) => client.post(target.as_str()).header("content-type", "application/json").body(b.to_string()),
        None => client.get(target.as_str()),
    };
    req = req.header("user-agent", "vectiq-piston");
    if !key.is_empty() {
        req = req.header("authorization", key);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            *st.last_error.lock().unwrap() = format!("{e:?}");
            return Err("I couldn't reach the code runner. An owner can check Run code → Piston server.".into());
        }
    };
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if code >= 400 {
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["message"].as_str().map(String::from))
            .unwrap_or_default();
        *st.last_error.lock().unwrap() = format!("HTTP {code}: {msg}");
        if msg.to_lowercase().contains("whitelist") {
            return Err(WHITELIST_HINT.into());
        }
        let tail =
            if msg.is_empty() { String::new() } else { format!(": {}", msg.chars().take(200).collect::<String>()) };
        return Err(format!("The code runner said no (HTTP {code}){tail}."));
    }
    serde_json::from_str(&text).map_err(|_| "The code runner sent something I can't read.".to_string())
}

async fn load_languages(bot: &Bot, cfg: &Map<String, Value>, force: bool) -> Result<(), String> {
    let st = bot.state::<State>();
    {
        let l = st.languages.lock().unwrap();
        if !l.0.is_empty() && !force && l.2.is_some_and(|t| t.elapsed() < Duration::from_secs(6 * 3600)) {
            return Ok(());
        }
    }
    let runtimes = call(bot, cfg, "/runtimes", None).await?;
    let (mut langs, mut vers) = (HashMap::new(), HashMap::<String, String>::new());
    for rt in runtimes.as_array().into_iter().flatten() {
        let lang = rt["language"].as_str().unwrap_or("").to_string();
        let v = rt["version"].as_str().unwrap_or("").to_string();
        if vers.get(&lang).is_none_or(|old| version_key(&v) > version_key(old)) {
            vers.insert(lang.clone(), v);
        }
        langs.insert(lang.clone(), lang.clone());
        for a in rt["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            langs.insert(a.to_string(), lang.clone());
        }
    }
    *st.languages.lock().unwrap() = (langs, vers, Some(Instant::now()));
    Ok(())
}

fn limited(bot: &Bot, cfg: &Map<String, Value>, user: &str) -> u64 {
    let per = n(cfg, "runs_per_minute", 6);
    let st = bot.state::<State>();
    let mut recent = st.recent.lock().unwrap();
    let list = recent.entry(user.to_string()).or_default();
    list.retain(|t| t.elapsed() < Duration::from_secs(60));
    if per > 0 && list.len() as i64 >= per {
        return 60u64.saturating_sub(list[0].elapsed().as_secs());
    }
    list.push(Instant::now());
    0
}

pub fn prefix(bot: &Bot) -> String {
    bot.config().prefix()
}

/// Run what `text` describes; the answer as a card.
async fn execute(
    bot: &Bot,
    cfg: &Map<String, Value>,
    text: &str,
    attachment: Option<(&str, &str)>,
) -> Result<String, String> {
    let job = parse(text, attachment)?;
    load_languages(bot, cfg, false).await?;
    let st = bot.state::<State>();
    let (language, version) = {
        let l = st.languages.lock().unwrap();
        match l.0.get(&job.language) {
            Some(lang) => (lang.clone(), l.1.get(lang).cloned().unwrap_or_default()),
            None => {
                let head: String = job.language.chars().take(2).collect();
                let mut close: Vec<&String> = l.0.keys().filter(|a| a.starts_with(&head)).collect();
                close.sort();
                close.truncate(6);
                let hint = if close.is_empty() {
                    String::new()
                } else {
                    format!(" Did you mean {}?", close.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", "))
                };
                return Err(format!(
                    "I don't know **{}**.{hint} `{}langs` lists them all.",
                    job.language.chars().take(40).collect::<String>(),
                    prefix(bot)
                ));
            }
        }
    };
    let body = json!({"language": language, "version": version, "files": [{"content": add_boilerplate(&language, &job.source)}],
                      "args": job.args, "stdin": job.stdin, "run_timeout": n(cfg, "run_timeout_ms", 3000), "compile_timeout": n(cfg, "compile_timeout_ms", 10000)});
    let t = Instant::now();
    let result = call(bot, cfg, "/execute", Some(&body)).await?;
    let took = t.elapsed().as_secs_f64();
    st.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (kind, output) = format_output(&result, n(cfg, "max_lines", 30).max(1) as usize, 1800);
    let run = &result["run"];
    let title = match kind {
        "stderr" => format!("⚠️ {language} {version} · errors"),
        "compile" => format!("⚠️ {language} {version} · didn't compile"),
        _ => format!("▶️ {language} {version}"),
    };
    let desc = if output.is_empty() {
        "*Ran without any output.*".to_string()
    } else {
        format!("```{}\n{output}\n```", job.output_syntax)
    };
    let status = match (run["signal"].as_str().filter(|x| !x.is_empty()), run["code"].as_i64()) {
        (Some(sig), _) => format!("killed ({sig})"),
        (None, Some(c)) => format!("exit {c}"),
        _ => "no exit code".into(),
    };
    Ok(Embed::new(title)
        .description(desc)
        .footer(format!("Run code · {status} · {took:.2}s · edit your message to run it again"))
        .to_markdown())
}

fn howto(bot: &Bot) -> String {
    let p = prefix(bot);
    Embed::new("▶️ Run code")
        .description(format!(
            "Write `{p}run` and the language, then your code in a code block:\n{p}run python\n\\`\\`\\`\nprint('hello')\n\\`\\`\\`\n\
             Lines between the command and the block are command-line arguments (one per line); lines after the block are standard input. \
             You can also attach a source file, or reply `{p}run` to a message that has a code block."
        ))
        .footer(format!("Run code · {p}langs lists the languages · edit to rerun · {p}rundel removes your last answer"))
        .to_markdown()
}

/// The text after `!run`.
fn after_run(content: &str) -> String {
    static RUN: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\s*\S+run\b").unwrap());
    RUN.replace(content, "").into_owned()
}

async fn source_from(
    bot: &Bot,
    m: &Incoming,
    text_override: Option<&str>,
) -> Result<(String, Option<(String, String)>), String> {
    let text = after_run(text_override.unwrap_or(&m.text));
    if let Some(f) = m.files.first() {
        if f.size > 65535 {
            return Err("That file is too big (the limit is 64 KB).".into());
        }
        let raw = bot.vector.download(f, &m.author).await.map_err(|e| format!("I couldn't read that file: {e}"))?;
        let body = String::from_utf8(raw).map_err(|_| "That file isn't text.".to_string())?;
        let name = if f.extension.is_empty() || f.name.contains('.') {
            f.name.clone()
        } else {
            format!("{}.{}", f.name, f.extension)
        };
        return Ok((text, Some((name, body))));
    }
    if !text.contains("```") {
        if let Some(r) = &m.reply_to {
            if let Some((content, _)) = bot.vector.message(r).await.filter(|(c, _)| c.contains("```")) {
                let lang = text.trim().split('\n').next().unwrap_or("").to_string();
                let block = &content[content.find("```").unwrap_or(0)..];
                return Ok((format!("{lang}\n{block}"), None));
            }
        }
    }
    Ok((text, None))
}

async fn answer(bot: &Bot, m: &Incoming, text_override: Option<&str>) -> String {
    let cfg = section(bot, ID, &defaults());
    let (text, attachment) = match source_from(bot, m, text_override).await {
        Ok(x) => x,
        Err(e) => return format!("❌ {e}"),
    };
    if text.trim().is_empty() && attachment.is_none() {
        return howto(bot);
    }
    let wait = limited(bot, &cfg, &m.author);
    if wait > 0 {
        return format!("⏳ That's a lot of runs. Try again in {}s.", wait + 1);
    }
    let att = attachment.as_ref().map(|(a, b)| (a.as_str(), b.as_str()));
    match execute(bot, &cfg, &text, att).await {
        Ok(card) => card,
        Err(e) => format!("❌ {e}"),
    }
}

async fn allowed(bot: &Bot, m: &Incoming) -> bool {
    let cfg = section(bot, ID, &defaults());
    let Some(gid) = m.community_id.as_deref() else { return b(&cfg, "allow_dms", true) };
    if !bot.serves(gid).await {
        return false;
    }
    let wanted: Vec<String> = cfg
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|c| c.to_lowercase())
        .filter(|c| !c.trim().is_empty())
        .collect();
    if wanted.is_empty() {
        return true;
    }
    let name = bot
        .vector
        .channels(gid)
        .await
        .into_iter()
        .find(|c| c.id == m.chat_id)
        .map(|c| c.name.to_lowercase())
        .unwrap_or_default();
    let cid = m.chat_id.to_lowercase();
    wanted.iter().any(|w| *w == cid || name.contains(w.as_str()))
}

pub struct Piston;

#[async_trait]
impl Module for Piston {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Run code"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("run").help("Run code: !run <language> then a code block").run(|ctx: Ctx| async move {
                if !allowed(&ctx.bot, &ctx.msg).await {
                    return Ok(());
                }
                let out = answer(&ctx.bot, &ctx.msg, None).await;
                let sent = ctx.bot.vector.reply(&ctx.msg.chat_id, &ctx.msg.id, &out).await?;
                ctx.bot
                    .state::<State>()
                    .last
                    .lock()
                    .unwrap()
                    .insert(ctx.author().to_string(), (ctx.msg.id.clone(), ctx.msg.chat_id.clone(), sent));
                Ok(())
            }),
            Command::new("langs").alias("languages").help("Languages !run knows").run(|ctx: Ctx| async move {
                if !allowed(&ctx.bot, &ctx.msg).await {
                    return Ok(());
                }
                let cfg = section(&ctx.bot, ID, &defaults());
                if let Err(e) = load_languages(&ctx.bot, &cfg, false).await {
                    ctx.bot.vector.reply(&ctx.msg.chat_id, &ctx.msg.id, &format!("❌ {e}")).await?;
                    return Ok(());
                }
                let mut names: Vec<String> =
                    ctx.bot.state::<State>().languages.lock().unwrap().1.keys().cloned().collect();
                names.sort();
                let card = Embed::new(format!("▶️ {} languages", names.len()))
                    .description(names.join(", ").chars().take(3900).collect::<String>())
                    .footer(format!(
                        "Run code · aliases work too, like py, js, ts, c++ · {}run <language>",
                        prefix(&ctx.bot)
                    ));
                ctx.bot.vector.reply(&ctx.msg.chat_id, &ctx.msg.id, &card.to_markdown()).await?;
                Ok(())
            }),
            Command::new("rundel").alias("del").help("Delete your last !run answer").run(|ctx: Ctx| async move {
                if !allowed(&ctx.bot, &ctx.msg).await {
                    return Ok(());
                }
                let entry = ctx.bot.state::<State>().last.lock().unwrap().remove(ctx.author());
                match entry {
                    None => {
                        ctx.bot.vector.reply(&ctx.msg.chat_id, &ctx.msg.id, "❌ Nothing of yours to delete.").await?;
                    }
                    Some((_, chat, out)) => match ctx.bot.vector.delete(&chat, &out).await {
                        Ok(()) => {
                            let _ = ctx.bot.vector.react(&ctx.msg.chat_id, &ctx.msg.id, "✅").await;
                        }
                        Err(_) => {
                            ctx.bot.vector.reply(&ctx.msg.chat_id, &ctx.msg.id, "❌ I couldn't delete it.").await?;
                        }
                    },
                }
                Ok(())
            }),
        ]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        match event {
            Event::Edit { chat_id, message_id, text } => {
                let cfg = section(bot, ID, &defaults());
                if !b(&cfg, "edit_to_rerun", true) {
                    return;
                }
                let st = bot.state::<State>();
                let found = st
                    .last
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(_, e)| e.0 == *message_id)
                    .map(|(u, e)| (u.clone(), e.clone()));
                let Some((user, (_, chat, out))) = found else { return };
                let p = prefix(bot);
                if !text
                    .trim_start()
                    .strip_prefix(&p)
                    .is_some_and(|r| r.starts_with("run") && !r[3..].starts_with(|c: char| c.is_alphanumeric()))
                {
                    return;
                }
                let gid = bot.vector.communities().await.into_iter();
                let mut community = None;
                for g in gid {
                    if bot.vector.channels(&g).await.iter().any(|c| c.id == *chat_id) {
                        community = Some(g);
                        break;
                    }
                }
                let m = Incoming {
                    id: message_id.clone(),
                    chat_id: chat_id.clone(),
                    community_id: community,
                    author: user.clone(),
                    text: text.clone(),
                    ..Default::default()
                };
                if !allowed(bot, &m).await {
                    return;
                }
                let reply = answer(bot, &m, None).await;
                if bot.vector.edit(&chat, &out, &reply).await.is_err() {
                    if let Ok(sent) = bot.vector.reply(chat_id, message_id, &reply).await {
                        st.last.lock().unwrap().insert(user, (message_id.clone(), chat_id.clone(), sent));
                    }
                }
            }
            Event::Delete { message_id, .. } => {
                let st = bot.state::<State>();
                let gone: Vec<(String, String, String)> = {
                    let mut last = st.last.lock().unwrap();
                    let users: Vec<String> =
                        last.iter().filter(|(_, e)| e.0 == *message_id).map(|(u, _)| u.clone()).collect();
                    users.into_iter().filter_map(|u| last.remove(&u)).collect()
                };
                for (_, chat, out) in gone {
                    let _ = bot.vector.delete(&chat, &out).await;
                }
            }
            _ => {}
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Run code", "▶️", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let cfg = section(bot, ID, &defaults());
        let st = bot.state::<State>();
        let langs = st.languages.lock().unwrap().1.len();
        let mut sections = vec![json!({"type": "status", "items": [
            {"label": "Piston server", "value": url(&cfg)},
            {"label": "Languages", "value": if langs > 0 { json!(langs) } else { json!("not loaded yet") }},
            {"label": "Runs since start", "value": st.runs.load(std::sync::atomic::Ordering::Relaxed)}]})];
        let err = st.last_error.lock().unwrap().clone();
        if !err.is_empty() {
            sections.push(json!({"type": "text", "text": format!("Last problem: {err}")}));
        }
        if url(&cfg) == DEFAULT_URL {
            sections.push(json!({"type": "text", "text": WHITELIST_HINT}));
        }
        Ok(json!({"title": "Run code", "refresh": 30, "sections": sections}))
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Piston)
}
