//! Every module, in the order help lists them.

use std::sync::Arc;

use crate::framework::Module;

pub mod core;

/// All modules the bot knows. Which run is decided by `modules:` in config.yaml (core ones always do).
pub fn all() -> Vec<Arc<dyn Module>> {
    vec![core::module()]
}
