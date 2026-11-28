//! Helpers for tests: a bot on an in-memory database and a [`Fake`] Vector.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::bot::Bot;
use crate::config::Config;
use crate::db::Db;
use crate::framework::Module;
use crate::vector::{Fake, Incoming};

pub const OWNER: &str = "npubOwner";
pub const MOD: &str = "npubMod";
pub const MEMBER: &str = "npubMember";

/// A bot with `modules` (plus whatever YAML you pass), the fake Vector it talks to, and its database.
pub async fn rig(modules: Vec<Arc<dyn Module>>, yaml: &str) -> (Arc<Bot>, Arc<Fake>) {
    let dir = tempfile_dir();
    let path = dir.join("config.yaml");
    std::fs::write(&path, format!("owners: [{OWNER}]\n{yaml}")).unwrap();
    let mut env = HashMap::new();
    env.insert("VECTIQ_DATA_DIR".to_string(), dir.join("data").display().to_string());
    let cfg = Config::load(Some(Path::new(&path)), &env).unwrap();
    let fake = Arc::new(Fake::default());
    fake.with(|s| {
        s.owners.insert("g1".into(), "npubGuildOwner".into());
        s.members = vec![OWNER.into(), MOD.into(), MEMBER.into(), "npubGuildOwner".into()];
        s.perms.insert(MOD.into(), u64::MAX >> 1);
    });
    let bot = Bot::new(fake.clone(), cfg, Db::memory().await.unwrap(), modules);
    (bot, fake)
}

fn tempfile_dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("vectiq-test-{}-{}", std::process::id(), rand_u64()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64);
    h.finish()
}

/// A message from `author` in community g1, channel c1.
pub fn say(author: &str, text: &str) -> Incoming {
    Incoming {
        id: format!("in-{}", rand_u64()),
        chat_id: "c1".into(),
        community_id: Some("g1".into()),
        author: author.into(),
        text: text.into(),
        ..Default::default()
    }
}

/// A private message from `author`.
pub fn dm(author: &str, text: &str) -> Incoming {
    Incoming {
        id: format!("dm-{}", rand_u64()),
        chat_id: author.into(),
        community_id: None,
        author: author.into(),
        text: text.into(),
        ..Default::default()
    }
}
