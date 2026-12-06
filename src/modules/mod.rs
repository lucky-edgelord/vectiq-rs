//! Every module, in the order help lists them.

use std::sync::Arc;

use crate::framework::Module;

pub mod appeals;
pub mod core;
pub mod dashboard;
pub mod economy;
pub mod events;
pub mod games;
pub mod giveaways;
pub mod imageguard;
pub mod leveling;
pub mod limits;
pub mod linksafety;
pub mod market;
pub mod mcp;
pub mod media;
pub mod moderation;
pub mod notifications;
pub mod onboarding;
pub mod restorepoints;
pub mod roles;
pub mod securitycam;
pub mod sentire;
pub mod sentire_official;
pub mod tickets;
pub mod updates;
pub mod utility;
pub mod verification;
pub mod webhooks;
pub mod welcome;

/// All modules the bot knows. Which run is decided by `modules:` in config.yaml (core ones always do).
pub fn all() -> Vec<Arc<dyn Module>> {
    vec![
        core::module(),
        limits::module(),
        moderation::module(),
        appeals::module(),
        verification::module(),
        welcome::module(),
        onboarding::module(),
        roles::module(),
        utility::module(),
        leveling::module(),
        economy::module(),
        giveaways::module(),
        tickets::module(),
        securitycam::module(),
        linksafety::module(),
        imageguard::module(),
        events::module(),
        notifications::module(),
        updates::module(),
        restorepoints::module(),
        webhooks::module(),
        mcp::module(),
        games::module(),
        media::module(),
        sentire::module(),
        sentire_official::module(),
        dashboard::module(),
    ]
    .into_iter()
    .chain(market::all())
    .collect()
}

/// Labels for the marketplace modules built into this version (the Python built-ins' come from schema.json).
pub fn market_meta() -> Vec<serde_json::Value> {
    market::meta()
}
