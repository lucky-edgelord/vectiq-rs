//! Quantum (marketplace `quantum`): circuits in chat, from lucky-edgelord/quantum-web-lab. `!qc` with a code block
//! in micro QASM, MicroQiskit (Python), Q text (H-X#0) or console lines runs it and answers with a Composer-style
//! picture: the circuit, the chances and a Bloch sphere per qubit. `!qc h 0` / `!qc cx 0 1` / `!qc run` builds your
//! own circuit step by step. `!qc -> qasm` converts. `!qlab` sends the whole lab as a mini app.

pub mod qtext;
pub mod render;
pub mod sim;
pub mod snippet;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::{b, bounded, choices, field, s, section};
use crate::bot::Bot;
use crate::embed::Embed;
use crate::framework::{card_with_file, Command, Ctx, Module};
use sim::Circuit;

pub const ID: &str = "quantum";
pub const DEFAULT_ASSETS: &str =
    "https://raw.githubusercontent.com/lucky-edgelord/vectiq-marketplace/main/modules/media/quantum/assets/";
const ASSET_FILES: [&str; 5] = [
    "IBMPlexSans-Regular.ttf",
    "IBMPlexSans-SemiBold.ttf",
    "IBMPlexMono-Regular.ttf",
    "IBMPlexMono-SemiBold.ttf",
    "quantum-web-lab.xdc",
];
const FORMATS: [(&str, &str); 5] = [
    ("qasm", "OpenQASM 3"),
    ("qasm2", "OpenQASM 2"),
    ("python", "MicroQiskit"),
    ("q", "Q text"),
    ("diagram", "ASCII diagram"),
];

pub fn defaults() -> Value {
    json!({"channels": [], "allow_dms": true, "output": "picture", "shots": 1024, "max_qubits": 12, "max_gates": 500, "max_spheres": 4, "assets_url": ""})
}

pub fn meta() -> Value {
    json!({"name": ID, "label": "Quantum", "help": "Quantum circuits in chat: write them in Q text, micro QASM or MicroQiskit and get an IBM-style picture with probabilities and Bloch spheres.",
           "group": "Fun", "slot": ID, "fields": [
        field(ID, "channels", "Only in these channels", "list", "Channel names or ids. Empty means everywhere."),
        field(ID, "allow_dms", "Also in DMs", "bool", ""),
        choices(field(ID, "output", "Answer with", "enum", "A picture, text in code blocks, or both. Anyone can add text or picture to the first line."), &["picture", "text", "both"]),
        bounded(field(ID, "shots", "Shots", "int", "How many times a measured circuit is run"), 1, 100000),
        bounded(field(ID, "max_qubits", "Most qubits", "int", ""), 1, 14),
        bounded(field(ID, "max_gates", "Most gates", "int", ""), 10, 5000),
        bounded(field(ID, "max_spheres", "Bloch spheres shown", "int", "Shown in one row; qubits past this get no sphere"), 0, 6),
        field(ID, "assets_url", "Fonts and lab from", "text", "Leave empty for this marketplace, or a folder on the bot's computer"),
    ]})
}

#[derive(Default)]
pub struct State {
    saved: Mutex<Option<Arc<Mutex<Connection>>>>,
    assets: Mutex<Option<(String, PathBuf)>>,
    runs: std::sync::atomic::AtomicU64,
    last_error: Mutex<String>,
}

fn cfg(bot: &Bot) -> Map<String, Value> {
    section(bot, ID, &defaults())
}

fn num(bot: &Bot, k: &str, d: i64) -> i64 {
    super::n(&cfg(bot), k, d)
}

fn saved(bot: &Bot) -> anyhow::Result<Arc<Mutex<Connection>>> {
    let st = bot.state::<State>();
    let mut g = st.saved.lock().unwrap();
    if let Some(c) = g.as_ref() {
        return Ok(c.clone());
    }
    let path = bot.config().data_dir.join("quantum").join("quantum.db");
    std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS circuits (key TEXT PRIMARY KEY, ops TEXT NOT NULL, n INTEGER NOT NULL, at REAL)",
    )?;
    let c = Arc::new(Mutex::new(db));
    *g = Some(c.clone());
    Ok(c)
}

fn get_saved(bot: &Bot, key: &str) -> anyhow::Result<(Vec<Value>, usize)> {
    let db = saved(bot)?;
    let r: Option<(String, i64)> = db
        .lock()
        .unwrap()
        .query_row("SELECT ops, n FROM circuits WHERE key=?", [key], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match r {
        Some((ops, n)) => (serde_json::from_str(&ops).unwrap_or_default(), n.max(1) as usize),
        None => (vec![], 1),
    })
}

fn put_saved(bot: &Bot, key: &str, ops: &[Value], n: usize) -> anyhow::Result<()> {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    saved(bot)?.lock().unwrap().execute(
        "INSERT OR REPLACE INTO circuits VALUES (?,?,?,?)",
        params![key, Value::Array(ops.to_vec()).to_string(), n as i64, at],
    )?;
    Ok(())
}

/// The fonts and the lab: a local folder, or downloaded once from the marketplace.
async fn assets(bot: &Bot) -> anyhow::Result<PathBuf> {
    let src = Some(s(&cfg(bot), "assets_url")).filter(|x| !x.is_empty()).unwrap_or_else(|| DEFAULT_ASSETS.into());
    let st = bot.state::<State>();
    if let Some((k, p)) = st.assets.lock().unwrap().as_ref() {
        if *k == src {
            return Ok(p.clone());
        }
    }
    let root = if !src.starts_with("http") {
        PathBuf::from(&src)
    } else {
        let dest = bot.config().data_dir.join("quantum").join("assets");
        let client = vector_sdk::net::build_http_client(Duration::from_secs(30)).map_err(|e| anyhow::anyhow!(e))?;
        for name in ASSET_FILES {
            let p = dest.join(name);
            if p.is_file() {
                continue;
            }
            std::fs::create_dir_all(&dest)?;
            let r = client
                .get(format!("{}/{name}", src.trim_end_matches('/')))
                .header("user-agent", "vectiq-quantum")
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            if !r.status().is_success() {
                anyhow::bail!("{name}: HTTP {}", r.status().as_u16());
            }
            let bytes = r.bytes().await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
            std::fs::write(&p, &bytes[..bytes.len().min(5_000_000)])?;
        }
        dest
    };
    *st.assets.lock().unwrap() = Some((src, root.clone()));
    Ok(root)
}

#[derive(Default, Debug)]
pub struct Opts {
    pub shots: Option<usize>,
    pub seed: Option<u64>,
    pub output: Option<String>,
}

/// shots=, seed=, the output, and `-> format` from the first line.
pub fn options(head: &str) -> Result<(Opts, Option<String>), String> {
    let mut o = Opts::default();
    let mut target = None;
    if let Some(i) = head.find("->") {
        let word: String =
            head[i + 2..].trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let t = match word.to_lowercase().as_str() {
            "qasm3" | "openqasm" => "qasm".to_string(),
            "py" | "qiskit" | "microqiskit" => "python".into(),
            "text" | "qtext" => "q".into(),
            "ascii" | "draw" => "diagram".into(),
            w => w.to_string(),
        };
        if !FORMATS.iter().any(|f| f.0 == t) {
            return Err(format!("I can convert to {}.", FORMATS.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")));
        }
        target = Some(t);
    }
    let low = head.to_lowercase();
    for key in ["shots", "seed"] {
        let mut rest = low.as_str();
        while let Some(i) = rest.find(key) {
            let after = rest[i + key.len()..].trim_start();
            if let Some(v) = after.strip_prefix('=') {
                let d: String = v.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(x) = d.parse::<u64>() {
                    if key == "shots" {
                        o.shots = Some(x as usize);
                    } else {
                        o.seed = Some(x);
                    }
                }
            }
            rest = &rest[i + key.len()..];
        }
    }
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).collect();
    for w in ["text", "both", "picture"] {
        if words.contains(&w) {
            o.output = Some(w.into());
        }
    }
    Ok((o, target))
}

/// The first ```block```: (syntax, code).
pub fn fence(text: &str) -> Option<(String, String)> {
    let start = text.find("```")?;
    let after = &text[start + 3..];
    let (syntax, body_at) = match after.find(|c: char| c.is_whitespace() || c == '`') {
        Some(i) if i > 0 && after[i..].starts_with('\n') => (after[..i].to_string(), i + 1),
        _ => (String::new(), usize::from(after.starts_with('\n'))),
    };
    let rest = &after[body_at..];
    let close = rest.find("```")?;
    Some((syntax, rest[..close].to_string()))
}

/// (circuit, format name, printed output).
pub fn circuit_from(
    syntax: &str,
    code: &str,
    max_qubits: usize,
    max_gates: usize,
) -> Result<(Circuit, &'static str, String), String> {
    let syntax = syntax.to_lowercase();
    let text = code.trim();
    let qasmish = text.contains("OPENQASM") || text.contains("qubit[") || text.contains("qreg ");
    let pyish = text.contains("QuantumCircuit") || text.contains("qc.");
    if ["qasm", "openqasm", "qasm3", "qasm2"].contains(&syntax.as_str()) || (syntax.is_empty() && qasmish) {
        return Ok((sim::from_qasm(text)?, "micro QASM", String::new()));
    }
    if ["py", "python", "qiskit", "microqiskit"].contains(&syntax.as_str()) || (syntax.is_empty() && pyish) {
        let ran = snippet::Runner::new(max_qubits, max_gates).run(text)?;
        let qc = ran.circuit.ok_or("Your code didn't make a circuit. Start with `qc = QuantumCircuit(2, 2)`.")?;
        return Ok((qc, "MicroQiskit", ran.printed));
    }
    if ["console", "qconsole"].contains(&syntax.as_str()) || (syntax.is_empty() && qtext::looks_like_console(text)) {
        let (ops, n) = qtext::apply_console(&[], 1, text)?;
        return Ok((qtext::build(&ops, n)?, "console", String::new()));
    }
    Ok((qtext::from_text(text)?, "Q text", String::new()))
}

pub fn convert(qc: &Circuit, target: &str) -> String {
    match target {
        "qasm" => qc.qasm(),
        "qasm2" => sim::qasm2(&qc.qasm()),
        "python" => qtext::to_python(qc),
        "q" => qtext::to_text(qc),
        _ => qc.draw(),
    }
}

fn check_size(qc: &Circuit, max_qubits: usize, max_gates: usize) -> Result<(), String> {
    if qc.num_qubits > max_qubits {
        return Err(format!("{} qubits is too many here; the limit is {max_qubits}.", qc.num_qubits));
    }
    let gates = qc.data.iter().filter(|o| o.name != "barrier").count();
    if gates > max_gates {
        return Err(format!("That's {gates} gates; the limit is {max_gates}."));
    }
    Ok(())
}

/// (the chances shown, was it measured, the chart's label, the state before measuring).
pub type Results = (BTreeMap<String, f64>, bool, String, Vec<sim::C>);

pub fn results(qc: &Circuit, shots: usize, seed: Option<u64>) -> Result<Results, String> {
    let measured = qc.data.iter().any(|o| o.name == "measure");
    let mut bare = qc.clone();
    bare.data.retain(|o| o.name != "measure");
    let state = sim::statevector(&bare)?;
    if measured {
        let d = sim::counts(qc, shots, seed)?.into_iter().map(|(k, v)| (k, v as f64)).collect();
        let label = format!(
            "Measured · {} shots{}",
            crate::render::commas(shots as i64),
            seed.map(|x| format!(" · seed {x}")).unwrap_or_default()
        );
        Ok((d, true, label, state))
    } else {
        Ok((sim::probabilities(qc)?, false, "Probabilities".into(), state))
    }
}

/// A card whose description holds real code blocks.
pub fn plain(title: &str, blocks: &[(String, String)], footer: &str, lang: &str) -> String {
    let mut parts = vec![];
    for (label, body) in blocks {
        if !label.is_empty() {
            parts.push(format!("**{label}**"));
        }
        parts.push(format!("```{lang}\n{}\n```", body.replace("```", "`\u{200b}``")));
    }
    Embed::new(title).description(parts.join("\n")).footer(footer).to_markdown()
}

/// The circuit as a diagram, the results as text bars, and each qubit's Bloch arrow.
pub fn text_results(qc: &Circuit, shots: usize, seed: Option<u64>) -> Result<Vec<(String, String)>, String> {
    let (dist, measured, _, state) = results(qc, shots, seed)?;
    let label = if measured {
        format!(
            "Measured, {} shots{}",
            crate::render::commas(shots as i64),
            seed.map(|x| format!(", seed {x}")).unwrap_or_default()
        )
    } else {
        "Probabilities".into()
    };
    let total: f64 = dist.values().sum::<f64>().max(1e-12);
    let mut rows: Vec<(&String, &f64)> = dist.iter().collect();
    rows.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
    rows.truncate(16);
    rows.sort_by(|a, b| a.0.cmp(b.0));
    let width = 16;
    let mut bars: Vec<String> = rows
        .iter()
        .map(|(k, v)| {
            let n = (**v / total * width as f64).round() as usize;
            format!(
                "{k}  {:<width$} {:5.1}%{}",
                "█".repeat(n),
                **v / total * 100.0,
                if measured { format!("  ({})", **v as i64) } else { String::new() }
            )
        })
        .collect();
    if dist.len() > rows.len() {
        bars.push(format!("+ {} more", dist.len() - rows.len()));
    }
    let bl: Vec<String> = sim::bloch_vectors(&state, qc.num_qubits)
        .into_iter()
        .take(12)
        .enumerate()
        .map(|(i, (x, y, z))| {
            let len = (x * x + y * y + z * z).sqrt();
            if len < 0.02 {
                return format!("q[{i}]  entangled, no arrow");
            }
            let th = (z / len).clamp(-1.0, 1.0).acos().to_degrees();
            let ph = if x.hypot(y) > 1e-6 { y.atan2(x).to_degrees().rem_euclid(360.0) } else { 0.0 };
            let tail = if len > 0.98 { String::new() } else { format!("  (length {len:.2})") };
            format!("q[{i}]  x {x:+.2}  y {y:+.2}  z {z:+.2}   θ {th:3.0}°  φ {ph:3.0}°{tail}")
        })
        .collect();
    Ok(vec![
        ("Circuit".into(), qc.draw()),
        (label, bars.join("\n")),
        ("Bloch arrows (before measurement)".into(), bl.join("\n")),
    ])
}

fn title_of(code: &str, default: &str) -> String {
    for line in code.trim().lines().take(3) {
        let t = line.trim_start();
        let rest = t.strip_prefix("//").or_else(|| t.strip_prefix('#'));
        if let Some(r) = rest.map(str::trim) {
            if !r.is_empty() && !r.to_lowercase().starts_with("include") && !r.starts_with('!') {
                return r.chars().take(60).collect();
            }
        }
    }
    default.into()
}

fn footer(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

async fn answer(
    ctx: &Ctx,
    qc: Circuit,
    fmt: &str,
    printed: &str,
    o: &Opts,
    title: &str,
    extra: &str,
) -> anyhow::Result<()> {
    let bot = &ctx.bot;
    let shots = o.shots.unwrap_or(num(bot, "shots", 1024).max(1) as usize).clamp(1, 100000);
    let mode = o
        .output
        .clone()
        .unwrap_or_else(|| Some(s(&cfg(bot), "output")).filter(|x| !x.is_empty()).unwrap_or_else(|| "picture".into()));
    let (mq, mg) = (num(bot, "max_qubits", 12) as usize, num(bot, "max_gates", 500) as usize);
    let bits = "qubit 0 is the right-most digit";
    let mut printed = printed.to_string();
    if mode == "text" || mode == "both" {
        let qc2 = qc.clone();
        let seed = o.seed;
        let r =
            tokio::task::spawn_blocking(move || check_size(&qc2, mq, mg).and_then(|_| text_results(&qc2, shots, seed)))
                .await?;
        let body = match r {
            Ok(b) => b,
            Err(e) => {
                ctx.send(format!("❌ {e}")).await?;
                return Ok(());
            }
        };
        let out = printed.trim().to_string();
        let mut blocks: Vec<(String, String)> =
            if out.is_empty() { vec![] } else { vec![("Output".into(), out.chars().take(1200).collect())] };
        blocks.extend(body);
        ctx.send(plain(&format!("⚛️ {title}"), &blocks, &footer(&["Quantum", fmt, bits, extra]), "")).await?;
        if mode == "text" {
            bot.state::<State>().runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }
        printed.clear();
    }
    let root = assets(bot).await.ok();
    let (spheres, seed, t) = (num(bot, "max_spheres", 4).max(0) as usize, o.seed, title.to_string());
    let job = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, BTreeMap<String, f64>), String> {
        check_size(&qc, mq, mg)?;
        let (dist, _, chart, state) = results(&qc, shots, seed)?;
        let fonts = render::Fonts::load(root.as_deref());
        let png = render::card(&qc, &dist, &state, &fonts, &t, &chart, spheres).map_err(|e| format!("draw: {e}"))?;
        Ok((png, dist))
    });
    let (png, dist) = match tokio::time::timeout(Duration::from_secs(30), job).await {
        Err(_) => {
            ctx.send("❌ That took too long to simulate.").await?;
            return Ok(());
        }
        Ok(Err(e)) => {
            *bot.state::<State>().last_error.lock().unwrap() = e.to_string();
            ctx.send("❌ Something went wrong drawing that circuit.").await?;
            return Ok(());
        }
        Ok(Ok(Err(e))) if e.starts_with("draw: ") => {
            *bot.state::<State>().last_error.lock().unwrap() = e.clone();
            tracing::warn!("quantum: {e}");
            ctx.send("❌ Something went wrong drawing that circuit.").await?;
            return Ok(());
        }
        Ok(Ok(Err(e))) => {
            ctx.send(format!("❌ {e}")).await?;
            return Ok(());
        }
        Ok(Ok(Ok(x))) => x,
    };
    bot.state::<State>().runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let total: f64 = dist.values().sum::<f64>().max(1e-12);
    let mut top: Vec<(&String, &f64)> = dist.iter().collect();
    top.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
    let summary =
        top.iter().take(4).map(|(k, v)| format!("`{k}` {:.1}%", **v / total * 100.0)).collect::<Vec<_>>().join(" · ");
    let card = Embed::new(format!("⚛️ {title}")).description(summary).footer(footer(&["Quantum", fmt, bits, extra]));
    card_with_file(bot.vector.as_ref(), &ctx.msg.chat_id, &card, png, "quantum.png").await?;
    if !printed.trim().is_empty() {
        ctx.send(plain(
            "🖨️ Your code printed",
            &[(String::new(), printed.trim().chars().take(1500).collect())],
            "Quantum",
            "",
        ))
        .await?;
    }
    Ok(())
}

async fn send_code(ctx: &Ctx, qc: &Circuit, target: &str) -> anyhow::Result<()> {
    let out = convert(qc, target);
    let lang = match target {
        "qasm" | "qasm2" => "qasm",
        "python" => "python",
        _ => "",
    };
    let name = FORMATS.iter().find(|f| f.0 == target).map(|f| f.1).unwrap_or(target);
    ctx.send(plain(
        &format!("⚛️ {name}"),
        &[(String::new(), out)],
        &format!("Quantum · {}qc -> qasm | qasm2 | python | q | diagram", ctx.p()),
        lang,
    ))
    .await?;
    Ok(())
}

fn key_of(ctx: &Ctx) -> String {
    format!("{}|{}", ctx.guild().unwrap_or("dm"), ctx.author())
}

fn only_run(text: &str) -> bool {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if words.first().is_some_and(|w| *w == "run" || *w == "show") {
        words.remove(0);
    }
    words.join("").split(|c: char| c.is_ascii_digit()).all(|p| p.is_empty() || p == "shots=" || p == "seed=")
        && words.iter().all(|w| {
            w.starts_with("shots")
                || w.starts_with("seed")
                || w.starts_with('=')
                || w.chars().all(|c| c.is_ascii_digit())
        })
}

async fn console(ctx: &Ctx, text: &str) -> anyhow::Result<()> {
    let bot = &ctx.bot;
    let key = key_of(ctx);
    let (ops, n) = get_saved(bot, &key)?;
    let word = text.split_whitespace().next().unwrap_or("").to_lowercase();
    let (o, target) = match options(text) {
        Ok(x) => x,
        Err(e) => {
            ctx.send(format!("❌ {e}")).await?;
            return Ok(());
        }
    };
    let built = |ops: &[Value], n: usize| qtext::build(ops, n);
    if let Some(t) = target {
        match built(&ops, n) {
            Ok(qc) => send_code(ctx, &qc, &t).await?,
            Err(e) => {
                ctx.send(format!("❌ {e}")).await?;
            }
        }
        return Ok(());
    }
    let p = ctx.p().to_string();
    match word.as_str() {
        "reset" | "clear" => {
            put_saved(bot, &key, &[], 1)?;
            ctx.send(format!("✅ Your circuit is empty again. Try `{p}qc h 0`.")).await?;
        }
        "undo" => {
            if ops.is_empty() {
                ctx.send("❌ Nothing to undo.").await?;
                return Ok(());
            }
            let fewer = &ops[..ops.len() - 1];
            put_saved(bot, &key, fewer, n)?;
            let qc = built(fewer, n).map_err(|e| anyhow::anyhow!(e))?;
            answer(ctx, qc, "your circuit", "", &o, "Your circuit", "undone").await?;
        }
        "explain" => {
            let g = text.split_whitespace().nth(1).unwrap_or("").to_lowercase();
            let g = match g.as_str() {
                "cnot" => "cx".to_string(),
                "toffoli" => "ccx".into(),
                "m" => "measure".into(),
                "i" => "id".into(),
                x => x.to_string(),
            };
            match qtext::info(&g) {
                Some(i) => ctx.send(format!("ℹ️ **{g}**: {i}")).await?,
                None => {
                    let mut all: Vec<&str> = qtext::INFO.iter().map(|x| x.0).collect();
                    all.sort();
                    ctx.send(format!("❌ Gates: {}", all.join(", "))).await?
                }
            };
        }
        "help" => {
            ctx.send(help_text(bot)).await?;
        }
        _ if word == "run" || word == "show" || only_run(text) => {
            if ops.is_empty() {
                ctx.send(format!("❌ Your circuit is empty. Start with `{p}qc h 0`.")).await?;
                return Ok(());
            }
            let qc = built(&ops, n).map_err(|e| anyhow::anyhow!(e))?;
            answer(ctx, qc, "your circuit", "", &o, "Your circuit", "").await?;
        }
        _ => {
            let (mq, mg) = (num(bot, "max_qubits", 12) as usize, num(bot, "max_gates", 500) as usize);
            let r = qtext::apply_console(&ops, n, text).and_then(|(ops2, n2)| {
                let qc = built(&ops2, n2)?;
                check_size(&qc, mq, mg)?;
                Ok((ops2, n2, qc))
            });
            match r {
                Err(e) => {
                    ctx.send(format!("❌ {e}")).await?;
                }
                Ok((ops2, n2, qc)) => {
                    put_saved(bot, &key, &ops2, n2)?;
                    answer(ctx, qc, "your circuit", "", &o, "Your circuit", &format!("{p}qc undo · reset · -> qasm"))
                        .await?;
                }
            }
        }
    }
    Ok(())
}

fn help_text(bot: &Bot) -> String {
    let p = bot.config().prefix();
    let b = "```";
    Embed::new("⚛️ Quantum circuits")
        .description(format!(
            "**Step by step:** `{p}qc h 0`, `{p}qc cx 0 1`, `{p}qc measure`, then `{p}qc run`. Also `{p}qc undo`, `{p}qc reset`, `{p}qc explain h`.\n\n\
             **A whole circuit:** `{p}qc` and a code block. Q text:\n{b}\nH-X#0-M\nI-X#1-M\n{b}\nmicro QASM:\n{b}qasm\nqubit[2] q;\nh q[0];\ncx q[0], q[1];\n{b}\n\
             MicroQiskit:\n{b}python\nqc = QuantumCircuit(2, 2)\nqc.h(0)\nqc.cx(0, 1)\nqc.measure_all()\n{b}\n\
             **On the first line:** `shots=2000`, `seed=7`, `text` for results as text, or `-> qasm`, `-> python`, `-> q`, `-> diagram` to convert.\n\
             `{p}qlab` opens the full Quantum Web Lab."
        ))
        .footer(format!("Quantum · up to {} qubits · qubit 0 is the right-most digit, like Qiskit", num(bot, "max_qubits", 12)))
        .to_markdown()
}

async fn allowed(ctx: &Ctx) -> bool {
    let c = cfg(&ctx.bot);
    let Some(gid) = ctx.guild() else { return b(&c, "allow_dms", true) };
    if !ctx.bot.serves(gid).await {
        return false;
    }
    let wanted: Vec<String> = c
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|x| x.to_lowercase())
        .filter(|x| !x.trim().is_empty())
        .collect();
    if wanted.is_empty() {
        return true;
    }
    let name = ctx
        .bot
        .vector
        .channels(gid)
        .await
        .into_iter()
        .find(|x| x.id == ctx.msg.chat_id)
        .map(|x| x.name.to_lowercase())
        .unwrap_or_default();
    wanted.iter().any(|w| *w == ctx.msg.chat_id.to_lowercase() || name.contains(w.as_str()))
}

pub struct Quantum;

#[async_trait]
impl Module for Quantum {
    fn id(&self) -> &'static str {
        ID
    }
    fn title(&self) -> &'static str {
        "Quantum"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("qc").alias("quantum").help("Quantum circuits: !qc with a code block, or !qc h 0 / cx 0 1 / run").run(|ctx: Ctx| async move {
                if !allowed(&ctx).await {
                    return Ok(());
                }
                let text = ctx.rest(0);
                if text.trim().is_empty() {
                    ctx.send(help_text(&ctx.bot)).await?;
                    return Ok(());
                }
                let Some((syntax, code)) = fence(&text) else {
                    console(&ctx, &text).await?;
                    return Ok(());
                };
                let head = text.split('\n').next().unwrap_or("");
                let (o, target) = match options(if head.trim_start().starts_with("```") { "" } else { head }) {
                    Ok(x) => x,
                    Err(e) => {
                        ctx.send(format!("❌ {e}")).await?;
                        return Ok(());
                    }
                };
                let (mq, mg) = (num(&ctx.bot, "max_qubits", 12) as usize, num(&ctx.bot, "max_gates", 500) as usize);
                let (sx, cd) = (syntax.clone(), code.clone());
                let made = tokio::task::spawn_blocking(move || circuit_from(&sx, &cd, mq, mg)).await?;
                match made {
                    Err(e) => {
                        ctx.send(format!("❌ {e}")).await?;
                    }
                    Ok((qc, fmt, printed)) => match target {
                        Some(t) => send_code(&ctx, &qc, &t).await?,
                        None => answer(&ctx, qc, fmt, &printed, &o, &title_of(&code, "Quantum circuit"), "").await?,
                    },
                }
                Ok(())
            }),
            Command::new("qlab").alias("quantumlab").help("The Quantum Web Lab as a mini app").run(|ctx: Ctx| async move {
                if !allowed(&ctx).await {
                    return Ok(());
                }
                let lab = assets(&ctx.bot).await.and_then(|root| Ok(std::fs::read(root.join("quantum-web-lab.xdc"))?));
                let bytes = match lab {
                    Ok(b) => b,
                    Err(e) => {
                        *ctx.bot.state::<State>().last_error.lock().unwrap() = format!("assets: {e}");
                        ctx.send("❌ I couldn't get the lab. An owner can check the Quantum settings.").await?;
                        return Ok(());
                    }
                };
                let card = Embed::new("⚛️ Quantum Web Lab")
                    .description("Tap to open: a composer with a Bloch sphere, code in MicroQiskit, micro QASM and Q text, a console and challenges. Works offline.")
                    .footer("Quantum · the lab runs on your phone, nothing is sent anywhere");
                card_with_file(ctx.bot.vector.as_ref(), &ctx.msg.chat_id, &card, bytes, "quantum-web-lab.xdc").await?;
                Ok(())
            }),
        ]
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        Some(("Quantum", "⚛️", "bot", true))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, _gid: Option<&str>, _viewer: &str) -> anyhow::Result<Value> {
        let st = bot.state::<State>();
        let mut sections = vec![json!({"type": "status", "items": [
            {"label": "Circuits run", "value": st.runs.load(std::sync::atomic::Ordering::Relaxed)},
            {"label": "Max qubits", "value": num(bot, "max_qubits", 12)}]})];
        let err = st.last_error.lock().unwrap().clone();
        if !err.is_empty() {
            sections.push(json!({"type": "text", "text": format!("Last problem: {err}")}));
        }
        Ok(json!({"title": "Quantum", "refresh": 30, "sections": sections}))
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Quantum)
}
