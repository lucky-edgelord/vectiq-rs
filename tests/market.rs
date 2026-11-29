//! The marketplace's code modules, built in: each against a stand-in server where it needs one.

use std::sync::Arc;
use std::time::Duration;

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
    tokio::time::sleep(Duration::from_millis(300)).await;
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
    tokio::time::sleep(Duration::from_millis(100)).await;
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
    tokio::time::sleep(Duration::from_millis(500)).await;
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
    tokio::time::sleep(Duration::from_millis(150)).await;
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
    tokio::time::sleep(Duration::from_millis(100)).await;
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
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!fake.sent().iter().any(|s| matches!(s, Sent::File { filename, .. } if filename == "vn-map.jpg")));
        bot.handle(Event::Reaction {
            chat_id: "c1".into(),
            community_id: Some("g1".into()),
            message_id: footer,
            emoji: "🗺️".into(),
            by: MEMBER.into(),
        })
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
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
        tokio::time::sleep(Duration::from_millis(800)).await;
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
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(fake.sent().len() > before);
        bot.dispatch(say(MEMBER, "!vngo grove")).await;
        assert_eq!(fake.last(), "❌ You're already at the grove.");
        bot.dispatch(say(MEMBER, "!vnreset")).await;
        assert!(fake.last().starts_with("✅ Gwen has forgotten"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
