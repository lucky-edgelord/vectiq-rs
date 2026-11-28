//! Role-based command limits.

use vectiq::modules;
use vectiq::testing::{rig, say, MEMBER, MOD, OWNER};
use vectiq::vector::RoleInfo;

async fn setup() -> (std::sync::Arc<vectiq::bot::Bot>, std::sync::Arc<vectiq::vector::Fake>) {
    let (bot, fake) = rig(modules::all(), "").await;
    fake.with(|s| {
        s.roles = vec![
            RoleInfo { id: "r1".into(), name: "Moderator".into() },
            RoleInfo { id: "r2".into(), name: "VIP".into() },
        ];
        s.member_roles.insert("npubVip".into(), vec!["r2".into()]);
        s.admins.insert("npubAdmin".into());
    });
    (bot, fake)
}

#[tokio::test]
async fn a_limited_command_needs_the_role_and_admins_owners_bypass() {
    let (bot, fake) = setup().await;
    bot.dispatch(say("npubAdmin", "!limit ping VIP")).await;
    assert_eq!(fake.last(), "✅ `ping` is now limited to VIP. Admins and the owner can always use it.");
    bot.dispatch(say(MEMBER, "!ping")).await;
    assert_eq!(fake.last(), "❌ `ping` is limited to: VIP.");
    for who in ["npubVip", "npubAdmin", OWNER, "npubGuildOwner"] {
        bot.dispatch(say(who, "!ping")).await;
        assert_eq!(fake.last(), "🏓 pong", "{who}");
    }
    bot.dispatch(say("npubAdmin", "!limit clear PING")).await;
    assert_eq!(fake.last(), "✅ `ping` is open to everyone again.");
    bot.dispatch(say(MEMBER, "!ping")).await;
    assert_eq!(fake.last(), "🏓 pong");
}

#[tokio::test]
async fn a_whole_module_and_the_most_specific_rule() {
    let (bot, fake) = setup().await;
    bot.dispatch(say("npubAdmin", "!limit Core Moderator")).await;
    bot.dispatch(say("npubAdmin", "!limit about VIP")).await;
    bot.dispatch(say("npubVip", "!about")).await;
    assert!(fake.last().contains("Vectiq"), "about's own limit wins over Core's");
    bot.dispatch(say("npubVip", "!stats")).await;
    assert_eq!(fake.last(), "❌ `Core` is limited to: Moderator.");
    bot.dispatch(say("npubAdmin", "!limits")).await;
    assert!(fake.last().contains("`Core`: Moderator") && fake.last().contains("`about`: VIP"));
}

#[tokio::test]
async fn mistakes_and_the_exempt_commands() {
    let (bot, fake) = setup().await;
    bot.dispatch(say(MEMBER, "!limits")).await;
    assert_eq!(fake.last(), "❌ You are missing Manage Server permission(s) to run this command.");
    bot.dispatch(say(MOD, "!limit nonsense VIP")).await;
    assert_eq!(fake.last(), "❌ I don't know a command or module called `nonsense`.");
    bot.dispatch(say(MOD, "!limit ping Wizard")).await;
    assert_eq!(fake.last(), "❌ No role called `Wizard`.");
    bot.dispatch(say(MOD, "!limit limits VIP")).await;
    assert_eq!(fake.last(), "❌ I don't know a command or module called `limits`.", "can't lock yourself out");
    bot.dispatch(say(MOD, "!limit clear ping")).await;
    assert_eq!(fake.last(), "❌ `ping` isn't limited.");
    bot.dispatch(say(MOD, "!limits")).await;
    assert!(fake.last().contains("Nothing is limited"));
    bot.dispatch(say(MOD, "!limit")).await;
    assert!(fake.last().contains("Say what and who"));
}

#[tokio::test]
async fn subcommands_have_their_own_names() {
    let (bot, _fake) = setup().await;
    let (cmds, mods) = vectiq::modules::limits::targets(&bot);
    assert!(cmds.contains(&"ban".to_string()) && !cmds.iter().any(|c| c.starts_with("limit")));
    assert!(mods.contains(&"Moderation".to_string()) && !mods.contains(&"Limits".to_string()));
}
