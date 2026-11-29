# Porting status

What the Rust Vectiq does today, compared with the Python one. A module that isn't ported yet is simply not loaded, even if it is switched on in `config.yaml`.

| Area | Status |
| --- | --- |
| `config.yaml`, `.env`, dashboard-saved settings | ✅ same format, same defaults |
| Database (`vectiq.db`, 11 migrations) | ✅ shared with the Python bot |
| Commands, checks, error replies, `!help` | ✅ |
| Core (`ping`, `about`, `help`, `modules`, `stats`) | ✅ |
| Moderation (warn, timeout, kick, ban, softban, tempban, unban, bans, unbanall, cases, purge, lock, slowmode) | ✅ |
| Ban appeals (automatic DM form, staff card, votes) | ✅ |
| Command limits | ✅ |
| Welcome (messages, DM, join/leave counts) | ✅ |
| Role menus | ✅ |
| Onboarding (verify, rules, role menu from YAML, tutorial) | ✅ |
| Verification (question, button, CAPTCHA links, gate, spam softban, invite gate, device and age checks) | ✅ (the CAPTCHA web page itself comes with the dashboard) |
| Utility (userinfo, communityinfo, poll, analytics) | ✅ |
| Leveling (XP, rank and leaderboard cards drawn in Rust, role rewards) | ✅ |
| Economy (daily, work, pay, bank, shop, inventory, rich list) | ✅ |
| Giveaways (🎉 to enter, automatic draw, reroll) | ✅ |
| Tickets (private channel per ticket, claim, close by 🔒, transcripts) | ✅ |
| Security cam (echo every channel into one, dashboard feed in memory) | ✅ |
| Link safety (oisd.nl lists cached in `data/linksafety`, allow/block, Safe Browsing) | ✅ |
| Image guard (picture blocklist with the same dhash as Python, Sightengine and HTTP detectors) | ✅ (NudeNet and nsfw-detector are Python-only models; `block`/`test` take attached pictures, not replies yet) |
| Events (RSVP by reaction, waitlists, reminders, repeats across DST, attendee roles, banner and month pictures, .ics files) | ✅ |
| Notifications (YouTube, Twitch, RSS/Atom alerts) | ✅ |
| Music (play/search/queue, vote-skip, loop, filters, seek, 24/7, now-playing and queue cards, reaction controls; `voice` feature, on by default; needs ffmpeg and yt-dlp) | ✅ |
| Sentire (runs and supervises the Sentire bot: sentinel.toml from settings, its own identity, build with cargo, invite with a role) | ✅ |
| Sentire (official): invite Sentire-001 and keep its role in step | ✅ |
| Games (Tic-Tac-Toe, Connect Four, Trivia, Slots as Mini Apps; the bot referees on the realtime channel; `xdc` feature, on by default) | ✅ |
| Updates (check, owner DM, `update now`: pull + `cargo build --release` + restart) | ✅ |
| Restore points (same zip format as Python, schedule, rollback with undo, `--backup`) | ✅ |
| Webhooks (shared `webhooks.db`, sync, DM the URL, mirror events, rotate) | ✅ (the HTTP endpoint comes with the web server) |
| Web dashboard | ⏳ |
| Marketplace modules (Fable, Kitsune, Quantum, Run code, Visual Novel, …) | ⏳ |
