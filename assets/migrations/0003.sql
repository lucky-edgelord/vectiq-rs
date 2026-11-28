CREATE TABLE onboarding (
        guild_id     TEXT NOT NULL,
        user_id      TEXT NOT NULL,
        started_at   INTEGER NOT NULL,
        verified_at  INTEGER,
        picked_at    INTEGER,
        completed_at INTEGER,
        PRIMARY KEY (guild_id, user_id)
    );
