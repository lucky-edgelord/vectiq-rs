//! Ban appeals: the automatic DM form, the staff card, the vote and what each outcome does.

use std::time::Duration;

use vectiq::framework::Event;
use vectiq::modules;
use vectiq::testing::{dm, rig, say, MEMBER, MOD};
use vectiq::vector::Sent;

const U: &str = "npubBanned";

async fn settle() {
    tokio::time::sleep(Duration::from_millis(60)).await;
}

async fn setup() -> (std::sync::Arc<vectiq::bot::Bot>, std::sync::Arc<vectiq::vector::Fake>) {
    let (bot, fake) = rig(modules::all(), "appeals: {channel: general, votes_needed: 2}").await;
    fake.with(|s| {
        s.banned.insert(U.into());
        s.perms.insert("npubMod2".into(), vectiq::vector::perm::BAN);
    });
    (bot, fake)
}

async fn answer_all(bot: &std::sync::Arc<vectiq::bot::Bot>) {
    for a in
        ["I posted a link and got flagged as spam.", "It was a one-off and I read the rules now.", "No, thank you."]
    {
        bot.handle(Event::Message(dm(U, a))).await;
        settle().await;
    }
}

fn card_id(fake: &vectiq::vector::Fake) -> String {
    fake.sent()
        .into_iter()
        .find_map(|s| match s {
            Sent::Message { text, id, .. } if text.contains("Ban appeal #") => Some(id),
            _ => None,
        })
        .expect("a card was posted")
}

fn react(card: &str, emoji: &str, by: &str) -> Event {
    Event::Reaction {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: card.into(),
        emoji: emoji.into(),
        by: by.into(),
    }
}

#[tokio::test]
async fn a_ban_sends_the_form_and_the_answers_become_a_card_with_vote_reactions() {
    let (bot, fake) = setup().await;
    bot.handle(Event::MemberBanned { community_id: "g1".into(), npub: U.into(), by: None }).await;
    settle().await;
    let invite = fake.texts().into_iter().find(|t| t.contains("You were banned from Test")).expect("form sent");
    assert!(invite.contains("**1/3** What happened?"));
    answer_all(&bot).await;
    let card = fake.texts().into_iter().find(|t| t.contains("Ban appeal #1")).unwrap();
    assert!(card.contains("flagged as spam") && card.contains("one-off") && card.contains("Votes needed"));
    let id = card_id(&fake);
    assert!(fake.sent().contains(&Sent::React { chat: "c1".into(), message: id.clone(), emoji: "✅".into() }));
    assert!(fake.texts().iter().any(|t| t.contains("Sent. Appeal #1 is with the moderators")));
    assert_eq!(bot.stores.appeals.get(1).await.unwrap().unwrap().status, "pending");
}

#[tokio::test]
async fn two_approvals_lift_the_ban_and_tell_them() {
    let (bot, fake) = setup().await;
    bot.dispatch(dm(U, "!appeal")).await;
    answer_all(&bot).await;
    let card = card_id(&fake);
    bot.handle(react(&card, "✅", MOD)).await;
    settle().await;
    assert!(fake.with(|s| s.banned.contains(U)));
    bot.handle(react(&card, "✅", "npubMod2")).await;
    settle().await;
    assert!(fake.sent().contains(&Sent::Unban(U.into())));
    assert_eq!(bot.stores.appeals.get(1).await.unwrap().unwrap().status, "approved");
    assert!(fake.dms(U).iter().any(|t| t.contains("approved. You can join again.")));
    assert!(fake.texts().iter().any(|t| t.contains("Appeal #1 approved. The ban is lifted (2 for, 0 against).")));
}

#[tokio::test]
async fn two_denials_close_it_and_start_the_cooldown() {
    let (bot, fake) = setup().await;
    bot.dispatch(dm(U, "!appeal")).await;
    answer_all(&bot).await;
    let card = card_id(&fake);
    bot.handle(react(&card, "❌", MOD)).await;
    settle().await;
    bot.handle(react(&card, "❌", "npubMod2")).await;
    settle().await;
    assert_eq!(bot.stores.appeals.get(1).await.unwrap().unwrap().status, "denied");
    bot.dispatch(dm(U, "!appeal")).await;
    assert!(fake.last().contains("Your last appeal was denied. You can appeal again in"), "{}", fake.last());
}

#[tokio::test]
async fn people_without_ban_permission_cannot_vote_and_each_voter_counts_once() {
    let (bot, fake) = setup().await;
    bot.dispatch(dm(U, "!appeal")).await;
    answer_all(&bot).await;
    let card = card_id(&fake);
    for (e, by) in [("✅", MEMBER), ("✅", MOD), ("✅", MOD)] {
        bot.handle(react(&card, e, by)).await;
        settle().await;
    }
    assert_eq!(bot.stores.appeals.tally(1).await.unwrap(), (1, 0));
    bot.dispatch(say(MEMBER, "!appealvote 1 yes")).await;
    assert_eq!(fake.last(), "❌ You need the Ban Members permission to vote on appeals.");
    bot.dispatch(say(MOD, "!appealvote 1 maybe")).await;
    assert_eq!(fake.last(), "❌ Say `yes` or `no`.");
    bot.dispatch(say(MOD, "!appealvote 9 yes")).await;
    assert_eq!(fake.last(), "❌ No open appeal with that number.");
    bot.dispatch(say(MOD, "!appeals")).await;
    assert!(fake.last().contains("`#1` npubBanned: 1 for, 0 against (need 2)"));
}

#[tokio::test]
async fn dm_edge_cases() {
    let (bot, fake) = setup().await;
    bot.dispatch(say(U, "!appeal")).await;
    assert_eq!(fake.last(), "❌ Send this to me in a private message, not in the community.");
    bot.dispatch(dm("npubNotBanned", "!appeal")).await;
    assert_eq!(fake.last(), "❌ I can't find a ban on you in a community I serve.");
    bot.dispatch(dm(U, "!appeal")).await;
    bot.handle(Event::Message(dm(U, "no"))).await;
    settle().await;
    assert_eq!(fake.last(), "❌ Say a little more (at least 5 characters).");
    answer_all(&bot).await;
    bot.dispatch(dm(U, "!appeal")).await;
    assert_eq!(fake.last(), "❌ Your appeal (#1) is already with the moderators.");
    bot.dispatch(dm(U, "!appeal cancel")).await;
    assert_eq!(fake.last(), "✅ Appeal cancelled.");
}

#[tokio::test]
async fn no_staff_channel_means_no_form() {
    let (bot, fake) = rig(modules::all(), "").await;
    fake.with(|s| {
        s.banned.insert(U.into());
        s.channels.clear();
    });
    bot.handle(Event::MemberBanned { community_id: "g1".into(), npub: U.into(), by: None }).await;
    settle().await;
    assert!(fake.texts().is_empty());
    bot.dispatch(dm(U, "!appeal")).await;
    assert_eq!(fake.last(), "❌ Test hasn't set up a place for appeals, so I can't pass one on.");
}
