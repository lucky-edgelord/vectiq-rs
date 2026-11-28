//! Utility, leveling, economy and giveaways against the fake Vector.

use std::time::Duration;

use vectiq::framework::Event;
use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::vector::Sent;

async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}

fn files(fake: &vectiq::vector::Fake) -> Vec<String> {
    fake.sent()
        .into_iter()
        .filter_map(|s| if let Sent::File { filename, .. } = s { Some(filename) } else { None })
        .collect()
}

#[tokio::test]
async fn poll_reacts_with_each_option() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, "!poll Best colour? | Red | Green | Blue")).await;
    let reacts: Vec<String> = fake
        .sent()
        .into_iter()
        .filter_map(|s| if let Sent::React { emoji, .. } = s { Some(emoji) } else { None })
        .collect();
    assert_eq!(reacts, vec!["1️⃣", "2️⃣", "3️⃣"]);
    assert!(fake.texts().iter().any(|t| t.contains("📊 Best colour?")));
    bot.dispatch(say(MEMBER, "!poll Lonely | one")).await;
    assert!(fake.last().contains("2 to 9 options"));
}

#[tokio::test]
async fn chatting_earns_xp_and_rank_card_renders() {
    let (bot, fake) = rig(modules::all(), "leveling: {xp_min: 200, xp_max: 200, cooldown_seconds: 0}").await;
    bot.handle(Event::Message(say(MEMBER, "hello there"))).await;
    settle().await;
    let r = bot.stores.levels.rank("g1", MEMBER).await.unwrap();
    assert_eq!(r.xp, 200);
    assert!(fake.texts().iter().any(|t| t.contains("reached **level 1**")), "{:?}", fake.texts());
    // commands do not award XP
    bot.handle(Event::Message(say(MEMBER, "!levelcurve"))).await;
    settle().await;
    assert_eq!(bot.stores.levels.rank("g1", MEMBER).await.unwrap().xp, 200);
    bot.dispatch(say(MEMBER, "!rank")).await;
    bot.dispatch(say(MEMBER, "!lb")).await;
    assert_eq!(files(&fake), vec!["rank.png", "leaderboard.png"]);
}

#[tokio::test]
async fn text_rank_when_cards_are_off() {
    let (bot, fake) = rig(modules::all(), "leveling: {cards: false}").await;
    bot.dispatch(say(MOD, "!givexp npubMember 300")).await;
    assert!(fake.last().contains("now has 300 XP"));
    bot.dispatch(say(MEMBER, "!givexp npubMember 300")).await;
    assert!(!fake.last().contains("now has"));
    bot.dispatch(say(MEMBER, "!rank")).await;
    assert!(fake.last().contains("Rank") && fake.last().contains("█"));
    bot.dispatch(say(MOD, "!levelreward add 1 Regular")).await;
    assert!(fake.last().contains("Level 1 now grants **Regular**"));
}

#[tokio::test]
async fn economy_flow() {
    let (bot, fake) = rig(modules::all(), "economy: {daily_amount: 100, start_balance: 0, currency_symbol: '$'}").await;
    bot.dispatch(say(MEMBER, "!daily")).await;
    assert!(fake.last().contains("You claimed $ 100"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!daily")).await;
    assert!(fake.last().contains("Come back in"));
    bot.dispatch(say(MEMBER, "!pay npubMod 40")).await;
    assert!(fake.last().contains("Sent $ 40"));
    bot.dispatch(say(MEMBER, "!pay npubMod 999")).await;
    assert!(fake.last().contains("You only have $ 60"));
    bot.dispatch(say(MEMBER, "!deposit 50")).await;
    bot.dispatch(say(MEMBER, "!bal")).await;
    assert!(fake.last().contains("$ 50") && fake.last().contains("$ 60"));
    bot.dispatch(say("npubGuildOwner", "!shop add 30 Sticker | A shiny sticker")).await;
    assert!(fake.last().contains("Added **Sticker**"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!buy Sticker")).await;
    assert!(fake.last().contains("You need $ 30 but have $ 10"));
    bot.dispatch(say(MEMBER, "!withdraw 50")).await;
    bot.dispatch(say(MEMBER, "!buy Sticker")).await;
    assert!(fake.last().contains("You bought **Sticker**"));
    bot.dispatch(say(MEMBER, "!inv")).await;
    assert!(fake.last().contains("1× Sticker"));
    bot.dispatch(say(MEMBER, "!addmoney npubMember 5")).await;
    assert!(!fake.last().contains("now has"));
}

#[tokio::test]
async fn guild_only_wording() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(vectiq::testing::dm(MEMBER, "!daily")).await;
    assert!(
        fake.dms(MEMBER).iter().any(|t| t.contains("The economy works inside a community."))
            || fake.last().contains("The economy works inside a community.")
    );
}

#[tokio::test]
async fn giveaway_enter_and_draw() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MOD, "!gw start 1h 1 Nitro")).await;
    let mid = fake
        .sent()
        .into_iter()
        .find_map(|s| match s {
            Sent::Message { text, id, .. } if text.contains("🎁 Nitro") => Some(id),
            _ => None,
        })
        .unwrap();
    bot.handle(Event::Reaction {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: mid.clone(),
        emoji: "🎉".into(),
        by: MEMBER.into(),
    })
    .await;
    settle().await;
    let g = bot.stores.giveaways.by_message(&mid).await.unwrap().unwrap();
    assert_eq!(bot.stores.giveaways.entry_count(g.id).await.unwrap(), 1);
    bot.dispatch(say(MOD, &format!("!gw end {}", g.id))).await;
    assert!(fake.last().contains("Congratulations nostr:npubMember! You won **Nitro**."), "{}", fake.last());
    bot.dispatch(say(MOD, &format!("!gw reroll {}", g.id))).await;
    assert!(fake.last().contains("New winner"));
    bot.dispatch(say(MEMBER, "!gw start 1h 1 Free")).await;
    assert!(!fake.texts().iter().any(|t| t.contains("🎁 Free")));
}
