//! Schema definition and a tiny forward-only migration runner keyed on SQLite's
//! `user_version` pragma. Each migration bumps the version by one; adding a
//! Phase-2 column later means appending a new `&str` to `MIGRATIONS` — existing
//! databases upgrade in place without data loss.

use rusqlite::Connection;

/// Ordered migrations. Index + 1 is the schema version a migration produces.
/// NEVER edit an existing entry once shipped — only append.
const MIGRATIONS: &[&str] = &[
    // v1 — initial schema (BUILD_SPEC §6).
    r#"
    CREATE TABLE games (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        steam_app_id INTEGER,                       -- null for manual/non-Steam
        igdb_id      INTEGER,                        -- filled in async by enrichment
        name         TEXT    NOT NULL,
        install_path TEXT,
        art_path     TEXT,                           -- local cached cover image
        source       TEXT    NOT NULL CHECK (source IN ('steam','manual')),
        exe_names    TEXT    NOT NULL DEFAULT '[]',  -- JSON array of exe name(s)
        created_at   TEXT    NOT NULL                -- ISO-8601 UTC
    );

    -- A Steam app maps to exactly one game row. SQLite treats NULLs as distinct
    -- in a UNIQUE index, so multiple manual games (null app id) coexist freely;
    -- a plain (non-partial) index is used so it can serve as an ON CONFLICT target
    -- for the library-refresh upsert.
    CREATE UNIQUE INDEX idx_games_steam_app_id ON games (steam_app_id);

    CREATE TABLE sessions (
        id             INTEGER PRIMARY KEY AUTOINCREMENT,
        game_id        INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
        started_at     TEXT    NOT NULL,             -- ISO-8601 UTC
        ended_at       TEXT,                          -- null == in progress (§9)
        playtime_delta INTEGER,                        -- minutes; null until ended
        status         TEXT    NOT NULL
                       CHECK (status IN ('in_progress','completed')),
        capture_state  TEXT    NOT NULL
                       CHECK (capture_state IN
                              ('pending','skipped','captured','not_prompted'))
    );

    CREATE INDEX idx_sessions_game_id   ON sessions (game_id);
    CREATE INDEX idx_sessions_status    ON sessions (status);
    -- Fast lookup of orphaned in-progress sessions on launch (§9).
    CREATE INDEX idx_sessions_in_progress
        ON sessions (status) WHERE status = 'in_progress';

    CREATE TABLE notes (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        session_id  INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        where_am_i  TEXT,
        whats_next  TEXT,
        dont_forget TEXT,
        one_line    TEXT,
        created_at  TEXT    NOT NULL
    );

    CREATE INDEX idx_notes_session_id ON notes (session_id);
    "#,
];

/// Apply any migrations newer than the DB's current `user_version`. Runs inside a
/// transaction per migration so a failure leaves the version untouched.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    // Foreign keys are per-connection in SQLite and default OFF — turn them on so
    // the ON DELETE CASCADE relationships above are actually enforced. WAL is set
    // via execute_batch because `PRAGMA journal_mode=WAL` returns a row, which
    // `pragma_update` (which calls execute) would reject.
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;

    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let target = MIGRATIONS.len() as i64;

    for version in current..target {
        let sql = MIGRATIONS[version as usize];
        conn.execute_batch(&format!("BEGIN; {sql} COMMIT;"))
            .map_err(|e| {
                // Best-effort rollback; the outer error is what matters.
                let _ = conn.execute_batch("ROLLBACK;");
                e
            })?;
        // user_version can't be parameterised — it's set via pragma text.
        conn.pragma_update(None, "user_version", version + 1)?;
    }

    Ok(())
}
