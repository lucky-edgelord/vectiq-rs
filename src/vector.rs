//! What Vectiq needs from Vector, as a trait. [`Sdk`] is the real thing (the `vector_sdk` crate); [`Fake`] records
//! everything in memory so every module can be tested without a network.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

/// Community permission bits (the same numbers as `vector_sdk::Permissions`).
pub mod perm {
    pub const MANAGE_ROLES: u64 = 1 << 0;
    pub const MANAGE_CHANNELS: u64 = 1 << 1;
    pub const MANAGE_COMMUNITY: u64 = 1 << 2;
    pub const KICK: u64 = 1 << 3;
    pub const BAN: u64 = 1 << 4;
    pub const MANAGE_MESSAGES: u64 = 1 << 5;
    pub const CREATE_INVITE: u64 = 1 << 6;
    pub const VIEW_AUDIT_LOG: u64 = 1 << 8;
    pub const MENTION_EVERYONE: u64 = 1 << 9;
    pub const PIN_MESSAGES: u64 = 1 << 11;
    pub const MODERATE_MEMBERS: u64 = 1 << 26;
    pub const MANAGE_NICKNAMES: u64 = 1 << 28;
    /// Not a Vector bit: only the community's owner and admins have it.
    pub const ADMINISTRATOR: u64 = 1 << 62;

    /// The name Python Vectiq shows in "You are missing … permission(s)".
    pub fn name(bit: u64) -> &'static str {
        match bit {
            MANAGE_ROLES => "Manage Roles",
            MANAGE_CHANNELS => "Manage Channels",
            MANAGE_COMMUNITY => "Manage Server",
            KICK => "Kick Members",
            BAN => "Ban Members",
            MANAGE_MESSAGES => "Manage Messages",
            CREATE_INVITE => "Create Invite",
            VIEW_AUDIT_LOG => "View Audit Log",
            MENTION_EVERYONE => "Mention Everyone",
            PIN_MESSAGES => "Pin Messages",
            MODERATE_MEMBERS => "Moderate Members",
            MANAGE_NICKNAMES => "Manage Nicknames",
            _ => "Administrator",
        }
    }
}

/// A message as Vectiq sees it, from a DM or a community channel.
#[derive(Clone, Debug, Default)]
pub struct Incoming {
    pub id: String,
    /// Where to answer: the channel id, or the other person's npub for a DM.
    pub chat_id: String,
    /// The community, for a channel message.
    pub community_id: Option<String>,
    pub author: String,
    pub text: String,
    pub mine: bool,
    pub at: u64,
    pub attachments: Vec<String>,
    /// The attachments themselves, to download with [`Vector::download`].
    pub files: Vec<File>,
    /// The message this one replies to, if any.
    pub reply_to: Option<String>,
}

/// An attachment on a received message.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub name: String,
    pub extension: String,
    pub size: u64,
    /// The SDK's handle (real messages).
    pub sdk: Option<vector_sdk::Attachment>,
    /// The bytes themselves (tests).
    pub data: Option<Vec<u8>>,
}

impl File {
    pub fn is_picture(&self) -> bool {
        let ext = if self.extension.is_empty() {
            self.name.rsplit('.').next().unwrap_or("").to_lowercase()
        } else {
            self.extension.trim_start_matches('.').to_lowercase()
        };
        matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "avif")
    }
}

impl Incoming {
    pub fn is_dm(&self) -> bool {
        self.community_id.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChannelInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoleInfo {
    pub id: String,
    pub name: String,
}

/// One permission rule on a channel or category.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    /// `everyone`, `role` or `member`
    pub kind: String,
    /// role id or npub; empty for everyone
    pub id: String,
    pub allow: u64,
    pub deny: u64,
}

/// A channel with its settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChannelLayout {
    pub id: String,
    pub name: String,
    /// `chat`, `voice` or `forum`
    pub view: String,
    pub topic: String,
    pub private: bool,
    pub category: String,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CategoryLayout {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoleLayout {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub permissions: u64,
    pub hoist: bool,
    pub mentionable: bool,
    pub members: usize,
}

/// A community's channels, categories and roles (roles top first).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub categories: Vec<CategoryLayout>,
    pub channels: Vec<ChannelLayout>,
    pub roles: Vec<RoleLayout>,
    pub everyone: u64,
}

/// What to change on a channel; `None` keeps it.
#[derive(Clone, Debug, Default)]
pub struct ChannelEdit {
    pub name: Option<String>,
    pub topic: Option<String>,
    /// `Some("")` takes it out of its category
    pub category: Option<String>,
    pub read_only: Option<bool>,
    pub position: Option<usize>,
}

/// What a role is made or edited to be; `None` keeps it.
#[derive(Clone, Debug, Default)]
pub struct RoleEdit {
    pub name: Option<String>,
    pub permissions: Option<u64>,
    pub color: Option<u32>,
    pub hoist: Option<bool>,
    pub mentionable: Option<bool>,
}

#[async_trait]
pub trait Vector: Send + Sync {
    fn npub(&self) -> String;
    async fn send(&self, chat_id: &str, text: &str) -> anyhow::Result<String>;
    async fn reply(&self, chat_id: &str, message_id: &str, text: &str) -> anyhow::Result<String>;
    async fn dm(&self, npub: &str, text: &str) -> anyhow::Result<String>;
    async fn react(&self, chat_id: &str, message_id: &str, emoji: &str) -> anyhow::Result<()>;
    async fn edit(&self, chat_id: &str, message_id: &str, text: &str) -> anyhow::Result<()>;
    async fn delete(&self, chat_id: &str, message_id: &str) -> anyhow::Result<()>;
    async fn send_bytes(&self, chat_id: &str, bytes: Vec<u8>, filename: &str, caption: &str) -> anyhow::Result<String>;
    /// A file sent as a reply to `message_id`.
    async fn reply_bytes(
        &self,
        chat_id: &str,
        _message_id: &str,
        bytes: Vec<u8>,
        filename: &str,
        caption: &str,
    ) -> anyhow::Result<String> {
        self.send_bytes(chat_id, bytes, filename, caption).await
    }

    async fn communities(&self) -> Vec<String>;
    async fn community_name(&self, community_id: &str) -> String;
    async fn channels(&self, community_id: &str) -> Vec<ChannelInfo>;
    async fn roles(&self, community_id: &str) -> Vec<RoleInfo>;
    async fn members(&self, community_id: &str) -> Vec<String>;
    async fn member_roles(&self, community_id: &str, npub: &str) -> Vec<String>;
    async fn display_name(&self, npub: &str) -> String;

    fn is_owner(&self, community_id: &str, npub: &str) -> bool;
    fn is_admin(&self, community_id: &str, npub: &str) -> bool;
    fn can(&self, community_id: &str, npub: &str, permission: u64) -> bool;
    fn is_banned(&self, community_id: &str, npub: &str) -> bool;

    async fn ban(&self, community_id: &str, npub: &str) -> anyhow::Result<()>;
    async fn unban(&self, community_id: &str, npub: &str) -> anyhow::Result<()>;
    async fn kick(&self, community_id: &str, npub: &str) -> anyhow::Result<()>;
    async fn timeout(&self, community_id: &str, npub: &str, seconds: u64) -> anyhow::Result<()>;
    async fn untimeout(&self, community_id: &str, npub: &str) -> anyhow::Result<()>;
    async fn add_role(&self, community_id: &str, npub: &str, role_id: &str) -> anyhow::Result<()>;
    async fn remove_role(&self, community_id: &str, npub: &str, role_id: &str) -> anyhow::Result<()>;
    async fn create_role(&self, community_id: &str, name: &str) -> anyhow::Result<RoleInfo>;
    async fn delete_role(&self, community_id: &str, role_id: &str) -> anyhow::Result<()>;
    async fn join(&self, invite_url: &str) -> anyhow::Result<String>;

    /// Remove someone else's message as a moderator.
    async fn hide(&self, chat_id: &str, message_id: &str) -> anyhow::Result<()>;
    /// The latest messages in a chat, newest last: (id, author npub).
    async fn history(&self, chat_id: &str, limit: usize) -> Vec<(String, String)>;
    async fn set_read_only(&self, chat_id: &str, read_only: bool) -> anyhow::Result<()>;
    /// A message's text and author by id, when this bot has it.
    async fn message(&self, _message_id: &str) -> Option<(String, String)> {
        None
    }
    /// Who is banned in a community.
    fn banned(&self, community_id: &str) -> Vec<String>;
    /// Where the community's join/leave lines go (its System Messages channel, or the default one).
    async fn system_channel(&self, community_id: &str) -> Option<ChannelInfo>;
    /// Invite someone into a community.
    async fn invite(&self, community_id: &str, npub: &str) -> anyhow::Result<()>;
    /// Someone's profile picture (at most 2 MB, a few seconds at most), or None.
    async fn avatar(&self, npub: &str) -> Option<Vec<u8>>;
    /// Make a channel (private ones are readable only by whoever gets [`grant_access`](Self::grant_access)).
    async fn create_channel(&self, community_id: &str, name: &str, private: bool) -> anyhow::Result<String>;
    async fn delete_channel(&self, community_id: &str, channel_id: &str) -> anyhow::Result<()>;
    async fn grant_access(&self, community_id: &str, channel_id: &str, npub: &str) -> anyhow::Result<()>;
    /// Download and decrypt an attachment.
    async fn download(&self, file: &File, author: &str) -> anyhow::Result<Vec<u8>>;
    /// A profile picture's web address, when the member published one.
    async fn avatar_url(&self, _npub: &str) -> Option<String> {
        None
    }
    /// The bot's own (name, about), as its profile says now.
    async fn my_profile(&self) -> Option<(String, String)> {
        None
    }
    /// Change the bot's own profile. Empty parts stay as they are; `picture` is a web address or a file path.
    async fn set_profile(&self, _name: &str, _about: &str, _picture: &str) -> anyhow::Result<()> {
        anyhow::bail!("changing the profile isn't supported here")
    }
    /// The SDK itself, for what only it can do (Mini App sessions). None in tests.
    fn sdk(&self) -> Option<vector_sdk::VectorBot> {
        None
    }
    /// Channels, categories and roles, for managing a community.
    async fn layout(&self, _community_id: &str) -> anyhow::Result<Layout> {
        anyhow::bail!("managing channels isn't supported here")
    }
    async fn make_channel(
        &self,
        _community_id: &str,
        _name: &str,
        _view: &str,
        _category: Option<&str>,
        _topic: &str,
        _private: bool,
    ) -> anyhow::Result<String> {
        anyhow::bail!("managing channels isn't supported here")
    }
    async fn edit_channel(&self, _community_id: &str, _channel_id: &str, _edit: ChannelEdit) -> anyhow::Result<()> {
        anyhow::bail!("managing channels isn't supported here")
    }
    async fn make_category(&self, _community_id: &str, _name: &str) -> anyhow::Result<String> {
        anyhow::bail!("managing channels isn't supported here")
    }
    async fn rename_category(&self, _community_id: &str, _category_id: &str, _name: &str) -> anyhow::Result<()> {
        anyhow::bail!("managing channels isn't supported here")
    }
    async fn delete_category(&self, _community_id: &str, _category_id: &str) -> anyhow::Result<()> {
        anyhow::bail!("managing channels isn't supported here")
    }
    /// Set (or, with no bits, clear) a rule on a channel or category.
    async fn set_rule(
        &self,
        _community_id: &str,
        _place_id: &str,
        _is_category: bool,
        _rule: Rule,
    ) -> anyhow::Result<()> {
        anyhow::bail!("managing permissions isn't supported here")
    }
    async fn make_role(&self, _community_id: &str, _spec: RoleEdit) -> anyhow::Result<String> {
        anyhow::bail!("managing roles isn't supported here")
    }
    async fn edit_role(&self, _community_id: &str, _role_id: &str, _spec: RoleEdit) -> anyhow::Result<()> {
        anyhow::bail!("managing roles isn't supported here")
    }
    /// Roles top first.
    async fn order_roles(&self, _community_id: &str, _top_first: &[String]) -> anyhow::Result<()> {
        anyhow::bail!("managing roles isn't supported here")
    }
    async fn set_everyone(&self, _community_id: &str, _bits: u64) -> anyhow::Result<()> {
        anyhow::bail!("managing roles isn't supported here")
    }
    /// A role's permission bits.
    async fn role_permissions(&self, _community_id: &str, _role_id: &str) -> Option<u64> {
        None
    }
    async fn set_role_permissions(&self, _community_id: &str, _role_id: &str, _bits: u64) -> anyhow::Result<()> {
        anyhow::bail!("changing role permissions isn't supported here")
    }
    /// Who is in a voice channel now (npubs).
    fn voice_members(&self, _channel_id: &str) -> Vec<String> {
        vec![]
    }
    /// Join a voice channel to play audio into it.
    async fn join_voice(&self, _channel_id: &str) -> anyhow::Result<Arc<dyn VoiceLink>> {
        anyhow::bail!("this build has no voice support")
    }
}

/// A voice call the bot is in: what the media player needs from it.
pub trait VoiceLink: Send + Sync {
    fn channel_id(&self) -> String;
    /// Queue 48 kHz mono PCM; false once the call is over.
    fn say(&self, pcm: &[i16]) -> bool;
    /// Queue 48 kHz stereo PCM, left and right interleaved.
    fn say_stereo(&self, interleaved: &[i16]) -> bool;
    /// Set the Opus bitrate in kbit/s; returns the rate set.
    fn set_bitrate(&self, kbps: u32) -> u32;
    /// Audio queued but not yet sent.
    fn queued(&self) -> std::time::Duration;
    /// Drop what is queued.
    fn hush(&self);
    fn ended(&self) -> bool;
    fn leave(&self);

    // The visualizer: a MilkDrop-style picture shown as the bot's camera, driven by what's played.
    /// Can this call show a visualizer (a build with the `visualizer` feature)?
    fn can_visualize(&self) -> bool {
        false
    }
    /// Start it on look `preset` (a name; unknown or empty is the first look). Returns the look showing.
    fn start_visualizer<'a>(&'a self, _preset: &'a str) -> BoxFuture<'a, anyhow::Result<String>> {
        Box::pin(async { anyhow::bail!("this build has no visualizer") })
    }
    fn stop_visualizer(&self) {}
    /// The look showing, if the visualizer is on.
    fn visualizer(&self) -> Option<String> {
        None
    }
    /// Morph to look `name` (exact); returns the look showing, or None when it's off.
    fn set_visualizer_preset(&self, _name: &str) -> Option<String> {
        None
    }

    // Bot TV: a video (picture and sound) as the bot's camera.
    /// Can this call show video (a build with the `video` feature)?
    fn can_video(&self) -> bool {
        false
    }
    /// Play `source` (a file or a link ffmpeg reads), replacing any video playing.
    fn play_video<'a>(&'a self, _source: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async { anyhow::bail!("this build has no video") })
    }
    /// Has the video finished (or none is playing)?
    fn video_ended(&self) -> bool {
        true
    }
    fn stop_video(&self) {}
}

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Every visualizer look, in order (empty in a build without the `visualizer` feature).
pub fn visualizer_presets() -> Vec<String> {
    #[cfg(feature = "visualizer")]
    return vector_milkdrop::Visualizer::preset_names().into_iter().map(String::from).collect();
    #[cfg(not(feature = "visualizer"))]
    Vec::new()
}

#[cfg(feature = "voice")]
pub struct SdkVoice {
    channel: String,
    call: Mutex<Option<Arc<vector_sdk::voice::VoiceCall>>>,
    #[cfg(feature = "visualizer")]
    viz: Mutex<Option<vector_milkdrop::sdk::Live>>,
    #[cfg(feature = "visualizer")]
    share: Mutex<Option<vector_sdk::voice::VideoShare>>,
    #[cfg(feature = "video")]
    video: Mutex<Option<vector_sdk::voice::VideoShare>>,
}

#[cfg(feature = "voice")]
impl SdkVoice {
    pub fn new(channel: &str, call: vector_sdk::voice::VoiceCall) -> SdkVoice {
        SdkVoice {
            channel: channel.into(),
            call: Mutex::new(Some(Arc::new(call))),
            #[cfg(feature = "visualizer")]
            viz: Mutex::new(None),
            #[cfg(feature = "visualizer")]
            share: Mutex::new(None),
            #[cfg(feature = "video")]
            video: Mutex::new(None),
        }
    }
    fn heard(&self, _pcm: &[i16], _channels: u16) {
        #[cfg(feature = "visualizer")]
        if let Some(l) = self.viz.lock().unwrap().as_ref() {
            l.audio(_pcm, _channels);
        }
    }
}

#[cfg(feature = "voice")]
impl VoiceLink for SdkVoice {
    fn channel_id(&self) -> String {
        self.channel.clone()
    }
    fn say(&self, pcm: &[i16]) -> bool {
        let ok = self.call.lock().unwrap().as_ref().is_some_and(|c| c.say(pcm));
        if ok {
            self.heard(pcm, 1);
        }
        ok
    }
    fn say_stereo(&self, interleaved: &[i16]) -> bool {
        let ok = self.call.lock().unwrap().as_ref().is_some_and(|c| c.say_stereo(interleaved));
        if ok {
            self.heard(interleaved, 2);
        }
        ok
    }
    fn set_bitrate(&self, kbps: u32) -> u32 {
        self.call.lock().unwrap().as_ref().map_or(kbps, |c| c.set_bitrate(kbps))
    }
    fn queued(&self) -> std::time::Duration {
        self.call.lock().unwrap().as_ref().map(|c| c.queued()).unwrap_or_default()
    }
    fn hush(&self) {
        if let Some(c) = self.call.lock().unwrap().as_ref() {
            c.hush();
        }
        #[cfg(feature = "visualizer")]
        if let Some(l) = self.viz.lock().unwrap().as_ref() {
            l.hush();
        }
    }
    fn ended(&self) -> bool {
        self.call.lock().unwrap().as_ref().is_none_or(|c| c.ended())
    }
    fn leave(&self) {
        self.stop_visualizer();
        self.stop_video();
        let Some(mut call) = self.call.lock().unwrap().take() else { return };
        tokio::spawn(async move {
            // a visualizer starting right now may still hold the call for a moment
            for _ in 0..100 {
                match Arc::try_unwrap(call) {
                    Ok(c) => return c.leave().await,
                    Err(still) => call = still,
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            tracing::warn!("voice: couldn't leave the call cleanly");
        });
    }

    #[cfg(feature = "visualizer")]
    fn can_visualize(&self) -> bool {
        true
    }
    #[cfg(feature = "visualizer")]
    fn start_visualizer<'a>(&'a self, preset: &'a str) -> BoxFuture<'a, anyhow::Result<String>> {
        Box::pin(async move {
            if let Some(name) = self.visualizer() {
                return Ok(name);
            }
            let call = self.call.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("not in a call"))?;
            let (share, frames) = call
                .share_frames_as(640, 360, vector_sdk::voice::VideoKind::Camera)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            // the picture follows what's been heard; a weak link so leaving isn't held up
            let weak = Arc::downgrade(&call);
            drop(call);
            let live =
                vector_milkdrop::sdk::Live::new(frames, move || weak.upgrade().map(|c| c.queued()).unwrap_or_default());
            if !preset.is_empty() {
                live.set_preset_by_name(preset);
            }
            let name = live.preset_name().to_string();
            *self.viz.lock().unwrap() = Some(live);
            *self.share.lock().unwrap() = Some(share);
            Ok(name)
        })
    }
    #[cfg(feature = "visualizer")]
    fn stop_visualizer(&self) {
        self.viz.lock().unwrap().take();
        self.share.lock().unwrap().take();
    }
    #[cfg(feature = "visualizer")]
    fn visualizer(&self) -> Option<String> {
        self.viz.lock().unwrap().as_ref().map(|l| l.preset_name().to_string())
    }
    #[cfg(feature = "visualizer")]
    fn set_visualizer_preset(&self, name: &str) -> Option<String> {
        let g = self.viz.lock().unwrap();
        let l = g.as_ref()?;
        l.set_preset_by_name(name);
        Some(l.preset_name().to_string())
    }

    #[cfg(feature = "video")]
    fn can_video(&self) -> bool {
        true
    }
    #[cfg(feature = "video")]
    fn play_video<'a>(&'a self, source: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            self.stop_video();
            let call = self.call.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("not in a call"))?;
            let share = call
                .share_video(vector_sdk::voice::VideoSource::parse(source))
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            *self.video.lock().unwrap() = Some(share);
            Ok(())
        })
    }
    #[cfg(feature = "video")]
    fn video_ended(&self) -> bool {
        self.video.lock().unwrap().as_ref().is_none_or(|v| v.ended())
    }
    #[cfg(feature = "video")]
    fn stop_video(&self) {
        self.video.lock().unwrap().take();
    }
}

/// The fake's call: counts what was played.
#[derive(Default)]
pub struct FakeVoice {
    pub channel: String,
    pub samples: std::sync::atomic::AtomicUsize,
    pub stereo_samples: std::sync::atomic::AtomicUsize,
    pub bitrate: std::sync::atomic::AtomicU32,
    pub left: std::sync::atomic::AtomicBool,
    /// The look the pretend visualizer shows, if it's on (the fake can always draw one).
    pub visual: Mutex<Option<String>>,
    pub visual_starts: std::sync::atomic::AtomicUsize,
    /// The videos played, and whether the current one has ended (tests end it).
    pub videos: Mutex<Vec<String>>,
    pub video_done: std::sync::atomic::AtomicBool,
    pub no_video: std::sync::atomic::AtomicBool,
}

impl VoiceLink for FakeVoice {
    fn channel_id(&self) -> String {
        self.channel.clone()
    }
    fn say(&self, pcm: &[i16]) -> bool {
        self.samples.fetch_add(pcm.len(), std::sync::atomic::Ordering::SeqCst);
        !self.ended()
    }
    fn say_stereo(&self, interleaved: &[i16]) -> bool {
        self.stereo_samples.fetch_add(interleaved.len(), std::sync::atomic::Ordering::SeqCst);
        !self.ended()
    }
    fn set_bitrate(&self, kbps: u32) -> u32 {
        self.bitrate.store(kbps, std::sync::atomic::Ordering::SeqCst);
        kbps
    }
    fn queued(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn hush(&self) {}
    fn ended(&self) -> bool {
        self.left.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn leave(&self) {
        self.left.store(true, std::sync::atomic::Ordering::SeqCst);
        self.stop_visualizer();
        self.stop_video();
    }
    fn can_video(&self) -> bool {
        !self.no_video.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn play_video<'a>(&'a self, source: &'a str) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            self.videos.lock().unwrap().push(source.into());
            self.video_done.store(false, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    }
    fn video_ended(&self) -> bool {
        self.video_done.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn stop_video(&self) {
        self.video_done.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn can_visualize(&self) -> bool {
        true
    }
    fn start_visualizer<'a>(&'a self, preset: &'a str) -> BoxFuture<'a, anyhow::Result<String>> {
        Box::pin(async move {
            let names = fake_presets();
            let name = names.iter().find(|n| *n == preset).unwrap_or(&names[0]).clone();
            self.visual_starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.visual.lock().unwrap().get_or_insert(name).clone())
        })
    }
    fn stop_visualizer(&self) {
        self.visual.lock().unwrap().take();
    }
    fn visualizer(&self) -> Option<String> {
        self.visual.lock().unwrap().clone()
    }
    fn set_visualizer_preset(&self, name: &str) -> Option<String> {
        let mut v = self.visual.lock().unwrap();
        let cur = v.as_mut()?;
        if fake_presets().iter().any(|n| n == name) {
            *cur = name.into();
        }
        Some(cur.clone())
    }
}

/// The looks the fake knows: the real ones, or stand-ins in a build without the visualizer.
pub fn fake_presets() -> Vec<String> {
    let real = visualizer_presets();
    if real.is_empty() {
        ["Neon Bloom", "Ember", "Sunrise"].map(String::from).to_vec()
    } else {
        real
    }
}

// ------------------------------------------------------------------------------------------- the real thing

pub struct Sdk {
    pub bot: vector_sdk::VectorBot,
}

fn err(e: vector_sdk::Error) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

#[async_trait]
impl Vector for Sdk {
    fn npub(&self) -> String {
        self.bot.npub().to_string()
    }
    async fn send(&self, chat_id: &str, text: &str) -> anyhow::Result<String> {
        self.bot.channel(chat_id).send(text).await.map_err(err)
    }
    async fn reply(&self, chat_id: &str, message_id: &str, text: &str) -> anyhow::Result<String> {
        self.bot.channel(chat_id).reply(message_id, text).await.map_err(err)
    }
    async fn dm(&self, npub: &str, text: &str) -> anyhow::Result<String> {
        self.bot.dm(npub).send(text).await.map_err(err)
    }
    async fn react(&self, chat_id: &str, message_id: &str, emoji: &str) -> anyhow::Result<()> {
        self.bot.channel(chat_id).react(message_id, emoji).await.map_err(err)
    }
    async fn edit(&self, chat_id: &str, message_id: &str, text: &str) -> anyhow::Result<()> {
        self.bot.channel(chat_id).edit(message_id, text).await.map_err(err)
    }
    async fn delete(&self, chat_id: &str, message_id: &str) -> anyhow::Result<()> {
        self.bot.channel(chat_id).delete(message_id).await.map_err(err)
    }
    async fn send_bytes(&self, chat_id: &str, bytes: Vec<u8>, filename: &str, caption: &str) -> anyhow::Result<String> {
        let mut opts = vector_sdk::PostOptions::default();
        if !caption.is_empty() {
            opts = opts.caption(caption);
        }
        self.bot.channel(chat_id).send_bytes(bytes, filename, opts).await.map_err(err)
    }
    async fn reply_bytes(
        &self,
        chat_id: &str,
        message_id: &str,
        bytes: Vec<u8>,
        filename: &str,
        caption: &str,
    ) -> anyhow::Result<String> {
        let mut opts = vector_sdk::PostOptions::default().reply_to(message_id);
        if !caption.is_empty() {
            opts = opts.caption(caption);
        }
        self.bot.channel(chat_id).send_bytes(bytes, filename, opts).await.map_err(err)
    }
    async fn communities(&self) -> Vec<String> {
        self.bot.communities().await.iter().map(|c| c.id().to_string()).collect()
    }
    async fn community_name(&self, community_id: &str) -> String {
        self.bot.community(community_id).name().await
    }
    async fn channels(&self, community_id: &str) -> Vec<ChannelInfo> {
        self.bot
            .community(community_id)
            .channels()
            .await
            .into_iter()
            .map(|c| ChannelInfo { id: c.id().to_string(), name: c.name().to_string() })
            .collect()
    }
    async fn roles(&self, community_id: &str) -> Vec<RoleInfo> {
        self.bot
            .community(community_id)
            .roles()
            .unwrap_or_default()
            .into_iter()
            .map(|r| RoleInfo { id: r.role_id, name: r.name })
            .collect()
    }
    async fn members(&self, community_id: &str) -> Vec<String> {
        self.bot.community(community_id).members().await.iter().map(|m| m.npub().to_string()).collect()
    }
    async fn member_roles(&self, community_id: &str, npub: &str) -> Vec<String> {
        self.bot
            .community(community_id)
            .member(npub)
            .roles()
            .unwrap_or_default()
            .into_iter()
            .map(|r| r.role_id)
            .collect()
    }
    async fn display_name(&self, npub: &str) -> String {
        match self.bot.cached_profile(npub).await {
            Some(p) if !p.display_name.is_empty() => p.display_name,
            Some(p) if !p.name.is_empty() => p.name,
            _ => crate::embed::short(npub),
        }
    }
    fn is_owner(&self, community_id: &str, npub: &str) -> bool {
        self.bot.community(community_id).member(npub).is_owner()
    }
    fn is_admin(&self, community_id: &str, npub: &str) -> bool {
        self.bot.community(community_id).member(npub).is_admin()
    }
    fn can(&self, community_id: &str, npub: &str, permission: u64) -> bool {
        self.bot.community(community_id).member(npub).can(permission)
    }
    fn is_banned(&self, community_id: &str, npub: &str) -> bool {
        self.bot.community(community_id).member(npub).is_banned()
    }
    async fn ban(&self, community_id: &str, npub: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).member(npub).ban().await.map_err(err)
    }
    async fn unban(&self, community_id: &str, npub: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).member(npub).unban().await.map_err(err)
    }
    async fn kick(&self, community_id: &str, npub: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).member(npub).kick().await.map_err(err)
    }
    async fn timeout(&self, community_id: &str, npub: &str, seconds: u64) -> anyhow::Result<()> {
        self.bot
            .community(community_id)
            .member(npub)
            .timeout(std::time::Duration::from_secs(seconds))
            .await
            .map_err(err)
    }
    async fn untimeout(&self, community_id: &str, npub: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).member(npub).remove_timeout().await.map_err(err)
    }
    async fn add_role(&self, community_id: &str, npub: &str, role_id: &str) -> anyhow::Result<()> {
        let c = self.bot.community(community_id);
        c.member(npub).add_role(&c.role(role_id)).await.map_err(err)
    }
    async fn remove_role(&self, community_id: &str, npub: &str, role_id: &str) -> anyhow::Result<()> {
        let c = self.bot.community(community_id);
        c.member(npub).remove_role(&c.role(role_id)).await.map_err(err)
    }
    async fn create_role(&self, community_id: &str, name: &str) -> anyhow::Result<RoleInfo> {
        let r = self.bot.community(community_id).create_role(vector_sdk::RoleSpec::new(name)).await.map_err(err)?;
        Ok(RoleInfo { id: r.id().to_string(), name: name.to_string() })
    }
    async fn delete_role(&self, community_id: &str, role_id: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).role(role_id).delete().await.map_err(err)
    }
    async fn join(&self, invite_url: &str) -> anyhow::Result<String> {
        Ok(self.bot.join(invite_url).await.map_err(err)?.id().to_string())
    }
    async fn hide(&self, chat_id: &str, message_id: &str) -> anyhow::Result<()> {
        self.bot.channel(chat_id).hide(message_id).await.map_err(err)
    }
    async fn history(&self, chat_id: &str, limit: usize) -> Vec<(String, String)> {
        self.bot
            .channel(chat_id)
            .history(limit)
            .await
            .into_iter()
            .map(|m| (m.id.clone(), m.npub.clone().unwrap_or_default()))
            .collect()
    }
    async fn set_read_only(&self, chat_id: &str, read_only: bool) -> anyhow::Result<()> {
        self.bot.channel(chat_id).set_read_only(read_only).await.map_err(err)
    }
    async fn message(&self, message_id: &str) -> Option<(String, String)> {
        let m = self.bot.message(message_id).await?;
        Some((m.message.content.clone(), m.author().unwrap_or_default()))
    }
    fn banned(&self, community_id: &str) -> Vec<String> {
        self.bot.community(community_id).banned()
    }
    async fn system_channel(&self, community_id: &str) -> Option<ChannelInfo> {
        let id = self.bot.community(community_id).system_channel().ok().flatten()?.id().to_string();
        let name =
            self.channels(community_id).await.into_iter().find(|c| c.id == id).map(|c| c.name).unwrap_or_default();
        Some(ChannelInfo { id, name })
    }
    async fn invite(&self, community_id: &str, npub: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).invite(npub).await.map_err(err)
    }
    async fn avatar_url(&self, npub: &str) -> Option<String> {
        self.bot.cached_profile(npub).await.map(|p| p.avatar).filter(|a| a.starts_with("http"))
    }
    async fn my_profile(&self) -> Option<(String, String)> {
        let me = self.bot.npub().to_string();
        let p = match self.bot.cached_profile(&me).await.filter(|p| !p.name.is_empty() || !p.about.is_empty()) {
            Some(p) => p,
            None => self.bot.fetch_profile(&me).await?,
        };
        Some((if p.name.is_empty() { p.display_name } else { p.name }, p.about))
    }
    async fn set_profile(&self, name: &str, about: &str, picture: &str) -> anyhow::Result<()> {
        let avatar = if picture.is_empty() || picture.starts_with("http://") || picture.starts_with("https://") {
            picture.to_string()
        } else {
            self.bot.upload_image(picture).await.map_err(err)?
        };
        self.bot.update_profile(name, &avatar, "", about).await.map_err(err)
    }
    async fn avatar(&self, npub: &str) -> Option<Vec<u8>> {
        let url = self.bot.cached_profile(npub).await.map(|p| p.avatar).filter(|a| a.starts_with("http"))?;
        let client = vector_sdk::net::build_http_client(std::time::Duration::from_secs(4)).ok()?;
        let bytes = client.get(url.as_str()).send().await.ok()?.bytes().await.ok()?;
        (bytes.len() <= 2_000_000).then(|| bytes.to_vec())
    }
    async fn create_channel(&self, community_id: &str, name: &str, private: bool) -> anyhow::Result<String> {
        let c = self.bot.community(community_id);
        if private { c.create_private_channel(name).await } else { c.create_channel(name).await }.map_err(err)
    }
    async fn delete_channel(&self, community_id: &str, channel_id: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).delete_channel(channel_id).await.map_err(err)
    }
    async fn grant_access(&self, community_id: &str, channel_id: &str, npub: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).grant_access(channel_id, npub).await.map_err(err)
    }
    fn sdk(&self) -> Option<vector_sdk::VectorBot> {
        Some(self.bot.clone())
    }
    async fn layout(&self, community_id: &str) -> anyhow::Result<Layout> {
        use vector_sdk::OverwriteTarget;
        let c = self.bot.community(community_id);
        let categories = c
            .categories()
            .map_err(err)?
            .into_iter()
            .map(|k| CategoryLayout { id: k.category_id, name: k.name })
            .collect();
        let mut channels = vec![];
        for ch in c.channel_infos().map_err(err)? {
            let rules = self
                .bot
                .channel(&ch.channel_id)
                .overwrites()
                .unwrap_or_default()
                .into_iter()
                .map(|o| {
                    let (kind, id) = match o.target {
                        OverwriteTarget::Everyone => ("everyone", String::new()),
                        OverwriteTarget::Role(r) => ("role", r),
                        OverwriteTarget::Member(m) => ("member", m),
                    };
                    Rule { kind: kind.into(), id, allow: o.allow.0, deny: o.deny.0 }
                })
                .collect();
            channels.push(ChannelLayout {
                id: ch.channel_id,
                name: ch.name,
                view: ch.view,
                topic: ch.topic.unwrap_or_default(),
                private: ch.private,
                category: ch.category_id.unwrap_or_default(),
                rules,
            });
        }
        let roles = c
            .roles()
            .map_err(err)?
            .into_iter()
            .map(|r| {
                let members = c.role(&r.role_id).holders().map(|h| h.len()).unwrap_or(0);
                RoleLayout {
                    id: r.role_id,
                    name: r.name,
                    color: r.color,
                    permissions: r.permissions.0,
                    hoist: r.display,
                    mentionable: r.mentionable,
                    members,
                }
            })
            .collect();
        let everyone = c.everyone_permissions().map_err(err)?.map(|p| p.0).unwrap_or(0);
        Ok(Layout { categories, channels, roles, everyone })
    }
    async fn make_channel(
        &self,
        community_id: &str,
        name: &str,
        view: &str,
        category: Option<&str>,
        topic: &str,
        private: bool,
    ) -> anyhow::Result<String> {
        let mut opts = vector_sdk::NewChannel::default().view(view);
        if private {
            opts = opts.private();
        }
        if let Some(k) = category {
            opts = opts.in_category(k);
        }
        if !topic.is_empty() {
            opts = opts.topic(topic);
        }
        Ok(self.bot.community(community_id).create_channel_with(name, opts).await.map_err(err)?.id().to_string())
    }
    async fn edit_channel(&self, community_id: &str, channel_id: &str, edit: ChannelEdit) -> anyhow::Result<()> {
        let ch = self.bot.channel(channel_id);
        if let Some(n) = &edit.name {
            ch.rename(n).await.map_err(err)?;
        }
        if let Some(t) = &edit.topic {
            ch.set_topic(if t.is_empty() { None } else { Some(t.as_str()) }).await.map_err(err)?;
        }
        if edit.category.is_some() || edit.position.is_some() {
            let current = ch.info().map_err(err)?.category_id.unwrap_or_default();
            let k = edit.category.clone().unwrap_or(current);
            let cat = if k.is_empty() { None } else { Some(self.bot.community(community_id).category(k)) };
            ch.move_to(cat.as_ref(), edit.position.unwrap_or(usize::MAX)).await.map_err(err)?;
        }
        if let Some(ro) = edit.read_only {
            ch.set_read_only(ro).await.map_err(err)?;
        }
        Ok(())
    }
    async fn make_category(&self, community_id: &str, name: &str) -> anyhow::Result<String> {
        Ok(self.bot.community(community_id).create_category(name).await.map_err(err)?.id().to_string())
    }
    async fn rename_category(&self, community_id: &str, category_id: &str, name: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).category(category_id).rename(name).await.map_err(err)
    }
    async fn delete_category(&self, community_id: &str, category_id: &str) -> anyhow::Result<()> {
        self.bot.community(community_id).category(category_id).delete().await.map_err(err)
    }
    async fn set_rule(&self, community_id: &str, place_id: &str, is_category: bool, rule: Rule) -> anyhow::Result<()> {
        use vector_sdk::OverwriteTarget;
        let target = match rule.kind.as_str() {
            "role" => OverwriteTarget::Role(rule.id.clone()),
            "member" => OverwriteTarget::Member(rule.id.clone()),
            _ => OverwriteTarget::Everyone,
        };
        let ow = vector_sdk::Overwrite {
            target,
            allow: vector_sdk::Permissions(rule.allow),
            deny: vector_sdk::Permissions(rule.deny),
        };
        if is_category {
            self.bot.community(community_id).category(place_id).set_overwrite(ow).await.map_err(err)
        } else {
            self.bot.channel(place_id).set_overwrite(ow).await.map_err(err)
        }
    }
    async fn make_role(&self, community_id: &str, spec: RoleEdit) -> anyhow::Result<String> {
        let mut r = vector_sdk::RoleSpec::new(spec.name.clone().unwrap_or_default())
            .permissions(vector_sdk::Permissions(spec.permissions.unwrap_or(0)));
        if let Some(c) = spec.color {
            r = r.color(c);
        }
        if spec.hoist == Some(true) {
            r = r.shown();
        }
        if let Some(m) = spec.mentionable {
            r = r.mentionable(m);
        }
        Ok(self.bot.community(community_id).create_role(r).await.map_err(err)?.id().to_string())
    }
    async fn edit_role(&self, community_id: &str, role_id: &str, spec: RoleEdit) -> anyhow::Result<()> {
        let mut r = vector_sdk::RoleSpec::unchanged();
        if let Some(n) = spec.name {
            r = r.name(n);
        }
        if let Some(p) = spec.permissions {
            r = r.permissions(vector_sdk::Permissions(p));
        }
        if let Some(c) = spec.color {
            r = r.color(c);
        }
        match spec.hoist {
            Some(true) => r = r.shown(),
            Some(false) => r = r.hidden(),
            None => {}
        }
        if let Some(m) = spec.mentionable {
            r = r.mentionable(m);
        }
        self.bot.community(community_id).role(role_id).edit(r).await.map_err(err)
    }
    async fn order_roles(&self, community_id: &str, top_first: &[String]) -> anyhow::Result<()> {
        let c = self.bot.community(community_id);
        let roles: Vec<_> = top_first.iter().map(|id| c.role(id.as_str())).collect();
        let refs: Vec<&_> = roles.iter().collect();
        c.reorder_roles(&refs).await.map_err(err).map(|_| ())
    }
    async fn set_everyone(&self, community_id: &str, bits: u64) -> anyhow::Result<()> {
        self.bot.community(community_id).set_everyone_permissions(vector_sdk::Permissions(bits)).await.map_err(err)
    }
    async fn role_permissions(&self, community_id: &str, role_id: &str) -> Option<u64> {
        self.bot
            .community(community_id)
            .roles()
            .ok()?
            .into_iter()
            .find(|r| r.role_id == role_id)
            .map(|r| r.permissions.0)
    }
    async fn set_role_permissions(&self, community_id: &str, role_id: &str, bits: u64) -> anyhow::Result<()> {
        self.bot.community(community_id).role(role_id).set_permissions(vector_sdk::Permissions(bits)).await.map_err(err)
    }
    #[cfg(feature = "voice")]
    fn voice_members(&self, channel_id: &str) -> Vec<String> {
        self.bot.channel(channel_id).voice_members().into_iter().map(|m| m.npub).collect()
    }
    #[cfg(feature = "voice")]
    async fn join_voice(&self, channel_id: &str) -> anyhow::Result<Arc<dyn VoiceLink>> {
        let call = self.bot.channel(channel_id).join_voice().await.map_err(err)?;
        Ok(Arc::new(SdkVoice::new(channel_id, call)))
    }
    async fn download(&self, file: &File, author: &str) -> anyhow::Result<Vec<u8>> {
        match &file.sdk {
            Some(a) => self.bot.download_attachment_from(a, Some(author)).await.map_err(err),
            None => anyhow::bail!("no attachment to download"),
        }
    }
}

// ------------------------------------------------------------------------------------------- the fake, for tests

/// One thing the fake was asked to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Sent {
    Message { chat: String, text: String, id: String },
    Dm { to: String, text: String },
    React { chat: String, message: String, emoji: String },
    Edit { chat: String, message: String, text: String },
    Delete { chat: String, message: String },
    File { chat: String, filename: String, caption: String, bytes: usize },
    Ban(String),
    Unban(String),
    Kick(String),
    Timeout(String, u64),
    Untimeout(String),
    Hide { chat: String, message: String },
    Invite(String, String),
    ReadOnly { chat: String, on: bool },
    AddRole(String, String),
    RemoveRole(String, String),
    Channel { name: String, private: bool },
    DeleteChannel(String),
    Grant(String, String),
    DeleteRole(String),
    Profile { name: String, about: String, picture: String },
}

#[derive(Default)]
pub struct FakeState {
    pub sent: Vec<Sent>,
    pub owners: HashMap<String, String>,
    pub admins: HashSet<String>,
    pub perms: HashMap<String, u64>,
    pub banned: HashSet<String>,
    pub members: Vec<String>,
    pub channels: Vec<ChannelInfo>,
    pub roles: Vec<RoleInfo>,
    pub member_roles: HashMap<String, Vec<String>>,
    pub names: HashMap<String, String>,
    pub fail_dm: HashSet<String>,
    /// What `history` returns, per chat: (id, author).
    pub history: HashMap<String, Vec<(String, String)>>,
    /// who is in each voice channel
    pub voice: HashMap<String, Vec<String>>,
    /// the calls the bot joined
    pub calls: Vec<Arc<FakeVoice>>,
    pub role_perms: HashMap<String, u64>,
    /// the layout `layout` reports; channels and roles not in it come from `channels` and `roles`
    pub layout: Layout,
    /// What `message` finds: id -> (text, author).
    pub messages: HashMap<String, (String, String)>,
    /// the bot's own (name, about)
    pub profile: Option<(String, String)>,
    next: u64,
}

/// An in-memory community "g1" with a channel "c1".
pub struct Fake {
    pub me: String,
    pub state: Mutex<FakeState>,
}

impl Default for Fake {
    fn default() -> Self {
        let fake = Fake { me: "npubBot".into(), state: Mutex::new(FakeState::default()) };
        {
            let mut s = fake.state.lock().unwrap();
            s.channels = vec![ChannelInfo { id: "c1".into(), name: "general".into() }];
        }
        fake
    }
}

impl Fake {
    pub fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }
    pub fn sent(&self) -> Vec<Sent> {
        self.with(|s| s.sent.clone())
    }
    /// The texts sent to channels (not DMs), in order.
    pub fn texts(&self) -> Vec<String> {
        self.sent()
            .into_iter()
            .filter_map(|s| if let Sent::Message { text, .. } = s { Some(text) } else { None })
            .collect()
    }
    pub fn dms(&self, to: &str) -> Vec<String> {
        self.sent()
            .into_iter()
            .filter_map(|s| match s {
                Sent::Dm { to: t, text } if t == to => Some(text),
                _ => None,
            })
            .collect()
    }
    pub fn last(&self) -> String {
        self.texts().pop().unwrap_or_default()
    }
    pub fn clear(&self) {
        self.with(|s| s.sent.clear());
    }
    fn id(&self) -> String {
        self.with(|s| {
            s.next += 1;
            format!("m{}", s.next)
        })
    }
}

#[async_trait]
impl Vector for Fake {
    fn npub(&self) -> String {
        self.me.clone()
    }
    async fn my_profile(&self) -> Option<(String, String)> {
        self.with(|s| s.profile.clone())
    }
    async fn set_profile(&self, name: &str, about: &str, picture: &str) -> anyhow::Result<()> {
        self.with(|s| {
            let (mut n, mut a) = s.profile.clone().unwrap_or_default();
            if !name.is_empty() {
                n = name.into();
            }
            if !about.is_empty() {
                a = about.into();
            }
            s.profile = Some((n, a));
            s.sent.push(Sent::Profile { name: name.into(), about: about.into(), picture: picture.into() });
        });
        Ok(())
    }
    async fn send(&self, chat_id: &str, text: &str) -> anyhow::Result<String> {
        let id = self.id();
        self.with(|s| s.sent.push(Sent::Message { chat: chat_id.into(), text: text.into(), id: id.clone() }));
        Ok(id)
    }
    async fn reply(&self, chat_id: &str, _message_id: &str, text: &str) -> anyhow::Result<String> {
        self.send(chat_id, text).await
    }
    async fn dm(&self, npub: &str, text: &str) -> anyhow::Result<String> {
        if self.with(|s| s.fail_dm.contains(npub)) {
            anyhow::bail!("DMs closed");
        }
        self.with(|s| s.sent.push(Sent::Dm { to: npub.into(), text: text.into() }));
        Ok(self.id())
    }
    async fn react(&self, chat_id: &str, message_id: &str, emoji: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.sent.push(Sent::React { chat: chat_id.into(), message: message_id.into(), emoji: emoji.into() })
        });
        Ok(())
    }
    async fn edit(&self, chat_id: &str, message_id: &str, text: &str) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Edit { chat: chat_id.into(), message: message_id.into(), text: text.into() }));
        Ok(())
    }
    async fn delete(&self, chat_id: &str, message_id: &str) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Delete { chat: chat_id.into(), message: message_id.into() }));
        Ok(())
    }
    async fn send_bytes(&self, chat_id: &str, bytes: Vec<u8>, filename: &str, caption: &str) -> anyhow::Result<String> {
        self.with(|s| {
            s.sent.push(Sent::File {
                chat: chat_id.into(),
                filename: filename.into(),
                caption: caption.into(),
                bytes: bytes.len(),
            })
        });
        Ok(self.id())
    }
    async fn communities(&self) -> Vec<String> {
        vec!["g1".into()]
    }
    async fn community_name(&self, _community_id: &str) -> String {
        "Test".into()
    }
    async fn channels(&self, _community_id: &str) -> Vec<ChannelInfo> {
        self.with(|s| s.channels.clone())
    }
    async fn roles(&self, _community_id: &str) -> Vec<RoleInfo> {
        self.with(|s| s.roles.clone())
    }
    async fn members(&self, _community_id: &str) -> Vec<String> {
        self.with(|s| s.members.clone())
    }
    async fn member_roles(&self, _community_id: &str, npub: &str) -> Vec<String> {
        self.with(|s| s.member_roles.get(npub).cloned().unwrap_or_default())
    }
    async fn display_name(&self, npub: &str) -> String {
        self.with(|s| s.names.get(npub).cloned()).unwrap_or_else(|| crate::embed::short(npub))
    }
    fn is_owner(&self, community_id: &str, npub: &str) -> bool {
        self.with(|s| s.owners.get(community_id).is_some_and(|o| o == npub))
    }
    fn is_admin(&self, community_id: &str, npub: &str) -> bool {
        self.is_owner(community_id, npub) || self.with(|s| s.admins.contains(npub))
    }
    fn can(&self, _community_id: &str, npub: &str, permission: u64) -> bool {
        self.with(|s| s.perms.get(npub).is_some_and(|p| p & permission == permission))
    }
    fn is_banned(&self, _community_id: &str, npub: &str) -> bool {
        self.with(|s| s.banned.contains(npub))
    }
    async fn ban(&self, _c: &str, npub: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.banned.insert(npub.into());
            s.members.retain(|m| m != npub);
            s.sent.push(Sent::Ban(npub.into()));
        });
        Ok(())
    }
    async fn unban(&self, _c: &str, npub: &str) -> anyhow::Result<()> {
        if !self.with(|s| s.banned.remove(npub)) {
            anyhow::bail!("{} is not banned", crate::embed::short(npub));
        }
        self.with(|s| s.sent.push(Sent::Unban(npub.into())));
        Ok(())
    }
    async fn kick(&self, _c: &str, npub: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.members.retain(|m| m != npub);
            s.sent.push(Sent::Kick(npub.into()));
        });
        Ok(())
    }
    async fn timeout(&self, _c: &str, npub: &str, seconds: u64) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Timeout(npub.into(), seconds)));
        Ok(())
    }
    async fn untimeout(&self, _c: &str, npub: &str) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Untimeout(npub.into())));
        Ok(())
    }
    async fn add_role(&self, _c: &str, npub: &str, role_id: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.member_roles.entry(npub.into()).or_default().push(role_id.into());
            s.sent.push(Sent::AddRole(npub.into(), role_id.into()));
        });
        Ok(())
    }
    async fn remove_role(&self, _c: &str, npub: &str, role_id: &str) -> anyhow::Result<()> {
        self.with(|s| {
            if let Some(r) = s.member_roles.get_mut(npub) {
                r.retain(|x| x != role_id);
            }
            s.sent.push(Sent::RemoveRole(npub.into(), role_id.into()));
        });
        Ok(())
    }
    async fn create_role(&self, _c: &str, name: &str) -> anyhow::Result<RoleInfo> {
        let role = RoleInfo { id: format!("r-{}", name.to_lowercase()), name: name.into() };
        self.with(|s| s.roles.push(role.clone()));
        Ok(role)
    }
    async fn join(&self, _invite_url: &str) -> anyhow::Result<String> {
        Ok("g1".into())
    }
    async fn hide(&self, chat_id: &str, message_id: &str) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Hide { chat: chat_id.into(), message: message_id.into() }));
        Ok(())
    }
    async fn history(&self, chat_id: &str, limit: usize) -> Vec<(String, String)> {
        self.with(|s| {
            let h = s.history.get(chat_id).cloned().unwrap_or_default();
            h[h.len().saturating_sub(limit)..].to_vec()
        })
    }
    async fn set_read_only(&self, chat_id: &str, on: bool) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::ReadOnly { chat: chat_id.into(), on }));
        Ok(())
    }
    async fn message(&self, message_id: &str) -> Option<(String, String)> {
        self.with(|s| s.messages.get(message_id).cloned())
    }
    fn banned(&self, _community_id: &str) -> Vec<String> {
        self.with(|s| {
            let mut b: Vec<String> = s.banned.iter().cloned().collect();
            b.sort();
            b
        })
    }
    async fn system_channel(&self, _community_id: &str) -> Option<ChannelInfo> {
        self.with(|s| s.channels.first().cloned())
    }
    async fn invite(&self, community_id: &str, npub: &str) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Invite(community_id.into(), npub.into())));
        Ok(())
    }
    async fn avatar(&self, _npub: &str) -> Option<Vec<u8>> {
        None
    }
    async fn layout(&self, _community_id: &str) -> anyhow::Result<Layout> {
        Ok(self.with(|s| {
            let mut l = s.layout.clone();
            for c in &s.channels {
                if !l.channels.iter().any(|x| x.id == c.id) {
                    l.channels.push(ChannelLayout {
                        id: c.id.clone(),
                        name: c.name.clone(),
                        view: "chat".into(),
                        ..Default::default()
                    });
                }
            }
            l.channels.retain(|x| s.channels.iter().any(|c| c.id == x.id));
            for r in &s.roles {
                if !l.roles.iter().any(|x| x.id == r.id) {
                    l.roles.push(RoleLayout {
                        id: r.id.clone(),
                        name: r.name.clone(),
                        permissions: s.role_perms.get(&r.id).copied().unwrap_or(0),
                        ..Default::default()
                    });
                }
            }
            l.roles.retain(|x| s.roles.iter().any(|r| r.id == x.id));
            for r in l.roles.iter_mut() {
                r.members = s.member_roles.values().filter(|v| v.contains(&r.id)).count();
            }
            s.layout = l.clone();
            l
        }))
    }
    async fn make_channel(
        &self,
        c: &str,
        name: &str,
        view: &str,
        category: Option<&str>,
        topic: &str,
        private: bool,
    ) -> anyhow::Result<String> {
        let id = self.create_channel(c, name, private).await?;
        self.layout(c).await?;
        self.with(|s| {
            if let Some(x) = s.layout.channels.iter_mut().find(|x| x.id == id) {
                x.view = view.into();
                x.category = category.unwrap_or("").into();
                x.topic = topic.into();
                x.private = private;
            }
        });
        Ok(id)
    }
    async fn edit_channel(&self, c: &str, channel_id: &str, edit: ChannelEdit) -> anyhow::Result<()> {
        self.layout(c).await?;
        self.with(|s| {
            let Some(x) = s.layout.channels.iter_mut().find(|x| x.id == channel_id) else {
                anyhow::bail!("no channel {channel_id}")
            };
            if let Some(n) = &edit.name {
                x.name = n.clone();
                if let Some(c) = s.channels.iter_mut().find(|c| c.id == channel_id) {
                    c.name = n.clone();
                }
            }
            if let Some(t) = edit.topic {
                x.topic = t;
            }
            if let Some(k) = edit.category {
                x.category = k;
            }
            if let Some(ro) = edit.read_only {
                x.rules.retain(|r| r.kind != "everyone");
                if ro {
                    x.rules.push(Rule { kind: "everyone".into(), id: String::new(), allow: 0, deny: 1 << 14 });
                }
            }
            Ok(())
        })
    }
    async fn make_category(&self, _c: &str, name: &str) -> anyhow::Result<String> {
        Ok(self.with(|s| {
            s.next += 1;
            let id = format!("k{}", s.next);
            s.layout.categories.push(CategoryLayout { id: id.clone(), name: name.into() });
            id
        }))
    }
    async fn rename_category(&self, _c: &str, category_id: &str, name: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.layout.categories.iter_mut().filter(|k| k.id == category_id).for_each(|k| k.name = name.into())
        });
        Ok(())
    }
    async fn delete_category(&self, _c: &str, category_id: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.layout.categories.retain(|k| k.id != category_id);
            s.layout.channels.iter_mut().filter(|c| c.category == category_id).for_each(|c| c.category.clear());
        });
        Ok(())
    }
    async fn set_rule(&self, c: &str, place_id: &str, _is_category: bool, rule: Rule) -> anyhow::Result<()> {
        self.layout(c).await?;
        self.with(|s| {
            if let Some(x) = s.layout.channels.iter_mut().find(|x| x.id == place_id) {
                x.rules.retain(|r| !(r.kind == rule.kind && r.id == rule.id));
                if rule.allow != 0 || rule.deny != 0 {
                    x.rules.push(rule);
                }
            }
        });
        Ok(())
    }
    async fn make_role(&self, c: &str, spec: RoleEdit) -> anyhow::Result<String> {
        let role = self.create_role(c, spec.name.as_deref().unwrap_or("")).await?;
        self.edit_role(c, &role.id, RoleEdit { name: None, ..spec }).await?;
        Ok(role.id)
    }
    async fn edit_role(&self, c: &str, role_id: &str, spec: RoleEdit) -> anyhow::Result<()> {
        self.layout(c).await?;
        self.with(|s| {
            if let Some(n) = &spec.name {
                s.roles.iter_mut().filter(|r| r.id == role_id).for_each(|r| r.name = n.clone());
            }
            if let Some(p) = spec.permissions {
                s.role_perms.insert(role_id.into(), p);
            }
            let Some(r) = s.layout.roles.iter_mut().find(|r| r.id == role_id) else {
                anyhow::bail!("no role {role_id}")
            };
            if let Some(n) = spec.name {
                r.name = n;
            }
            if let Some(p) = spec.permissions {
                r.permissions = p;
            }
            if let Some(c) = spec.color {
                r.color = c;
            }
            if let Some(h) = spec.hoist {
                r.hoist = h;
            }
            if let Some(m) = spec.mentionable {
                r.mentionable = m;
            }
            Ok(())
        })
    }
    async fn order_roles(&self, c: &str, top_first: &[String]) -> anyhow::Result<()> {
        self.layout(c).await?;
        self.with(|s| s.layout.roles.sort_by_key(|r| top_first.iter().position(|x| *x == r.id).unwrap_or(usize::MAX)));
        Ok(())
    }
    async fn set_everyone(&self, _c: &str, bits: u64) -> anyhow::Result<()> {
        self.with(|s| s.layout.everyone = bits);
        Ok(())
    }
    async fn create_channel(&self, _community_id: &str, name: &str, private: bool) -> anyhow::Result<String> {
        self.with(|s| {
            s.next += 1;
            let id = format!("ch{}", s.next);
            s.channels.push(ChannelInfo { id: id.clone(), name: name.into() });
            s.sent.push(Sent::Channel { name: name.into(), private });
            Ok(id)
        })
    }
    async fn delete_role(&self, _community_id: &str, role_id: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.roles.retain(|r| r.id != role_id);
            s.sent.push(Sent::DeleteRole(role_id.into()));
        });
        Ok(())
    }
    async fn delete_channel(&self, _community_id: &str, channel_id: &str) -> anyhow::Result<()> {
        self.with(|s| {
            s.channels.retain(|c| c.id != channel_id);
            s.sent.push(Sent::DeleteChannel(channel_id.into()));
        });
        Ok(())
    }
    async fn grant_access(&self, _community_id: &str, channel_id: &str, npub: &str) -> anyhow::Result<()> {
        self.with(|s| s.sent.push(Sent::Grant(channel_id.into(), npub.into())));
        Ok(())
    }
    async fn download(&self, file: &File, _author: &str) -> anyhow::Result<Vec<u8>> {
        file.data.clone().ok_or_else(|| anyhow::anyhow!("no data"))
    }
    fn voice_members(&self, channel_id: &str) -> Vec<String> {
        self.with(|s| s.voice.get(channel_id).cloned().unwrap_or_default())
    }
    async fn role_permissions(&self, _community_id: &str, role_id: &str) -> Option<u64> {
        self.with(|s| {
            s.role_perms.get(role_id).copied().or_else(|| s.roles.iter().any(|r| r.id == role_id).then_some(0))
        })
    }
    async fn set_role_permissions(&self, _community_id: &str, role_id: &str, bits: u64) -> anyhow::Result<()> {
        self.with(|s| {
            s.role_perms.insert(role_id.into(), bits);
        });
        Ok(())
    }
    async fn join_voice(&self, channel_id: &str) -> anyhow::Result<Arc<dyn VoiceLink>> {
        let v = Arc::new(FakeVoice { channel: channel_id.into(), ..Default::default() });
        let me = self.me.clone();
        self.with(|s| {
            s.calls.push(v.clone());
            s.voice.entry(channel_id.into()).or_default().push(me);
        });
        Ok(v)
    }
}
