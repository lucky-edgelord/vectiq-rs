//! WebXDC mini games (Python `games/`). A game is plain Rust with no network in it: feed it messages from
//! players, get back the state to broadcast. That keeps every rule unit-testable; the module does the I/O.

use std::io::Write;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde_json::Value;

use crate::stores::fun::Economy;

pub mod rules;

/// A verified participant. `addr` is what their client calls itself (used only to highlight "you").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Player {
    pub npub: String,
    pub name: String,
    pub addr: String,
}

impl Player {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("{}…", self.npub.chars().take(10).collect::<String>())
        } else {
            self.name.clone()
        }
    }
}

/// A finished result for one player, paid and recorded by the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub player: Player,
    pub won: bool,
    pub drawn: bool,
    pub score: i64,
    pub coins: i64,
    pub note: String,
}

/// What the host does after a message: broadcast `state` (always the whole state), record outcomes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    pub state: Option<Value>,
    pub outcomes: Vec<Outcome>,
    pub error: Option<String>,
}

impl Update {
    pub fn state(s: Value) -> Update {
        Update { state: Some(s), ..Default::default() }
    }
    pub fn error(e: impl Into<String>) -> Update {
        Update { error: Some(e.into()), ..Default::default() }
    }
}

/// The economy as a game sees it: one community, addressed by npub.
#[async_trait]
pub trait Bank: Send + Sync {
    async fn balance(&self, npub: &str) -> i64;
    async fn adjust(&self, npub: &str, amount: i64, reason: &str) -> i64;
}

pub struct GameBank {
    pub store: Economy,
    pub guild_id: String,
    pub start: i64,
}

#[async_trait]
impl Bank for GameBank {
    async fn balance(&self, npub: &str) -> i64 {
        self.store.wallet(&self.guild_id, npub, self.start).await.map(|w| w.balance).unwrap_or(0)
    }
    async fn adjust(&self, npub: &str, amount: i64, reason: &str) -> i64 {
        match self.store.adjust(&self.guild_id, npub, amount, reason, self.start).await {
            Ok(Ok(n)) => n,
            _ => self.balance(npub).await,
        }
    }
}

/// The settings a game reads (`games:` in config.yaml).
#[derive(Clone, Debug)]
pub struct Settings {
    pub winner_coins: i64,
    pub draw_coins: i64,
    pub trivia_coins_per_point: i64,
    pub slots_max_bet: i64,
}

impl Settings {
    pub fn from(cfg: &crate::config::Config) -> Settings {
        Settings {
            winner_coins: cfg.i64("games.winner_coins", 50),
            draw_coins: cfg.i64("games.draw_coins", 10),
            trivia_coins_per_point: cfg.i64("games.trivia_coins_per_point", 10),
            slots_max_bet: cfg.i64("games.slots_max_bet", 1000),
        }
    }
}

/// One instance per shared app message.
#[async_trait]
pub trait Game: Send {
    fn name(&self) -> &'static str;
    fn title(&self) -> &'static str;
    fn state(&self) -> Value;
    async fn handle(&mut self, who: &Player, msg: &Value, bank: &dyn Bank) -> Update;
    /// Called about once a second by the host; an Update when time-based state changed.
    async fn tick(&mut self, _now: f64) -> Option<Update> {
        None
    }
    fn finished(&self) -> bool {
        false
    }
}

pub const GAMES: [(&str, &str, &str); 4] = [
    ("tictactoe", "Tic-Tac-Toe", "two players · classic"),
    ("connect4", "Connect Four", "two players · four in a row"),
    ("trivia", "Trivia", "everyone · 8 timed questions, earns coins"),
    ("slots", "Slots", "solo · bet your coins, bot-run reels"),
];

pub fn title(name: &str) -> &'static str {
    GAMES.iter().find(|g| g.0 == name).map(|g| g.1).unwrap_or("Game")
}

pub fn create(name: &str, s: Settings) -> Option<Box<dyn Game>> {
    Some(match name {
        "tictactoe" => Box::new(rules::TwoPlayer::new(rules::TicTacToe::default(), s)),
        "connect4" => Box::new(rules::TwoPlayer::new(rules::Connect4::default(), s)),
        "trivia" => Box::new(rules::Trivia::new(s)),
        "slots" => Box::new(rules::Slots::new(s)),
        _ => return None,
    })
}

macro_rules! app {
    ($game:literal, $file:literal) => {
        ($game, $file, include_bytes!(concat!("../../assets/games/apps/", $game, "/", $file)) as &[u8])
    };
}

/// The front-end files, embedded: (app, path in the archive, bytes). `_shared` goes into every app.
const FILES: &[(&str, &str, &[u8])] = &[
    app!("_shared", "net.js"),
    app!("_shared", "style.css"),
    app!("connect4", "icon.png"),
    app!("connect4", "index.html"),
    app!("connect4", "manifest.toml"),
    app!("slots", "icon.png"),
    app!("slots", "index.html"),
    app!("slots", "manifest.toml"),
    app!("tictactoe", "icon.png"),
    app!("tictactoe", "index.html"),
    app!("tictactoe", "manifest.toml"),
    app!("trivia", "icon.png"),
    app!("trivia", "index.html"),
    app!("trivia", "manifest.toml"),
];

/// Write `<out_dir>/vectiq-<name>.xdc` and return its path. Same sources make byte-identical archives.
pub fn build(name: &str, out_dir: &Path) -> anyhow::Result<PathBuf> {
    let mut files: Vec<(&str, &[u8])> = FILES.iter().filter(|f| f.0 == name).map(|f| (f.1, f.2)).collect();
    anyhow::ensure!(files.iter().any(|f| f.0 == "index.html"), "no game app named '{name}'");
    for f in FILES.iter().filter(|f| f.0 == "_shared") {
        if !files.iter().any(|x| x.0 == f.1) {
            files.push((f.1, f.2));
        }
    }
    files.sort_by_key(|f| f.0);
    std::fs::create_dir_all(out_dir)?;
    let target = out_dir.join(format!("vectiq-{name}.xdc"));
    let mut z = zip::ZipWriter::new(std::fs::File::create(&target)?);
    let when = zip::DateTime::from_date_and_time(2026, 1, 1, 0, 0, 0).map_err(|e| anyhow::anyhow!("{e}"))?;
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(when)
        .unix_permissions(0o644);
    for (path, bytes) in files {
        z.start_file(path, opts)?;
        z.write_all(bytes)?;
    }
    z.finish()?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    #[test]
    fn packages_are_stable() {
        let d = std::env::temp_dir().join(format!("vq-xdc-{}", std::process::id()));
        let a = std::fs::read(super::build("tictactoe", &d).unwrap()).unwrap();
        let b = std::fs::read(super::build("tictactoe", &d).unwrap()).unwrap();
        assert_eq!(a, b);
        let z = zip::ZipArchive::new(std::io::Cursor::new(a)).unwrap();
        let names: Vec<&str> = z.file_names().collect();
        for f in ["index.html", "manifest.toml", "net.js", "style.css", "icon.png"] {
            assert!(names.contains(&f), "{f}");
        }
        assert!(super::build("pong", &d).is_err());
    }
}
