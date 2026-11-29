use std::collections::HashMap;
use std::path::PathBuf;

use clap::Parser;

use vectiq::bot::{Bot, VERSION};
use vectiq::config::{load_dotenv, Config};
use vectiq::db::Db;
use vectiq::{modules, run};

/// Vectiq: the all-in-one community bot for Vector.
#[derive(Parser)]
#[command(version = VERSION, about)]
struct Cli {
    /// The config file (default: $VECTIQ_CONFIG or config.yaml).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Check config.yaml and the database, then exit.
    #[arg(long)]
    check: bool,
    /// Make a restore point with this description, then exit.
    #[arg(long, value_name = "DESCRIPTION")]
    backup: Option<String>,
    /// List the restore points, then exit.
    #[arg(long)]
    restore_points: bool,
    /// Speak MCP over stdio and pass it to the running bot (for Claude Desktop and other stdio apps).
    #[arg(long)]
    mcp: bool,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("VECTIQ_LOG")
                .unwrap_or_else(|_| "info,vector_core=warn,nostr=warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    match start(Cli::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("❌ {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn start(cli: Cli) -> anyhow::Result<()> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    let cfg_path = cli
        .config
        .clone()
        .or_else(|| env.get("VECTIQ_CONFIG").map(PathBuf::from))
        .unwrap_or_else(|| "config.yaml".into());
    load_dotenv(&PathBuf::from(".env"), &mut env);
    if let Some(dir) = cfg_path.parent().filter(|d| !d.as_os_str().is_empty()) {
        load_dotenv(&dir.join(".env"), &mut env);
    }
    let mut config = Config::load(Some(&cfg_path), &env)?;
    let db = Db::open(&config.db_path).await?;
    let overrides = vectiq::stores::Stores::new(db.clone()).overrides.all().await?;
    if !overrides.is_empty() {
        let n = overrides.len();
        match config.apply_overrides(overrides) {
            Ok(()) => tracing::info!("applied {n} setting(s) changed in the dashboard"),
            Err(e) => tracing::error!("ignoring dashboard settings: {e}"),
        }
    }
    if let Some(label) = &cli.backup {
        let p = vectiq::backup::create(&config, Some(&db), label, "manual").await?;
        println!("✅ restore point {} ({})", p.id, vectiq::backup::size(p.size));
        return Ok(());
    }
    if cli.restore_points {
        for (n, p) in vectiq::backup::list(&config).iter().enumerate() {
            println!("{:>2}  {}  {:<9}  {:>8}  {}", n + 1, p.when(), p.kind, vectiq::backup::size(p.size), p.label);
        }
        return Ok(());
    }
    if cli.mcp {
        let c = &config;
        let host = c.str("mcp.host", "127.0.0.1");
        let host = if host == "0.0.0.0" || host == "::" { "127.0.0.1".to_string() } else { host };
        let url = format!("http://{host}:{}{}", c.i64("mcp.port", 8770), c.str("mcp.path", "/mcp"));
        let env_tok = c.env_var(&c.str("mcp.token_env", "VECTIQ_MCP_TOKEN"));
        let token = if env_tok.is_empty() { vectiq::mcp::token_file(&c.data_dir)? } else { env_tok };
        return vectiq::mcp::bridge(&url, &token).await;
    }
    if cli.check {
        println!("✅ {} is fine; database at schema {}", cfg_path.display(), db.version().await?);
        return Ok(());
    }
    if config.nsec.is_empty() {
        anyhow::bail!("set VECTOR_NSEC (in .env or the environment) to the bot's key");
    }
    let sdk = vector_sdk::VectorBot::builder()
        .nsec(config.nsec.clone())
        .data_dir(config.data_dir.clone())
        .build()
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let (data_dir, invites) = (config.data_dir.clone(), config.invite_urls.clone());
    let mut all = modules::all();
    let json = vectiq::jsonmods::load_beside(&config.data_dir, &all, config.bool("marketplace.allow_code", false));
    for m in &json {
        tracing::info!("JSON module: {} ({})", m.title(), m.id());
    }
    all.extend(json);
    let bot = Bot::new(run::sdk_vector(&sdk), config, db, all);
    run::join_invites(&bot, &data_dir, &invites).await;
    run::listen(bot, sdk).await
}
