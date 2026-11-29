//! Sentire, self-hosted and official, against the fake Vector.

use vectiq::framework::Event;
use vectiq::modules;
use vectiq::sentire::OFFICIAL_NPUB;
use vectiq::testing::{rig, say, MEMBER, MOD};
use vectiq::vector::{perm, Sent};

#[tokio::test]
async fn official_invite_then_role() {
    let (bot, fake) = rig(modules::all(), "modules: {sentire_official: true}\nsentire_official: {kick: true}").await;
    bot.dispatch(say(MEMBER, "!sentire")).await;
    assert!(fake.last().contains("Manage Server"));
    bot.dispatch(say(MOD, "!sentire invite")).await;
    assert!(fake.last().contains("Invited Sentire-001."), "{}", fake.last());
    assert!(fake.sent().contains(&Sent::Invite("g1".into(), OFFICIAL_NPUB.into())));
    fake.with(|s| s.members.push(OFFICIAL_NPUB.into()));
    bot.dispatch(say(MOD, "!sentire role")).await;
    // the background "grant when it joins" task may have made the role first; either way it's there now
    let last = fake.last();
    assert!(
        last.contains("Sentire is here; I made the **Sentire** role.")
            || last.contains("Sentire is here; I updated the **Sentire** role."),
        "{last}"
    );
    let role = fake.with(|s| s.roles.iter().find(|r| r.name == "Sentire").unwrap().id.clone());
    assert_eq!(fake.with(|s| s.role_perms[&role]), perm::MANAGE_MESSAGES | perm::KICK);
    bot.dispatch(say(MOD, "!sentire")).await;
    assert!(
        fake.last().contains("**Sentire-001:** here")
            && fake.last().contains("✅")
            && fake.last().contains("delete, kick"),
        "{}",
        fake.last()
    );
}

#[tokio::test]
async fn self_hosted_without_a_binary_says_how() {
    let (bot, fake) = rig(modules::all(), "modules: {sentire: true}\nsentire: {binary: /nonexistent/sentinel}").await;
    std::env::set_var("PATH", "/nonexistent");
    bot.handle(Event::Ready).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    bot.dispatch(say(MOD, "!sentire")).await;
    assert!(fake.last().contains("🔴 not running") && fake.last().contains("isn't installed yet"), "{}", fake.last());
    bot.dispatch(say(MOD, "!sentire invite")).await;
    assert!(fake.last().contains("Sentire isn't running yet"));
    bot.dispatch(say(MOD, "!sentire install")).await;
    assert!(
        fake.last().contains("Only a Vectiq owner") || fake.last().contains("Building from chat is off"),
        "{}",
        fake.last()
    );
}
