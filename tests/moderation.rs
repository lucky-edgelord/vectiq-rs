//! Moderation against the fake Vector.

use vectiq::modules;
use vectiq::testing::{dm, rig, say, MEMBER, MOD};
use vectiq::vector::Sent;

const N: &str = "npub1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";

#[tokio::test]
async fn warn_counts_and_escalates_to_a_timeout() {
    let (bot, fake) =
        rig(modules::all(), "moderation: {warn_threshold: 2, warn_action: timeout, warn_action_minutes: 5}").await;
    bot.dispatch(say(MOD, &format!("!warn {N} spam"))).await;
    assert_eq!(fake.last(), "✅ Warned npub1qqqqqqq… (case #1, warning 1).");
    bot.dispatch(say(MOD, &format!("!warn nostr:{N} again"))).await;
    assert!(fake.sent().contains(&Sent::Timeout(N.into(), 300)));
    assert_eq!(fake.last(), "⚠️ npub1qqqqqqq… reached 2 warnings: timeout.");
    bot.dispatch(say(MOD, &format!("!warnings {N}"))).await;
    assert!(fake.last().contains("Warnings for") && fake.last().contains("2 active") && fake.last().contains("again"));
    bot.dispatch(say(MOD, "!delwarn 1")).await;
    assert_eq!(fake.last(), "✅ Removed warning #1.");
    bot.dispatch(say(MOD, "!delwarn 3")).await;
    assert_eq!(fake.last(), "❌ No warning with that case number.", "case 3 is the timeout, not a warning");
    bot.dispatch(say(MOD, &format!("!clearwarns {N}"))).await;
    assert_eq!(fake.last(), "✅ Cleared 1 warning(s) for npub1qqqqqqq….");
}

#[tokio::test]
async fn refusals() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, &format!("!ban {N}"))).await;
    assert_eq!(fake.last(), "❌ You are missing Ban Members permission(s) to run this command.");
    bot.dispatch(dm(MOD, &format!("!ban {N}"))).await;
    assert_eq!(fake.last(), "❌ Moderation commands only work inside a community.");
    bot.dispatch(say(MOD, &format!("!ban {MOD}"))).await;
    assert_eq!(fake.last(), "❌ You can't do that to yourself.", "a name resolves through the member list");
    bot.dispatch(say(MOD, "!ban npubGuildOwner")).await;
    assert_eq!(fake.last(), "❌ You can't do that to the community owner.");
    bot.dispatch(say(MOD, "!ban somebody")).await;
    assert_eq!(fake.last(), "❌ Member \"somebody\" not found.\nUsage: `!ban <member> [reason]`");
    bot.dispatch(say(MOD, &format!("!timeout {N} soon"))).await;
    assert!(fake.last().contains("can't read 'soon' as a duration"));
    bot.dispatch(say(MOD, &format!("!timeout {N} 40d"))).await;
    assert_eq!(fake.last(), "❌ The longest timeout is 28d.");
    bot.dispatch(say(MOD, "!case x")).await;
    assert!(fake.last().contains("Converting to \"int\" failed for parameter \"case_id\""));
}

#[tokio::test]
async fn ban_list_unban_and_cases() {
    let (bot, fake) = rig(modules::all(), "moderation: {log_channel: general}").await;
    bot.dispatch(say(MOD, &format!("!ban {N} raiding"))).await;
    assert!(fake.sent().contains(&Sent::Ban(N.into())));
    assert!(
        fake.texts().iter().any(|t| t.contains("Case #1: ban") && t.contains("**Reason:** raiding")),
        "the mod log got it"
    );
    assert_eq!(fake.last(), "✅ Banned npub1qqqqqqq… (case #1).");
    bot.dispatch(say(MOD, "!bans")).await;
    assert!(fake.last().contains("Bans (1)") && fake.last().contains("raiding"));
    bot.dispatch(say(MOD, "!case 1")).await;
    assert!(fake.last().contains("Case #1: ban") && fake.last().contains("| yes |"));
    bot.dispatch(say(MOD, &format!("!unban {N}"))).await;
    assert!(fake.sent().contains(&Sent::Unban(N.into())));
    assert_eq!(fake.last(), "✅ Unbanned npub1qqqqqqq….");
    bot.dispatch(say(MOD, "!bans")).await;
    assert_eq!(fake.last(), "✅ Nobody is banned.");
    bot.dispatch(say(MOD, &format!("!history {N}"))).await;
    assert!(fake.last().contains("#2") && fake.last().contains("unban") && fake.last().contains("raiding"));
    bot.dispatch(say(MOD, "!modlog")).await;
    assert!(fake.last().contains("Recent cases") && fake.last().contains("unban"));
}

#[tokio::test]
async fn unbanall_needs_admin_and_confirm() {
    let (bot, fake) = rig(modules::all(), "").await;
    fake.with(|s| {
        s.banned.insert("npubA".into());
        s.banned.insert("npubB".into());
        s.admins.insert("npubAdmin".into());
    });
    bot.dispatch(say(MOD, "!unbanall confirm")).await;
    assert_eq!(fake.last(), "❌ You are missing Administrator permission(s) to run this command.");
    bot.dispatch(say("npubAdmin", "!unbanall")).await;
    assert!(fake.last().contains("Run `!unbanall confirm`"));
    bot.dispatch(say("npubAdmin", "!unbanall confirm")).await;
    assert_eq!(fake.last(), "✅ Lifted 2 of 2 bans.");
}

#[tokio::test]
async fn tempbans_expire() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MOD, &format!("!tempban {N} 1s cooling off"))).await;
    assert_eq!(fake.last(), "✅ Banned npub1qqqqqqq… for 1s (case #1).");
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    vectiq::modules::moderation::expire(&bot).await;
    assert!(fake.sent().contains(&Sent::Unban(N.into())));
    assert!(!bot.stores.cases.get("g1", 1).await.unwrap().unwrap().active);
}

#[tokio::test]
async fn softbans_kick_on_sight_and_escalate() {
    let (bot, fake) = rig(modules::all(), "verification: {softban_escalate: 2}").await;
    fake.with(|s| {
        s.members.push(N.into());
        s.member_roles.insert(N.into(), vec!["r1".into()]);
    });
    bot.dispatch(say(MOD, &format!("!softban {N} trolling"))).await;
    assert!(
        fake.sent().contains(&Sent::RemoveRole(N.into(), "r1".into())) && fake.sent().contains(&Sent::Kick(N.into()))
    );
    assert_eq!(fake.last(), "✅ Softbanned npub1qqqqqqq… (case #1). After 2 returns it becomes a real ban.");
    // they come back twice: kicked, then banned
    let back =
        vectiq::framework::Event::MemberJoin { community_id: "g1".into(), npub: N.into(), channel_id: "c1".into() };
    bot.handle(back.clone()).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!fake.sent().contains(&Sent::Ban(N.into())));
    bot.handle(back).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(fake.sent().contains(&Sent::Ban(N.into())));
    // and !unban lifts the softban too
    bot.dispatch(say(MOD, &format!("!unban {N}"))).await;
    assert!(!bot.stores.softbans.is_softbanned("g1", N).await.unwrap());
}

#[tokio::test]
async fn slowmode_hides_fast_posts_but_not_staff() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MOD, "!slowmode 30")).await;
    assert_eq!(fake.last(), "✅ Slowmode is 30s in this channel.");
    for _ in 0..2 {
        bot.handle(vectiq::framework::Event::Message(say(MEMBER, "hi"))).await;
        bot.handle(vectiq::framework::Event::Message(say(MOD, "hi"))).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let hides = fake.sent().iter().filter(|s| matches!(s, Sent::Hide { .. })).count();
    assert_eq!(hides, 1, "the member's second post is hidden, the mod's never");
    bot.dispatch(say(MOD, "!slowmode 0")).await;
    assert_eq!(fake.last(), "✅ Slowmode is off.");
}

#[tokio::test]
async fn purge_lock_unlock() {
    let (bot, fake) = rig(modules::all(), "").await;
    fake.with(|s| {
        s.history.insert("c1".into(), (0..5).map(|i| (format!("h{i}"), MEMBER.to_string())).collect());
    });
    bot.dispatch(say(MOD, "!purge 3")).await;
    assert_eq!(fake.sent().iter().filter(|s| matches!(s, Sent::Hide { .. })).count(), 4, "3 plus the command itself");
    assert_eq!(fake.last(), "✅ Cleared 3 message(s).");
    bot.dispatch(say(MOD, "!lock")).await;
    assert!(fake.sent().contains(&Sent::ReadOnly { chat: "c1".into(), on: true }));
    bot.dispatch(say(MOD, "!unlock")).await;
    assert_eq!(fake.last(), "🔓 Channel unlocked.");
}
