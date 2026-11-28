CREATE TABLE tickets (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id   TEXT NOT NULL,
        channel_id TEXT,
        user_id    TEXT NOT NULL,
        subject    TEXT NOT NULL DEFAULT '',
        status     TEXT NOT NULL DEFAULT 'open',
        claimed_by TEXT,
        created_at INTEGER NOT NULL,
        closed_at  INTEGER,
        closed_by  TEXT
    );
    CREATE INDEX idx_tickets_user ON tickets (guild_id, user_id, status);

    CREATE TABLE ticket_messages (
        id        INTEGER PRIMARY KEY AUTOINCREMENT,
        ticket_id INTEGER NOT NULL REFERENCES tickets (id) ON DELETE CASCADE,
        author_id TEXT NOT NULL,
        content   TEXT NOT NULL,
        sent_at   INTEGER NOT NULL
    );

    CREATE TABLE verifications (
        guild_id   TEXT NOT NULL,
        user_id    TEXT NOT NULL,
        question   TEXT NOT NULL,
        answer     TEXT NOT NULL,
        attempts   INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (guild_id, user_id)
    );

    CREATE TABLE role_menus (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id   TEXT NOT NULL,
        channel_id TEXT NOT NULL,
        message_id TEXT NOT NULL,
        title      TEXT NOT NULL,
        UNIQUE (message_id)
    );

    CREATE TABLE role_menu_options (
        menu_id INTEGER NOT NULL REFERENCES role_menus (id) ON DELETE CASCADE,
        emoji   TEXT NOT NULL,
        role_id TEXT NOT NULL,
        label   TEXT NOT NULL DEFAULT '',
        PRIMARY KEY (menu_id, emoji)
    );

    CREATE TABLE giveaways (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id   TEXT NOT NULL,
        channel_id TEXT NOT NULL,
        message_id TEXT,
        host_id    TEXT NOT NULL,
        prize      TEXT NOT NULL,
        winners    INTEGER NOT NULL DEFAULT 1,
        ends_at    INTEGER NOT NULL,
        ended      INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX idx_giveaways_open ON giveaways (ended, ends_at);

    CREATE TABLE giveaway_entries (
        giveaway_id INTEGER NOT NULL REFERENCES giveaways (id) ON DELETE CASCADE,
        user_id     TEXT NOT NULL,
        PRIMARY KEY (giveaway_id, user_id)
    );

    CREATE TABLE game_stats (
        guild_id TEXT NOT NULL,
        user_id  TEXT NOT NULL,
        game     TEXT NOT NULL,
        played   INTEGER NOT NULL DEFAULT 0,
        won      INTEGER NOT NULL DEFAULT 0,
        drawn    INTEGER NOT NULL DEFAULT 0,
        score    INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (guild_id, user_id, game)
    );

    CREATE TABLE activity (
        guild_id   TEXT NOT NULL,
        day        TEXT NOT NULL,
        channel_id TEXT NOT NULL,
        messages   INTEGER NOT NULL DEFAULT 0,
        joins      INTEGER NOT NULL DEFAULT 0,
        leaves     INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (guild_id, day, channel_id)
    );
