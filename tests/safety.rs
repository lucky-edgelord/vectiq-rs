//! Tickets, security cam, link safety and image guard against the fake Vector.

use std::time::Duration;

use vectiq::framework::Event;
use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::vector::{ChannelInfo, File, Incoming, Sent};

async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}

fn png() -> Vec<u8> {
    let img =
        image::RgbImage::from_fn(40, 30, |x, y| image::Rgb([(x * 6) as u8, (y * 8) as u8, ((x * y) % 255) as u8]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn with_picture(mut m: Incoming) -> Incoming {
    m.attachments = vec!["cat.png".into()];
    m.files = vec![File { name: "cat.png".into(), extension: "png".into(), size: 10, sdk: None, data: Some(png()) }];
    m
}

fn deleted(fake: &vectiq::vector::Fake, id: &str) -> bool {
    fake.sent().iter().any(|s| matches!(s, Sent::Delete { message, .. } if message == id))
}

#[tokio::test]
async fn ticket_open_log_and_close_by_reaction() {
    let (bot, fake) = rig(modules::all(), "").await;
    bot.dispatch(say(MEMBER, "!ticket open My login broke")).await;
    assert!(fake.sent().contains(&Sent::Channel { name: "ticket-0001".into(), private: true }));
    assert!(fake.last().contains("Ticket #1 created: #ticket-0001"), "{}", fake.last());
    let t = bot.stores.tickets.get(1).await.unwrap().unwrap();
    let ch = t.channel_id.clone().unwrap();
    assert!(fake.sent().contains(&Sent::Grant(ch.clone(), MEMBER.into())));
    let mut m = say(MEMBER, "it says error 42");
    m.chat_id = ch.clone();
    bot.handle(Event::Message(m)).await;
    settle().await;
    assert_eq!(bot.stores.tickets.message_count(1).await.unwrap(), 1);
    bot.dispatch(say(MEMBER, "!ticket list")).await;
    assert!(fake.last().contains("Staff only."));
    bot.dispatch(say(MOD, "!ticket list")).await;
    assert!(fake.last().contains("My login broke"));
    bot.dispatch(say(MEMBER, "!ticket open again")).await;
    bot.dispatch(say(MEMBER, "!ticket open thrice")).await;
    assert!(fake.last().contains("You already have 2 open ticket(s)."));
    bot.handle(Event::Reaction {
        chat_id: ch.clone(),
        community_id: Some("g1".into()),
        message_id: "x".into(),
        emoji: "🔒".into(),
        by: MEMBER.into(),
    })
    .await;
    settle().await;
    assert!(fake.sent().contains(&Sent::DeleteChannel(ch)));
    assert_eq!(bot.stores.tickets.get(1).await.unwrap().unwrap().status, "closed");
    bot.dispatch(say(MOD, "!ticket transcript 1")).await;
    assert!(fake.last().contains("it says error 42"));
}

#[tokio::test]
async fn security_cam_echoes_elsewhere_only() {
    let (bot, fake) = rig(modules::all(), "modules: {securitycam: true}").await;
    fake.with(|s| s.channels.push(ChannelInfo { id: "c9".into(), name: "cam".into() }));
    bot.dispatch(say(MOD, "!cam set cam")).await;
    assert!(fake.last().contains("echoed to #cam"), "{}", fake.last());
    fake.clear();
    bot.handle(Event::Message(say(MEMBER, "hello world"))).await;
    settle().await;
    let to_cam: Vec<String> = fake
        .sent()
        .into_iter()
        .filter_map(|s| match s {
            Sent::Message { chat, text, .. } if chat == "c9" => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(to_cam.len(), 1);
    assert!(to_cam[0].contains("hello world"));
    let mut inside = say(MEMBER, "in the cam");
    inside.chat_id = "c9".into();
    bot.handle(Event::Message(inside)).await;
    settle().await;
    assert_eq!(fake.sent().len(), 1, "the cam's own channel is never echoed");
    let (feed, seq) = bot.state::<vectiq::modules::securitycam::Feed>().recent("g1", 0, 100);
    assert_eq!((feed.len(), seq), (1, 1));
    bot.dispatch(say(MEMBER, "!cam off")).await;
    assert!(fake.last().contains("Manage Server"), "{}", fake.last());
}

#[tokio::test]
async fn link_safety_removes_blocked_links() {
    let (bot, fake) =
        rig(modules::all(), "modules: {linksafety: true}\nlinksafety: {lists: [], block: ['evil.example']}").await;
    let m = say(MEMBER, "free stuff at https://www.win.evil.example/now");
    let id = m.id.clone();
    bot.handle(Event::Message(m)).await;
    settle().await;
    assert!(deleted(&fake, &id));
    assert!(fake.texts().iter().any(|t| t.contains("that link isn't safe")));
    let fine = say(MEMBER, "docs at https://example.org");
    let fid = fine.id.clone();
    bot.handle(Event::Message(fine)).await;
    let staff = say(MOD, "evil.example is fine for me");
    let sid = staff.id.clone();
    bot.handle(Event::Message(staff)).await;
    settle().await;
    assert!(!deleted(&fake, &fid) && !deleted(&fake, &sid));
    bot.dispatch(say(MOD, "!linksafety check evil.example")).await;
    assert!(fake.last().contains("Blocked: evil.example is blocked here."));
}

#[tokio::test]
async fn link_safety_warn_counts_a_case() {
    let (bot, _fake) = rig(
        modules::all(),
        "modules: {linksafety: true}\nlinksafety: {lists: [], block: ['evil.example'], action: warn}",
    )
    .await;
    bot.handle(Event::Message(say(MEMBER, "evil.example"))).await;
    settle().await;
    assert_eq!(bot.stores.cases.warnings("g1", MEMBER).await.unwrap().len(), 1);
}

#[tokio::test]
async fn image_guard_blocks_known_pictures() {
    let (bot, fake) = rig(modules::all(), "modules: {imageguard: true}").await;
    bot.dispatch(with_picture(say(MOD, "!ig block spam bot picture"))).await;
    assert!(fake.last().contains("Blocked 1 picture(s): #1"), "{}", fake.last());
    let m = with_picture(say(MEMBER, "look"));
    let id = m.id.clone();
    bot.handle(Event::Message(m)).await;
    settle().await;
    assert!(deleted(&fake, &id));
    bot.dispatch(with_picture(say(MOD, "!ig test"))).await;
    assert!(fake.last().contains("blocklist: #1"));
    bot.dispatch(say(MOD, "!ig unblock 1")).await;
    assert!(fake.last().contains("Picture #1 is allowed again."));
}
