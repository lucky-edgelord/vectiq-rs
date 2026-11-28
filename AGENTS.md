# Working on Vectiq (Rust)

- Keys and passwords live only in `.env`. Never commit, print or log them.
- Ask before anything that can't be undone (deleting data, enabling code execution, publishing).
- The database is shared with the Python bot. A new table or column is a new numbered file in `assets/migrations/` **and** a new migration in the Python bot; never edit an old one. Store values the way Python does (JSON in `guild_settings.value`, same column names) so either bot can read them.
- New settings go into the Python bot's defaults first, then `python3 tools/export_python_assets.py ../aio-vector-bot`.
- Every fix and feature gets a test. Use `vectiq::testing::rig` and the `Fake` Vector; don't hit the network in tests.
- Keep `cargo test`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean.
- Replies match the Python bot's wording and look (`embed::ok`, `embed::fail`, `Embed`), so users see the same bot.
- Docs for end users go in `docs/*.md`, in plain words.
