//! Vectiq, the all-in-one community bot for Vector, in Rust.
//!
//! It reads the same `config.yaml` and opens the same `vectiq.db` as the Python bot, so a community can switch
//! without losing anything.

pub mod backup;
pub mod bot;
pub mod config;
pub mod db;
pub mod embed;
pub mod enforce;
pub mod framework;
pub mod games;
pub mod ics;
pub mod imagecheck;
pub mod jsonmods;
pub mod manage;
pub mod mcp;
pub mod media;
pub mod modules;
pub mod profile;
pub mod render;
pub mod run;
pub mod sentire;
pub mod stores;
pub mod testing;
pub mod updates;
pub mod util;
pub mod vector;
pub mod wasm;
pub mod web;
pub mod webhooks;
pub mod when;
