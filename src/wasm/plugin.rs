//! One WebAssembly plugin as a bot module: its declared commands, the events it asked for, its timers and its
//! dashboard page, all calling into one instance of its component.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::Store;

use super::host::{HostState, Perms};
use super::vectiq::plugin::types::{CommandCall, Event as WEvent, Member, Message, Reaction, ReactionRemoved};
use super::{call_limit, engine, Plugin};
use crate::bot::Bot;
use crate::embed::fail;
use crate::framework::{Command, Ctx, Event, Module};
use crate::vector::Incoming;

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/// The plugin's settings section with defaults filled in, as the Settings page and `host.settings` show it.
pub fn settings(bot: &Bot, id: &str) -> Value {
    let module = crate::jsonmods::market::Library::of(bot).read(id, &crate::jsonmods::market::reserved());
    let mut out = Map::new();
    for s in module.as_ref().and_then(|m| m["settings"].as_array().cloned()).unwrap_or_default() {
        if let Some(k) = s["key"].as_str() {
            out.insert(k.to_string(), s["default"].clone());
        }
    }
    if let Some(over) = bot.config().get(id).and_then(Value::as_object) {
        for (k, v) in over {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

struct Live {
    store: Store<HostState>,
    plugin: Plugin,
}

pub struct WasmPlugin {
    pub id: &'static str,
    pub title: &'static str,
    pub module: Value,
    component: Component,
    perms: Perms,
    data_dir: std::path::PathBuf,
    live: Mutex<Option<Live>>,
    /// What went wrong last (its init failing, a trap, a timeout), for the dashboard.
    pub problem: std::sync::Mutex<String>,
    /// The JSON-module parts of the same module (commands with replies, autoresponders, timers).
    data: Option<crate::jsonmods::Runner>,
}

/// Compile a plugin. `wasm` is the component's bytes, already checked against the manifest's checksum.
pub fn load(
    module: &Value,
    wasm: &[u8],
    data_dir: &Path,
    data: Option<crate::jsonmods::Runner>,
) -> anyhow::Result<Arc<WasmPlugin>> {
    let id = module["id"].as_str().unwrap_or("plugin");
    let component = Component::new(engine(), wasm)
        .map_err(|e| anyhow::anyhow!("its plugin isn't a WebAssembly component this Vectiq can run: {e}"))?;
    Ok(Arc::new(WasmPlugin {
        id: leak(id),
        title: leak(module["name"].as_str().unwrap_or(id)),
        perms: Perms::of(&module["wasm"]),
        module: module.clone(),
        component,
        data_dir: data_dir.to_path_buf(),
        live: Mutex::new(None),
        problem: std::sync::Mutex::new(String::new()),
        data,
    }))
}

impl WasmPlugin {
    fn wasm(&self) -> &Value {
        &self.module["wasm"]
    }

    fn wants(&self, event: &str) -> bool {
        self.wasm()["events"].as_array().is_some_and(|e| e.iter().any(|x| x == event))
    }

    fn note(&self, problem: impl Into<String>) {
        let p = problem.into();
        if !p.is_empty() {
            tracing::warn!("plugin {}: {p}", self.id);
        }
        *self.problem.lock().unwrap() = p;
    }

    async fn instantiate(&self, bot: &Arc<Bot>) -> anyhow::Result<Live> {
        let mut linker: Linker<HostState> = Linker::new(engine());
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(we)?;
        Plugin::add_to_linker::<_, HasSelf<_>>(&mut linker, |s| s).map_err(we)?;
        let mut store = Store::new(engine(), HostState::new(self.id, self.perms.clone(), &self.data_dir));
        store.limiter(|s| &mut s.limits);
        arm(&mut store, bot);
        let plugin = Plugin::instantiate_async(&mut store, &self.component, &linker).await.map_err(we)?;
        let init = plugin.call_init(&mut store).await;
        store.data_mut().bot = None;
        match init {
            Ok(Ok(())) => Ok(Live { store, plugin }),
            Ok(Err(e)) => anyhow::bail!("it didn't start: {e}"),
            Err(trap) => anyhow::bail!("it crashed while starting: {}", short(&trap)),
        }
    }

    /// Run one call into the plugin, starting its instance first if needed. A trap or a timeout throws the
    /// instance away (its memory may be in any state), so the next call starts it fresh.
    async fn call<R, F>(&self, bot: &Arc<Bot>, what: &str, f: F) -> anyhow::Result<R>
    where
        F: for<'a> FnOnce(&'a Plugin, &'a mut Store<HostState>) -> futures::future::BoxFuture<'a, wasmtime::Result<R>>,
    {
        let mut slot = self.live.lock().await;
        if slot.is_none() {
            match self.instantiate(bot).await {
                Ok(l) => {
                    *slot = Some(l);
                    self.note("");
                }
                Err(e) => {
                    self.note(e.to_string());
                    return Err(e);
                }
            }
        }
        let live = slot.as_mut().expect("just set");
        arm(&mut live.store, bot);
        let out = f(&live.plugin, &mut live.store).await;
        live.store.data_mut().bot = None;
        match out {
            Ok(v) => Ok(v),
            Err(trap) => {
                *slot = None;
                let msg = if live_timed_out(&trap) {
                    format!("{what} took longer than {} s and was stopped", call_limit().as_secs_f64())
                } else {
                    format!("it crashed in {what}: {}", short(&trap))
                };
                self.note(msg.clone());
                anyhow::bail!(msg)
            }
        }
    }

    async fn event(&self, bot: &Arc<Bot>, e: WEvent) {
        let r = self.call(bot, "an event", move |p, s| Box::pin(async move { p.call_on_event(s, &e).await })).await;
        if let Err(e) = r {
            tracing::debug!("plugin {}: {e}", self.id);
        }
    }
}

fn we(e: wasmtime::Error) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

fn live_timed_out(trap: &wasmtime::Error) -> bool {
    trap.downcast_ref::<wasmtime::Trap>().is_some_and(|t| *t == wasmtime::Trap::Interrupt)
}

fn short(e: &wasmtime::Error) -> String {
    let s = format!("{e}");
    s.lines().next().unwrap_or("").chars().take(300).collect()
}

/// Give the store this call's bot and a fresh time budget: it yields every tick and stops after [`CALL_LIMIT`].
fn arm(store: &mut Store<HostState>, bot: &Arc<Bot>) {
    let d = store.data_mut();
    d.bot = Some(bot.clone());
    d.started = std::time::Instant::now();
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(|ctx| {
        if ctx.data().started.elapsed() > call_limit() {
            Err(wasmtime::Trap::Interrupt.into())
        } else {
            Ok(wasmtime::UpdateDeadline::Yield(1))
        }
    });
}

fn message(m: &Incoming) -> Message {
    Message {
        id: m.id.clone(),
        chat_id: m.chat_id.clone(),
        community_id: m.community_id.clone(),
        author: m.author.clone(),
        text: m.text.clone(),
        reply_to: m.reply_to.clone(),
    }
}

fn perm_bits(name: &str) -> u64 {
    crate::jsonmods::fmt::WASM_PERMS.iter().find(|(n, _)| *n == name).map(|x| x.1).unwrap_or(0)
}

/// The module the bot registers for a plugin.
pub struct PluginModule(pub Arc<WasmPlugin>);

#[async_trait]
impl Module for PluginModule {
    fn id(&self) -> &'static str {
        self.0.id
    }
    fn title(&self) -> &'static str {
        self.0.title
    }
    fn commands(&self) -> Vec<Command> {
        let mut out = self.0.data.as_ref().map(|d| d.commands()).unwrap_or_default();
        let me: Arc<WasmPlugin> = self.0.clone();
        for c in self.0.wasm()["commands"].as_array().cloned().unwrap_or_default() {
            let name = leak(c["name"].as_str().unwrap_or(""));
            let mut cmd = Command::new(name).help(leak(c["help"].as_str().unwrap_or("")));
            if let Some(u) = c["usage"].as_str() {
                cmd = cmd.usage(leak(u));
            }
            for a in c["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                cmd = cmd.alias(leak(a));
            }
            if c["guild_only"] == true {
                cmd = cmd.guild_only();
            }
            if c["owner"] == true {
                cmd = cmd.owner();
            }
            if let Some(p) = c["perm"].as_str() {
                cmd = cmd.perm(perm_bits(p));
            }
            let me = me.clone();
            cmd = cmd.run(move |ctx: Ctx| {
                let me = me.clone();
                async move {
                    let call = CommandCall {
                        name: name.to_string(),
                        args: ctx.args.words.clone(),
                        rest: ctx.rest(0),
                        message: message(&ctx.msg),
                    };
                    let r = me
                        .call(&ctx.bot, &format!("!{name}"), move |p, s| {
                            Box::pin(async move { p.call_on_command(s, &call).await })
                        })
                        .await;
                    let text = match r {
                        Ok(Ok(())) => return Ok(()),
                        Ok(Err(e)) => e,
                        Err(e) => format!("{} isn't working right now: {e}", me.title),
                    };
                    ctx.send(fail(text)).await?;
                    Ok(())
                }
            });
            out.push(cmd);
        }
        out
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if let Some(d) = &self.0.data {
            d.on_event(bot, event).await;
        }
        if !bot.config().enabled(self.0.id) {
            return;
        }
        let e = match event {
            Event::Ready => WEvent::Ready,
            Event::Message(m) if self.0.wants("message") && !m.mine && m.author != bot.vector.npub() => {
                WEvent::Message(message(m))
            }
            Event::Reaction { chat_id, community_id, message_id, emoji, by } if self.0.wants("reactions") => {
                WEvent::ReactionAdded(Reaction {
                    chat_id: chat_id.clone(),
                    community_id: community_id.clone(),
                    message_id: message_id.clone(),
                    emoji: emoji.clone(),
                    by: by.clone(),
                })
            }
            Event::ReactionRemoved { chat_id, community_id, message_id, by, still } if self.0.wants("reactions") => {
                WEvent::ReactionRemoved(ReactionRemoved {
                    chat_id: chat_id.clone(),
                    community_id: community_id.clone(),
                    message_id: message_id.clone(),
                    by: by.clone(),
                    still: still.clone(),
                })
            }
            Event::MemberJoin { community_id, npub, .. } if self.0.wants("members") => {
                WEvent::MemberJoined(Member { community_id: community_id.clone(), npub: npub.clone() })
            }
            Event::MemberLeave { community_id, npub } if self.0.wants("members") => {
                WEvent::MemberLeft(Member { community_id: community_id.clone(), npub: npub.clone() })
            }
            _ => return,
        };
        self.0.event(bot, e).await;
    }
    async fn start(&self, bot: &Arc<Bot>) {
        if let Some(d) = &self.0.data {
            d.start(bot).await;
        }
        let timers = self.0.wasm()["timers"].as_array().cloned().unwrap_or_default();
        let me = self.0.clone();
        for t in timers {
            let (me, bot) = (me.clone(), bot.clone());
            let id = t["id"].as_str().unwrap_or("").to_string();
            let every = Duration::from_secs(t["every_minutes"].as_u64().unwrap_or(60).max(1) * 60);
            bot.clone().spawn(async move {
                let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
                loop {
                    tick.tick().await;
                    // stop once it's uninstalled or replaced by a new version
                    if !is_current(&me) {
                        return;
                    }
                    if bot.config().enabled(me.id) {
                        me.event(&bot, WEvent::Timer(id.clone())).await;
                    }
                }
            });
        }
    }
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        let d = self.0.wasm().get("dashboard").filter(|d| d.is_object())?;
        Some((
            leak(d["label"].as_str().unwrap_or(self.0.title)),
            leak(d["icon"].as_str().unwrap_or("◆")),
            if d["scope"] == "bot" { "bot" } else { "community" },
            d["owner_only"] == true,
        ))
    }
    async fn dashboard_panel(&self, bot: &Arc<Bot>, gid: Option<&str>, viewer: &str) -> anyhow::Result<Value> {
        let (g, v) = (gid.map(String::from), viewer.to_string());
        let out = self
            .0
            .call(bot, "its dashboard page", move |p, s| {
                Box::pin(async move { p.call_dashboard_panel(s, g.as_deref(), &v).await })
            })
            .await?;
        let text = out.map_err(|e| anyhow::anyhow!(e))?;
        let page: Value = serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("its dashboard page isn't JSON"))?;
        anyhow::ensure!(page.is_object(), "its dashboard page should be a JSON object");
        Ok(page)
    }
    async fn dashboard_action(
        &self,
        bot: &Arc<Bot>,
        action: &str,
        gid: Option<&str>,
        viewer: &str,
        data: &Value,
    ) -> anyhow::Result<String> {
        let (a, g, v, d) = (action.to_string(), gid.map(String::from), viewer.to_string(), data.to_string());
        let out = self
            .0
            .call(bot, "its dashboard", move |p, s| {
                Box::pin(async move { p.call_dashboard_action(s, &a, g.as_deref(), &v, &d).await })
            })
            .await?;
        out.map_err(|e| anyhow::anyhow!(e))
    }
}

/// Is this load of the plugin the one in use (not uninstalled or replaced by a newer version)?
fn is_current(me: &Arc<WasmPlugin>) -> bool {
    SELVES.lock().unwrap().iter().any(|w| Arc::ptr_eq(w, me))
}

/// Every loaded plugin, of every bot in this process (a plugin is known by its bot's data folder and its id).
static SELVES: std::sync::Mutex<Vec<Arc<WasmPlugin>>> = std::sync::Mutex::new(Vec::new());

/// Remember a loaded plugin. Replaces an older load of the same one.
pub fn keep(p: &Arc<WasmPlugin>) {
    let mut all = SELVES.lock().unwrap();
    all.retain(|w| !(w.id == p.id && w.data_dir == p.data_dir));
    all.push(p.clone());
}

pub fn forget(data_dir: &Path, id: &str) {
    SELVES.lock().unwrap().retain(|w| !(w.id == id && w.data_dir == data_dir));
}

/// The plugin in use with this id, for the bot whose data folder is `data_dir`.
pub fn current(data_dir: &Path, id: &str) -> Option<Arc<WasmPlugin>> {
    SELVES.lock().unwrap().iter().find(|w| w.id == id && w.data_dir == data_dir).cloned()
}

impl WasmPlugin {
    /// Fire one of its timers now (what the timer loop does when it's due).
    pub async fn timer(&self, bot: &Arc<Bot>, id: &str) {
        self.event(bot, WEvent::Timer(id.to_string())).await;
    }
}

/// The plugin's last problem, for the Installed list.
pub fn problem_of(data_dir: &Path, id: &str) -> String {
    current(data_dir, id).map(|w| w.problem.lock().unwrap().clone()).unwrap_or_default()
}
