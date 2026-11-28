//! Restore points and the updater's chat commands against the fake Vector.

use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER, OWNER};

#[tokio::test]
async fn restore_point_create_list_and_rollback() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, "!restorepoint")).await;
    assert!(fake.last().contains("Only a Vectiq owner"));
    bot.dispatch(say(OWNER, "!restorepoint")).await;
    assert!(fake.last().contains("No restore points yet."));
    bot.stores.economy.adjust("g1", MEMBER, 500, "test", 0).await.unwrap().unwrap();
    bot.dispatch(say(OWNER, "!backup create before the season")).await;
    assert!(fake.last().contains("Made a restore point: **before the season**"), "{}", fake.last());
    bot.stores.economy.adjust("g1", MEMBER, 250, "test", 0).await.unwrap().unwrap();
    assert_eq!(bot.stores.economy.wallet("g1", MEMBER, 0).await.unwrap().balance, 750);
    bot.dispatch(say(OWNER, "!restorepoint rollback 1")).await;
    assert!(fake.last().contains("Type `restorepoint rollback 1 confirm` to go ahead."));
    bot.dispatch(say(OWNER, "!restorepoint rollback 1 confirm")).await;
    assert!(fake.last().contains("Rolled back to"), "{}", fake.last());
    assert_eq!(bot.stores.economy.wallet("g1", MEMBER, 0).await.unwrap().balance, 500);
    // the rollback saved the state before it, so it can be undone
    let cfg = bot.config().clone();
    let points = vectiq::backup::list(&cfg);
    assert_eq!(points.len(), 2);
    assert_eq!(points[0].kind, "automatic");
    bot.dispatch(say(OWNER, "!restorepoint rollback 1 confirm")).await;
    assert_eq!(bot.stores.economy.wallet("g1", MEMBER, 0).await.unwrap().balance, 750);
    bot.dispatch(say(OWNER, "!restorepoint rollback 99 confirm")).await;
    assert!(fake.last().contains("No restore point with that number."));
}

#[tokio::test]
async fn update_is_owner_only() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, "!update now")).await;
    assert!(fake.last().contains("Only a Vectiq owner"));
}

#[tokio::test]
async fn webhooks_sync_dm_mirror_and_rotate() {
    use vectiq::framework::Event;
    let yaml = "webhooks: {hooks: [{name: ci, channel: general, events: [tickets]}, {name: lost, channel: nowhere}]}";
    let (bot, fake) = rig(modules::all(), yaml).await;
    bot.handle(Event::Ready).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let dm = fake.dms(OWNER).join("\n");
    assert!(dm.contains("**Webhook “ci”** for #general") && dm.contains("/api/webhooks/"), "{dm}");
    // a second sync finds it already there
    let lines = vectiq::modules::webhooks::sync(&bot).await;
    assert!(lines.iter().any(|l| l.contains("ci: already set up in #general")));
    assert!(lines.iter().any(|l| l.contains("lost: channel 'nowhere' not found")));
    // mirrored events
    for m in bot.modules.clone() {
        m.start(&bot).await;
    }
    fake.clear();
    bot.emit("g1", "tickets", "Ticket #1 opened", "Someone: help");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        fake.texts().iter().any(|t| t.contains("Ticket #1 opened") && t.contains("ci · tickets")),
        "{:?}",
        fake.texts()
    );
    bot.dispatch(say(OWNER, "!webhooks rotate ci")).await;
    assert!(fake.last().contains("New URL sent to your DMs."));
    bot.dispatch(say(OWNER, "!webhooks")).await;
    assert!(fake.last().contains("**ci** → #general · events: tickets"));
}
