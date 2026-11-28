//! Welcome, role menus, onboarding and verification against the fake Vector.

use std::sync::Arc;
use std::time::Duration;

use vectiq::bot::Bot;
use vectiq::framework::Event;
use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::vector::{Fake, RoleInfo, Sent};

const NEW: &str = "npubNewcomer";

async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}

async fn join(bot: &Arc<Bot>, fake: &Fake, who: &str) {
    fake.with(|s| s.members.push(who.into()));
    bot.handle(Event::MemberJoin { community_id: "g1".into(), npub: who.into(), channel_id: "c1".into() }).await;
    settle().await;
}

fn react(mid: &str, emoji: &str, by: &str) -> Event {
    Event::Reaction {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: mid.into(),
        emoji: emoji.into(),
        by: by.into(),
    }
}

fn id_of(fake: &Fake, needle: &str) -> String {
    fake.sent()
        .into_iter()
        .find_map(|s| match s {
            Sent::Message { text, id, .. } if text.contains(needle) => Some(id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no message containing {needle:?}"))
}

// -- welcome ---------------------------------------------------------------------------------------

#[tokio::test]
async fn welcome_and_goodbye_with_counts() {
    let (bot, fake) =
        rig(modules::all(), "modules: {verification: false, onboarding: false}\nwelcome: {dm_message: 'Hi {name}!'}")
            .await;
    join(&bot, &fake, NEW).await;
    assert!(fake.texts().iter().any(|t| t == &format!("Welcome to Test, nostr:{NEW}! You are member #5.")));
    assert_eq!(fake.dms(NEW), vec!["Hi npubNewcomer!".to_string()]);
    bot.handle(Event::MemberLeave { community_id: "g1".into(), npub: NEW.into() }).await;
    settle().await;
    assert!(fake.texts().iter().any(|t| t == "npubNewcomer has left Test."));
    let day = &bot.stores.activity.daily("g1", 1).await.unwrap()[0];
    assert_eq!((vectiq::db::i(day, "j"), vectiq::db::i(day, "l")), (1, 1));
    bot.dispatch(say(MOD, "!testwelcome")).await;
    assert!(fake.last().starts_with("Welcome to Test, nostr:npubMod"));
}

// -- role menus ------------------------------------------------------------------------------------

#[tokio::test]
async fn role_menus_give_and_take_roles() {
    let (bot, fake) = rig(modules::all(), "modules: {verification: false, onboarding: false}").await;
    bot.dispatch(say(MOD, "!rolemenu create Pick one | 🎮=Gamer 🎨=Pixel_Artist")).await;
    let menu = id_of(&fake, "React to get a role");
    assert!(fake.texts().iter().any(|t| t.contains("**Pixel Artist**")));
    assert!(fake.sent().contains(&Sent::React { chat: "c1".into(), message: menu.clone(), emoji: "🎨".into() }));
    let gamer = bot.find_role("g1", "Gamer").await.unwrap().id;
    bot.handle(react(&menu, "🎮", MEMBER)).await;
    settle().await;
    assert!(fake.sent().contains(&Sent::AddRole(MEMBER.into(), gamer.clone())));
    bot.handle(Event::ReactionRemoved {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: menu.clone(),
        by: MEMBER.into(),
        still: vec![],
    })
    .await;
    settle().await;
    assert!(fake.sent().contains(&Sent::RemoveRole(MEMBER.into(), gamer)));
    bot.dispatch(say(MEMBER, "!rolemenu list")).await;
    assert_eq!(fake.last(), "`#1` Pick one");
    bot.dispatch(say(MEMBER, "!rolemenu create X | 🎮=Gamer")).await;
    assert_eq!(fake.last(), "❌ You are missing Manage Roles permission(s) to run this command.");
    bot.dispatch(say(MOD, "!rolemenu create X | oops")).await;
    assert_eq!(fake.last(), "❌ Can't read `oops`. Use emoji=Role.");
    bot.dispatch(say(MOD, "!rolemenu delete 1")).await;
    assert_eq!(fake.last(), "✅ Deleted (the message stays).");
}

// -- onboarding ------------------------------------------------------------------------------------

#[tokio::test]
async fn rules_gate_the_flow_then_the_tutorial_and_done() {
    let (bot, fake) =
        rig(modules::all(), "modules: {verification: false, welcome: false}\nonboarding: {steps: [rules, tutorial]}")
            .await;
    join(&bot, &fake, NEW).await;
    let rules = id_of(&fake, "Community rules");
    assert!(fake.texts().iter().any(|t| t.contains("please read the rules above")));
    assert!(bot.stores.onboarding.get("g1", NEW).await.unwrap().unwrap()["completed_at"].is_null());
    bot.handle(react("someother", "✅", NEW)).await;
    settle().await;
    assert!(fake.dms(NEW).is_empty(), "the wrong message doesn't count");
    bot.handle(react(&rules, "✅", NEW)).await;
    settle().await;
    let tour = fake.dms(NEW);
    assert_eq!(tour.len(), 4);
    assert!(tour[0].contains("Welcome tour (1/4)"));
    assert!(fake.texts().iter().any(|t| t.contains("you're all set. Enjoy Test!")));
    // rules are posted once per community
    join(&bot, &fake, "npubSecond").await;
    assert_eq!(fake.texts().iter().filter(|t| t.contains("Community rules")).count(), 1);
}

#[tokio::test]
async fn agree_thanks_first_then_continues() {
    let (bot, fake) =
        rig(modules::all(), "modules: {verification: false, welcome: false}\nonboarding: {steps: [rules]}").await;
    join(&bot, &fake, NEW).await;
    fake.clear();
    bot.dispatch(say(NEW, "!agree")).await;
    let t = fake.texts();
    assert!(t[0].starts_with("✅ Thanks npubNewcomer, rules accepted."), "{t:?}");
    assert!(t[1].contains("you're all set"));
    bot.dispatch(say(NEW, "!agree")).await;
    assert_eq!(fake.last(), "You've already accepted the rules, or you're not in onboarding.");
}

#[tokio::test]
async fn role_menu_from_yaml_and_pick_roles() {
    let (bot, fake) =
        rig(modules::all(), "modules: {verification: false, welcome: false}\nonboarding: {steps: [pick_roles]}").await;
    bot.handle(Event::Ready).await;
    settle().await;
    let menu = id_of(&fake, "Pick your interests");
    assert!(fake.texts().iter().any(|t| t.contains("🎮  **Gamer**")));
    join(&bot, &fake, NEW).await;
    assert!(fake.texts().iter().any(|t| t.contains("one more thing")));
    assert!(fake.texts().iter().any(|t| t.contains("you're all set")), "not required: done right away");
    bot.dispatch(say(MOD, "!onboarding")).await;
    assert!(fake.last().contains("pick_roles") && fake.last().contains("| 1 | 1 |"));
    let _ = menu;
}

#[tokio::test]
async fn verify_step_waits_for_verification() {
    let (bot, fake) = rig(modules::all(), "modules: {welcome: false}\nonboarding: {steps: [verify, tutorial]}").await;
    join(&bot, &fake, NEW).await;
    let q =
        fake.texts().into_iter().find(|t| t.contains("to join in, type `!verify <answer>`")).expect("question posted");
    let sum: i64 = q
        .split("What is ")
        .nth(1)
        .unwrap()
        .trim_end_matches("?**")
        .split(" + ")
        .map(|n| n.parse::<i64>().unwrap())
        .sum();
    assert!(fake.dms(NEW).is_empty(), "no tour before verifying");
    bot.dispatch(say(NEW, "!verify 999")).await;
    assert_eq!(fake.last(), "❌ That's not it. Try again.");
    bot.dispatch(say(NEW, &format!("!verify {sum}"))).await;
    settle().await;
    assert!(fake.texts().iter().any(|t| t == "✅ Welcome in, npubNewcomer!"));
    let verified = bot.find_role("g1", "Verified").await.unwrap().id;
    assert!(fake.sent().contains(&Sent::AddRole(NEW.into(), verified)));
    assert_eq!(fake.dms(NEW).len(), 4, "verifying moved onboarding on");
    bot.dispatch(say(NEW, "!verify")).await;
    assert_eq!(fake.last(), "✅ You're already verified.");
}

// -- verification ----------------------------------------------------------------------------------

#[tokio::test]
async fn wrong_answers_lock_and_staff_can_verify_by_hand() {
    let (bot, fake) =
        rig(modules::all(), "modules: {welcome: false, onboarding: false}\nverification: {max_attempts: 2}").await;
    join(&bot, &fake, NEW).await;
    bot.dispatch(say(NEW, "!verify 0")).await;
    bot.dispatch(say(NEW, "!verify 0")).await;
    assert_eq!(fake.last(), "❌ Too many wrong answers. Ask a moderator for help.");
    bot.dispatch(say(MOD, &format!("!forceverify {NEW}"))).await;
    assert_eq!(fake.last(), "✅ Verified npubNewcomer.");
    assert!(bot.stores.gate.is_verified("g1", NEW).await.unwrap());
    bot.dispatch(say(MOD, &format!("!unverify {NEW}"))).await;
    assert_eq!(fake.last(), "✅ Unverified npubNewcomer.");
    assert!(!bot.stores.gate.is_verified("g1", NEW).await.unwrap());
}

#[tokio::test]
async fn the_gate_hides_posts_and_softbans_spammers() {
    let (bot, fake) =
        rig(modules::all(), "modules: {welcome: false, onboarding: false}\nverification: {gate: all, spam_kick: 2}")
            .await;
    fake.with(|s| s.members.push(NEW.into()));
    bot.handle(Event::Message(say(MOD, "staff talk"))).await;
    bot.handle(Event::Message(say(NEW, "buy my coin"))).await;
    settle().await;
    assert_eq!(fake.sent().iter().filter(|s| matches!(s, Sent::Hide { .. })).count(), 1, "staff aren't gated");
    bot.handle(Event::Message(say(NEW, "buy it now"))).await;
    settle().await;
    assert!(bot.stores.softbans.is_softbanned("g1", NEW).await.unwrap());
    assert!(fake.sent().contains(&Sent::Kick(NEW.into())));
}

#[tokio::test]
async fn button_mode() {
    let (bot, fake) =
        rig(modules::all(), "modules: {welcome: false, onboarding: false}\nverification: {mode: button}").await;
    join(&bot, &fake, NEW).await;
    let m = id_of(&fake, "react with ✅ to verify");
    bot.handle(react(&m, "✅", NEW)).await;
    settle().await;
    assert!(bot.stores.gate.is_verified("g1", NEW).await.unwrap());
}

#[tokio::test]
async fn rejoining_verified_members_get_the_role_back_and_adult_role() {
    let (bot, fake) =
        rig(modules::all(), "modules: {welcome: false, onboarding: false}\nverification: {adult_role: Adults}").await;
    bot.stores.gate.mark_verified("g1", NEW, "captcha", true).await.unwrap();
    join(&bot, &fake, NEW).await;
    assert!(!fake.texts().iter().any(|t| t.contains("verify")), "no new check");
    assert!(fake.sent().iter().any(|s| matches!(s, Sent::AddRole(who, _) if who == NEW)));
    bot.dispatch(say(NEW, "!adult")).await;
    assert_eq!(fake.last(), "✅ Gave you **Adults**.");
    bot.dispatch(say(MEMBER, "!adult")).await;
    assert!(fake.last().contains("Only members who said they were 18"));
}

#[tokio::test]
async fn captcha_links_and_the_page_finish() {
    let (bot, fake) = rig(
        modules::all(),
        "modules: {welcome: false, onboarding: false}\nverification: {mode: captcha, public_url: 'https://v.example'}",
    )
    .await;
    join(&bot, &fake, NEW).await;
    let dm = fake.dms(NEW).pop().expect("link DMed");
    assert!(dm.contains("https://v.example/verify/"));
    assert!(fake.texts().iter().any(|t| t.contains("personal link to **v.example** by DM")));
    let token = dm.split("/verify/").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    let (code, msg) = vectiq::modules::verification::finish(&bot, "nope", "x", None, None, None, None).await.unwrap();
    assert_eq!(
        (code, msg.as_str()),
        (404, "This link has expired. Ask for a new one by typing !verify in the community.")
    );
    std::env::remove_var("CAPTCHA_SECRET");
    let (code, _) = vectiq::modules::verification::finish(&bot, &token, "x", None, None, None, None).await.unwrap();
    assert_eq!(code, 400, "without a secret the CAPTCHA can't pass");
    bot.dispatch(say(MOD, "!verification")).await;
    assert!(fake.last().contains("**Mode:** captcha") && fake.last().contains("CAPTCHA_SECRET"));
    let _ = RoleInfo::default();
}
