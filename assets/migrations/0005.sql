CREATE TABLE dash_users (
        username     TEXT PRIMARY KEY COLLATE NOCASE,
        npub         TEXT NOT NULL,
        pw_hash      TEXT NOT NULL,
        created_at   INTEGER NOT NULL,
        updated_at   INTEGER NOT NULL,
        created_by   TEXT NOT NULL DEFAULT '',
        failed       INTEGER NOT NULL DEFAULT 0,
        locked_until INTEGER NOT NULL DEFAULT 0,
        last_login   INTEGER
    );
    CREATE INDEX idx_dash_users_npub ON dash_users (npub);
