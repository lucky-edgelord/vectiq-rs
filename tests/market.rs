//! The marketplace's code modules, built in: each against a stand-in server where it needs one.

use std::sync::Arc;

use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use vectiq::framework::Event;
use vectiq::modules;
use vectiq::modules::market::{ai_automod, piston};
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::vector::Sent;

const B: &str = "```";

/// Serve `app` on a free local port; returns its address.
async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

#[test]
fn piston_reads_run_messages_like_python() {
    let j = piston::parse(&format!("python\n{B}py\nprint(1)\n{B}"), None).unwrap();
    assert_eq!((j.language.as_str(), j.source.trim(), j.args.len(), j.stdin.as_str()), ("python", "print(1)", 0, ""));
    assert_eq!(piston::parse(&format!("\n{B}js\nconsole.log(1)\n{B}"), None).unwrap().language, "js");
    let j =
        piston::parse(&format!("py -> diff\nfirst arg\nsecond arg\n{B}\nimport sys\n{B}\nline one\nline two"), None)
            .unwrap();
    assert_eq!(
        (j.output_syntax.as_str(), j.args.clone(), j.stdin.as_str()),
        ("diff", vec!["first arg".to_string(), "second arg".into()], "line one\nline two")
    );
    let j = piston::parse(&format!("py {B}print(2){B}"), None).unwrap();
    assert_eq!((j.language.as_str(), j.source.as_str()), ("py", "print(2)"));
    let j = piston::parse("", Some(("hello.rs", "fn main(){}"))).unwrap();
    assert_eq!((j.language.as_str(), j.source.as_str()), ("rs", "fn main(){}"));
    for bad in ["python".to_string(), format!("{B}\nprint(1)\n{B}"), format!("py\n{B}\n\n{B}")] {
        assert!(piston::parse(&bad, None).is_err(), "should fail: {bad:?}");
    }
    let x = "x\n".repeat(100);
    let (kind, out) =
        piston::format_output(&json!({"run": {"stdout": x, "stderr": "", "output": x, "code": 0}}), 30, 1800);
    assert!(kind == "ok" && out.ends_with("[...]") && out.matches('\n').count() <= 31);
    assert_eq!(
        piston::format_output(&json!({"run": {"stdout": "", "stderr": "boom", "output": "boom", "code": 1}}), 30, 1800),
        ("stderr", "boom".into())
    );
    assert_eq!(
        piston::format_output(
            &json!({"compile": {"stderr": "err", "code": 1}, "run": {"output": "", "stdout": ""}}),
            30,
            1800
        )
        .0,
        "compile"
    );
    assert_eq!(piston::format_output(&json!({"run": {"output": "", "stdout": ""}}), 30, 1800).0, "empty");
    assert!(!piston::format_output(&json!({"run": {"stdout": "a```b", "output": "a```b", "code": 0}}), 30, 1800)
        .1
        .contains("```"));
    assert!(piston::add_boilerplate("c", "printf(\"hi\");").contains("int main()"));
    assert_eq!(piston::add_boilerplate("python", "print(1)"), "print(1)");
    assert!(piston::add_boilerplate("rust", "use std::io;\nprintln!(\"x\");").starts_with("use std::io;\nfn main() {"));
}

async fn fake_piston() -> String {
    let app = Router::new()
        .route("/runtimes", get(|| async { Json(json!([{"language": "python", "version": "3.12.0", "aliases": ["py", "py3"]}, {"language": "python", "version": "3.10.0", "aliases": []}])) }))
        .route(
            "/execute",
            post(|Json(b): Json<Value>| async move {
                let src = b["files"][0]["content"].as_str().unwrap_or("").to_string();
                let stdin = b["stdin"].as_str().unwrap_or("").to_string();
                if src.contains("raise") {
                    return Json(json!({"run": {"stdout": "", "stderr": "nope", "output": "nope", "code": 1, "signal": null}}));
                }
                let out = format!("{} {stdin}\n", b["args"][0].as_str().unwrap_or(""));
                Json(json!({"language": b["language"], "version": b["version"], "run": {"stdout": out, "stderr": "", "output": out, "code": 0, "signal": null}}))
            }),
        );
    serve(app).await
}

#[tokio::test]
async fn run_code_answers_reruns_on_edit_and_cleans_up() {
    let url = fake_piston().await;
    let (bot, fake) =
        rig(modules::all(), &format!("modules: {{piston: true}}\npiston: {{piston_url: \"{url}\"}}\n")).await;
    let m = say(MEMBER, &format!("!run py\nhello\n{B}\nprint(sys.argv[1], input())\n{B}\nworld"));
    bot.dispatch(m.clone()).await;
    let answer =
        fake.sent()
            .into_iter()
            .find_map(|s| if let Sent::Message { text, id, .. } = s { Some((text, id)) } else { None });
    let (text, out_id) = answer.expect("a reply");
    assert!(text.contains("▶️ python 3.12.0") && text.contains("hello world") && text.contains("exit 0"), "{text}");
    // edit the message: the same answer is edited
    bot.handle(Event::Edit {
        chat_id: "c1".into(),
        message_id: m.id.clone(),
        text: format!("!run py\n{B}\nraise SystemExit('nope')\n{B}"),
    })
    .await;
    bot.idle().await;
    let edited = fake.sent().into_iter().find_map(|s| {
        if let Sent::Edit { text, message, .. } = s {
            Some((text, message))
        } else {
            None
        }
    });
    let (text, which) = edited.expect("an edit");
    assert_eq!(which, out_id);
    assert!(text.contains("errors") && text.contains("nope") && text.contains("exit 1"), "{text}");
    // deleting the message takes the answer with it
    bot.handle(Event::Delete { chat_id: "c1".into(), message_id: m.id.clone(), by: None }).await;
    bot.idle().await;
    assert!(fake.sent().iter().any(|s| matches!(s, Sent::Delete { message, .. } if *message == out_id)));
    // unknown languages and no code
    bot.dispatch(say(MEMBER, &format!("!run cobol\n{B}\nx\n{B}"))).await;
    assert!(fake
        .sent()
        .iter()
        .any(|s| matches!(s, Sent::Message { text, .. } if text.contains("I don't know **cobol**"))));
    bot.dispatch(say(MOD, "!run")).await;
    assert!(fake
        .sent()
        .iter()
        .any(|s| matches!(s, Sent::Message { text, .. } if text.contains("Write `!run` and the language"))));
    bot.dispatch(say(MEMBER, "!langs")).await;
    assert!(fake
        .sent()
        .iter()
        .any(|s| matches!(s, Sent::Message { text, .. } if text.contains("1 languages") && text.contains("python"))));
}

#[test]
fn ai_automod_reads_the_models_json() {
    let v = ai_automod::parse("Sure! {\"flag\": true, \"rule\": \"No spam\", \"reason\": \"an ad\"} hope that helps");
    assert!(v.flag && v.rule == "No spam" && v.reason == "an ad");
    assert!(!ai_automod::parse("I can't decide").flag);
    assert!(!ai_automod::parse("{not json}").flag);
}

#[tokio::test]
async fn ai_automod_removes_what_the_model_flags() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(b): Json<Value>| async move {
            let text = b["messages"][1]["content"].as_str().unwrap_or("");
            let flag = text.contains("buy now");
            assert!(b["messages"][0]["content"].as_str().unwrap().contains("No spam or scams"));
            Json(json!({"choices": [{"message": {"content": json!({"flag": flag, "rule": if flag { "No spam" } else { "" }, "reason": ""}).to_string()}}]}))
        }),
    );
    let url = serve(app).await;
    let (bot, fake) =
        rig(modules::all(), &format!("modules: {{ai_automod: true}}\nai_automod: {{base_url: \"{url}/v1\"}}\n")).await;
    let spam = say(MEMBER, "buy now at cheap-pills dot example");
    bot.handle(Event::Message(spam.clone())).await;
    bot.handle(Event::Message(say(MEMBER, "what a lovely afternoon"))).await;
    bot.handle(Event::Message(say(MEMBER, "short"))).await;
    bot.idle().await;
    let deleted: Vec<String> = fake
        .sent()
        .into_iter()
        .filter_map(|s| if let Sent::Delete { message, .. } = s { Some(message) } else { None })
        .collect();
    assert_eq!(deleted, vec![spam.id.clone()]);
    assert!(fake.texts().iter().any(|t| t.contains("No spam")), "{:?}", fake.texts());
    bot.dispatch(say(MOD, "!aicheck buy now please")).await;
    assert!(fake.last().contains("🚫 Would remove") && fake.last().contains("**Rule:** No spam"), "{}", fake.last());
    let _ = Arc::strong_count(&bot);
}

mod reactions_engine {
    use rand::SeedableRng;
    use vectiq::modules::market::reactions::{
        add_phrase, categories, choose_file, parse_rules, remove_phrase, resolve_category, Matcher,
    };

    fn m(rules: &str, mode: &str, chance: f64, cat_chance: f64, cats: &[&str], whole: bool) -> Matcher {
        let cats: Vec<String> = cats.iter().map(|s| s.to_string()).collect();
        Matcher::new(rules, mode, &cats, whole, chance, cat_chance)
    }

    #[test]
    fn rules_like_python() {
        let mut r = rand::rngs::StdRng::seed_from_u64(1);
        let x = m("happy: yay, good news", "words", 100.0, 0.0, &[], true);
        assert_eq!(x.pick("Yay!", &mut r).unwrap().category, "happy");
        assert_eq!(x.pick("that's GOOD   news", &mut r).unwrap().why, "good news");
        assert!(x.pick("yayyy", &mut r).is_none());
        assert!(m("happy: yay", "words", 100.0, 0.0, &[], false).pick("yayyy", &mut r).is_some());
        let x = m("sad@0: rip\nany@100: lol", "words", 100.0, 0.0, &[], true);
        assert!(x.pick("rip", &mut r).is_none());
        assert!(categories().contains(&x.pick("lol", &mut r).unwrap().category));
        let x = m("", "category", 0.0, 100.0, &[], true);
        assert_eq!(x.pick("I am so sad today", &mut r).unwrap().category, "sad");
        assert_eq!(x.pick("hmm let me think", &mut r).unwrap().category, "thinking");
        assert!(m("", "category", 0.0, 100.0, &["happy"], true).pick("so sad", &mut r).is_none());
        assert!(m("happy: zorp", "category", 0.0, 100.0, &[], true).pick("zorp", &mut r).is_none());
        assert_eq!(m("smug: sad", "both", 100.0, 100.0, &[], true).pick("sad", &mut r).unwrap().category, "smug");
        let x = m("happy: yay", "words", 30.0, 0.0, &[], true);
        let hits = (0..2000).filter(|_| x.pick("yay", &mut r).is_some()).count();
        assert!(450 < hits && hits < 750, "{hits}");
        let (rules, problems) = parse_rules("nope: x\nhappy yay\n# sad: off\nhappy@50: a, b", true);
        assert_eq!((problems.len(), rules.len(), rules[0].chance), (2, 1, Some(50.0)));
        let t = add_phrase("happy: yay", "happy", "hooray");
        assert_eq!(t, "happy: yay, hooray");
        assert_eq!(add_phrase(&t, "sad", "rip").lines().last().unwrap(), "sad: rip");
        let (t2, ok) = remove_phrase(&t, "happy", "yay");
        assert!(ok && t2 == "happy: hooray");
        assert_eq!(remove_phrase(&t2, "happy", "hooray"), (String::new(), true));
        assert_eq!(resolve_category("emb").as_deref(), Some("embarrassed-nervous"));
        assert_eq!(resolve_category("calm down").as_deref(), Some("calm-down"));
        let names: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        assert_eq!(choose_file(&names, &names[..2]).as_deref(), Some("c"));
        assert!(names.contains(&choose_file(&names, &names).unwrap()));
    }
}

#[tokio::test]
async fn reactions_post_a_picture_from_the_folder() {
    let dir = std::env::temp_dir().join(format!("vq-react-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("happy")).unwrap();
    std::fs::write(dir.join("happy/yay.gif"), b"GIF89a").unwrap();
    let yaml = format!("modules: {{reactions: true}}\nreactions: {{images_dir: \"{}\", chance: 100, mode: words, triggers: \"happy: yay\", source: local}}\n", dir.display());
    let (bot, fake) = rig(modules::all(), &yaml).await;
    bot.handle(Event::Message(say(MEMBER, "yay we did it"))).await;
    bot.idle().await;
    assert!(
        fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "yay.gif")),
        "{:?}",
        fake.sent()
    );
    assert!(fake.texts().iter().any(|t| t.contains("😄 Happy")));
    assert!(fake.texts().iter().any(|t| t.contains("“yay” · 100% chance")));
    // within the cooldown: quiet
    let n = fake.sent().len();
    bot.handle(Event::Message(say(MEMBER, "yay again"))).await;
    bot.idle().await;
    assert_eq!(fake.sent().len(), n);
    // owners edit the triggers from chat
    bot.dispatch(say(vectiq::testing::OWNER, "!reactadd sad oh no")).await;
    assert_eq!(fake.last(), "✅ Saved.");
    assert!(bot.config().str("reactions.triggers", "").contains("sad: oh no"));
    bot.dispatch(say(MEMBER, "!reactadd sad oh no")).await;
    assert_eq!(fake.last(), "Only the bot's owners can change the triggers.");
    let _ = std::fs::remove_dir_all(dir);
}

mod visual_novel {
    use super::*;
    use vectiq::modules::market::visualnovel::{self as vn, Art, Scene, Store};

    /// Stand-in pictures: plain PNGs where the marketplace has WebP.
    fn assets() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vq-vn-{}-{}", std::process::id(), rand::random::<u32>()));
        for sub in ["backgrounds", "sprites", "ui"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for (i, (p, _)) in vn::PLACES.iter().enumerate() {
            image::RgbaImage::from_pixel(64, 48, image::Rgba([30 * i as u8, 120, 200, 255]))
                .save(dir.join(format!("backgrounds/{p}.png")))
                .unwrap();
        }
        for m in vn::MOODS {
            image::RgbaImage::from_pixel(200, 300, image::Rgba([250, 200, 210, 200]))
                .save(dir.join(format!("sprites/{m}.png")))
                .unwrap();
        }
        image::RgbaImage::from_pixel(720, 540, image::Rgba([0, 0, 0, 0])).save(dir.join("ui/chat.png")).unwrap();
        dir
    }

    #[test]
    fn story_and_store_like_python() {
        assert_eq!(vn::split_mood("[laugh] Haha, Senpai!"), ("laugh".into(), "Haha, Senpai!".into()));
        assert_eq!(vn::split_mood("[nope] I'm so sorry...").0, "sad");
        assert_eq!(vn::split_mood("Ugh, seriously?").0, "annoyed");
        assert_eq!((vn::place_from("3"), vn::place_from("the greenhouse please")), (Some("grove"), Some("greenhouse")));
        assert_eq!((vn::place_from("moon"), vn::place_from("9")), (None, None));
        assert!(
            vn::system_prompt("Gwen", "x", "grove", "Ann").contains("grove")
                && vn::system_prompt("G", "x", "bridge", "A").contains("[smile]")
        );
        assert_eq!(vn::clean("**hi** _there_"), "hi there");
        let dir = assets();
        let art = Art::new(&dir);
        assert!(vn::paginate(&"word ".repeat(200), &art).len() > 2);
        let pic = vn::screen(&art, "bridge", "smile", "Hello", "Gwen  ♥  Bridge", 1, 2, "Gwen").unwrap();
        assert_eq!(image::load_from_memory(&pic).unwrap().width(), 720);
        let map = vn::map_screen(&art, "grove", "Where to?").unwrap();
        assert_eq!(image::load_from_memory(&map).unwrap().height(), 540);
        let st = Store::open(&dir.join("vn.db")).unwrap();
        assert_eq!(
            st.scene("g|u", "bridge"),
            Scene { place: "bridge".into(), mood: "smile".into(), pages: vec![], page: 0 }
        );
        st.save_scene(
            "g|u",
            &Scene { place: "grove".into(), mood: "sad".into(), pages: vec!["a".into(), "b".into()], page: 1 },
        );
        assert_eq!(st.scene("g|u", "bridge").place, "grove");
        for i in 0..30 {
            st.add("g|u", "user", &format!("m{i}"), 10);
        }
        let h = st.history("g|u");
        assert_eq!((h.len(), h[9]["content"].as_str()), (10, Some("m29")));
        st.mark("123", "g|u", "chat", "u");
        assert_eq!(st.screen("123"), Some(("g|u".into(), "chat".into(), "u".into())));
        st.forget("g|u");
        assert!(st.history("g|u").is_empty() && st.scene("g|u", "path").place == "path");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn talk_page_map_and_travel() {
        let app = Router::new().route(
            "/api/chat",
            post(|Json(b): Json<Value>| async move {
                let system = b["messages"][0]["content"].as_str().unwrap_or("").to_string();
                let last =
                    b["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap_or("").to_string();
                let line = if last.contains("We walk together to the grove") {
                    "[delighted] The grove! I love the red trees."
                } else {
                    "[smile] Hello Senpai, what a lovely day for a walk."
                };
                assert!(system.contains("Gwen"));
                Json(json!({"message": {"role": "assistant", "content": line}}))
            }),
        );
        let url = serve(app).await;
        let dir = assets();
        let yaml = format!(
            "modules: {{visualnovel: true}}\nvisualnovel: {{ollama_host: \"{url}\", assets_url: \"{}\"}}\n",
            dir.display()
        );
        let (bot, fake) = rig(modules::all(), &yaml).await;
        bot.dispatch(say(MEMBER, "!vn hi there")).await;
        let files: Vec<String> = fake
            .sent()
            .into_iter()
            .filter_map(|s| if let Sent::File { filename, .. } = s { Some(filename) } else { None })
            .collect();
        assert_eq!(files, vec!["vn-bridge-smile.jpg"]);
        assert!(
            fake.texts().iter().any(|t| t.contains("🎀 Gwen · Bridge") && t.contains("lovely day")),
            "{:?}",
            fake.texts()
        );
        // the screen's last message carries the controls
        let reacts: Vec<(String, String)> = fake
            .sent()
            .into_iter()
            .filter_map(|s| if let Sent::React { message, emoji, .. } = s { Some((message, emoji)) } else { None })
            .collect();
        assert_eq!(reacts.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), vec!["🗺️"]);
        let footer = reacts[0].0.clone();
        // someone else's reaction does nothing; theirs opens the map
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: footer.clone(),
            emoji: "🗺️".into(),
            by: MOD.into(),
        })
        .await;
        bot.idle().await;
        assert!(!fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "vn-map.jpg")));
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: footer,
            emoji: "🗺️".into(),
            by: MEMBER.into(),
        })
        .await;
        bot.idle().await;
        assert!(fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "vn-map.jpg")));
        let map_footer = fake
            .sent()
            .into_iter()
            .filter_map(|s| {
                if let Sent::React { message, emoji, .. } = s {
                    (emoji == "3️⃣").then_some(message)
                } else {
                    None
                }
            })
            .next()
            .unwrap();
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: map_footer,
            emoji: "3️⃣".into(),
            by: MEMBER.into(),
        })
        .await;
        bot.idle().await;
        assert!(
            fake.sent()
                .iter()
                .any(|s| matches!(s, Sent::File { filename, .. } if filename == "vn-grove-delighted.jpg")),
            "{:?}",
            fake.sent()
        );
        // a reply to a screen keeps talking; going where you are says so
        let last_screen = fake
            .sent()
            .into_iter()
            .rev()
            .filter_map(|s| {
                if let Sent::Message { id, text, .. } = s {
                    text.contains("🎀 Gwen · Grove").then_some(id)
                } else {
                    None
                }
            })
            .next()
            .unwrap();
        let mut reply = say(MEMBER, "tell me more");
        reply.reply_to = Some(last_screen);
        let before = fake.sent().len();
        bot.handle(Event::Message(reply)).await;
        bot.idle().await;
        assert!(fake.sent().len() > before);
        bot.dispatch(say(MEMBER, "!vngo grove")).await;
        assert_eq!(fake.last(), "❌ You're already at the grove.");
        bot.dispatch(say(MEMBER, "!vnreset")).await;
        assert!(fake.last().starts_with("✅ Gwen has forgotten"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

mod fable_game {
    use super::*;
    use std::collections::HashSet;
    use vectiq::modules::market::fable::{self, merge_group, steal_chance, wait, window, Store, CATALOG, ODDS};

    #[test]
    fn engine_and_store_like_python() {
        assert!(CATALOG.chars.len() >= 2000 && (1..=5).all(|s| !CATALOG.by_stars[&s].is_empty()));
        let mut rng = rand::thread_rng();
        let n = 50_000;
        let mut cnt = [0usize; 6];
        for _ in 0..n {
            cnt[CATALOG.roll_stars(&mut rng, 1) as usize] += 1;
        }
        for (s, p) in ODDS {
            assert!((cnt[s as usize] as f64 / n as f64 * 100.0 - p as f64).abs() < 1.5, "{s}: {}", cnt[s as usize]);
        }
        assert!((0..500).all(|_| CATALOG.roll_stars(&mut rng, 4) >= 4));
        let naruto = CATALOG.find("naruto uzumaki", 8);
        assert!(naruto[0].name.to_lowercase().contains("naruto"));
        assert_eq!((steal_chance(1, 0.0), steal_chance(5, 0.0), steal_chance(1, 8.0)), (50, 1, 75));
        assert_eq!((steal_chance(1, 40.0), steal_chance(3, 15.0)), (90, 65));
        assert!(window(100.0, 0.0, 1.0).0 && !window(100.0, 50.0, 1.0).0 && window(4000.0, 100.0, 1.0).0);
        assert_eq!(wait(3700.0), "1h 01m");
        let ones: Vec<_> = CATALOG.by_stars[&1].iter().take(6).cloned().collect();
        assert_eq!(merge_group(&ones, 2, &HashSet::new()).unwrap().len(), 5);
        assert!(merge_group(&ones[..4], 2, &HashSet::new()).is_none());
        assert!(merge_group(&ones[..5], 2, &HashSet::from([ones[0].id])).is_none());
        let dir = std::env::temp_dir().join(format!("vq-fable-{}", rand::random::<u32>()));
        let s = Store::open(&dir.join("fable.db")).unwrap();
        let (a, b) = (ones[0].id, ones[1].id);
        assert!(
            s.claim("g", a, "u1")
                && !s.claim("g", a, "u2")
                && s.owner("g", a).as_deref() == Some("u1")
                && s.owner("h", a).is_none()
        );
        s.transfer("g", a, "u2");
        assert!(s.owned_by("g", "u2") == vec![a] && s.owned_by("g", "u1").is_empty());
        s.release("g", a);
        assert!(s.owner("g", a).is_none());
        assert_eq!((s.add_coins("g", "u1", 50), s.add_coins("g", "u1", -20)), (50, 30));
        s.player("g", "u1", "Ann");
        s.update("g", "u1", &[("rolls_used", 3.0)]);
        let p = s.player("g", "u1", "");
        assert_eq!((p.rolls_used, p.name.as_str()), (3, "Ann"));
        s.wish("g", "u1", b, true);
        assert!(s.wishers("g", b) == vec!["u1".to_string()] && s.wishes("g", "u1") == vec![b]);
        s.wish("g", "u1", b, false);
        assert!(s.wishes("g", "u1").is_empty());
        s.claim("g", b, "u1");
        s.set_party("g", "u1", 2, Some(b));
        assert_eq!(s.party("g", "u1").get(&2), Some(&b));
        s.set_party("g", "u1", 2, None);
        assert!(s.party("g", "u1").is_empty());
        s.add_roll("m1", "g", "c1", b, "u1");
        assert!(s.roll("m1").unwrap().char_id == b && s.latest_roll("c1").unwrap().message_id == "m1");
        assert!(s.mark_claimed("m1", "u2") && !s.mark_claimed("m1", "u3"));
        s.log("g", "u1", "claim", Some(b));
        assert!(s.stats(Some("g"))[3] >= 1 && !s.recent(10).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn roll_claim_collect_and_trade() {
        let (bot, fake) = rig(modules::all(), "modules: {fable: true}\nfable: {claim_cooldown_hours: 0}\n").await;
        let alice = "npub1aliceaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        fake.with(|s| s.members.push(alice.into()));
        bot.dispatch(say(MEMBER, "!roll")).await;
        let card = fake.texts().into_iter().find(|t| t.contains("React here to claim")).expect("a roll");
        assert!(card.contains("9 roll(s) left"), "{card}");
        let last = fake
            .sent()
            .into_iter()
            .rev()
            .find_map(|s| {
                if let Sent::React { message, emoji, .. } = s {
                    (emoji == "💖").then_some(message)
                } else {
                    None
                }
            })
            .expect("claim emoji");
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: last,
            emoji: "💖".into(),
            by: MEMBER.into(),
        })
        .await;
        bot.idle().await;
        assert!(fake.texts().iter().any(|t| t.starts_with("✅") && t.contains("claimed")), "{:?}", fake.texts());
        bot.dispatch(say(MEMBER, "!harem")).await;
        assert!(fake.last().contains("characters (1)"), "{}", fake.last());
        bot.dispatch(say(MEMBER, "!wish add naruto uzumaki")).await;
        assert!(
            fake.last().starts_with("✅ Wishing for **") && fake.last().to_lowercase().contains("naruto"),
            "{}",
            fake.last()
        );
        bot.dispatch(say(MEMBER, "!tu")).await;
        assert!(fake.last().contains("**9/10**") && fake.last().contains("Characters"), "{}", fake.last());
        // a trade with someone: they confirm with ✅
        let st = fable::store(&bot).unwrap();
        let mine = st.owned_by("g1", MEMBER)[0];
        let theirs = CATALOG.by_stars[&1].iter().find(|c| st.owner("g1", c.id).is_none()).unwrap().clone();
        st.claim("g1", theirs.id, alice);
        let my_name = CATALOG.by_id[&mine].name.clone();
        bot.dispatch(say(MEMBER, &format!("!trade nostr:{alice} {my_name} / {}", theirs.name))).await;
        let offer = fake
            .sent()
            .into_iter()
            .rev()
            .find_map(|s| {
                if let Sent::Message { id, text, .. } = s {
                    text.contains("Trade offer").then_some(id)
                } else {
                    None
                }
            })
            .expect("an offer");
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: offer.clone(),
            emoji: "✅".into(),
            by: MEMBER.into(),
        })
        .await;
        bot.idle().await;
        assert_eq!(st.owner("g1", mine).as_deref(), Some(MEMBER), "only the other side can accept");
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: offer,
            emoji: "✅".into(),
            by: alice.into(),
        })
        .await;
        bot.idle().await;
        assert_eq!(
            (st.owner("g1", mine).as_deref(), st.owner("g1", theirs.id).as_deref()),
            (Some(alice), Some(MEMBER))
        );
        assert!(fake.texts().iter().any(|t| t.contains("Traded **")));
        bot.dispatch(say(MEMBER, "!fbuy nothing")).await;
        assert_eq!(fake.last(), "❌ No such item. See `!fshop`.");
        bot.dispatch(say(MEMBER, "!fbuy reset")).await;
        assert!(fake.last().starts_with("❌ **reset** costs"), "{}", fake.last());
    }
}

mod quantum_lab {
    use super::*;
    use vectiq::modules::market::quantum::{circuit_from, convert, options, qtext, render, results, sim};

    fn probs(qc: &sim::Circuit) -> Vec<(String, f64)> {
        sim::probabilities(qc).unwrap().into_iter().map(|(k, v)| (k, (v * 1e6).round() / 1e6)).collect()
    }

    #[test]
    fn every_format_makes_the_same_bell_pair() {
        let bell = vec![("00".to_string(), 0.5), ("11".to_string(), 0.5)];
        for (syn, code) in [
            ("q", "H-X#0-M\nI-X#1-M"),
            ("", "H-X#0\nI-X#1"),
            ("qasm", "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q;\nh q[0];\ncx q[0], q[1];"),
            ("", "OPENQASM 2.0;\nqreg q[2];\ncreg c[2];\nh q[0];\ncx q[0],q[1];\nmeasure q -> c;"),
            ("python", "from microqiskit import QuantumCircuit\nqc = QuantumCircuit(2)\nqc.h(0)\nqc.cx(0, 1)"),
            ("", "h 0\ncx 0 1"),
        ] {
            let (c, fmt, _) = circuit_from(syn, code, 12, 500).unwrap_or_else(|e| panic!("{syn}: {e}"));
            assert_eq!(probs(&c), bell, "{syn} {fmt}");
        }
        let (c, _, _) = circuit_from("q", "H-X#0-RZ(pi/2)-M\nI-X#1-I-------M", 12, 500).unwrap();
        for t in ["qasm", "qasm2", "python", "q", "diagram"] {
            assert!(!convert(&c, t).trim().is_empty(), "{t}");
        }
        let q2 = convert(&c, "qasm2");
        assert!(q2.contains("qreg q[2];") && q2.contains("measure q[0] -> c[0];"), "{q2}");
        let (back, _, _) = circuit_from("qasm", &convert(&c, "qasm"), 12, 500).unwrap();
        assert_eq!(back.data, c.data);
        let (back, _, _) = circuit_from("python", &convert(&c, "python"), 12, 500).unwrap();
        assert_eq!(
            back.data.iter().map(|o| &o.name).collect::<Vec<_>>(),
            c.data.iter().map(|o| &o.name).collect::<Vec<_>>()
        );
        assert!(qtext::to_text(&qtext::from_text("H-X#0-M\nI-X#1-M").unwrap())
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("I-X#1"));
        let d = c.draw();
        assert!(d.contains("[H]") && d.contains("(+)") && d.contains("[RZ(pi/2)]") && d.contains("[M]"), "{d}");
    }

    #[test]
    fn console_options_and_snippets() {
        let (ops, n) = qtext::apply_console(&[], 1, "h 0; cx 0 1; rz pi/2 1; measure").unwrap();
        assert_eq!((n, ops.last().unwrap().clone()), (2, json!(["measure_all"])));
        for bad in ["cx 0", "rz 0", "frob 1", "h"] {
            assert!(qtext::apply_console(&[], 1, bad).is_err(), "{bad}");
        }
        let (o, t) = options("shots=50 seed=3 -> qiskit").unwrap();
        assert_eq!((o.shots, o.seed, t.as_deref()), (Some(50), Some(3), Some("python")));
        for bad in [
            "import os",
            "open('x')",
            "(1).__class__",
            "while 1: pass",
            "QuantumCircuit(40)",
            "__import__('os')",
            "[x for x in range(3)]",
            "qc = QuantumCircuit(1)\nqc.__dict__",
        ] {
            assert!(circuit_from("python", bad, 12, 500).is_err(), "python accepted {bad:?}");
        }
        let code = "qc = QuantumCircuit(3, 3)\nqc.h(0)\nfor i in range(2):\n    qc.cx(i, i + 1)\nqc.measure_all()\nprint(simulate(qc, 100, 'counts', seed=1))";
        let (c, _, printed) = circuit_from("python", code, 12, 500).unwrap();
        assert!(c.data.len() == 6 && printed.contains("'000'"), "{printed}");
        let code = "from math import pi\nqc = QuantumCircuit(1)\nqc.ry(pi/3, 0)\nsv = simulate(qc, get='statevector')\nprint(f\"{abs(sv[0])**2:.3f}\", len(sv), 2**3, 7//2, -7//2, 7 % 3, [1, 2][-1], 'ab'.upper())\nif qc.num_qubits == 1 and not False:\n    print({'a': 1}.get('a'), round(2.5), sorted([3, 1]))";
        let (_, _, printed) = circuit_from("python", code, 12, 500).unwrap();
        assert_eq!(printed, "0.750 2 8 3 -4 1 2 AB\n1 2 [1, 3]\n");
    }

    #[test]
    fn bloch_vectors_and_the_picture() {
        let r = std::f64::consts::FRAC_1_SQRT_2;
        let v = sim::bloch_vectors(&[(r, 0.0), (r, 0.0)], 1)[0];
        assert!((v.0 - 1.0).abs() < 1e-6 && v.1.abs() < 1e-6 && v.2.abs() < 1e-6);
        let v = sim::bloch_vectors(&[(0.0, 0.0), (1.0, 0.0)], 1)[0];
        assert!((v.2 + 1.0).abs() < 1e-6);
        let v = sim::bloch_vectors(&[(r, 0.0), (0.0, 0.0), (0.0, 0.0), (r, 0.0)], 2)[0];
        assert!(v.0.abs() < 1e-9 && v.1.abs() < 1e-9 && v.2.abs() < 1e-9);
        let (c, _, _) = circuit_from("q", "H-X#0-I---M\nI-X#1-X#0-M\nI-I---X#1-M", 12, 500).unwrap();
        let (dist, measured, chart, state) = results(&c, 256, Some(1)).unwrap();
        assert!(measured && dist.keys().cloned().collect::<Vec<_>>() == vec!["000".to_string(), "111".into()]);
        let png = render::card(&c, &dist, &state, &render::Fonts::load(None), "GHZ", &chart, 4).unwrap();
        let im = image::load_from_memory(&png).unwrap();
        assert!(im.width() == 1080 && im.height() == 1440 && png.len() < 900_000, "{}", png.len());
        let lines = std::iter::once("h 0".to_string())
            .chain((1..12).map(|k| format!("cx 0 {k}")))
            .chain(["measure".to_string()])
            .collect::<Vec<_>>()
            .join("\n");
        let (big, _, _) = circuit_from("", &lines, 12, 500).unwrap();
        let (dist, _, chart, state) = results(&big, 128, Some(1)).unwrap();
        let png = render::card(&big, &dist, &state, &render::Fonts::load(None), "Twelve", &chart, 4).unwrap();
        assert!(png.len() < 900_000);
    }

    #[tokio::test]
    async fn qc_in_chat() {
        let dir = std::env::temp_dir().join(format!("vq-q-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let (bot, fake) = rig(
            modules::all(),
            &format!("modules: {{quantum: true}}\nquantum: {{assets_url: \"{}\"}}\n", dir.display()),
        )
        .await;
        bot.dispatch(say(MEMBER, "!qc h 0")).await;
        bot.dispatch(say(MEMBER, "!qc cx 0 1")).await;
        assert!(fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "quantum.png")));
        assert!(
            fake.texts().iter().any(|t| t.contains("`00` 50.0%") && t.contains("`11` 50.0%")),
            "{:?}",
            fake.texts()
        );
        bot.dispatch(say(MEMBER, "!qc -> qasm")).await;
        assert!(fake.last().contains("cx q[0], q[1];"), "{}", fake.last());
        bot.dispatch(say(MEMBER, "!qc explain h")).await;
        assert_eq!(fake.last(), "ℹ️ **h**: Hadamard: makes a fair blend of 0 and 1.");
        bot.dispatch(say(MEMBER, "!qc text\n```\nH-X#0-M\nI-X#1-M\n```")).await;
        assert!(
            fake.last().contains("Measured, 1,024 shots") && fake.last().contains("q[0]  entangled"),
            "{}",
            fake.last()
        );
        bot.dispatch(say(MEMBER, "!qc reset")).await;
        bot.dispatch(say(MEMBER, "!qc run")).await;
        assert_eq!(fake.last(), "❌ Your circuit is empty. Start with `!qc h 0`.");
        let _ = std::fs::remove_dir_all(dir);
    }
}

mod kitsune_bot {
    use super::*;
    use vectiq::modules::market::kitsune::{self, guess, sentences, split_lines, video};
    use vectiq::testing::OWNER;

    /// 20 small sprite frames, as the marketplace ships them (mood/frame.webp).
    fn sprites() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kit-sprites-{}-{}", std::process::id(), rand::random::<u32>()));
        for (i, mood) in video::MOODS.iter().enumerate() {
            std::fs::create_dir_all(dir.join(mood)).unwrap();
            for (j, name) in video::FRAMES.iter().enumerate() {
                let im = image::RgbaImage::from_fn(40, 60, |x, y| {
                    image::Rgba([(i * 40) as u8, (j * 60) as u8, (x + y) as u8, if x > 5 { 255 } else { 0 }])
                });
                let mut out = std::fs::File::create(dir.join(mood).join(format!("{name}.webp"))).unwrap();
                image::DynamicImage::ImageRgba8(im).write_to(&mut out, image::ImageFormat::WebP).unwrap();
            }
        }
        dir
    }

    fn files(fake: &vectiq::vector::Fake) -> Vec<(String, usize, String)> {
        fake.sent()
            .into_iter()
            .filter_map(|s| {
                if let Sent::File { filename, bytes, caption, .. } = s {
                    Some((filename, bytes, caption))
                } else {
                    None
                }
            })
            .collect()
    }

    fn reacts(fake: &vectiq::vector::Fake) -> Vec<(String, String)> {
        fake.sent()
            .into_iter()
            .filter_map(|s| if let Sent::React { message, emoji, .. } = s { Some((message, emoji)) } else { None })
            .collect()
    }

    fn last_id(fake: &vectiq::vector::Fake) -> String {
        fake.sent()
            .into_iter()
            .rev()
            .find_map(|s| match s {
                Sent::Message { id, .. } => Some(id),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn moods_and_spoken_lines_like_python() {
        assert_eq!(guess("Haha, that's awesome!"), "happy");
        assert_eq!(guess("Ugh, spoilers are the worst."), "mad");
        assert_eq!(guess("Aww, you're too nice, I'm blushing."), "shy");
        assert_eq!(guess("The weather is a thing."), "neutral");
        assert_eq!(guess("happy and sad"), "neutral"); // a tie
        assert_eq!(guess("unhappy"), "neutral"); // the word has to start there
        assert_eq!(
            sentences("Hi there! How are you?\nFine… thanks. 3.5 stars"),
            vec!["Hi there!", "How are you?", "Fine…", "thanks.", "3.5 stars"]
        );
        let long = "This is a really long sentence that keeps going, with many words in it, far past what fits on one line of subtitles.";
        let lines = split_lines(long);
        assert_eq!(
            lines,
            vec![
                "This is a really long sentence that keeps going, with many words in it, far",
                "past what fits on one line of subtitles."
            ]
        );
        assert_eq!(split_lines(&"x".repeat(170)).iter().map(|l| l.len()).collect::<Vec<_>>(), vec![81, 81, 8]);
        assert_eq!(video::srt_time(3_723_456_789), "01:02:03,456");
        assert_eq!(video::srt_text(&[(0, 1_500_000, "Hi".into())]), "1\n00:00:00,000 --> 00:00:01,500\nHi\n\n");
        assert_eq!(video::escape_filter_path("C:\\a'b"), "C\\:\\\\a\\'b");
        // a loud stretch opens her mouth (and flaps it), silence keeps it shut
        let mut y = vec![0.0f32; 22050];
        y.extend((0..22050).map(|i| (i as f32 / 10.0).sin() * 0.5));
        let m = video::mouth_track(&y, video::SMOOTH_FPS);
        assert_eq!(m.len(), 49); // ceil(44100 / 918), as numpy pads
        assert!(!m[..20].iter().any(|v| *v) && m[30..].iter().filter(|v| **v).count() > 10 && m[30..].contains(&false));
        let a = video::audio_analysis(&y);
        let numpy: Vec<usize> = [vec![0; 16], vec![2; 16], vec![0]].concat(); // what the Python module computes
        assert_eq!(a, numpy);
        let blinks = video::blink_track(24 * 10, 24, &mut rand::rngs::StdRng::seed_from_u64(1));
        assert!(blinks.iter().filter(|b| **b).count() >= 6);
        use rand::SeedableRng;
    }

    #[tokio::test]
    async fn kit_talks_remembers_and_counts_votes() {
        let app = Router::new().route(
            "/api/chat",
            post(|Json(b): Json<Value>| async move {
                let first = b["messages"][0]["content"].as_str().unwrap_or("").to_string();
                let line = if first.starts_with("You maintain Kitsune's long-term memory") {
                    assert!(first.contains("Kitsune: Haha"), "{first}");
                    "Likes Frieren. Calls her kit."
                } else {
                    assert!(first.contains("You are Kitsune") && first.contains("You are talking with"));
                    "Haha, that's awesome, kit!"
                };
                Json(json!({"message": {"role": "assistant", "content": line}}))
            }),
        );
        let url = serve(app).await;
        let dir = sprites();
        let yaml = format!(
            "modules: {{kitsune: true}}\nkitsune: {{ollama_host: \"{url}\", sprites_url: \"{}\", compact_after: 2, keep_recent: 0, video_size: 128}}\n",
            dir.display()
        );
        let (bot, fake) = rig(modules::all(), &yaml).await;
        bot.dispatch(say(MEMBER, "!kit")).await;
        assert!(fake.last().starts_with("🦊 Hm? Say something, kit."));
        let msg = say(MEMBER, "!kit I finished Frieren");
        bot.dispatch(msg.clone()).await;
        assert_eq!(fake.last(), "Haha, that's awesome, kit!");
        let answer = last_id(&fake);
        let r = reacts(&fake);
        assert!(r.contains(&(msg.id.clone(), "😄".into())), "{r:?}");
        assert!(r.contains(&(answer.clone(), "👍".into())) && r.contains(&(answer.clone(), "👎".into())));
        // her own 👍 doesn't count; theirs does, and taking it back removes it
        for by in [bot.vector.npub(), MEMBER.to_string()] {
            bot.handle(Event::Reaction {
                chat_id: "c1".into(),
                community_id: Some("g1".into()),
                message_id: answer.clone(),
                emoji: "👍".into(),
                by,
            })
            .await;
        }
        bot.idle().await;
        let st = kitsune::store(&bot).unwrap();
        assert_eq!((st.stats()["up"].clone(), st.stats()["text"].clone()), (json!(1), json!(1)));
        bot.handle(Event::ReactionRemoved {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: answer.clone(),
            by: MEMBER.into(),
            still: vec![],
        })
        .await;
        bot.idle().await;
        assert_eq!(st.stats()["up"], json!(0));
        // a reply to her answer carries on (in text), quoting what she said; then the memory is compacted
        let mut again = say(MEMBER, "Who's your favourite?");
        again.reply_to = Some(answer.clone());
        bot.handle(Event::Message(again)).await;
        bot.idle().await;
        assert_eq!(fake.texts().iter().filter(|t| t.as_str() == "Haha, that's awesome, kit!").count(), 2);
        assert!(st.recent(8)[0].prompt.starts_with("(Replying to what you said: \"Haha, that's awesome, kit!\")"));
        bot.dispatch(say(MEMBER, "!kitmemory")).await;
        assert_eq!(fake.last(), "🦊 What I remember about you:\n> Likes Frieren. Calls her kit.");
        bot.dispatch(say(MEMBER, "!kitforget")).await;
        assert_eq!(fake.last(), "🦊 Forgotten. Who are you again?");
        bot.dispatch(say(MEMBER, "!kitforget")).await;
        assert_eq!(fake.last(), "🦊 We haven't even talked yet, kit.");
        bot.dispatch(say(MEMBER, "!kitmemory")).await;
        assert_eq!(fake.last(), "🦊 Nothing yet, kit. Talk to me!");
        // a video without a voice falls back to text and says why
        bot.dispatch(say(MEMBER, "!kitsune hello")).await;
        assert!(fake.last().starts_with("Haha, that's awesome, kit!\n\n-# No video: "), "{}", fake.last());
        assert_eq!(st.stats()["text"], json!(3));
        // faces
        bot.dispatch(say(MEMBER, "!kitface shy")).await;
        bot.dispatch(say(MEMBER, "!kitface nope")).await;
        let f = files(&fake);
        assert_eq!(
            f.iter().map(|x| (x.0.as_str(), x.2.as_str())).collect::<Vec<_>>(),
            vec![("shy.png", "-# shy"), ("happy.png", "-# happy")]
        );
        // the dashboard
        let page = bot.module("kitsune").unwrap().dashboard_panel(&bot, None, OWNER).await.unwrap();
        let text = page.to_string();
        assert!(
            text.contains("Latest chats") && text.contains("Make the bot Kitsune") && text.contains("\"People\""),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn kitprofile_gives_the_bot_her_name_and_picture() {
        let (bot, fake) = rig(modules::all(), "modules: {kitsune: true}\nkitsune: {sprites_url: /nowhere}\n").await;
        bot.dispatch(say(MEMBER, "!kitprofile")).await;
        assert_eq!(fake.last(), "Only the bot's owners can change the bot's profile.");
        bot.dispatch(say(OWNER, "!kitprofile")).await;
        assert_eq!(fake.last(), "🦊 Done, I'm Kitsune now. It can take a minute to show everywhere.");
        let p = fake
            .sent()
            .into_iter()
            .find_map(
                |s| if let Sent::Profile { name, about, picture } = s { Some((name, about, picture)) } else { None },
            )
            .unwrap();
        assert_eq!(p.0, "Kitsune");
        assert!(
            p.1.starts_with("🦊 The Fox Mafia's")
                && p.2.ends_with("kitsune/avatar.png")
                && std::path::Path::new(&p.2).is_file()
        );
        assert_eq!(bot.config().str("profile.name", ""), "Kitsune");
        // the picture is uploaded once: applying again changes nothing
        fake.clear();
        assert!(vectiq::profile::apply(&bot).await.is_empty());
        let page = bot.module("kitsune").unwrap().dashboard_panel(&bot, None, OWNER).await.unwrap().to_string();
        assert!(!page.contains("Make the bot Kitsune"));
        // with no sprites she isn't ready, and says so
        bot.dispatch(say(MEMBER, "!kit hi")).await;
        assert!(
            fake.last()
                .starts_with("🦊 I'm not ready yet: couldn't get her sprites from /nowhere (happy/open_closed: "),
            "{}",
            fake.last()
        );
    }

    #[tokio::test]
    async fn kitsune_answers_in_a_talking_video() {
        if !video::which("ffmpeg") || !video::which("ffprobe") {
            eprintln!("no ffmpeg here: skipping the video");
            return;
        }
        let wav = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=frequency=300:duration=0.6", "-f", "mp3", "pipe:1"])
            .output()
            .unwrap()
            .stdout;
        assert!(!wav.is_empty());
        let voice = Router::new()
            .route(
                "/ai/generate-voice",
                post(move |Json(b): Json<Value>| {
                    let wav = wav.clone();
                    async move {
                        assert_eq!((b["seed"].as_str(), b["version"].as_str()), (Some("Aurae"), Some("v2")));
                        wav
                    }
                }),
            )
            .route(
                "/api/chat",
                post(|| async {
                    Json(json!({"message": {"content": "Hello there, kit. Ugh, spoilers are the worst!"}}))
                }),
            );
        let url = serve(voice).await;
        let dir = sprites();
        let yaml = format!(
            "modules: {{kitsune: true}}\nkitsune: {{ollama_host: \"{url}\", sprites_url: \"{}\", video_size: 128}}\n",
            dir.display()
        );
        let (bot, fake) = rig(modules::all(), &yaml).await;
        bot.update_config(|c| {
            c.env.insert("NOVELAI_TOKEN".into(), "test".into());
            c.env.insert("KITSUNE_NOVELAI_URL".into(), url.clone());
        });
        let msg = say(MEMBER, "!kitsune hi");
        bot.dispatch(msg.clone()).await;
        let f = files(&fake);
        assert_eq!(f.len(), 1, "{:?}", fake.sent());
        assert!(f[0].0 == "kitsune.mp4" && f[0].1 > 1000, "{f:?}");
        assert!(reacts(&fake).contains(&(msg.id, "😠".into())));
        assert_eq!(kitsune::store(&bot).unwrap().stats()["video"], json!(1));
        let _ = std::fs::remove_dir_all(dir);
    }
}

mod vectoria_bot {
    use super::*;
    use vectiq::modules::market::vectoria::{self, brain, video};
    use vectiq::testing::OWNER;

    #[test]
    fn her_notes_and_her_voice_text_match_python() {
        let mut w: Vec<String> =
            brain::words("sendUpdate HTMLParser using the WebXDC apps_list v2 ABc").into_iter().collect();
        w.sort();
        assert_eq!(
            w,
            [
                "abc",
                "app",
                "apps_list",
                "bc",
                "html",
                "htmlparser",
                "list",
                "parser",
                "send",
                "sendupdate",
                "update",
                "v2",
                "web",
                "webxdc",
                "xdc"
            ]
        );
        let notes = brain::Notes::new(&brain::NOTE_FILES);
        let ctx = notes.context("How do I send an update from a webxdc app?", 3, 3500);
        assert!(
            ctx.starts_with("[sendUpdate]\nwindow.webxdc.sendUpdate(update, descr). The update is sent to all peers"),
            "{ctx}"
        );
        assert_eq!(ctx.chars().count(), 1470);
        assert_eq!(notes.context("hello", 3, 3500), "");
        assert_eq!(
            video::sayable("Use the **webxdc** SDK & `sendUpdate()` — see https://x.y/z… 100% done = yes; “ok”"),
            "Use the web ex dee cee ess dee kay and sendUpdate , see link 100 percent done equals yes; ok"
        );
        assert_eq!(
            video::sentences("See e.g. the docs. Then Mr. Smith ran! Ok?\nNext line. X. Y"),
            ["See e.g. the docs.", "Then Mr. Smith ran!", "Ok?", "Next line.", "X. Y"]
        );
        assert_eq!(
            video::trim_spoken("One. Two two. Three three three. Four.", 3, 240),
            "One. Two two. Three three three."
        );
        assert_eq!(video::trim_spoken(&"word ".repeat(80), 3, 240), format!("{}word.", "word ".repeat(47)));
        assert_eq!(video::rate_args(4.2, 450), ["-crf", "31", "-maxrate", "815k", "-bufsize", "1630k"]);
        assert_eq!(video::rate_args(3.0, 0), ["-crf", "31"]);
        assert_eq!(
            video::moving_graph(512, 1.0, Some("SUBS")),
            "[0:v]split[a][b];[b]crop=iw:26:0:'clip(mod(t*138.2\\,538)-26\\,0\\,486)'[band];[a][band]overlay=x='7*sin(t*37)':y='clip(mod(t*138.2\\,538)-26\\,0\\,486)':eval=frame,format=yuv420p,noise=alls=9:allf=t+u,SUBS[v]"
        );
        assert_eq!(
            video::moving_graph(128, 2.0, None),
            "[0:v]split[a][b];[b]crop=iw:6:0:'clip(mod(t*34.6\\,134)-6\\,0\\,122)'[band];[a][band]overlay=x='4*sin(t*37)':y='clip(mod(t*34.6\\,134)-6\\,0\\,122)':eval=frame,format=yuv420p,noise=alls=18:allf=t+u[v]"
        );
        assert!(video::still_png().unwrap().starts_with(b"\x89PNG"));
    }

    #[tokio::test]
    async fn vec_searches_the_web_and_keeps_talking() {
        let app = Router::new()
            .route(
                "/api/chat",
                post(|Json(b): Json<Value>| async move {
                    let msgs = b["messages"].as_array().unwrap().clone();
                    let system = msgs[0]["content"].as_str().unwrap_or("").to_string();
                    if system.starts_with("You maintain Vectoria's long-term memory") {
                        assert!(b.get("tools").is_none());
                        return Json(json!({"message": {"content": "Builds a webxdc game."}}));
                    }
                    assert!(system.contains("You live in the community \"Test community\"") || system.contains("community"), "{system}");
                    let last = msgs.last().unwrap();
                    if last["role"] == "tool" {
                        assert!(last["content"].as_str().unwrap().contains("webxdc.org/docs"));
                        return Json(json!({"message": {"content": "<think>hmm</think>Call `sendUpdate`, according to the webxdc spec."}}));
                    }
                    if b.get("tools").is_some() && last["content"].as_str().unwrap_or("").contains("latest") {
                        return Json(json!({"message": {"content": "", "tool_calls": [{"function": {"name": "web_search", "arguments": {"query": "webxdc latest"}}}]}}));
                    }
                    Json(json!({"message": {"content": "Hi! Ask me about bots."}}))
                }),
            )
            .route(
                "/api/web_search",
                post(|Json(b): Json<Value>| async move {
                    assert_eq!(b["max_results"], json!(5));
                    Json(json!({"results": [{"title": "webxdc docs", "url": "https://webxdc.org/docs", "content": "sendUpdate..."}]}))
                }),
            );
        let url = serve(app).await;
        let yaml = format!(
            "modules: {{vectoria: true}}\nvectoria: {{ollama_host: \"{url}\", compact_after: 2, keep_recent: 0}}\n"
        );
        let (bot, fake) = rig(modules::all(), &yaml).await;
        bot.update_config(|c| {
            c.env.insert("OLLAMA_API_KEY".into(), "k".into());
            c.env.insert("VECTORIA_WEB_API".into(), url.clone());
        });
        bot.dispatch(say(MEMBER, "!vec")).await;
        assert_eq!(fake.last(), "Ask me something! `!vec <question>` for text, `!vectoria <question>` for video.");
        bot.dispatch(say(MEMBER, "!vec what's the latest webxdc API?")).await;
        assert_eq!(fake.last(), "Call `sendUpdate`, according to the webxdc spec.");
        let answer = fake
            .sent()
            .into_iter()
            .rev()
            .find_map(|s| if let Sent::Message { id, .. } = s { Some(id) } else { None })
            .unwrap();
        let mut again = say(MEMBER, "thanks");
        again.reply_to = Some(answer.clone());
        bot.handle(Event::Message(again)).await;
        bot.idle().await;
        assert_eq!(fake.last(), "Hi! Ask me about bots.");
        bot.dispatch(say(MEMBER, "!vecmemory")).await;
        assert_eq!(fake.last(), "What I remember about you:\n> Builds a webxdc game.");
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: answer,
            emoji: "👎".into(),
            by: MEMBER.into(),
        })
        .await;
        bot.idle().await;
        let st = vectoria::store(&bot).unwrap();
        assert_eq!((st.stats()["down"].clone(), st.stats()["text"].clone()), (json!(1), json!(2)));
        assert!(st.recent(8).iter().any(|r| r.score == -1));
        // no voice yet: the video ask answers in text and says how to get one
        if video::ready(vectoria::sam(&bot).as_deref()).contains("SAM") {
            bot.dispatch(say(MEMBER, "!vectoria hi")).await;
            assert_eq!(
                fake.last(),
                "Hi! Ask me about bots.\n\n-# No video: her voice (SAM) isn't built yet. An owner can run `!vecvoice`."
            );
        }
        bot.dispatch(say(MEMBER, "!vecforget")).await;
        assert_eq!(fake.last(), "Memory wiped. Hello, stranger.");
        bot.dispatch(say(MEMBER, "!vecvoice")).await;
        assert_eq!(fake.last(), "Only the bot's owners can build my voice.");
        bot.dispatch(say(MEMBER, "!vecprofile")).await;
        assert_eq!(fake.last(), "Only the bot's owners can change its profile.");
        bot.dispatch(say(OWNER, "!vecprofile")).await;
        assert_eq!(
            fake.last(),
            "✅ I'm Vectoria now: name, about text and picture. It can take a minute to show everywhere."
        );
        assert!(fake.sent().iter().any(|s| matches!(s, Sent::Profile { name, .. } if name == "Vectoria")));
        bot.dispatch(say(MEMBER, "!vecface")).await;
        assert!(fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "vectoria.png")));
        let page = bot.module("vectoria").unwrap().dashboard_panel(&bot, None, OWNER).await.unwrap().to_string();
        assert!(page.contains("Latest questions") && !page.contains("Make the bot Vectoria"), "{page}");
    }

    /// Runs where SAM is built (set VECTORIA_TEST_SAM to its path) and ffmpeg is installed.
    #[tokio::test]
    async fn vectoria_answers_in_a_vhs_video() {
        let Ok(sam) = std::env::var("VECTORIA_TEST_SAM") else {
            eprintln!("VECTORIA_TEST_SAM isn't set: skipping her video");
            return;
        };
        if !video::ready(Some(&sam)).is_empty() {
            return;
        }
        let app = Router::new().route(
            "/api/chat",
            post(|| async {
                Json(json!({"message": {"content": "Call sendUpdate with a payload. Every peer gets it."}}))
            }),
        );
        let url = serve(app).await;
        let yaml = format!(
            "modules: {{vectoria: true}}\nvectoria: {{ollama_host: \"{url}\", sam_bin: \"{sam}\", video_size: 128}}\n"
        );
        let (bot, fake) = rig(modules::all(), &yaml).await;
        let msg = say(MEMBER, "!vectoria how do I sync?");
        bot.dispatch(msg.clone()).await;
        let f: Vec<(String, usize)> = fake
            .sent()
            .into_iter()
            .filter_map(|s| if let Sent::File { filename, bytes, .. } = s { Some((filename, bytes)) } else { None })
            .collect();
        assert!(f.len() == 1 && f[0].0 == "vectoria.mp4" && f[0].1 > 1000 && f[0].1 < 450 * 1024, "{:?}", fake.sent());
        assert!(fake
            .sent()
            .iter()
            .any(|s| matches!(s, Sent::React { message, emoji, .. } if *message == msg.id && emoji == "💻")));
    }
}

#[test]
fn every_built_in_market_module_has_its_settings_entry() {
    let mut a: Vec<String> = modules::market::all().iter().map(|m| m.id().to_string()).collect();
    let mut b: Vec<String> = modules::market::meta().iter().map(|m| m["name"].as_str().unwrap().to_string()).collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert_eq!(a.len(), 8);
}
