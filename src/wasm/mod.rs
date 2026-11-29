//! WebAssembly plugins: modules whose code is a WebAssembly component speaking `wit/plugin.wit`.
//!
//! They are the Rust bot's answer to Python's code modules. A plugin runs in wasmtime with no access to files,
//! the network or the bot's keys except through the host calls below, and each of those checks the permissions
//! its manifest declared (and the owner saw before installing). Each plugin gets one long-lived instance, so it
//! keeps its own state between calls like a Python cog does, with limits on memory and on the time a call may
//! take. A plugin that traps is started fresh on its next call.

pub mod host;
pub mod plugin;

use std::sync::OnceLock;
use std::time::Duration;

use wasmtime::{Config, Engine};

pub use plugin::{load, PluginModule, WasmPlugin};

wasmtime::component::bindgen!({
    world: "plugin",
    path: "wit/plugin.wit",
    imports: { default: async | trappable },
    exports: { default: async },
});

/// How long one call into a plugin may run (host calls included).
pub const CALL_LIMIT: Duration = Duration::from_secs(30);
static LIMIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(30_000);

/// The time limit in force ([`CALL_LIMIT`] unless a test shortened it).
pub fn call_limit() -> Duration {
    Duration::from_millis(LIMIT_MS.load(std::sync::atomic::Ordering::SeqCst))
}

/// Tests only: a shorter limit, so a plugin stuck in a loop is stopped quickly.
pub fn set_call_limit_for_tests(limit: Duration) {
    LIMIT_MS.store(limit.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
}
/// How much memory a plugin may use.
pub const MEMORY_LIMIT: usize = 128 << 20;
const TICK: Duration = Duration::from_millis(50);

/// The engine every plugin shares; a thread ticks its epoch so long-running calls yield and time out.
pub fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut c = Config::new();
        c.wasm_component_model(true);
        c.epoch_interruption(true);
        let engine = Engine::new(&c).expect("a wasmtime engine");
        let e = engine.clone();
        std::thread::Builder::new()
            .name("wasm-epoch".into())
            .spawn(move || loop {
                std::thread::sleep(TICK);
                e.increment_epoch();
            })
            .expect("the epoch thread");
        engine
    })
}
