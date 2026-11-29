//! Runs the web dashboard inside the bot's process and adds `!dashboard` (DMs you a sign-in link)
//! (Python `cogs/dashboard.py`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::bot::Bot;
use crate::embed::{fail, ok};
use crate::framework::{Command, Ctx, Event, Module};
use crate::web::{self, Shared, Web};

#[derive(Default)]
pub struct State {
    pub web: Mutex<Option<Shared>>,
    started: std::sync::atomic::AtomicBool,
}

/// The running dashboard, or one made now (tests, and `!dashboard` before it started).
pub fn web(bot: &Arc<Bot>) -> Shared {
    let st = bot.state::<State>();
    let mut w = st.web.lock().unwrap();
    w.get_or_insert_with(|| Web::new(bot.clone())).clone()
}

pub struct Dashboard;

#[async_trait]
impl Module for Dashboard {
    fn id(&self) -> &'static str {
        "dashboard"
    }
    fn title(&self) -> &'static str {
        "Dashboard"
    }
    fn commands(&self) -> Vec<Command> {
        vec![Command::new("dashboard").alias("dash").help("DM you a one-time sign-in link for the web dashboard.").run(
            |ctx: Ctx| async move {
                let w = web(&ctx.bot);
                let _ = w.access.load(&ctx.bot).await;
                let npub = ctx.author().to_string();
                if !w.access.may_sign_in(&ctx.bot, &npub).await {
                    ctx.send(fail("The dashboard is for community admins and bot owners.")).await?;
                    return Ok(());
                }
                w.send_link(&npub).await;
                if ctx.msg.community_id.is_some() {
                    ctx.send(ok("Sent you a sign-in link by DM.")).await?;
                }
                Ok(())
            },
        )]
    }
    async fn on_event(&self, bot: &Arc<Bot>, event: &Event) {
        if !matches!(event, Event::Ready)
            || bot.state::<State>().started.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        match web::serve(bot.clone()).await {
            Ok(w) => *bot.state::<State>().web.lock().unwrap() = Some(w),
            Err(e) => tracing::error!("the dashboard couldn't start: {e:#}"),
        }
    }
}

pub fn module() -> Arc<dyn Module> {
    Arc::new(Dashboard)
}
