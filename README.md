# Vectiq (Rust)

Vectiq is the all-in-one community bot for [Vector](https://vectorapp.io): moderation, ban appeals, onboarding, leveling, economy, tickets, a web dashboard and more. This is its Rust version, built straight on the Vector SDK's Rust core (`vector_sdk`), with no Python underneath.

It is a drop-in replacement for [the Python Vectiq](https://github.com/lucky-edgelord/aio-vector-bot): it reads the **same `config.yaml`**, the **same `.env`** and opens the **same `data/vectiq.db`**, so you can stop one and start the other without losing settings, cases, levels or balances.

> **Status: early.** The core is in place; the modules are being ported one by one. See [docs/porting.md](docs/porting.md) for what works today. Until a module you rely on is ported, keep running the Python bot.

## Run it

```sh
cargo build --release
# in the folder with your config.yaml and .env (VECTOR_NSEC=nsec1...)
./target/release/vectiq
```

| Option | What it does |
| --- | --- |
| `--config PATH` | The config file (default `$VECTIQ_CONFIG`, then `config.yaml`) |
| `--check` | Check the config and the database, then exit |
| `--version` | Print the version |

Environment variables, as in the Python bot: `VECTOR_NSEC` (the bot's key), `VECTIQ_DATA_DIR` (default `data`), `VECTIQ_DB`, `VECTIQ_CONFIG`, `VECTIQ_INVITE_URLS` (communities to join once), `VECTIQ_DASHBOARD_HOST`. Logging: `VECTIQ_LOG=debug`.

Switching from the Python bot: stop it, point this one at the same folder, start it. Don't run both with the same key at the same time.

## Commands so far

| Module | Commands |
| --- | --- |
| Core | `ping` `about` `help [command]` `modules` `stats` |
| Moderation | `warn` `warnings` `delwarn` `clearwarns` `timeout` `untimeout` `kick` `ban` `softban` `tempban` `unban` `bans` `unbanall` `case` `history` `modlog` `purge` `lock` `unlock` `slowmode` |
| Ban appeals | `appeal` (by DM, or sent automatically on ban) `appeals` `appealvote` |
| Command limits | `limit <command or module> <roles>` `limit clear` `limits` |
| Welcome | `testwelcome` |
| Role menus | `rolemenu create <title> \| 🎮=Gamer` `rolemenu list` `rolemenu delete` |
| Onboarding | `agree` `tutorial` `onboarding` |
| Verification | `verify [answer]` `forceverify` `unverify` `adult` `verification` `verification reset` |
| Utility | `userinfo` `communityinfo` `poll Q? \| A \| B` `analytics [days]` |
| Leveling | `rank` `leaderboard [page]` `givexp` `resetxp` `levelreward [add\|remove]` `levelcurve` |
| Economy | `balance` `daily` `work` `pay` `deposit` `withdraw` `richest` `transactions` `addmoney` `shop [add\|remove]` `buy` `inventory` |
| Giveaways | `giveaway start <time> <winners> <prize>` `giveaway end\|reroll\|cancel <id>` `giveaway list` |
| Tickets | `ticket open [subject]` `ticket claim` `ticket close [reason]` `ticket list` `ticket transcript <id>` |
| Security cam | `securitycam` `securitycam set [channel]` `securitycam off` |
| Link safety | `linksafety` `linksafety check <link>` `linksafety update` |
| Image guard | `imageguard` `imageguard block [note]` `imageguard unblock <id>` `imageguard list` `imageguard test` |
| Events | `event create Title \| when \| length \| description` `event list` `event info` `event edit` `event rsvp` `event who` `event cancel` `event delete` `event repost` `event ics` `event timezone` `calendar [month\|ics]` |
| Notifications | `notify` `notify add youtube\|twitch\|rss <source> [channel] [role]` `notify remove <id>` `notify check` |
| Media | `play` `playnext` `search` `join` `leave` `pause` `resume` `skip` `forceskip` `skipto` `back` `replay` `seek` `nowplaying` `queue` `remove` `move` `shuffle` `clearqueue` `removedupes` `leavecleanup` `loop` `volume` `filter` `247` `visualizer` `watch` |
| Games | `games` `game <tictactoe\|connect4\|trivia\|slots>` `gamestats [member]` `gameboard [game]` |
| Sentire | `sentire` `sentire invite` `sentire log` `sentire restart` `sentire install` (official: `sentire`, `sentire invite`) |
| Dashboard | `dashboard` (DMs a sign-in link) |
| MCP | `mcp` (how to connect an AI assistant) |
| Owners | `update` `update now` `restorepoint` `restorepoint create [description]` `restorepoint rollback <n> confirm` `webhooks` `webhooks sync\|rotate\|test` |

The marketplace's modules with code are built in (switch them on under Settings → Modules, or *Get* them on the Marketplace page):

| Module | Commands |
| --- | --- |
| AI automod | `aicheck` |
| Fable (character gacha) | `roll` `claim` `harem` `im` `wish` `party` `givechar` `trade` `steal` `merge` `divorce` `fdaily` `tu` `fshop` `fbuy` `fable` |
| Run code (Piston) | `run` `langs` `rundel` |
| Anime reactions | `react` `reactions` `reactadd` `reactremove` |
| Visual Novel | `vn` `vnmap` `vngo` `vnreset` `vnface` |
| Quantum Lab | `qc` `qlab` |
| Kitsune (needs ffmpeg and a NovelAI token for videos) | `kit` `kitsune` `kitmemory` `kitforget` `kitface` `kitprofile` |
| Vectoria (needs ffmpeg, and `vecvoice` once, for videos) | `vec` `vectoria` `vecmemory` `vecforget` `vecface` `vecprofile` `vecvoice` |

## Dashboard

Switch it on with `modules: {dashboard: true}`. It serves the same web dashboard as the Python bot (same pages, same JSON API, same sign-in by DM code or password), on `dashboard.host`/`dashboard.port`. Members, cases, bans, leveling, economy, tickets, role menus, giveaways, games, onboarding, the security cam, command limits, announcements, per-role access and the audit log work per community; owners also get settings (with import and export), updates, restore points and webhooks. The Structure page (channels, categories, roles and per-channel permissions) works too. The Marketplace page browses, installs, updates, removes and exports JSON modules without a restart. Python code can't run here, so the marketplace's own code modules are built in and *Get* switches one on; other modules with code run as sandboxed WebAssembly plugins (below).

With `verification.mode: captcha` the dashboard also serves the CAPTCHA page (`/verify/<link>`); with the dashboard off, the bot serves just that page on the same address.

## Plugins (WebAssembly)

Modules with code from anyone run as WebAssembly plugins: a component built against [`wit/plugin.wit`](wit/plugin.wit), in a sandbox with 128 MB, 30 seconds a call, and only the permissions its manifest lists (storage, members, DMs, roles, moderation, HTTPS to named hosts, named `.env` secrets). The owner sees that list before installing, and plugins only run with **Settings → Marketplace → Allow modules with code** on. A marketplace module can carry a Python build and a plugin build, so the same entry works on both bots. [docs/writing-plugins.md](docs/writing-plugins.md) shows how to write one in Rust with the `vectiq-plugin` crate (`plugin-sdk/`), with a full example in `examples/plugins/hello`.

## MCP

Switch on `modules: {mcp: true}` and an AI assistant (Claude or any MCP client) can manage your communities: channels, categories, roles, permissions, members, moderation, messages, modules and settings. It listens on `mcp.host`/`mcp.port` (`http://127.0.0.1:8770/mcp`) and wants `Authorization: Bearer <token>`; the token is in `data/mcp-token` (or `$VECTIQ_MCP_TOKEN`). For Claude Desktop and other stdio apps, add a server whose command is `vectiq --mcp`, run in the bot's folder. `mcp.read_only: true` leaves only the tools that look. Everything an assistant changes is in the dashboard's audit log as `mcp`.

## Webhooks from outside

With `webhooks.server.enabled: true` the bot serves a Discord-compatible webhook endpoint on `webhooks.server.host`/`port`: anything that posts to a Discord webhook (CI, Grafana, uptime monitors, scripts) can post to a Vector channel by using `https://your-host/api/webhooks/<id>/<token>`. Slack-format bodies go to `…/slack` and GitHub deliveries to `…/github`. Hooks declared under `webhooks.hooks` are made on start and their URLs DMed to the owners; `/admin/webhooks` makes more with the key in `$WEBHOOKS_ADMIN_KEY`.

## Develop

```sh
cargo test                       # unit and integration tests, no network needed
cargo clippy --all-targets -- -D warnings
cargo fmt
```

Modules talk to Vector through the `Vector` trait (`src/vector.rs`). Tests use its `Fake`, which records every message, reaction, ban and role change, so a module is tested end to end without a network. See [AGENTS.md](AGENTS.md) for the rules.

The config defaults and database migrations come from the Python bot (`tools/export_python_assets.py`) so the two never drift apart.

## License

MIT
