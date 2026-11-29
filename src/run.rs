//! Running for real: build the SDK bot, join invites, and turn SDK events into [`Event`]s.

use std::path::Path;
use std::sync::Arc;

use vector_sdk::{BotEvent, ChangeKind, VectorBot};

use crate::bot::Bot;
use crate::framework::Event;
use crate::vector::{Incoming, Sdk};

pub fn community_of(sdk: &VectorBot, chat_id: &str) -> Option<String> {
    sdk.channel(chat_id).community().map(|c| c.id().to_string())
}

/// What an SDK event means to Vectiq (None for the ones no module uses).
pub fn convert(sdk: &VectorBot, ev: BotEvent) -> Option<Event> {
    Some(match ev {
        BotEvent::Ready { .. } => Event::Ready,
        BotEvent::Message(m) => {
            let community_id = m.community().map(|c| c.id().to_string());
            Event::Message(Incoming {
                id: m.message.id.clone(),
                chat_id: m.chat_id.clone(),
                community_id,
                author: m.author().unwrap_or_default(),
                text: m.message.content.clone(),
                mine: m.message.mine,
                at: m.message.at,
                attachments: m.message.attachments.iter().map(|a| a.name.clone()).collect(),
                files: m
                    .message
                    .attachments
                    .iter()
                    .map(|a| crate::vector::File {
                        name: a.name.clone(),
                        extension: a.extension.clone(),
                        size: a.size,
                        sdk: Some(a.clone()),
                        data: None,
                    })
                    .collect(),
                reply_to: Some(m.message.replied_to.clone()).filter(|r| !r.is_empty()),
            })
        }
        BotEvent::Reaction { chat_id, message, reaction, .. } => Event::Reaction {
            community_id: community_of(sdk, &chat_id),
            chat_id,
            message_id: message.id,
            emoji: reaction.emoji,
            by: reaction.author_id,
        },
        BotEvent::ReactionRemoved { chat_id, message, by, .. } => {
            let still = message.reactions.iter().filter(|r| r.author_id == by).map(|r| r.emoji.clone()).collect();
            Event::ReactionRemoved {
                community_id: community_of(sdk, &chat_id),
                chat_id,
                message_id: message.id,
                by,
                still,
            }
        }
        BotEvent::MemberJoin { community_id, channel_id, npub, .. } => {
            Event::MemberJoin { community_id, npub, channel_id }
        }
        BotEvent::MemberLeave { community_id, npub, .. } => Event::MemberLeave { community_id, npub },
        BotEvent::Edit { chat_id, message, .. } => {
            Event::Edit { chat_id, message_id: message.id, text: message.content }
        }
        BotEvent::Delete { chat_id, message_id, by, .. } => Event::Delete { chat_id, message_id, by },
        BotEvent::CommunityChange { community_id, change } => match change.kind {
            ChangeKind::MemberBanned { member } => Event::MemberBanned { community_id, npub: member, by: change.by },
            ChangeKind::MemberUnbanned { member } => Event::MemberUnbanned { community_id, npub: member },
            _ => return None,
        },
        _ => return None,
    })
}

/// Join each `VECTIQ_INVITE_URLS` community once (remembered in `data/.joined`, like the Python bot).
pub async fn join_invites(bot: &Arc<Bot>, data_dir: &Path, urls: &[String]) {
    let file = data_dir.join(".joined");
    let mut done: Vec<String> =
        std::fs::read_to_string(&file).unwrap_or_default().split_whitespace().map(String::from).collect();
    for url in urls {
        if done.contains(url) {
            continue;
        }
        match bot.vector.join(url).await {
            Ok(id) => {
                tracing::info!("joined {}", crate::embed::short(&id));
                done.push(url.clone());
            }
            Err(e) => tracing::warn!("couldn't join {}: {e:#}", &url[..url.len().min(60)]),
        }
    }
    done.sort();
    let _ = std::fs::create_dir_all(data_dir);
    let _ = std::fs::write(&file, done.join("\n"));
}

/// Listen until Ctrl-C.
pub async fn listen(bot: Arc<Bot>, sdk: VectorBot) -> anyhow::Result<()> {
    bot.start_modules().await;
    // modules switched on later (dashboard, MCP, a rollback) start when the config changes
    let watcher = bot.clone();
    tokio::spawn(async move {
        loop {
            watcher.changed.notified().await;
            watcher.start_modules().await;
        }
    });
    let b = bot.clone();
    sdk.run(move |sdk, ev| {
        let bot = b.clone();
        async move {
            if let Some(event) = convert(&sdk, ev) {
                if matches!(event, Event::Ready) {
                    tracing::info!(
                        "ready as {} in {} communities",
                        crate::embed::short(sdk.npub()),
                        sdk.communities().await.len()
                    );
                }
                bot.handle(event).await;
            }
        }
    })
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))
}

pub fn sdk_vector(sdk: &VectorBot) -> Arc<Sdk> {
    Arc::new(Sdk { bot: sdk.clone() })
}
