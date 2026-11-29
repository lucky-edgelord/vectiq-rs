//! Prefix commands, the way Python Vectiq's `vector.ext.commands` works: `!name args…`, groups with
//! subcommands, permission/owner/guild checks, global checks, and the same error replies.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;

use crate::bot::Bot;
use crate::embed::Embed;
use crate::vector::Incoming;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Why a command didn't run (or stopped). Each becomes the reply Python Vectiq gives.
#[derive(Debug)]
pub enum CmdError {
    /// The arguments were wrong: replies with the message and the command's usage.
    Usage(String),
    /// Not allowed (a check, a permission, a limit): replies `❌ message`.
    Check(String),
    /// A bug or an outside failure: logged, and the user sees "Something went wrong".
    Other(anyhow::Error),
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CmdError::Usage(m) | CmdError::Check(m) => f.write_str(m),
            CmdError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for CmdError {
    fn from(e: E) -> Self {
        CmdError::Other(e.into())
    }
}

pub type CmdResult = Result<(), CmdError>;

pub fn usage(msg: impl Into<String>) -> CmdError {
    CmdError::Usage(msg.into())
}
pub fn denied(msg: impl Into<String>) -> CmdError {
    CmdError::Check(msg.into())
}

pub type Handler = Arc<dyn Fn(Ctx) -> BoxFuture<CmdResult> + Send + Sync>;
/// A check every command passes through (command limits use one). Return `Err(CmdError::Check)` to refuse.
pub type GlobalCheck = Arc<dyn Fn(Ctx, Arc<Command>) -> BoxFuture<CmdResult> + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    /// Listed in `owners:` in config.yaml.
    Owner,
    /// Only inside a community, not in a DM.
    GuildOnly,
    /// Only inside a community, with this module's own wording.
    GuildOnlyMsg(&'static str),
    /// Only in a DM.
    DmOnly,
    /// The member needs this permission (the community's owner and admins always pass).
    Perm(u64),
}

#[derive(Clone)]
pub struct Command {
    pub name: &'static str,
    pub aliases: Vec<&'static str>,
    pub help: &'static str,
    pub usage: &'static str,
    /// The module title it belongs to (help groups by it). Filled in by the bot.
    pub module: &'static str,
    /// The module's id (`""` for core ones), to tell whether it's switched on. Filled in by the bot.
    pub module_id: &'static str,
    /// The full name, `tickets list` for a subcommand. Filled in by the bot.
    pub qualified: String,
    pub checks: Vec<Check>,
    pub handler: Option<Handler>,
    pub subs: Vec<Arc<Command>>,
    pub hidden: bool,
}

impl Command {
    pub fn new(name: &'static str) -> Self {
        Command {
            name,
            aliases: vec![],
            help: "",
            usage: "",
            module: "",
            module_id: "",
            qualified: name.to_string(),
            checks: vec![],
            handler: None,
            subs: vec![],
            hidden: false,
        }
    }
    pub fn help(mut self, h: &'static str) -> Self {
        self.help = h;
        self
    }
    pub fn usage(mut self, u: &'static str) -> Self {
        self.usage = u;
        self
    }
    pub fn alias(mut self, a: &'static str) -> Self {
        self.aliases.push(a);
        self
    }
    pub fn owner(mut self) -> Self {
        self.checks.push(Check::Owner);
        self
    }
    pub fn guild_only(mut self) -> Self {
        self.checks.push(Check::GuildOnly);
        self
    }
    pub fn dm_only(mut self) -> Self {
        self.checks.push(Check::DmOnly);
        self
    }
    pub fn guild_only_with(mut self, msg: &'static str) -> Self {
        self.checks.insert(0, Check::GuildOnlyMsg(msg));
        self
    }
    pub fn perm(mut self, bit: u64) -> Self {
        let guilded = self.checks.iter().any(|c| matches!(c, Check::GuildOnly | Check::GuildOnlyMsg(_)));
        if !guilded {
            self.checks.push(Check::GuildOnly);
        }
        self.checks.push(Check::Perm(bit));
        self
    }
    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }
    pub fn run<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = CmdResult> + Send + 'static,
    {
        self.handler = Some(Arc::new(move |ctx| Box::pin(f(ctx))));
        self
    }
    #[allow(clippy::should_implement_trait)]
    pub fn sub(mut self, c: Command) -> Self {
        self.subs.push(Arc::new(c));
        self
    }

    pub fn names(&self) -> impl Iterator<Item = &&'static str> {
        std::iter::once(&self.name).chain(self.aliases.iter())
    }
    pub fn matches(&self, word: &str) -> bool {
        self.names().any(|n| n.eq_ignore_ascii_case(word))
    }
    pub fn short_help(&self) -> &str {
        self.help.lines().next().unwrap_or("")
    }
    /// `!ban <user> [reason]` for help and usage errors.
    pub fn signature(&self, prefix: &str) -> String {
        format!("{prefix}{} {}", self.qualified, self.usage).trim_end().to_string()
    }

    /// Set `module`/`qualified` on this command and all its subcommands.
    pub fn finish(self, module: &'static str, parent: Option<&str>) -> Command {
        self.finish_in(module, "", parent)
    }
    pub fn finish_in(mut self, module: &'static str, id: &'static str, parent: Option<&str>) -> Command {
        self.module = module;
        self.module_id = id;
        self.qualified = match parent {
            Some(p) => format!("{p} {}", self.name),
            None => self.name.to_string(),
        };
        let q = self.qualified.clone();
        self.subs = self.subs.into_iter().map(|c| Arc::new((*c).clone().finish_in(module, id, Some(&q)))).collect();
        self
    }
}

/// The words after the command, with quotes honoured (`"two words"` is one), and the raw text to fall back on.
#[derive(Clone, Debug, Default)]
pub struct Args {
    pub words: Vec<String>,
    /// For each word, where the raw text after it starts.
    ends: Vec<usize>,
    starts: Vec<usize>,
    pub raw: String,
}

impl Args {
    pub fn parse(raw: &str) -> Args {
        let mut words = vec![];
        let mut starts = vec![];
        let mut ends = vec![];
        let chars: Vec<(usize, char)> = raw.char_indices().collect();
        let mut i = 0;
        while i < chars.len() {
            while i < chars.len() && chars[i].1.is_whitespace() {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let start = chars[i].0;
            let mut word = String::new();
            let quote = match chars[i].1 {
                '"' | '“' | '”' => Some('"'),
                _ => None,
            };
            if quote.is_some() {
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    let c = chars[i].1;
                    i += 1;
                    if c == '"' || c == '”' || c == '“' {
                        closed = true;
                        break;
                    }
                    word.push(c);
                }
                if !closed {
                    // an unclosed quote: treat the quote mark as part of the text
                    word.insert(0, '"');
                }
            } else {
                while i < chars.len() && !chars[i].1.is_whitespace() {
                    word.push(chars[i].1);
                    i += 1;
                }
            }
            let end = if i < chars.len() { chars[i].0 } else { raw.len() };
            starts.push(start);
            ends.push(end);
            words.push(word);
        }
        Args { words, ends, starts, raw: raw.to_string() }
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
    pub fn get(&self, i: usize) -> Option<&str> {
        self.words.get(i).map(String::as_str)
    }
    /// The raw text from word `i` to the end (spacing and quotes as typed), or "".
    pub fn rest(&self, i: usize) -> String {
        self.starts.get(i).map(|&s| self.raw[s..].trim().to_string()).unwrap_or_default()
    }
    /// Drop the first `n` words (used when a group hands over to a subcommand).
    pub fn skip(&self, n: usize) -> Args {
        match self.starts.get(n) {
            Some(&s) => Args::parse(&self.raw[s..]),
            None => Args::default(),
        }
    }
    #[allow(dead_code)]
    fn end(&self, i: usize) -> usize {
        self.ends.get(i).copied().unwrap_or(self.raw.len())
    }
}

/// Everything a command needs: the bot, the message, and its arguments.
#[derive(Clone)]
pub struct Ctx {
    pub bot: Arc<Bot>,
    pub msg: Incoming,
    pub prefix: String,
    pub command: Option<Arc<Command>>,
    pub args: Args,
}

impl Ctx {
    pub fn author(&self) -> &str {
        &self.msg.author
    }
    pub fn guild(&self) -> Option<&str> {
        self.msg.community_id.as_deref()
    }
    /// The community id, or a usage error in a DM (for commands that are guild-only anyway).
    pub fn gid(&self) -> Result<String, CmdError> {
        self.guild().map(String::from).ok_or_else(|| denied("This command cannot be used in private messages."))
    }
    pub fn is_dm(&self) -> bool {
        self.msg.is_dm()
    }
    pub fn arg(&self, i: usize) -> Option<&str> {
        self.args.get(i)
    }
    /// A required argument: a usage error naming it when missing.
    /// The words from `i` on, or a usage error naming `name` when there are none.
    pub fn need_rest(&self, i: usize, name: &str) -> Result<String, CmdError> {
        let r = self.rest(i);
        if r.is_empty() {
            return Err(usage(format!("{name} is a required argument that is missing.")));
        }
        Ok(r)
    }
    pub fn need(&self, i: usize, name: &str) -> Result<String, CmdError> {
        self.args
            .get(i)
            .map(String::from)
            .ok_or_else(|| usage(format!("{name} is a required argument that is missing.")))
    }
    pub fn rest(&self, i: usize) -> String {
        self.args.rest(i)
    }
    pub fn is_owner(&self) -> bool {
        self.bot.config().is_owner(self.author())
    }
    /// The community's owner or an admin there.
    pub fn is_admin(&self) -> bool {
        self.guild().is_some_and(|g| self.bot.vector.is_admin(g, self.author()))
    }
    pub fn can(&self, bit: u64) -> bool {
        match self.guild() {
            Some(g) => {
                let v = &self.bot.vector;
                let boss = v.is_owner(g, self.author()) || v.is_admin(g, self.author());
                boss || (bit != crate::vector::perm::ADMINISTRATOR && v.can(g, self.author(), bit))
            }
            None => false,
        }
    }
    pub async fn send(&self, text: impl AsRef<str>) -> anyhow::Result<String> {
        self.bot.vector.send(&self.msg.chat_id, text.as_ref()).await
    }
    pub async fn embed(&self, e: &Embed) -> anyhow::Result<String> {
        self.send(e.to_markdown()).await
    }
    /// An embed with a picture in it: the body, the picture, then the footer (how the Python SDK sends one).
    pub async fn embed_with_file(&self, e: &Embed, bytes: Vec<u8>, filename: &str) -> anyhow::Result<()> {
        card_with_file(self.bot.vector.as_ref(), &self.msg.chat_id, e, bytes, filename).await.map(|_| ())
    }

    pub async fn react(&self, emoji: &str) -> anyhow::Result<()> {
        self.bot.vector.react(&self.msg.chat_id, &self.msg.id, emoji).await
    }
    /// A member of this community named by argument `i`: an npub or mention, or their name.
    pub async fn member(&self, i: usize, what: &str) -> Result<String, CmdError> {
        let arg = self.need(i, what)?;
        let gid = self.gid()?;
        if let Some(n) = crate::util::find_npub(&arg) {
            return Ok(n);
        }
        let want = arg.trim_start_matches('@').trim().to_lowercase();
        for m in self.bot.vector.members(&gid).await {
            if self.bot.vector.display_name(&m).await.to_lowercase() == want {
                return Ok(m);
            }
        }
        Err(usage(format!("Member \"{arg}\" not found.")))
    }

    /// Anyone named by argument `i`, member or not: an npub or mention (or a member's name).
    pub async fn user(&self, i: usize, what: &str) -> Result<String, CmdError> {
        let arg = self.need(i, what)?;
        if let Some(n) = crate::util::find_npub(&arg) {
            return Ok(n);
        }
        if self.guild().is_some() {
            if let Ok(m) = self.member(i, what).await {
                return Ok(m);
            }
        }
        Err(usage(format!("User \"{arg}\" not found.")))
    }

    /// A role named by argument `i`.
    pub async fn role(&self, i: usize, what: &str) -> Result<crate::vector::RoleInfo, CmdError> {
        let arg = self.need(i, what)?;
        self.bot.find_role(&self.gid()?, &arg).await.ok_or_else(|| usage(format!("Role \"{arg}\" not found.")))
    }

    /// An integer argument, with Python's wording when it isn't one.
    pub fn int(&self, i: usize, what: &str) -> Result<i64, CmdError> {
        let a = self.need(i, what)?;
        a.parse().map_err(|_| usage(format!("Converting to \"int\" failed for parameter \"{what}\".")))
    }

    /// `!` or whatever the prefix is.
    pub fn p(&self) -> &str {
        &self.prefix
    }
}

/// Things that happen in Vector, as modules see them.
#[derive(Clone, Debug)]
pub enum Event {
    Ready,
    Message(Incoming),
    Reaction {
        chat_id: String,
        community_id: Option<String>,
        message_id: String,
        emoji: String,
        by: String,
    },
    /// `still`: the emojis `by` still has on that message (the SDK says who withdrew, not which one).
    ReactionRemoved {
        chat_id: String,
        community_id: Option<String>,
        message_id: String,
        by: String,
        still: Vec<String>,
    },
    MemberJoin {
        community_id: String,
        npub: String,
        channel_id: String,
    },
    MemberLeave {
        community_id: String,
        npub: String,
    },
    MemberBanned {
        community_id: String,
        npub: String,
        by: Option<String>,
    },
    MemberUnbanned {
        community_id: String,
        npub: String,
    },
    /// Vectiq's own: someone passed verification (onboarding moves on).
    Verified {
        community_id: String,
        npub: String,
    },
    Edit {
        chat_id: String,
        message_id: String,
        text: String,
    },
    Delete {
        chat_id: String,
        message_id: String,
        by: Option<String>,
    },
}

/// A card with a picture in it: the card's top, the picture, then its footer (how Vector shows an embed's image).
/// Returns the ids of the messages it took, in order.
pub async fn card_with_file(
    v: &dyn crate::vector::Vector,
    chat: &str,
    e: &Embed,
    bytes: Vec<u8>,
    filename: &str,
) -> anyhow::Result<Vec<String>> {
    let mut ids = vec![];
    let body = e.body_markdown();
    if !body.trim().is_empty() {
        ids.push(v.send(chat, &body).await?);
    }
    ids.push(v.send_bytes(chat, bytes, filename, "").await?);
    let foot = e.footer_markdown();
    if !foot.is_empty() {
        ids.push(v.send(chat, &foot).await?);
    }
    Ok(ids)
}

/// A feature of the bot: its commands, and what it does when things happen.
#[async_trait]
pub trait Module: Send + Sync {
    /// The config key under `modules:` (`moderation`). Core modules return "" and are always on.
    fn id(&self) -> &'static str;
    /// The name shown in help (`Moderation`).
    fn title(&self) -> &'static str;
    fn commands(&self) -> Vec<Command> {
        vec![]
    }
    /// A check every command passes through, if this module has one.
    fn global_check(&self) -> Option<GlobalCheck> {
        None
    }
    async fn on_event(&self, _bot: &Arc<Bot>, _event: &Event) {}
    /// Called once when the bot starts (and its own background loops can be spawned from here).
    async fn start(&self, _bot: &Arc<Bot>) {}
    /// A page on the dashboard: (label, icon, scope "community"|"bot", owner only).
    fn dashboard_page(&self) -> Option<(&'static str, &'static str, &'static str, bool)> {
        None
    }
    /// The page's contents (the general module panel's JSON). `gid` is set for community pages.
    async fn dashboard_panel(
        &self,
        _bot: &Arc<Bot>,
        _gid: Option<&str>,
        _viewer: &str,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!("this module has no dashboard page")
    }
    /// A button on the page was pressed. Returns the message to show.
    async fn dashboard_action(
        &self,
        _bot: &Arc<Bot>,
        _action: &str,
        _gid: Option<&str>,
        _viewer: &str,
        _data: &serde_json::Value,
    ) -> anyhow::Result<String> {
        anyhow::bail!("unknown action")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_honour_quotes_and_keep_the_raw_rest() {
        let a = Args::parse(r#"ban "Ann Lee"   spamming the   chat"#);
        assert_eq!(a.words, vec!["ban", "Ann Lee", "spamming", "the", "chat"]);
        assert_eq!(a.rest(2), "spamming the   chat");
        assert_eq!(a.rest(9), "");
        assert_eq!(a.skip(1).words, vec!["Ann Lee", "spamming", "the", "chat"]);
        let smart = Args::parse("“two words” x");
        assert_eq!(smart.words, vec!["two words", "x"]);
        assert_eq!(Args::parse(r#""unclosed here"#).words, vec![r#""unclosed here"#]);
        assert!(Args::parse("   ").is_empty());
    }

    #[test]
    fn commands_finish_with_qualified_names() {
        let c = Command::new("tickets").sub(Command::new("list").usage("[page]")).finish("Tickets", None);
        assert_eq!(c.subs[0].qualified, "tickets list");
        assert_eq!(c.subs[0].module, "Tickets");
        assert_eq!(c.subs[0].signature("!"), "!tickets list [page]");
        assert!(Command::new("ping").alias("p").matches("P"));
        assert!(Command::new("ban").perm(1).checks.contains(&Check::GuildOnly));
    }
}
