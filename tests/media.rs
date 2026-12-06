//! Media against the fake Vector and a stand-in for yt-dlp/ffmpeg.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use vectiq::framework::Event;
use vectiq::media::player::Sources;
use vectiq::media::{Lookup, PcmStream, Source, Track};
use vectiq::modules;
use vectiq::modules::media::player;
use vectiq::testing::{rig, say, MEMBER, MOD};

struct Tone(usize);

#[async_trait]
impl PcmStream for Tone {
    async fn frame(&mut self) -> Option<Vec<i16>> {
        if self.0 == 0 {
            return None;
        }
        self.0 -= 1;
        tokio::task::yield_now().await;
        Some(vec![1000; 960])
    }
}

/// Every search finds "<query> 1..n"; each track is `frames` long.
struct Fake {
    frames: usize,
}

#[async_trait]
impl Source for Fake {
    async fn search(&self, q: &str, how: &Lookup) -> anyhow::Result<Vec<Track>> {
        if q == "nothing" {
            return Ok(vec![]);
        }
        Ok((1..=how.limit.max(1))
            .map(|i| Track {
                title: format!("{q} {i}"),
                url: format!("https://x/{q}/{i}"),
                duration: 120,
                requester: how.requester.clone(),
                requester_name: how.requester_name.clone(),
                ..Default::default()
            })
            .collect())
    }
    async fn open(&self, _t: &mut Track, _start: f64, _f: &str, _how: &Lookup) -> anyhow::Result<Box<dyn PcmStream>> {
        Ok(Box::new(Tone(self.frames)))
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test]
async fn play_queue_skip_and_leave() {
    let (bot, fake) =
        rig(modules::all(), "modules: {media: true}\nmedia: {cards: false, controls: false, dj_role: DJ}").await;
    *bot.state::<Sources>().0.lock().unwrap() = Arc::new(Fake { frames: 1_000_000 });
    bot.dispatch(say(MEMBER, "!play lofi")).await;
    assert!(fake.last().contains("Join a voice channel first."));
    fake.with(|s| {
        s.channels.push(vectiq::vector::ChannelInfo { id: "v1".into(), name: "lounge".into() });
        s.voice.insert("v1".into(), vec![MEMBER.into(), MOD.into()]);
    });
    bot.dispatch(say(MEMBER, "!play lofi")).await;
    settle().await;
    assert!(fake.texts().iter().any(|t| t.contains("🎶 **lofi 1**")), "{:?}", fake.texts());
    let p = player(&bot, "g1").unwrap();
    assert!(fake.with(|s| s.calls[0].samples.load(std::sync::atomic::Ordering::SeqCst)) > 0);
    bot.dispatch(say(MOD, "!play jazz")).await;
    assert!(fake.last().contains("Queued **jazz 1** `2:00` (#1)."), "{}", fake.last());
    // a non-DJ who didn't add the song only votes (2 listeners, half of them must agree)
    bot.dispatch(say(MOD, "!skip")).await;
    assert!(fake.last().contains("Skipped **lofi 1**") || fake.last().contains("Skip vote"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!volume 200")).await;
    assert!(fake.last().contains("Only DJs") || fake.last().contains("Pick 0 to 150."), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!loop")).await;
    bot.dispatch(say(MEMBER, "!filter wobble")).await;
    bot.dispatch(say(MEMBER, "!seek nope")).await;
    bot.dispatch(say(MEMBER, "!np")).await;
    settle().await;
    assert!(p.inner.lock().await.queue.current.is_some());
    // the owner of the community is a DJ
    fake.with(|s| s.voice.get_mut("v1").unwrap().push("npubGuildOwner".into()));
    bot.dispatch(say("npubGuildOwner", "!leave")).await;
    assert!(fake.last().contains("👋 Bye!"), "{}", fake.last());
    assert!(player(&bot, "g1").is_none());
}

#[tokio::test]
async fn songs_play_through_and_the_queue_finishes() {
    let (bot, fake) = rig(modules::all(), "modules: {media: true}\nmedia: {cards: false, controls: false}").await;
    *bot.state::<Sources>().0.lock().unwrap() = Arc::new(Fake { frames: 5 });
    fake.with(|s| {
        s.channels.push(vectiq::vector::ChannelInfo { id: "v1".into(), name: "lounge".into() });
        s.voice.insert("v1".into(), vec![MEMBER.into()]);
    });
    bot.dispatch(say(MEMBER, "!play a")).await;
    bot.dispatch(say(MEMBER, "!play b")).await;
    for _ in 0..40 {
        let all = fake.texts().join("\n");
        if all.contains("🎶 **b 1**") && all.rfind("The queue is finished") > all.find("🎶 **b 1**") {
            break;
        }
        settle().await;
    }
    let texts = fake.texts().join("\n");
    assert!(
        texts.contains("🎶 **a 1**") && texts.contains("🎶 **b 1**") && texts.contains("✅ The queue is finished."),
        "{texts}"
    );
    bot.dispatch(say(MEMBER, "!play nothing")).await;
    assert!(fake.last().contains("Nothing found."));
    bot.handle(Event::Ready).await;
}

struct StereoTone(usize);

#[async_trait]
impl PcmStream for StereoTone {
    async fn frame(&mut self) -> Option<Vec<i16>> {
        if self.0 == 0 {
            return None;
        }
        self.0 -= 1;
        tokio::task::yield_now().await;
        Some(vec![1000; 1920])
    }
    fn stereo(&self) -> bool {
        true
    }
}

struct StereoFake;

#[async_trait]
impl Source for StereoFake {
    async fn search(&self, q: &str, how: &Lookup) -> anyhow::Result<Vec<Track>> {
        Fake { frames: 0 }.search(q, how).await
    }
    async fn open(&self, _t: &mut Track, _start: f64, _f: &str, _how: &Lookup) -> anyhow::Result<Box<dyn PcmStream>> {
        Ok(Box::new(StereoTone(1_000_000)))
    }
}

#[tokio::test]
async fn media_plays_in_stereo_at_the_configured_bitrate() {
    let (bot, fake) =
        rig(modules::all(), "modules: {media: true}\nmedia: {cards: false, controls: false, bitrate: 192}").await;
    *bot.state::<Sources>().0.lock().unwrap() = Arc::new(StereoFake);
    fake.with(|s| {
        s.channels.push(vectiq::vector::ChannelInfo { id: "v1".into(), name: "lounge".into() });
        s.voice.insert("v1".into(), vec![MEMBER.into()]);
    });
    bot.dispatch(say(MEMBER, "!play lofi")).await;
    settle().await;
    let (mono, stereo, kbps) = fake.with(|s| {
        let c = &s.calls[0];
        use std::sync::atomic::Ordering::SeqCst;
        (c.samples.load(SeqCst), c.stereo_samples.load(SeqCst), c.bitrate.load(SeqCst))
    });
    assert_eq!(mono, 0);
    assert!(stereo > 0 && stereo % 1920 == 0, "{stereo}");
    assert_eq!(kbps, 192);
    bot.dispatch(say(MEMBER, "!leave")).await;
}

#[tokio::test]
async fn the_visualizer_is_optional_with_a_command() {
    let (bot, fake) = rig(modules::all(), "modules: {media: true}\nmedia: {cards: false, controls: false}").await;
    *bot.state::<Sources>().0.lock().unwrap() = Arc::new(Fake { frames: 1_000_000 });
    fake.with(|s| {
        s.channels.push(vectiq::vector::ChannelInfo { id: "v1".into(), name: "lounge".into() });
        s.voice.insert("v1".into(), vec![MEMBER.into()]);
    });
    bot.dispatch(say(MEMBER, "!play lofi")).await;
    settle().await;
    let call = fake.with(|s| s.calls[0].clone());
    assert!(call.visual.lock().unwrap().is_none(), "off unless asked for");
    let names = vectiq::vector::fake_presets();
    bot.dispatch(say(MEMBER, "!visualizer")).await;
    assert!(fake.last().contains("The visualizer is off"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!visualizer on")).await;
    assert!(fake.last().contains(&format!("Visualizer on: **{}**", names[0])), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!visualizer next")).await;
    assert!(fake.last().contains(&format!("Look: **{}**", names[1])), "{}", fake.last());
    assert_eq!(call.visual.lock().unwrap().as_deref(), Some(names[1].as_str()));
    bot.dispatch(say(MEMBER, "!visualizer 3")).await;
    assert!(fake.last().contains(&format!("Look: **{}**", names[2])), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!visualizer disco-nope")).await;
    assert!(fake.last().contains("I don't know that look"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!np")).await;
    assert!(fake.texts().join("\n").contains(&format!("🌈 {}", names[2])), "{:?}", fake.texts());
    bot.dispatch(say(MEMBER, "!visualizer off")).await;
    assert!(call.visual.lock().unwrap().is_none());
    bot.dispatch(say(MEMBER, "!visualizer previous")).await;
    assert!(fake.last().contains(&format!("Look: **{}** (when the visualizer is on)", names[1])), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!visualizer on")).await;
    assert_eq!(call.visual.lock().unwrap().as_deref(), Some(names[1].as_str()), "the look chosen while off is used");
}

#[tokio::test]
async fn media_visualizer_starts_it_with_the_first_song() {
    let names = vectiq::vector::fake_presets();
    let cfg = format!(
        "modules: {{media: true}}\nmedia: {{cards: false, controls: false, visualizer: true, visualizer_preset: '{}'}}",
        names[1]
    );
    let (bot, fake) = rig(modules::all(), &cfg).await;
    *bot.state::<Sources>().0.lock().unwrap() = Arc::new(Fake { frames: 1_000_000 });
    fake.with(|s| {
        s.channels.push(vectiq::vector::ChannelInfo { id: "v1".into(), name: "lounge".into() });
        s.voice.insert("v1".into(), vec![MEMBER.into()]);
    });
    bot.dispatch(say(MEMBER, "!play lofi")).await;
    settle().await;
    let call = fake.with(|s| s.calls[0].clone());
    assert_eq!(call.visual.lock().unwrap().as_deref(), Some(names[1].as_str()));
}

#[tokio::test]
async fn bot_tv_plays_video_tracks_and_watch_forces_video() {
    struct Clips;
    #[async_trait]
    impl Source for Clips {
        async fn search(&self, q: &str, how: &Lookup) -> anyhow::Result<Vec<Track>> {
            Ok(vec![Track {
                title: q.into(),
                url: format!("https://x/{q}"),
                duration: 60,
                requester: how.requester.clone(),
                video: q.starts_with("http"),
                ..Default::default()
            }])
        }
        async fn open(&self, _t: &mut Track, _s: f64, _f: &str, _h: &Lookup) -> anyhow::Result<Box<dyn PcmStream>> {
            Ok(Box::new(Tone(1_000_000)))
        }
        async fn video_url(&self, t: &mut Track, _h: &Lookup, tall: i64) -> anyhow::Result<String> {
            Ok(format!("https://cdn/{}@{tall}.mp4", t.title.replace("https://", "")))
        }
    }
    let (bot, fake) =
        rig(modules::all(), "modules: {media: true}\nmedia: {cards: false, controls: false, max_video_height: 480}")
            .await;
    *bot.state::<Sources>().0.lock().unwrap() = Arc::new(Clips);
    fake.with(|s| {
        s.channels.push(vectiq::vector::ChannelInfo { id: "v1".into(), name: "lounge".into() });
        s.voice.insert("v1".into(), vec![MEMBER.into()]);
    });
    bot.dispatch(say(MEMBER, "!play https://clip")).await;
    settle().await;
    let call = fake.with(|s| s.calls[0].clone());
    assert_eq!(call.videos.lock().unwrap().clone(), vec!["https://cdn/clip@480.mp4".to_string()]);
    assert!(fake.texts().iter().any(|t| t.contains("📺 **https://clip**")), "{:?}", fake.texts());
    let p = player(&bot, "g1").unwrap();
    assert!(p.showing_video());
    bot.dispatch(say(MEMBER, "!pause")).await;
    assert!(fake.last().contains("Videos can't pause"), "{}", fake.last());
    bot.dispatch(say(MEMBER, "!seek 0:30")).await;
    assert!(fake.last().contains("Videos play from the start"), "{}", fake.last());
    // a search hit is sound only with play, a video with watch
    bot.dispatch(say(MEMBER, "!watch lofi")).await;
    call.video_done.store(true, std::sync::atomic::Ordering::SeqCst); // the clip ends
    for _ in 0..40 {
        if call.videos.lock().unwrap().len() == 2 {
            break;
        }
        settle().await;
    }
    assert_eq!(call.videos.lock().unwrap().last().map(String::as_str), Some("https://cdn/lofi@480.mp4"));
    // media.video off: sound only, and watch says why
    call.no_video.store(true, std::sync::atomic::Ordering::SeqCst);
    bot.dispatch(say(MEMBER, "!watch more")).await;
    assert!(fake.last().contains("Video is off here"), "{}", fake.last());
}
