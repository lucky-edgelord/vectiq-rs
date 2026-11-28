//! The event calendar against the fake Vector.

use std::time::Duration;

use vectiq::framework::Event;
use vectiq::modules;
use vectiq::modules::events::{tick, GOING};
use vectiq::stores::events::Change;
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::util::now;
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
async fn create_rsvp_and_list() {
    let (bot, fake) = rig(modules::all(), "events: {channel: ''}").await;
    bot.dispatch(say(MEMBER, "!event create Game night | in 2h | 90m")).await;
    assert!(fake.last().contains("Only staff can create events here."));
    bot.dispatch(say(MOD, "!event create Game night | in 2h | 90m | Bring snacks")).await;
    assert!(fake.last().contains("Event #1 **Game night** is on the calendar"), "{}", fake.last());
    assert_eq!(files(&fake), vec!["event-1.png"]);
    let e = bot.stores.events.get(1).await.unwrap().unwrap();
    assert_eq!(e.ends_at - e.starts_at, 5400);
    assert_eq!(e.remind, vec![60, 15]);
    let foot = e.footer_message_id.clone().unwrap();
    assert!(fake.sent().contains(&Sent::React { chat: "c1".into(), message: foot.clone(), emoji: GOING.into() }));
    bot.handle(Event::Reaction {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: foot.clone(),
        emoji: GOING.into(),
        by: MEMBER.into(),
    })
    .await;
    settle().await;
    assert_eq!(bot.stores.events.attendees(&e).await.unwrap().going, vec![MEMBER.to_string()]);
    bot.handle(Event::ReactionRemoved {
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        message_id: foot,
        by: MEMBER.into(),
        still: vec![],
    })
    .await;
    settle().await;
    assert!(bot.stores.events.attendees(&e).await.unwrap().going.is_empty());
    bot.dispatch(say(MEMBER, "!event rsvp 1 maybe")).await;
    assert!(fake.last().contains("Marked maybe for **Game night**."));
    bot.dispatch(say(MEMBER, "!event list")).await;
    assert!(fake.last().contains("`#1`") && fake.last().contains("Game night"));
    bot.dispatch(say(MEMBER, "!event ics 1")).await;
    assert_eq!(files(&fake).last().unwrap(), "event-1.ics");
    bot.dispatch(say(MEMBER, "!event info 9")).await;
    assert!(fake.last().contains("No event #9 here."));
}

#[tokio::test]
async fn capacity_waitlist_and_edit() {
    let (bot, fake) = rig(modules::all(), "events: {channel: '', banner_image: false}").await;
    bot.dispatch(say(MOD, "!event create Raid | tomorrow 8pm")).await;
    bot.dispatch(say(MOD, "!event edit 1 capacity 1")).await;
    assert!(fake.last().contains("Updated event #1."), "{}", fake.last());
    bot.dispatch(say(MOD, "!event rsvp 1")).await;
    bot.dispatch(say(MEMBER, "!event rsvp 1 yes")).await;
    assert!(fake.last().contains("It's full, so you're on the waitlist"));
    bot.dispatch(say(MOD, "!event edit 1 repeat every week")).await;
    assert_eq!(bot.stores.events.get(1).await.unwrap().unwrap().repeat, "weekly");
    bot.dispatch(say(MOD, "!event edit 1 colour blue")).await;
    assert!(fake.last().contains("you can change: title, when"));
    bot.dispatch(say(MOD, "!event cancel 1 rained out")).await;
    assert_eq!(bot.stores.events.get(1).await.unwrap().unwrap().status, "cancelled");
    assert!(fake.dms(MEMBER).iter().any(|d| d.contains("has been cancelled: rained out")));
}

#[tokio::test]
async fn the_clock_reminds_starts_and_repeats() {
    let (bot, fake) = rig(modules::all(), "events: {channel: '', banner_image: false}").await;
    bot.dispatch(say(MOD, "!event create Standup | in 30m | 15m")).await;
    bot.dispatch(say(MEMBER, "!event rsvp 1")).await;
    bot.dispatch(say(MOD, "!event edit 1 repeat daily")).await;
    let e = bot.stores.events.get(1).await.unwrap().unwrap();
    // 15 minutes before the start: the 15m reminder
    tick(&bot, &e, e.starts_at - 15 * 60).await.unwrap();
    assert!(fake.texts().iter().any(|t| t.contains("⏰ Standup starts in 15m")));
    assert!(fake.dms(MEMBER).iter().any(|d| d.contains("Reminder: **Standup**")));
    // never twice
    let n = fake.sent().len();
    tick(&bot, &e, e.starts_at - 14 * 60).await.unwrap();
    assert_eq!(fake.sent().len(), n);
    tick(&bot, &e, e.starts_at).await.unwrap();
    assert!(fake.texts().iter().any(|t| t.contains("🔴 Standup is starting now!")));
    let live = bot.stores.events.get(1).await.unwrap().unwrap();
    assert_eq!(live.status, "live");
    tick(&bot, &live, live.ends_at).await.unwrap();
    let next = bot.stores.events.get(1).await.unwrap().unwrap();
    assert_eq!((next.status.as_str(), next.starts_at - e.starts_at), ("scheduled", 86400));
    assert!(bot.stores.events.attendees(&next).await.unwrap().going.is_empty());
    let _ = bot.stores.events.update(1, vec![Change::Int("starts_at", now() + 10)]).await;
}

#[tokio::test]
async fn calendar_picture_and_timezone() {
    let (bot, fake) = rig(modules::all(), "events: {channel: '', banner_image: false}").await;
    bot.dispatch(say(MOD, "!event timezone Mars/Olympus")).await;
    assert!(fake.last().contains("unknown time zone"));
    bot.dispatch(say(MOD, "!event timezone Europe/London")).await;
    assert!(fake.last().contains("Event times are now in **Europe/London**"));
    bot.dispatch(say(MOD, "!event create Quiz | in 1h")).await;
    assert_eq!(bot.stores.events.get(1).await.unwrap().unwrap().tz, "Europe/London");
    bot.dispatch(say(MEMBER, "!calendar")).await;
    assert_eq!(files(&fake).last().unwrap(), "calendar.png");
    bot.dispatch(say(MEMBER, "!calendar ics")).await;
    assert_eq!(files(&fake).last().unwrap(), "events.ics");
    bot.dispatch(say(MEMBER, "!cal someday")).await;
    assert!(fake.last().contains("try `calendar`"));
}

#[tokio::test]
async fn notify_add_list_remove() {
    let (bot, fake) = rig(modules::all(), "modules: {notifications: true}").await;
    bot.dispatch(say(MOD, "!notify add mastodon x")).await;
    assert!(fake.last().contains("Pick one of: youtube, twitch, rss."));
    bot.dispatch(say(MOD, "!notify add rss <https://feeds.invalid/blog.xml>")).await;
    assert!(fake.last().contains("Alert #1 added. New rss posts will go to #"), "{}", fake.last());
    bot.dispatch(say(MOD, "!notify")).await;
    assert!(fake.last().contains("https://feeds.invalid/blog.xml"));
    bot.dispatch(say(MEMBER, "!notify remove 1")).await;
    assert!(fake.last().contains("Manage Server"));
    bot.dispatch(say(MOD, "!notify remove 1")).await;
    assert!(fake.last().contains("Alert #1 removed."));
}
