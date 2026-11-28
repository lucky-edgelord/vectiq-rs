CREATE TABLE guild_settings (
        guild_id TEXT NOT NULL,
        key      TEXT NOT NULL,
        value    TEXT NOT NULL,
        PRIMARY KEY (guild_id, key)
    );

    CREATE TABLE mod_cases (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id   TEXT NOT NULL,
        user_id    TEXT NOT NULL,
        moderator  TEXT NOT NULL,
        action     TEXT NOT NULL,
        reason     TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        expires_at INTEGER,
        active     INTEGER NOT NULL DEFAULT 1
    );
    CREATE INDEX idx_cases_user ON mod_cases (guild_id, user_id, action);

    CREATE TABLE levels (
        guild_id    TEXT NOT NULL,
        user_id     TEXT NOT NULL,
        xp          INTEGER NOT NULL DEFAULT 0,
        level       INTEGER NOT NULL DEFAULT 0,
        messages    INTEGER NOT NULL DEFAULT 0,
        last_xp_at  REAL NOT NULL DEFAULT 0,
        PRIMARY KEY (guild_id, user_id)
    );
    CREATE INDEX idx_levels_rank ON levels (guild_id, xp DESC);

    CREATE TABLE level_rewards (
        guild_id TEXT NOT NULL,
        level    INTEGER NOT NULL,
        role_id  TEXT NOT NULL,
        PRIMARY KEY (guild_id, level)
    );

    CREATE TABLE wallets (
        guild_id     TEXT NOT NULL,
        user_id      TEXT NOT NULL,
        balance      INTEGER NOT NULL DEFAULT 0,
        bank         INTEGER NOT NULL DEFAULT 0,
        daily_at     INTEGER NOT NULL DEFAULT 0,
        daily_streak INTEGER NOT NULL DEFAULT 0,
        work_at      INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (guild_id, user_id),
        CHECK (balance >= 0 AND bank >= 0)
    );

    CREATE TABLE shop_items (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id    TEXT NOT NULL,
        name        TEXT NOT NULL,
        price       INTEGER NOT NULL CHECK (price > 0),
        description TEXT NOT NULL DEFAULT '',
        role_id     TEXT,
        stock       INTEGER,
        UNIQUE (guild_id, name)
    );

    CREATE TABLE inventory (
        guild_id TEXT NOT NULL,
        user_id  TEXT NOT NULL,
        item_id  INTEGER NOT NULL REFERENCES shop_items (id) ON DELETE CASCADE,
        quantity INTEGER NOT NULL DEFAULT 1,
        PRIMARY KEY (guild_id, user_id, item_id)
    );

    CREATE TABLE transactions (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id   TEXT NOT NULL,
        user_id    TEXT NOT NULL,
        amount     INTEGER NOT NULL,
        reason     TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX idx_tx_user ON transactions (guild_id, user_id, id DESC);
