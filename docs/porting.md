# Porting status

What the Rust Vectiq does today, compared with the Python one. A module that isn't ported yet is simply not loaded, even if it is switched on in `config.yaml`. Modules switch on and off live, from the dashboard, MCP or a rollback, as in Python.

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
| Verification (question, button, CAPTCHA page, gate, spam softban, invite gate, device and age checks) | ✅ |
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
| Media (play/search/queue, vote-skip, loop, filters, seek, 24/7, now-playing and queue cards, reaction controls, the optional MilkDrop visualizer (`visualizer` feature, vector-milkdrop); `voice` feature, on by default; needs ffmpeg and yt-dlp) | ✅ |
| Sentire (runs and supervises the Sentire bot: sentinel.toml from settings, its own identity, build with cargo, invite with a role, its dashboard page with the live log) | ✅ |
| Sentire (official): invite Sentire-001 and keep its role in step, its dashboard page | ✅ (its role is updated by `!sentire role` or the page's button; Python also updates it when settings change) |
| Games (Tic-Tac-Toe, Connect Four, Trivia, Slots as Mini Apps; the bot referees on the realtime channel; `xdc` feature, on by default) | ✅ |
| Updates (check, owner DM, `update now`: pull + `cargo build --release` + restart) | ✅ |
| Restore points (same zip format as Python, schedule, rollback with undo, `--backup`) | ✅ |
| Webhooks (shared `webhooks.db`, sync, DM the URL, mirror events, rotate, the Discord-compatible HTTP endpoint) | ✅ |
| Web dashboard (every page, same JSON API, so the same app) | ✅ |
| MCP server (`vectiq --mcp` for stdio apps) | ✅ (no JSON-module tools) |
| JSON modules without code (commands, autoresponders, timers, settings), from `data/json-modules` | ✅ |
| Marketplace page: browse, check, install, update, remove and export JSON modules, live (no restart) | ✅ (Python code can't run here: the marketplace's own code modules are built in, and other modules run here when they carry a WebAssembly build) |
| Code modules from anyone: WebAssembly plugins (`wit/plugin.wit`), sandboxed with declared permissions, behind *Allow modules with code* | ✅ (new in the Rust bot; see [writing-plugins.md](writing-plugins.md)) |
| Marketplace data modules (Magic 8-ball, Good vibes, Server rules, Daily question, FAQ helper) | ✅ (as JSON modules) |
| Marketplace code modules, built in: AI automod, Fable, Run code (Piston), Anime reactions, Visual Novel, Quantum Lab, Kitsune, Vectoria | ✅ (same ids, settings and commands; switch on under Settings > Modules) |
| Kitsune: text and lip-synced video answers (NovelAI voice, ffmpeg), memory, votes, `!kitprofile` | ✅ (moods come from the keyword guesser; the `distilbert` choice uses it too. Sentences split on punctuation, Python's own fallback when NLTK's model isn't there) |
| Bot profile (`profile:` name, about text and picture, applied at start and when saved) | ✅ |
| Vectoria: `!vec` with her notes and Ollama web search, `!vectoria` videos (SAM voice built by `!vecvoice`, VHS look, C64 subtitles), memory, votes, `!vecprofile` | ✅ |
