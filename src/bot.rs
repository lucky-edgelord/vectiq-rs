//! The bot: config, database, the modules that are on, and how a message becomes a command.

use std::sync::{Arc, RwLock, RwLockReadGuard};
use std::time::Instant;

use crate::config::Config;
use crate::db::Db;
use crate::embed::{fail, Embed};
use crate::framework::{Args, Check, CmdError, Command, Ctx, Event, GlobalCheck, Module};
use crate::stores::Stores;
use crate::util::alnum;
use crate::vector::{perm, ChannelInfo, Incoming, RoleInfo, Vector};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Something that happened, for webhook hooks and the dashboard (`bot.emit`): (community, kind, title, text).
#[derive(Clone, Debug)]
pub struct Happening {
    pub guild: String,
    pub kind: String,
    pub title: String,
    pub text: String,
}

/// The modules a bot knows and what they bring: commands and global checks.
pub struct Registry {
    pub modules: Vec<Arc<dyn Module>>,
    pub commands: Vec<Arc<Command>>,
    checks: Vec<(&'static str, GlobalCheck)>,
}

impl Registry {
    fn build(modules: Vec<Arc<dyn Module>>) -> Registry {
        let mut commands: Vec<Arc<Command>> = Vec::new();
        let mut checks = Vec::new();
        for m in &modules {
            for c in m.commands() {
                let c = c.finish_in(m.title(), m.id(), None);
                if let Some(clash) = commands.iter().find(|o| c.names().any(|n| o.matches(n))) {
                    if clash.module_id == m.id() || clash.module_id.is_empty() || m.id().is_empty() {
                        tracing::warn!(
                            "{}: command {} clashes with {} from {}; skipped",
                            m.title(),
                            c.name,
                            clash.name,
                            clash.module
                        );
                        continue;
                    }
                    // two modules for the same job (Sentire and Sentire official): whichever is on answers
                    tracing::debug!(
                        "{}: command {} is also {}'s; the one switched on answers",
                        m.title(),
                        c.name,
                        clash.module
                    );
                }
                commands.push(Arc::new(c));
            }
            if let Some(chk) = m.global_check() {
                checks.push((m.id(), chk));
            }
        }
        Registry { modules, commands, checks }
    }
}

pub struct Bot {
    pub vector: Arc<dyn Vector>,
    pub events: tokio::sync::broadcast::Sender<Happening>,
    config: RwLock<Config>,
    pub db: Db,
    pub stores: Stores,
    /// Every module this bot knows, on or off, with their commands. Swapped whole when a module is added
    /// or dropped at runtime (a JSON module from the marketplace).
    registry: RwLock<Arc<Registry>>,
    /// Modules whose `start` has run, and whether the bot has been ready (for modules switched on later).
    begun: std::sync::Mutex<(std::collections::HashSet<&'static str>, bool)>,
    /// Woken whenever the config changes (modules may have been switched on).
    pub changed: tokio::sync::Notify,
    pub started: Instant,
    state: std::sync::Mutex<std::collections::HashMap<std::any::TypeId, Arc<dyn std::any::Any + Send + Sync>>>,
    /// Event handlers and background work still running (see [`Bot::idle`]).
    busy: Arc<tokio::sync::watch::Sender<usize>>,
}

impl Bot {
    /// Build a bot with the given modules. Which of them run is decided by `modules:` in config, live: switching
    /// one on or off takes effect straight away (core ones, with an empty id, always run).
    pub fn new(vector: Arc<dyn Vector>, config: Config, db: Db, modules: Vec<Arc<dyn Module>>) -> Arc<Bot> {
        let registry = RwLock::new(Arc::new(Registry::build(modules)));
        Arc::new(Bot {
            vector,
            events: tokio::sync::broadcast::channel(256).0,
            config: RwLock::new(config),
            stores: Stores::new(db.clone()),
            db,
            registry,
            begun: Default::default(),
            changed: tokio::sync::Notify::new(),
            started: Instant::now(),
            state: Default::default(),
            busy: Arc::new(tokio::sync::watch::channel(0).0),
        })
    }

    /// Run `fut` in the background, counted until it ends, so [`Bot::idle`] can wait for it.
    pub fn spawn<F>(&self, fut: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        struct Done(Arc<tokio::sync::watch::Sender<usize>>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.send_modify(|n| *n -= 1);
            }
        }
        self.busy.send_modify(|n| *n += 1);
        let done = Done(self.busy.clone());
        tokio::spawn(async move {
            let _done = done;
            fut.await
        })
    }

    /// Wait until every event handler and background job started with [`Bot::spawn`] has finished.
    pub async fn idle(&self) {
        let mut rx = self.busy.subscribe();
        let _ = rx.wait_for(|n| *n == 0).await;
    }

    /// A module's in-memory state, one per bot (made on first use). Commands and listeners share it.
    pub fn state<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        let mut map = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let slot = map.entry(std::any::TypeId::of::<T>()).or_insert_with(|| Arc::new(T::default()));
        slot.clone().downcast::<T>().expect("state type")
    }

    pub fn config(&self) -> RwLockReadGuard<'_, Config> {
        self.config.read().unwrap_or_else(|p| p.into_inner())
    }

    pub fn update_config(&self, f: impl FnOnce(&mut Config)) {
        {
            let mut c = self.config.write().unwrap_or_else(|p| p.into_inner());
            f(&mut c);
        }
        self.changed.notify_one();
    }

    /// Load config.yaml again with the dashboard's settings over it (after a rollback or an import). True when
    /// the set of modules changed (modules switch on and off live).
    pub async fn reload_settings(&self) -> anyhow::Result<bool> {
        let (path, env, before) = {
            let c = self.config();
            (c.path.clone(), c.env.clone(), c.enabled_modules())
        };
        let mut fresh = Config::load(Some(&path), &env)?;
        let overrides = self.stores.overrides.all().await?;
        if !overrides.is_empty() {
            fresh.apply_overrides(overrides)?;
        }
        let after = fresh.enabled_modules();
        self.update_config(|c| {
            let nsec = std::mem::take(&mut c.nsec);
            *c = fresh;
            c.nsec = nsec;
        });
        Ok(before != after)
    }

    /// Is this community in scope (`communities:` in config.yaml; empty means all)?
    pub async fn serves(&self, gid: &str) -> bool {
        let wanted: Vec<String> = self.config().list("communities").iter().map(|c| c.to_lowercase()).collect();
        if wanted.is_empty() || wanted.contains(&gid.to_lowercase()) {
            return true;
        }
        wanted.contains(&self.vector.community_name(gid).await.to_lowercase())
    }

    /// A channel by id or name; loosely, so "mod-log" finds "🛡┊mod-log" (as Python Vectiq).
    pub async fn find_channel(&self, gid: &str, reference: &str) -> Option<ChannelInfo> {
        let r = reference.trim().trim_start_matches('#');
        if r.is_empty() {
            return None;
        }
        let chans = self.vector.channels(gid).await;
        if let Some(c) = chans.iter().find(|c| c.id == r || c.name.eq_ignore_ascii_case(r)) {
            return Some(c.clone());
        }
        let want = alnum(r);
        if want.is_empty() {
            return None;
        }
        chans.into_iter().find(|c| alnum(&c.name).contains(&want))
    }

    /// A role by id, `@name` or name.
    pub async fn find_role(&self, gid: &str, reference: &str) -> Option<RoleInfo> {
        let r = reference.trim().trim_start_matches('@');
        self.vector.roles(gid).await.into_iter().find(|x| x.id == r || x.name.eq_ignore_ascii_case(r))
    }

    /// The role, created if it doesn't exist.
    pub async fn ensure_role(&self, gid: &str, name: &str) -> anyhow::Result<RoleInfo> {
        match self.find_role(gid, name).await {
            Some(r) => Ok(r),
            None => self.vector.create_role(gid, name).await,
        }
    }

    /// Announce something that happened. Webhook hooks subscribe to `kind`.
    pub fn emit(&self, gid: &str, kind: &str, title: &str, text: &str) {
        let _ = self.events.send(Happening {
            guild: gid.into(),
            kind: kind.into(),
            title: title.into(),
            text: text.into(),
        });
    }

    /// Post an embed to a channel named in config (a log channel). Failing quietly is fine: it's a log.
    pub async fn log_to(&self, gid: &str, reference: &str, title: &str, text: &str) {
        if let Some(ch) = self.find_channel(gid, reference).await {
            if let Err(e) = self.vector.send(&ch.id, &Embed::new(title).description(text).to_markdown()).await {
                tracing::warn!("log channel send failed: {e:#}");
            }
        }
    }

    /// A display name that never fails, with a short npub as the last resort.
    pub async fn name_of(&self, npub: &str) -> String {
        self.vector.display_name(npub).await
    }

    /// Staff: the community owner, an admin, or someone who can manage messages.
    pub fn is_staff(&self, gid: &str, npub: &str) -> bool {
        let v = &self.vector;
        v.is_owner(gid, npub) || v.is_admin(gid, npub) || v.can(gid, npub, perm::MANAGE_MESSAGES)
    }

    fn registry(&self) -> Arc<Registry> {
        self.registry.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Every module this bot knows, on or off.
    pub fn modules(&self) -> Vec<Arc<dyn Module>> {
        self.registry().modules.clone()
    }

    /// Every top-level command, from every module, on or off.
    pub fn commands(&self) -> Vec<Arc<Command>> {
        self.registry().commands.clone()
    }

    pub fn module(&self, id: &str) -> Option<Arc<dyn Module>> {
        self.registry().modules.iter().find(|m| m.id() == id).cloned()
    }

    /// Add a module while running (or replace the one with its id). It starts if it's switched on.
    pub fn add_module(&self, m: Arc<dyn Module>) {
        let id = m.id();
        let mut all: Vec<Arc<dyn Module>> = self.modules().into_iter().filter(|x| x.id() != id).collect();
        all.push(m);
        *self.registry.write().unwrap_or_else(|p| p.into_inner()) = Arc::new(Registry::build(all));
        self.begun.lock().unwrap().0.remove(id);
        self.changed.notify_one();
    }

    /// Forget a module while running (an uninstalled JSON module).
    pub fn drop_module(&self, id: &str) {
        let all: Vec<Arc<dyn Module>> = self.modules().into_iter().filter(|x| x.id() != id).collect();
        *self.registry.write().unwrap_or_else(|p| p.into_inner()) = Arc::new(Registry::build(all));
        self.begun.lock().unwrap().0.remove(id);
    }

    /// Is the module with this id running (core ones always are)?
    pub fn on(&self, id: &str) -> bool {
        id.is_empty() || self.config().enabled(id)
    }

    /// The modules switched on now, in order.
    pub fn active(&self) -> Vec<Arc<dyn Module>> {
        let c = self.config();
        self.registry().modules.iter().filter(|m| m.id().is_empty() || c.enabled(m.id())).cloned().collect()
    }

    /// Run `start` for modules switched on that haven't started yet, and tell them the bot is ready if it is.
    pub async fn start_modules(self: &Arc<Self>) {
        let fresh: Vec<Arc<dyn Module>> = {
            let mut b = self.begun.lock().unwrap();
            let fresh: Vec<_> = self.active().into_iter().filter(|m| !b.0.contains(m.id())).collect();
            for m in &fresh {
                b.0.insert(m.id());
            }
            fresh
        };
        let ready = self.begun.lock().unwrap().1;
        for m in fresh {
            if !m.id().is_empty() {
                tracing::info!("module on: {}", m.id());
            }
            m.start(self).await;
            if ready {
                m.on_event(self, &Event::Ready).await;
            }
        }
    }

    /// The bot is connected: modules switched on from now on get a Ready of their own.
    pub fn mark_ready(&self) {
        self.begun.lock().unwrap().1 = true;
    }

    pub fn find(&self, word: &str) -> Option<Arc<Command>> {
        let c = self.config();
        self.registry()
            .commands
            .iter()
            .find(|x| x.matches(word) && (x.module_id.is_empty() || c.enabled(x.module_id)))
            .cloned()
    }

    /// Every command and subcommand, by qualified name.
    pub fn walk(&self) -> Vec<Arc<Command>> {
        fn go(c: &Arc<Command>, out: &mut Vec<Arc<Command>>) {
            out.push(c.clone());
            for s in &c.subs {
                go(s, out);
            }
        }
        let mut out = vec![];
        let cfg = self.config();
        for c in self.registry().commands.iter().filter(|c| c.module_id.is_empty() || cfg.enabled(c.module_id)) {
            go(c, &mut out);
        }
        out
    }

    /// Fan an event out to every module, then treat a message as a possible command.
    pub async fn handle(self: &Arc<Self>, event: Event) {
        if matches!(event, Event::Ready) {
            self.mark_ready();
            let bot = self.clone();
            self.spawn(async move { crate::profile::apply(&bot).await });
        }
        for m in self.active() {
            let bot = self.clone();
            let ev = event.clone();
            // one module's slow or failing handler must not hold up the others
            self.spawn(async move { m.on_event(&bot, &ev).await });
        }
        if let Event::Message(msg) = event {
            self.dispatch(msg).await;
        }
    }

    /// Run the command in `msg`, if it is one. Returns the reply error, if any (for tests).
    pub async fn dispatch(self: &Arc<Self>, msg: Incoming) -> Option<CmdError> {
        if msg.mine || msg.author == self.vector.npub() {
            return None;
        }
        let prefix = self.config().prefix();
        let body = msg.text.strip_prefix(&prefix)?.to_string();
        if body.starts_with(char::is_whitespace) || body.is_empty() {
            return None;
        }
        let mut args = Args::parse(&body);
        let word = args.get(0)?.to_string();
        let mut cmd = self.find(&word)?;
        args = args.skip(1);
        // descend into subcommands while the next word names one
        while let Some(next) = args.get(0) {
            match cmd.subs.iter().find(|s| s.matches(next)) {
                Some(sub) => {
                    cmd = sub.clone();
                    args = args.skip(1);
                }
                None => break,
            }
        }
        let ctx = Ctx { bot: self.clone(), msg, prefix: prefix.clone(), command: Some(cmd.clone()), args };
        let result = self.invoke(ctx.clone(), cmd.clone()).await;
        match result {
            Ok(()) => None,
            Err(e) => {
                let reply = match &e {
                    CmdError::Check(m) => fail(m),
                    CmdError::Usage(m) => format!("{}\nUsage: `{}`", fail(m), cmd.signature(&prefix)),
                    CmdError::Other(err) => {
                        tracing::error!("command {} failed: {err:#}", cmd.qualified);
                        fail("Something went wrong. It has been logged.")
                    }
                };
                if let Err(send) = ctx.send(reply).await {
                    tracing::warn!("couldn't send the error reply: {send:#}");
                }
                Some(e)
            }
        }
    }

    async fn invoke(&self, ctx: Ctx, cmd: Arc<Command>) -> Result<(), CmdError> {
        // a group's own checks apply to its subcommands too
        let mut chain: Vec<Check> = Vec::new();
        let names: Vec<&str> = cmd.qualified.split(' ').collect();
        if let Some(root) = self.find(names[0]) {
            let mut node = root;
            chain.extend(node.checks.iter().cloned());
            for n in &names[1..] {
                if let Some(s) = node.subs.iter().find(|s| s.name == *n).cloned() {
                    chain.extend(s.checks.iter().cloned());
                    node = s;
                }
            }
        }
        for check in &chain {
            match check {
                Check::Owner if !ctx.is_owner() => {
                    return Err(CmdError::Check("Only a Vectiq owner can do that.".into()))
                }
                Check::GuildOnly if ctx.is_dm() => {
                    return Err(CmdError::Check("This command cannot be used in private messages.".into()))
                }
                Check::GuildOnlyMsg(m) if ctx.is_dm() => return Err(CmdError::Check((*m).into())),
                Check::DmOnly if !ctx.is_dm() => {
                    return Err(CmdError::Check("Send this to me in a private message.".into()))
                }
                Check::Perm(bit) if !ctx.can(*bit) => {
                    return Err(CmdError::Check(format!(
                        "You are missing {} permission(s) to run this command.",
                        perm::name(*bit)
                    )))
                }
                _ => {}
            }
        }
        let checks: Vec<GlobalCheck> =
            self.registry().checks.iter().filter(|(id, _)| self.on(id)).map(|(_, g)| g.clone()).collect();
        for g in &checks {
            g(ctx.clone(), cmd.clone()).await?;
        }
        match &cmd.handler {
            Some(h) => h(ctx).await,
            // a group typed without a subcommand: list them
            None => {
                let lines: Vec<String> =
                    cmd.subs.iter().map(|s| format!("`{}` — {}", s.signature(ctx.p()), s.short_help())).collect();
                ctx.embed(&Embed::new(cmd.signature(ctx.p())).description(cmd.help).field(
                    "Commands",
                    lines.join("\n"),
                    false,
                ))
                .await?;
                Ok(())
            }
        }
    }

    /// `!help`, grouped by module, like Python Vectiq's `EmbedHelpCommand`.
    pub fn help(&self, prefix: &str, topic: Option<&str>) -> Result<Embed, String> {
        if let Some(t) = topic.filter(|t| !t.is_empty()) {
            let words: Vec<&str> = t.trim_start_matches(prefix).split_whitespace().collect();
            let mut cmd = self.find(words[0]).ok_or_else(|| format!("No command called \"{t}\" found."))?;
            for w in &words[1..] {
                cmd = cmd
                    .subs
                    .iter()
                    .find(|s| s.matches(w))
                    .cloned()
                    .ok_or_else(|| format!("No command called \"{t}\" found."))?;
            }
            let mut names = cmd.name.to_string();
            if !cmd.aliases.is_empty() {
                names = format!("[{}|{}]", cmd.name, cmd.aliases.join("|"));
            }
            let parent = cmd.qualified.rsplit_once(' ').map(|(p, _)| format!("{p} ")).unwrap_or_default();
            let mut e = Embed::new(format!("{prefix}{parent}{names} {}", cmd.usage).trim_end().to_string());
            if !cmd.help.is_empty() {
                e = e.description(cmd.help);
            }
            if !cmd.subs.is_empty() {
                let lines: Vec<String> =
                    cmd.subs.iter().map(|s| format!("`{prefix}{}` — {}", s.qualified, s.short_help())).collect();
                e = e.field("Subcommands", lines.join("\n"), false);
            }
            return Ok(e);
        }
        let mut e = Embed::new("Help");
        let commands = self.commands();
        for m in &self.active() {
            let lines: Vec<String> = commands
                .iter()
                .filter(|c| c.module == m.title() && !c.hidden)
                .map(|c| {
                    let doc = c.short_help();
                    format!(
                        "`{prefix}{}` {}",
                        c.qualified,
                        if doc.is_empty() { String::new() } else { format!("— {doc}") }
                    )
                    .trim_end()
                    .to_string()
                })
                .collect();
            if !lines.is_empty() {
                e = e.field(m.title(), lines.join("\n"), false);
            }
        }
        Ok(e.footer(format!("{prefix}help <command> for more")))
    }
}
