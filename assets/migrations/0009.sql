CREATE TABLE dash_access (
        guild_id   TEXT PRIMARY KEY,
        rules      TEXT NOT NULL,
        updated_by TEXT NOT NULL DEFAULT '',
        updated_at INTEGER NOT NULL
    );
