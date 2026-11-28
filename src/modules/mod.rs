//! Every module, in the order help lists them.

use std::sync::Arc;

use crate::framework::Module;

pub mod appeals;
pub mod core;
pub mod limits;
pub mod moderation;
pub mod onboarding;
pub mod roles;
pub mod verification;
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
    ]
}
