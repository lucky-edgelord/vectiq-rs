//! WebXDC mini games (Python `cogs/games.py`). `game <name>` shares a small web app into the chat. People open
//! it, and Vectiq joins the app's realtime channel as the referee: it owns every rule, the clock and the coins, so
//! a modified client can't cheat.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::bot::Bot;
use crate::db::{i, s};
use crate::embed::{fail, table, Embed};
use crate::framework::{Command, Ctx, Event, Module};
use crate::games::{self, Game, GameBank, Outcome, Player, Settings, Update, GAMES};

type Shared = Arc<tokio::sync::Mutex<Box<dyn Game>>>;

#[derive(Default)]
pub struct State {
    /// app message id -> (game, community id)
    instances: Mutex<HashMap<String, (Shared, String)>>,
    /// app message ids a session is already refereeing
    hosting: Mutex<HashSet<String>>,
}

fn pick(input: &str) -> Option<&'static str> {
    let g = input.to_lowercase().replace(['-', ' '], "");
    let g = match g.as_str() {
        "ttt" | "xo" => "tictactoe".to_string(),
        "c4" | "connectfour" => "connect4".to_string(),
        _ => g,
    };
    if let Some(found) = GAMES.iter().find(|x| x.0 == g) {
        return Some(found.0);
    }
    if g.is_empty() {
        return None;
    }
    // a close spelling (difflib-style: most shared letters in order, at least 60%)
    let ratio = |a: &str, b: &str| {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
        for i in 0..a.len() {
            for j in 0..b.len() {
                dp[i + 1][j + 1] = if a[i] == b[j] { dp[i][j] + 1 } else { dp[i][j + 1].max(dp[i + 1][j]) };
            }
        }
        2.0 * dp[a.len()][b.len()] as f64 / (a.len() + b.len()) as f64
    };
    GAMES.iter().map(|x| (x.0, ratio(&g, x.0))).filter(|x| x.1 >= 0.6).max_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0)
}

fn bank(bot: &Bot, gid: &str) -> GameBank {
    GameBank {
        store: bot.stores.economy.clone(),
        guild_id: gid.into(),
        start: bot.config().i64("economy.start_balance", 0),
    }
}

/// Pay and record a finished result.
async fn settle(bot: &Bot, game: &str, gid: &str, o: &Outcome) {
    let start = bot.config().i64("economy.start_balance", 0);
    if o.coins != 0 {
        let _ = bot.stores.economy.adjust(gid, &o.player.npub, o.coins, &format!("{game}: {}", o.note), start).await;
    }
    if let Err(e) = bot.stores.games.record(gid, &o.player.npub, game, o.won, o.drawn, o.score).await {
        tracing::error!("could not record a {game} result: {e:#}");
        return;
    }
    if game != "slots" && gid != "dm" {
        let coins = if o.coins != 0 { format!(" (+{})", o.coins) } else { String::new() };
        bot.emit(gid, "games", &format!("{}: {}", games::title(game), o.note), &format!("{}{coins}", o.player.label()));
    }
}

/// What a game said back, as frames to broadcast, plus the outcomes to settle.
pub fn frames(who: &Player, u: &Update) -> Vec<serde_json::Value> {
    let mut out = vec![];
    if let Some(e) = &u.error {
        out.push(serde_json::json!({"t": "error", "msg": e, "for": who.addr}));
    }
    if let Some(s) = &u.state {
        out.push(s.clone());
    }
    out
}

/// Feed one message to a game and settle what came of it. Returns the frames to broadcast. Used by the session
/// host and by tests.
pub async fn play(
    bot: &Bot,
    game: &Shared,
    gid: &str,
    who: &Player,
    msg: &serde_json::Value,
) -> Vec<serde_json::Value> {
    let b = bank(bot, gid);
    let (name, update) = {
        let mut g = game.lock().await;
        let u = g.handle(who, msg, &b).await;
        (g.name(), u)
    };
    for o in &update.outcomes {
        settle(bot, name, gid, o).await;
    }
    frames(who, &update)
}

fn instance(bot: &Bot, key: &str, name: &str, gid: &str) -> Option<Shared> {
    let st = bot.state::<State>();
    let mut all = st.instances.lock().unwrap();
    if let Some((g, _)) = all.get(key) {
        return Some(g.clone());
    }
    let g: Shared = Arc::new(tokio::sync::Mutex::new(games::create(name, Settings::from(&bot.config()))?));
    all.insert(key.to_string(), (g.clone(), gid.to_string()));
    if all.len() > 100 {
        // forget an unfinished game; there is no order in a map, so drop any other one
        if let Some(k) = all.keys().find(|k| *k != key).cloned() {
            all.remove(&k);
        }
    }
    Some(g)
}

#[cfg(feature = "xdc")]
mod referee {
    use std::time::Duration;

    use serde_json::Value;
    use vector_sdk::{XdcEvent, XdcSession};

    use super::*;

    /// Router handler: someone opened a Mini App. Referee it if it is one of ours.
    pub async fn route(bot: Arc<Bot>, session: XdcSession) {
        if !bot.config().enabled("games") {
            session.leave().await; // the games module was switched off
            return;
        }
        let id = session.app().manifest().await.ok().and_then(|m| m.id).unwrap_or_default();
        if let Some(name) = id.strip_prefix("vectiq-").and_then(|n| GAMES.iter().find(|g| g.0 == n)).map(|g| g.0) {
            host(bot, session, name).await;
        }
    }

    /// Run one game session until everyone leaves. Only one session referees a given app message.
    pub async fn host(bot: Arc<Bot>, mut session: XdcSession, name: &'static str) {
        let key = session.app().message_id().to_string();
        if !bot.state::<State>().hosting.lock().unwrap().insert(key.clone()) {
            return; // the join-on-play session already has it
        }
        let chat = session.app().chat_id().to_string();
        let gid = bot.vector.sdk().and_then(|sdk| crate::run::community_of(&sdk, &chat)).unwrap_or_else(|| "dm".into());
        let Some(game) = instance(&bot, &key, name, &gid) else { return };
        let sender = session.sender();
        let ticker = {
            let (bot, game, gid, sender) = (bot.clone(), game.clone(), gid.clone(), sender.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0);
                    let (n, u) = {
                        let mut g = game.lock().await;
                        (g.name(), g.tick(now).await)
                    };
                    if let Some(u) = u {
                        for o in &u.outcomes {
                            settle(&bot, n, &gid, o).await;
                        }
                        for f in frames(&Player::default(), &u) {
                            let _ = sender.send_json(&f).await;
                        }
                    }
                }
            })
        };
        tracing::info!("refereeing {name} in app message {}", key.chars().take(10).collect::<String>());
        let state = game.lock().await.state();
        let _ = session.send_json(&state).await;
        while let Some(ev) = session.next().await {
            match ev {
                XdcEvent::PeerJoined(_) => {
                    let state = game.lock().await.state();
                    let _ = session.send_json(&state).await;
                }
                XdcEvent::Data(frame) => {
                    let Some(msg) = frame.json::<Value>().filter(Value::is_object) else { continue };
                    let addr: String = msg["addr"].as_str().unwrap_or("").chars().take(200).collect();
                    let mut sender_npub = frame.verified_sender().map(String::from);
                    if sender_npub.is_none() && bot.config().bool("games.allow_unverified", false) {
                        sender_npub = frame.from.npub.clone(); // testing only: the peer's own claim
                    }
                    let Some(npub) = sender_npub else {
                        if msg["t"] == "hello" {
                            let state = game.lock().await.state();
                            let _ = session.send_json(&state).await;
                        } else {
                            // the client retries: a device is verified once its announcement lands
                            let _ = session.send_json(&serde_json::json!({"t": "error", "msg": "Verifying your identity… try again.", "retry": true, "for": addr})).await;
                        }
                        continue;
                    };
                    let who = Player { name: bot.name_of(&npub).await, npub, addr };
                    for f in play(&bot, &game, &gid, &who, &msg).await {
                        let _ = session.send_json(&f).await;
                    }
                }
                _ => {}
            }
        }
        ticker.abort();
        bot.state::<State>().hosting.lock().unwrap().remove(&key);
        if game.lock().await.finished() {
            bot.state::<State>().instances.lock().unwrap().remove(&key);
        }
    }
}

/// Share a game's Mini App in `chat` and referee it. Used by the command and the dashboard.
pub async fn post_game(bot: &Arc<Bot>, chat: &str, game: &'static str) -> anyhow::Result<()> {
    let dir = bot.config().data_dir.join("xdc");
    let path = games::build(game, &dir)?;
    #[cfg(feature = "xdc")]
    if let Some(sdk) = bot.vector.sdk() {
        let app = sdk.channel(chat).send_xdc(&path).await.map_err(|e| anyhow::anyhow!("{e}"))?;
        // The SDK never auto-joins an app the bot posted itself, so the referee joins its own game right away.
        // (If that session times out, the router starts a new one with the same game state.)
        match app.join().await {
            Ok(mut session) => {
                let idle = bot.config().f64("games.idle_timeout_seconds", 300.0);
                session.set_idle_timeout(Some(std::time::Duration::from_secs_f64(idle)));
                tokio::spawn(referee::host(bot.clone(), session, game));
            }
            Err(e) => tracing::error!("could not join my own {game} app: {e}"), // the router can still take over
        }
        return Ok(());
    }
    let bytes = std::fs::read(&path)?;
    bot.vector.send_bytes(chat, bytes, &format!("vectiq-{game}.xdc"), "").await?;
    Ok(())
}

pub struct Games;

#[async_trait]
impl Module for Games {
    fn id(&self) -> &'static str {
        "games"
    }
    fn title(&self) -> &'static str {
        "Games"
    }
    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("games").help("List the mini games.").run(|ctx: Ctx| async move {
                let lines: Vec<String> = GAMES.iter().map(|(n, t, b)| format!("**{t}** (`game {n}`): {b}")).collect();
                ctx.embed(
                    &Embed::new("Mini games")
                        .description(lines.join("\n"))
                        .footer("They open as Mini Apps in the chat"),
                )
                .await?;
                Ok(())
            }),
            Command::new("game")
                .alias("playgame")
                .alias("minigame")
                .usage("<game>")
                .help("Share a mini game: `game tictactoe`, `connect4`, `trivia` or `slots`.")
                .run(|ctx: Ctx| async move {
                    let Some(g) = pick(&ctx.rest(0)) else {
                        let all: Vec<&str> = GAMES.iter().map(|g| g.0).collect();
                        ctx.send(fail(format!("Pick one of: {}. Example: `game tictactoe`.", all.join(", ")))).await?;
                        return Ok(());
                    };
                    post_game(&ctx.bot, &ctx.msg.chat_id, g).await?;
                    ctx.send(format!("🎮 **{}** is ready. Tap the app above to play.", games::title(g))).await?;
                    Ok(())
                }),
            Command::new("gamestats").guild_only().usage("[member]").help("Your record in every game.").run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let who =
                        if ctx.arg(0).is_some() { ctx.member(0, "member").await? } else { ctx.author().to_string() };
                    let name = ctx.bot.name_of(&who).await;
                    let rows = ctx.bot.stores.games.for_user(&g, &who).await?;
                    if rows.is_empty() {
                        ctx.send(format!("{name} hasn't played yet. Try `games`.")).await?;
                        return Ok(());
                    }
                    let data: Vec<Vec<String>> = rows
                        .iter()
                        .map(|r| {
                            vec![
                                s(r, "game"),
                                i(r, "played").to_string(),
                                i(r, "won").to_string(),
                                i(r, "drawn").to_string(),
                            ]
                        })
                        .collect();
                    ctx.embed(
                        &Embed::new(format!("{name}'s games"))
                            .description(table(&data, Some(&["game", "played", "won", "drawn"]))),
                    )
                    .await?;
                    Ok(())
                },
            ),
            Command::new("gameboard").guild_only().usage("[game]").help("Top players of one game.").run(
                |ctx: Ctx| async move {
                    let g = ctx.gid()?;
                    let game = ctx.arg(0).unwrap_or("tictactoe").to_string();
                    if !GAMES.iter().any(|x| x.0 == game) {
                        let all: Vec<&str> = GAMES.iter().map(|g| g.0).collect();
                        ctx.send(fail(format!("Pick one of: {}.", all.join(", ")))).await?;
                        return Ok(());
                    }
                    let rows = ctx.bot.stores.games.leaderboard(&g, &game, 10).await?;
                    if rows.is_empty() {
                        ctx.send("Nobody has played that yet.").await?;
                        return Ok(());
                    }
                    let members = ctx.bot.vector.members(&g).await;
                    let mut lines = vec![];
                    for (n, r) in rows.iter().enumerate() {
                        let u = s(r, "user_id");
                        let name =
                            if members.contains(&u) { ctx.bot.name_of(&u).await } else { u.chars().take(10).collect() };
                        lines.push(format!("`{}.` {name}: {} won / {} played", n + 1, i(r, "won"), i(r, "played")));
                    }
                    ctx.embed(
                        &Embed::new(format!("{} leaderboard", games::title(&game))).description(lines.join("\n")),
                    )
                    .await?;
                    Ok(())
                },
            ),
        ]
    }
    async fn on_event(&self, _bot: &Arc<Bot>, _event: &Event) {}
    async fn start(&self, _bot: &Arc<Bot>) {
        #[cfg(feature = "xdc")]
        if let Some(sdk) = _bot.vector.sdk() {
            let c = _bot.config().clone();
            let when = if c.str("games.join_when", "opened") == "shared" {
                vector_sdk::JoinWhen::Shared
            } else {
                vector_sdk::JoinWhen::Opened
            };
            let idle = std::time::Duration::from_secs_f64(c.f64("games.idle_timeout_seconds", 300.0));
            let bot = _bot.clone();
            sdk.xdc(vector_sdk::XdcMatch::Any)
                .join_when(when)
                .idle_timeout(Some(idle))
                .quiet_timeout(Some(std::time::Duration::from_secs(1800)))
                .max_per_chat(8)
                .run(move |_sdk, session| referee::route(bot.clone(), session));
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Games)
}

/// For tests and the dashboard: the game being played in app message `key` (made on first use).
pub fn game_for(bot: &Bot, key: &str, name: &str, gid: &str) -> Option<Shared> {
    instance(bot, key, name, gid)
}

#[cfg(test)]
mod tests {
    #[test]
    fn picks_games_like_python() {
        assert_eq!(super::pick("TTT"), Some("tictactoe"));
        assert_eq!(super::pick("connect four"), Some("connect4"));
        assert_eq!(super::pick("trivai"), Some("trivia"));
        assert_eq!(super::pick("chess"), None);
    }
}
