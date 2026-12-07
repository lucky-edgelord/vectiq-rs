# Writing plugins (WebAssembly)

A plugin is a module with code that runs in this bot (the Rust version of Vectiq). It's a
WebAssembly component: the bot runs it in a sandbox, and it can only use the parts of the bot its
manifest asks for. The owner sees that list before installing.

Plugins do what the Python bot's code modules do: commands, reacting to messages and members,
timers, its own storage, web requests and a dashboard page. A module can carry both builds, Python
for the Python bot and a plugin for this one, so the same marketplace entry works on either bot.

Plugins can't run until an owner turns on **Settings → Marketplace → Allow modules with code**.
They never switch themselves on after installing.

## Your first plugin

You need Rust and its WebAssembly target:

```sh
rustup target add wasm32-wasip2
cargo new --lib hello && cd hello
```

`Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
vectiq-plugin = { git = "https://github.com/lucky-edgelord/vectiq-rs" }

[profile.release]
opt-level = "s"
lto = true
strip = true
```

`src/lib.rs`:

```rust
use vectiq_plugin::{host, reply, setting, CommandCall, Plugin};

struct Hello;

impl Plugin for Hello {
    fn command(call: CommandCall) -> Result<(), String> {
        let name = host::name_of(&call.message.author);
        reply(&call, &format!("{}, {name}!", setting("greeting")))
    }
}

vectiq_plugin::export!(Hello);
```

Build it:

```sh
cargo build --release --target wasm32-wasip2
```

The plugin is `target/wasm32-wasip2/release/hello.wasm`. Next to it goes its manifest,
`hello.module.json`. It's an ordinary module file with a `wasm` section:

```json
{
  "format": "vectiq-module",
  "id": "hello_plugin",
  "name": "Hello",
  "release": "1.0.0",
  "settings": [{"key": "greeting", "label": "Greeting", "type": "text", "default": "Hello"}],
  "wasm": {
    "file": "hello.wasm",
    "sha256": "",
    "commands": [{"name": "hello", "help": "Say hello"}],
    "permissions": {}
  }
}
```

Fill in the checksum, and put the plugin inside the file so it installs on its own:

```sh
python3 tools/pack_plugin.py hello.module.json target/wasm32-wasip2/release/hello.wasm --embed -o hello-standalone.module.json
```

Install it from the dashboard: **Marketplace → Add a module**, choose `hello-standalone.module.json`,
check what it may do, then press **Install**. Switch it on, and `!hello` answers.

`examples/plugins/hello` in this repository is a complete example. It remembers how often it greeted
someone, fetches a dad joke, and has a dashboard page with a reset button.

## The `wasm` section

| Key | What it is |
| --- | --- |
| `file` | The `.wasm` file, next to the manifest (in a marketplace: a path under `modules/`). |
| `data` | Instead of `file`: the `.wasm` as base64, for a file that installs on its own. |
| `sha256` | The `.wasm` file's SHA-256. A plugin that doesn't match is never run. |
| `api` | The plugin API it was built for (1). |
| `commands` | Its commands: `name`, `aliases`, `help`, `usage`, `guild_only`, `owner`, `perm` (`manage_messages`, `kick`, `ban`, `manage_roles`, `manage_channels` or `manage_community`). |
| `events` | Events it wants: `message` (every message in chats the bot is in), `reactions`, `members` (joins and leaves). It always gets `ready`. |
| `timers` | `[{"id": "tick", "every_minutes": 30}]`: it gets `Event::Timer("tick")` that often. |
| `dashboard` | A page on the dashboard: `label`, `icon`, `scope` (`community` or `bot`) and `owner_only`. |
| `permissions` | What it may reach (below). |

The rest of the module still works alongside the plugin: commands with plain `reply` text,
autoresponders, timers and settings. The Settings page shows the module's settings as usual, and
the plugin reads them with `vectiq_plugin::settings()` or `setting("key")`.

If another module already has one of its command names, that command is skipped, as with any JSON
module. The Marketplace page says which.

## Permissions

Every plugin can post, reply, react, edit its own messages, send cards and files, and look up
names, channels and roles. Anything else is asked for in `permissions`:

| Permission | It may | The owner sees |
| --- | --- | --- |
| `"storage": true` | keep its own data (`host::store_*`, 10 MB) | Keep its own data |
| `"members": true` | list a community's members | See who is in a community |
| `"dm": true` | send direct messages | Send people direct messages |
| `"roles": true` | give and take roles | Give and take roles |
| `"moderate": ["delete", "kick", "ban", "timeout"]` | moderate, through the bot's own checks (owners and moderators are exempt, and each action is a case in the log) | Moderate: … |
| `"http": ["api.example.com", "*.example.org"]` | make HTTPS requests to those hosts only | Reach the internet: … |
| `"secrets": ["MY_API_KEY"]` | read those names from the bot's `.env` (never its own key) | Read from the bot's .env: … |

A call without its permission fails with "not allowed: this plugin didn't ask for permission to …".
`secret` returns nothing.

## Limits

- **Memory:** 128 MB.
- **Time:** each call may take 30 seconds, including web requests. A plugin that runs longer is
  stopped, and that command answers with what went wrong.
- **Crashes:** if a plugin panics or is stopped, its next call starts it fresh. Its stored data is
  kept.
- **Web requests:** HTTPS only, to the hosts it listed (redirects included), 20 seconds and 5 MB.
- **Size:** a plugin file is at most 8 MB.
- It has no files, environment variables or network sockets of its own.

## The API

The full API is in `wit/plugin.wit`. In Rust:

- `vectiq_plugin::host`: every call the bot offers:
  - posting: `send`, `reply`, `send_card`, `send_file`, `react`, `edit`, `dm`
  - looking things up: `name_of`, `community_name`, `channels`, `members`, `roles`, `member_roles`, `can`, `is_owner`, `me`
  - moderation: `delete_message`, `moderate`, `set_role`
  - settings and storage: `settings`, `prefix`, `store_get`, `store_set`, `store_delete`, `store_keys`, `secret`
  - the rest: `http` and `log`
- Helpers: `reply`, `settings`, `setting`, `get` (a GET request), `card` and `log`.
- `Plugin`: implement what you need:
  - `init`: once, after loading; an error keeps it off.
  - `command`: one of its commands; an error is posted as the bot's failure reply.
  - `event`: `Ready`, `Message`, `ReactionAdded`, `ReactionRemoved`, `MemberJoined`, `MemberLeft`, `Timer`.
  - `dashboard`: its page, with the same sections as the Python plugin API: `status`, `text`, `list`, `table`, `log` and `actions`.
  - `action`: a button on that page.

The plugin keeps its memory between calls, so values in a `static` or a `thread_local!` last until
the bot restarts. For anything that must survive a restart, use storage.

## Other languages

Any language that builds a WebAssembly component (WASI 0.2) from `wit/plugin.wit` works:
- JavaScript, with `jco componentize`
- Python, with `componentize-py`
- Go, with TinyGo and `wit-bindgen-go`
- C, with `wit-bindgen c`

Export the `plugin` world, and use the same manifest.

## Publishing to a marketplace

A marketplace is a GitHub repository with `modules/catalog.json`. To add a plugin:

```sh
python3 tools/pack_plugin.py hello.module.json target/wasm32-wasip2/release/hello.wasm --marketplace ../vectiq-marketplace/modules
```

That copies the plugin to `modules/wasm/hello_plugin-1.0.0.wasm` and writes
`modules/hello_plugin.module.json`. Then rebuild the catalog with the marketplace's own tool.

A module with Python code can carry a plugin too: keep its `code` section and add the `wasm` one.
The Python bot runs the Python and the Rust bot runs the plugin. The catalog lists which builds
each module has, and each bot marks the ones it can't run as "not for this bot".
