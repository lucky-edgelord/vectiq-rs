//! Mini games against the fake Vector: sharing the app, refereeing moves, paying and recording results.

use serde_json::json;
use vectiq::games::Player;
use vectiq::modules;
use vectiq::modules::games::{game_for, play};
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::vector::Sent;

#[tokio::test]
async fn share_play_pay_and_record() {
    let (bot, fake) = rig(modules::all(), "economy: {start_balance: 0}").await;
    bot.dispatch(say(MEMBER, "!game ttt")).await;
    assert!(fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "vectiq-tictactoe.xdc")));
    assert!(fake.last().contains("🎮 **Tic-Tac-Toe** is ready."));
    bot.dispatch(say(MEMBER, "!game chess")).await;
    assert!(fake.last().contains("Pick one of: tictactoe, connect4, trivia, slots."));

    let g = game_for(&bot, "app1", "tictactoe", "g1").unwrap();
    let x = Player { npub: MEMBER.into(), name: "Member".into(), addr: "ax".into() };
    let o = Player { npub: MOD.into(), name: "Mod".into(), addr: "ao".into() };
    play(&bot, &g, "g1", &x, &json!({"t": "join"})).await;
    play(&bot, &g, "g1", &o, &json!({"t": "join"})).await;
    let f = play(&bot, &g, "g1", &o, &json!({"t": "move", "i": 4})).await;
    assert_eq!(f[0], json!({"t": "error", "msg": "Not your turn.", "for": "ao"}));
    for (who, i) in [(&x, 0), (&o, 3), (&x, 1), (&o, 4), (&x, 2)] {
        play(&bot, &g, "g1", who, &json!({"t": "move", "i": i})).await;
    }
    assert_eq!(bot.stores.economy.wallet("g1", MEMBER, 0).await.unwrap().balance, 50);
    bot.dispatch(say(MEMBER, "!gamestats")).await;
    assert!(fake.last().contains("tictactoe"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!gameboard tictactoe")).await;
    assert!(fake.last().contains("1 won / 1 played"), "{}", fake.last());
}
