//! The rules of each game (Python `games/seats.py`, `tictactoe.py`, `connect4.py`, `slots.py`, `trivia.py`).

use std::collections::{BTreeMap, VecDeque};

use async_trait::async_trait;
use rand::seq::SliceRandom;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Bank, Game, Outcome, Player, Settings, Update};

/// The board half of a two-player turn game.
pub trait Board: Send {
    const NAME: &'static str;
    const TITLE: &'static str;
    const MARKS: [&'static str; 2];
    fn reset(&mut self);
    /// Play the move; an error, or None. Returns whether it ended, and the winner ("draw" for a draw).
    fn play(&mut self, mark: &str, msg: &Value) -> Result<Option<String>, String>;
    fn board_json(&self) -> Value;
    fn line_json(&self) -> Value;
}

pub struct TwoPlayer<B: Board> {
    pub board: B,
    settings: Settings,
    pub seats: [Option<Player>; 2],
    pub turn: usize,
    pub winner: Option<String>,
    pub over: bool,
}

impl<B: Board> TwoPlayer<B> {
    pub fn new(board: B, settings: Settings) -> Self {
        TwoPlayer { board, settings, seats: [None, None], turn: 0, winner: None, over: false }
    }
    fn seat_of(&self, who: &Player) -> Option<usize> {
        self.seats.iter().position(|s| s.as_ref().is_some_and(|p| p.npub == who.npub))
    }
    fn outcomes(&self) -> Vec<Outcome> {
        let mut out = vec![];
        for (i, p) in self.seats.iter().enumerate() {
            let Some(p) = p else { continue };
            if self.winner.as_deref() == Some("draw") {
                out.push(Outcome {
                    player: p.clone(),
                    drawn: true,
                    coins: self.settings.draw_coins,
                    note: "draw".into(),
                    ..Default::default()
                });
            } else {
                let won = self.winner.as_deref() == Some(B::MARKS[i]);
                let coins = if won { self.settings.winner_coins } else { 0 };
                out.push(Outcome {
                    player: p.clone(),
                    won,
                    coins,
                    note: if won { "won" } else { "lost" }.into(),
                    ..Default::default()
                });
            }
        }
        out
    }
}

#[async_trait]
impl<B: Board> Game for TwoPlayer<B> {
    fn name(&self) -> &'static str {
        B::NAME
    }
    fn title(&self) -> &'static str {
        B::TITLE
    }
    fn finished(&self) -> bool {
        self.over
    }
    fn state(&self) -> Value {
        let mut seats = serde_json::Map::new();
        for (i, m) in B::MARKS.iter().enumerate() {
            seats.insert(
                (*m).into(),
                self.seats[i].as_ref().map(|p| json!({"name": p.label(), "addr": p.addr})).unwrap_or(Value::Null),
            );
        }
        json!({"t": "state", "game": B::NAME, "board": self.board.board_json(), "turn": B::MARKS[self.turn], "winner": self.winner,
               "line": self.board.line_json(), "seats": seats})
    }
    async fn handle(&mut self, who: &Player, msg: &Value, _bank: &dyn Bank) -> Update {
        match msg["t"].as_str().unwrap_or("") {
            "hello" => Update::state(self.state()),
            "join" => {
                if self.seat_of(who).is_some() {
                    return Update::state(self.state());
                }
                let Some(free) = self.seats.iter().position(Option::is_none) else {
                    return Update::error("Both seats are taken. You are watching.");
                };
                self.seats[free] = Some(who.clone());
                Update::state(self.state())
            }
            "rematch" => {
                if self.seat_of(who).is_some() && self.over {
                    self.board.reset();
                    self.turn = 0;
                    self.winner = None;
                    self.over = false;
                    return Update::state(self.state());
                }
                Update::error("Nothing to rematch yet.")
            }
            "move" => {
                let Some(seat) = self.seat_of(who) else { return Update::error("Take a seat first.") };
                if self.over {
                    return Update::error("The game is over. Ask for a rematch.");
                }
                if self.seats.iter().any(Option::is_none) {
                    return Update::error("Waiting for an opponent.");
                }
                if seat != self.turn {
                    return Update::error("Not your turn.");
                }
                match self.board.play(B::MARKS[seat], msg) {
                    Err(e) => Update::error(e),
                    Ok(Some(w)) => {
                        self.winner = Some(w);
                        self.over = true;
                        Update { state: Some(self.state()), outcomes: self.outcomes(), error: None }
                    }
                    Ok(None) => {
                        self.turn = 1 - seat;
                        Update::state(self.state())
                    }
                }
            }
            _ => Update::error("Unknown message."),
        }
    }
}

fn small_int(v: &Value) -> Option<i64> {
    if v.is_boolean() {
        None
    } else {
        v.as_i64()
    }
}

const LINES: [[usize; 3]; 8] = [[0, 1, 2], [3, 4, 5], [6, 7, 8], [0, 3, 6], [1, 4, 7], [2, 5, 8], [0, 4, 8], [2, 4, 6]];

#[derive(Default)]
pub struct TicTacToe {
    pub cells: [String; 9],
    line: Option<[usize; 3]>,
}

impl Board for TicTacToe {
    const NAME: &'static str = "tictactoe";
    const TITLE: &'static str = "Tic-Tac-Toe";
    const MARKS: [&'static str; 2] = ["X", "O"];
    fn reset(&mut self) {
        *self = TicTacToe::default();
    }
    fn play(&mut self, mark: &str, msg: &Value) -> Result<Option<String>, String> {
        let i = small_int(&msg["i"]).filter(|i| (0..9).contains(i)).ok_or("Pick a square from 0 to 8.")? as usize;
        if !self.cells[i].is_empty() {
            return Err("That square is taken.".into());
        }
        self.cells[i] = mark.into();
        if let Some(l) = LINES.iter().find(|l| l.iter().all(|k| self.cells[*k] == mark)) {
            self.line = Some(*l);
            return Ok(Some(mark.into()));
        }
        Ok(self.cells.iter().all(|c| !c.is_empty()).then(|| "draw".into()))
    }
    fn board_json(&self) -> Value {
        json!(self.cells)
    }
    fn line_json(&self) -> Value {
        json!(self.line)
    }
}

const ROWS: usize = 6;
const COLS: usize = 7;

pub struct Connect4 {
    /// row 0 is the top
    pub cells: Vec<Vec<String>>,
    line: Option<Vec<(usize, usize)>>,
}

impl Default for Connect4 {
    fn default() -> Self {
        Connect4 { cells: vec![vec![String::new(); COLS]; ROWS], line: None }
    }
}

pub fn find_four(b: &[Vec<String>], mark: &str) -> Option<Vec<(usize, usize)>> {
    for r in 0..ROWS as i64 {
        for c in 0..COLS as i64 {
            for (dr, dc) in [(0, 1), (1, 0), (1, 1), (1, -1)] {
                let cells: Vec<(i64, i64)> = (0..4).map(|k| (r + dr * k, c + dc * k)).collect();
                if cells.iter().all(|&(rr, cc)| {
                    (0..ROWS as i64).contains(&rr)
                        && (0..COLS as i64).contains(&cc)
                        && b[rr as usize][cc as usize] == mark
                }) {
                    return Some(cells.into_iter().map(|(a, b)| (a as usize, b as usize)).collect());
                }
            }
        }
    }
    None
}

impl Board for Connect4 {
    const NAME: &'static str = "connect4";
    const TITLE: &'static str = "Connect Four";
    const MARKS: [&'static str; 2] = ["R", "Y"];
    fn reset(&mut self) {
        *self = Connect4::default();
    }
    fn play(&mut self, mark: &str, msg: &Value) -> Result<Option<String>, String> {
        let col = small_int(&msg["col"]).filter(|c| (0..COLS as i64).contains(c)).ok_or("Pick a column from 0 to 6.")?
            as usize;
        let Some(r) = (0..ROWS).rev().find(|r| self.cells[*r][col].is_empty()) else {
            return Err("That column is full.".into());
        };
        self.cells[r][col] = mark.into();
        if let Some(l) = find_four(&self.cells, mark) {
            self.line = Some(l);
            return Ok(Some(mark.into()));
        }
        Ok(self.cells[0].iter().all(|c| !c.is_empty()).then(|| "draw".into()))
    }
    fn board_json(&self) -> Value {
        json!(self.cells)
    }
    fn line_json(&self) -> Value {
        json!(self.line.as_ref().map(|l| l.iter().map(|(a, b)| vec![*a, *b]).collect::<Vec<_>>()))
    }
}

pub const SYMBOLS: [&str; 6] = ["🍒", "🍋", "🔔", "⭐", "🍀", "💎"];

/// Three alike pays 10× (💎 30×), exactly two alike pays 1.2×, otherwise nothing.
pub fn payout(reels: &[&str; 3], bet: i64) -> i64 {
    if reels[0] == reels[1] && reels[1] == reels[2] {
        return bet * if reels[0] == "💎" { 30 } else { 10 };
    }
    if reels[0] == reels[1] || reels[1] == reels[2] || reels[0] == reels[2] {
        return bet * 6 / 5;
    }
    0
}

/// Bot-authoritative slot machine. Every spin is paid from and into the real wallet.
pub struct Slots {
    settings: Settings,
    feed: VecDeque<Value>,
    /// fixed reels for tests
    pub rigged: Option<[&'static str; 3]>,
}

impl Slots {
    pub fn new(settings: Settings) -> Slots {
        Slots { settings, feed: VecDeque::new(), rigged: None }
    }
    fn with(&self, extra: Value) -> Value {
        let mut s = self.state();
        if let (Some(o), Some(e)) = (s.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        s
    }
}

#[async_trait]
impl Game for Slots {
    fn name(&self) -> &'static str {
        "slots"
    }
    fn title(&self) -> &'static str {
        "Slots"
    }
    fn state(&self) -> Value {
        json!({"t": "state", "game": "slots", "feed": self.feed, "max_bet": self.settings.slots_max_bet})
    }
    async fn handle(&mut self, who: &Player, msg: &Value, bank: &dyn Bank) -> Update {
        match msg["t"].as_str().unwrap_or("") {
            "hello" => Update::state(self.with(json!({"balance": bank.balance(&who.npub).await, "for": who.addr}))),
            "spin" => {
                let limit = self.settings.slots_max_bet;
                let Some(bet) = small_int(&msg["bet"]).filter(|b| (1..=limit).contains(b)) else {
                    return Update::error(format!("Bet between 1 and {limit}."));
                };
                if bank.balance(&who.npub).await < bet {
                    return Update::error("You don't have enough coins.");
                }
                bank.adjust(&who.npub, -bet, "slots bet").await;
                let reels: [&str; 3] = self.rigged.unwrap_or_else(|| {
                    let mut rng = rand::rngs::OsRng;
                    [0, 1, 2].map(|_| *SYMBOLS.choose(&mut rng).unwrap_or(&SYMBOLS[0]))
                });
                let won = payout(&reels, bet);
                if won > 0 {
                    bank.adjust(&who.npub, won, "slots win").await;
                }
                let balance = bank.balance(&who.npub).await;
                self.feed.push_front(json!({"name": who.label(), "reels": reels, "bet": bet, "won": won}));
                self.feed.truncate(6);
                let state =
                    self.with(json!({"for": who.addr, "reels": reels, "bet": bet, "won": won, "balance": balance}));
                let outcome = Outcome {
                    player: who.clone(),
                    won: won > bet,
                    score: won - bet,
                    note: "spin".into(),
                    ..Default::default()
                };
                Update { state: Some(state), outcomes: vec![outcome], error: None }
            }
            _ => Update::error("Unknown message."),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Question {
    pub q: String,
    pub options: Vec<String>,
    pub answer: i64,
}

pub fn bank() -> Vec<Question> {
    serde_json::from_str(include_str!("../../assets/games/trivia.json")).unwrap_or_default()
}

pub const ROUNDS: usize = 8;
pub const ANSWER_SECONDS: f64 = 15.0;
pub const REVEAL_SECONDS: f64 = 4.0;

/// Lobby, then 8 timed questions. Faster correct answers score more. Coins = correct answers × rate.
pub struct Trivia {
    settings: Settings,
    /// npub -> player, in join order
    players: Vec<Player>,
    scores: BTreeMap<String, i64>,
    correct: BTreeMap<String, i64>,
    pub phase: &'static str,
    questions: Vec<Question>,
    round: i64,
    pub deadline: f64,
    answers: Vec<(String, i64)>,
    host: Option<String>,
    /// the clock, replaceable in tests
    pub clock: fn() -> f64,
}

fn wall() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Trivia {
    pub fn new(settings: Settings) -> Trivia {
        Trivia {
            settings,
            players: vec![],
            scores: BTreeMap::new(),
            correct: BTreeMap::new(),
            phase: "lobby",
            questions: vec![],
            round: 0,
            deadline: 0.0,
            answers: vec![],
            host: None,
            clock: wall,
        }
    }
    fn current(&self) -> &Question {
        &self.questions[self.round.max(0) as usize]
    }
    fn player(&self, npub: &str) -> Option<&Player> {
        self.players.iter().find(|p| p.npub == npub)
    }
    fn next_question(&mut self) {
        self.round += 1;
        self.phase = "question";
        self.answers.clear();
        self.deadline = (self.clock)() + ANSWER_SECONDS;
    }
    fn reveal(&mut self) -> Value {
        self.phase = "reveal";
        self.deadline = (self.clock)() + REVEAL_SECONDS;
        self.state()
    }
    fn outcomes(&self) -> Vec<Outcome> {
        let best = self.scores.values().copied().max().unwrap_or(0);
        self.players
            .iter()
            .map(|p| {
                let c = self.correct.get(&p.npub).copied().unwrap_or(0);
                let won = best > 0 && self.scores.get(&p.npub).copied().unwrap_or(0) == best;
                Outcome {
                    player: p.clone(),
                    won,
                    score: c,
                    coins: c * self.settings.trivia_coins_per_point,
                    note: format!("{c}/{ROUNDS} correct"),
                    ..Default::default()
                }
            })
            .collect()
    }
}

#[async_trait]
impl Game for Trivia {
    fn name(&self) -> &'static str {
        "trivia"
    }
    fn title(&self) -> &'static str {
        "Trivia"
    }
    fn finished(&self) -> bool {
        self.phase == "done"
    }
    fn state(&self) -> Value {
        let host_addr = self.host.as_deref().and_then(|h| self.player(h)).map(|p| p.addr.clone());
        let players: Vec<Value> = self
            .players
            .iter()
            .map(|p| {
                json!({"name": p.label(), "addr": p.addr, "npub": p.npub.chars().take(8).collect::<String>(),
                       "score": self.scores.get(&p.npub).copied().unwrap_or(0), "correct": self.correct.get(&p.npub).copied().unwrap_or(0),
                       "answered": self.answers.iter().any(|a| a.0 == p.npub)})
            })
            .collect();
        let mut s = json!({"t": "state", "game": "trivia", "phase": self.phase, "round": if self.questions.is_empty() { 0 } else { self.round + 1 },
                           "rounds": ROUNDS, "deadline": self.deadline, "host_addr": host_addr, "players": players});
        if self.phase == "question" || self.phase == "reveal" {
            s["question"] = json!(self.current().q);
            s["options"] = json!(self.current().options);
        }
        if self.phase == "reveal" {
            s["answer"] = json!(self.current().answer);
            let picks: serde_json::Map<String, Value> = self
                .answers
                .iter()
                .map(|(n, a)| {
                    let key = self
                        .player(n)
                        .map(|p| p.addr.clone())
                        .filter(|a| !a.is_empty())
                        .unwrap_or_else(|| n.chars().take(8).collect());
                    (key, json!(a))
                })
                .collect();
            s["picks"] = Value::Object(picks);
        }
        s
    }
    async fn handle(&mut self, who: &Player, msg: &Value, _bank: &dyn Bank) -> Update {
        match msg["t"].as_str().unwrap_or("") {
            "hello" => Update::state(self.state()),
            "join" => {
                if self.phase != "lobby" {
                    return Update::error("The game already started. You are watching.");
                }
                if self.player(&who.npub).is_none() {
                    self.players.push(who.clone());
                }
                self.scores.entry(who.npub.clone()).or_insert(0);
                self.correct.entry(who.npub.clone()).or_insert(0);
                if self.host.is_none() {
                    self.host = Some(who.npub.clone());
                }
                Update::state(self.state())
            }
            "start" => {
                if self.phase != "lobby" || self.host.as_deref() != Some(&who.npub) {
                    return Update::error("Only the host can start, from the lobby.");
                }
                let mut all = bank();
                all.shuffle(&mut rand::thread_rng());
                self.questions = all.into_iter().take(ROUNDS).collect();
                self.round = -1;
                self.next_question();
                Update::state(self.state())
            }
            "answer" => {
                if self.phase != "question" || self.player(&who.npub).is_none() {
                    return Update::error("You can't answer right now.");
                }
                if self.answers.iter().any(|a| a.0 == who.npub) {
                    return Update::error("Already answered.");
                }
                let n = self.current().options.len() as i64;
                let Some(pick) = small_int(&msg["i"]).filter(|p| (0..n).contains(p)) else {
                    return Update::error("Pick one of the options.");
                };
                self.answers.push((who.npub.clone(), pick));
                if pick == self.current().answer {
                    let left = (self.deadline - (self.clock)()).max(0.0);
                    *self.scores.entry(who.npub.clone()).or_insert(0) += 100 + (100.0 * left / ANSWER_SECONDS) as i64;
                    *self.correct.entry(who.npub.clone()).or_insert(0) += 1;
                }
                if self.answers.len() == self.players.len() {
                    return Update::state(self.reveal());
                }
                Update::state(self.state())
            }
            _ => Update::error("Unknown message."),
        }
    }
    async fn tick(&mut self, now: f64) -> Option<Update> {
        if self.phase == "question" && now >= self.deadline {
            return Some(Update::state(self.reveal()));
        }
        if self.phase == "reveal" && now >= self.deadline {
            if self.round + 1 >= ROUNDS as i64 {
                self.phase = "done";
                return Some(Update { state: Some(self.state()), outcomes: self.outcomes(), error: None });
            }
            self.next_question();
            return Some(Update::state(self.state()));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeBank(Mutex<HashMap<String, i64>>);

    #[async_trait]
    impl Bank for FakeBank {
        async fn balance(&self, npub: &str) -> i64 {
            *self.0.lock().unwrap().get(npub).unwrap_or(&100)
        }
        async fn adjust(&self, npub: &str, amount: i64, _reason: &str) -> i64 {
            let mut m = self.0.lock().unwrap();
            let v = m.entry(npub.into()).or_insert(100);
            *v += amount;
            *v
        }
    }

    fn s() -> Settings {
        Settings { winner_coins: 50, draw_coins: 10, trivia_coins_per_point: 10, slots_max_bet: 100 }
    }
    fn p(n: &str) -> Player {
        Player { npub: n.into(), name: n.into(), addr: format!("a-{n}") }
    }

    #[tokio::test]
    async fn tictactoe_plays_to_a_win() {
        let b = FakeBank::default();
        let mut g = TwoPlayer::new(TicTacToe::default(), s());
        let (x, o) = (p("x"), p("o"));
        assert_eq!(g.handle(&x, &json!({"t": "move", "i": 0}), &b).await.error.as_deref(), Some("Take a seat first."));
        g.handle(&x, &json!({"t": "join"}), &b).await;
        assert_eq!(
            g.handle(&x, &json!({"t": "move", "i": 0}), &b).await.error.as_deref(),
            Some("Waiting for an opponent.")
        );
        g.handle(&o, &json!({"t": "join"}), &b).await;
        assert_eq!(
            g.handle(&p("z"), &json!({"t": "join"}), &b).await.error.as_deref(),
            Some("Both seats are taken. You are watching.")
        );
        for (who, i) in [(&x, 0), (&o, 3), (&x, 1), (&o, 4)] {
            assert!(g.handle(who, &json!({"t": "move", "i": i}), &b).await.error.is_none());
        }
        assert_eq!(g.handle(&o, &json!({"t": "move", "i": 5}), &b).await.error.as_deref(), Some("Not your turn."));
        let u = g.handle(&x, &json!({"t": "move", "i": 2}), &b).await;
        assert_eq!(u.state.unwrap()["line"], json!([0, 1, 2]));
        assert_eq!(u.outcomes.iter().map(|o| (o.won, o.coins)).collect::<Vec<_>>(), vec![(true, 50), (false, 0)]);
        assert!(g.finished());
        g.handle(&x, &json!({"t": "rematch"}), &b).await;
        assert!(!g.finished());
    }

    #[tokio::test]
    async fn connect4_drops_and_finds_four() {
        let b = FakeBank::default();
        let mut g = TwoPlayer::new(Connect4::default(), s());
        let (r, y) = (p("r"), p("y"));
        g.handle(&r, &json!({"t": "join"}), &b).await;
        g.handle(&y, &json!({"t": "join"}), &b).await;
        let mut last = Update::default();
        for (who, c) in [(&r, 0), (&y, 1), (&r, 0), (&y, 1), (&r, 0), (&y, 1), (&r, 0)] {
            last = g.handle(who, &json!({"t": "move", "col": c}), &b).await;
        }
        assert_eq!(last.state.unwrap()["winner"], "R");
        assert_eq!(g.board.cells[5][0], "R");
    }

    #[tokio::test]
    async fn slots_pay_from_the_wallet() {
        let b = FakeBank::default();
        let mut g = Slots::new(s());
        g.rigged = Some(["💎", "💎", "💎"]);
        let u = g.handle(&p("a"), &json!({"t": "spin", "bet": 10}), &b).await;
        assert_eq!(u.state.unwrap()["balance"], 390);
        assert_eq!(
            g.handle(&p("a"), &json!({"t": "spin", "bet": 1000}), &b).await.error.as_deref(),
            Some("Bet between 1 and 100.")
        );
        assert_eq!(payout(&["🍒", "🍒", "🍋"], 10), 12);
        assert_eq!(payout(&["🍒", "🔔", "🍋"], 10), 0);
    }

    #[tokio::test]
    async fn trivia_runs_eight_rounds() {
        let b = FakeBank::default();
        let mut g = Trivia::new(s());
        g.clock = || 1000.0;
        let (a, c) = (p("a"), p("c"));
        g.handle(&a, &json!({"t": "join"}), &b).await;
        g.handle(&c, &json!({"t": "join"}), &b).await;
        assert!(g.handle(&c, &json!({"t": "start"}), &b).await.error.is_some());
        g.handle(&a, &json!({"t": "start"}), &b).await;
        for _ in 0..ROUNDS {
            let right = g.current().answer;
            g.handle(&a, &json!({"t": "answer", "i": right}), &b).await;
            let u = g.handle(&c, &json!({"t": "answer", "i": (right + 1) % 4}), &b).await;
            assert_eq!(u.state.unwrap()["phase"], "reveal");
            let done = g.tick(2000.0).await.unwrap();
            if g.finished() {
                let o = done.outcomes;
                assert_eq!((o[0].coins, o[0].won, o[1].coins), (80, true, 0));
            }
        }
        assert!(g.finished());
        assert_eq!(bank().len(), 40);
    }
}
