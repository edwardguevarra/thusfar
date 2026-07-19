//! The local SQLite store — the single point all three subsystems couple through
//! (BUILD_SPEC §5). The process watcher, the manual "log a session" button, and
//! the recap views all read/write exclusively via this API; they never call each
//! other. Phase 1 implements the store and the shared write path; the watcher and
//! capture UI that sit on top of it arrive in later phases.

pub mod models;
pub mod schema;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row};

use models::{
    CaptureState, Game, GameSource, NewGame, Note, NoteInput, Session, SessionStatus,
};

/// Errors surfaced by the store. Kept small; converted to strings at the Tauri
/// command boundary so the frontend gets a clean message.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Message(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// The store. A single connection guarded by a mutex is more than enough for a
/// 5-second-poll background app, and keeps WAL semantics simple.
pub struct Db {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl Db {
    /// Open (creating if needed) the database at `path` and run migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| StoreError::Message(format!("create data dir: {e}")))?;
        }
        let conn = Connection::open(&path)?;
        schema::migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path,
        })
    }

    /// The on-disk location of the database file (shown in the UI for Phase 1).
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A poisoned mutex means a previous op panicked mid-write; recover the
        // guard rather than cascading the panic — the DB itself is consistent
        // thanks to per-statement transactions.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // -----------------------------------------------------------------------
    // Games
    // -----------------------------------------------------------------------

    /// Insert a game. For Steam games this is an upsert on `steam_app_id` so a
    /// library refresh is idempotent (§7 — "build/refresh"); manual games always
    /// insert. Returns the row id.
    pub fn upsert_game(&self, g: &NewGame) -> Result<i64> {
        let conn = self.lock();
        let exe_json = serde_json::to_string(&g.exe_names)?;
        let now = Utc::now().to_rfc3339();

        if let Some(app_id) = g.steam_app_id {
            // Refresh mutable fields, keep the original created_at and id.
            conn.execute(
                "INSERT INTO games
                    (steam_app_id, igdb_id, name, install_path, art_path,
                     source, exe_names, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(steam_app_id) DO UPDATE SET
                     name         = excluded.name,
                     install_path = excluded.install_path,
                     exe_names    = excluded.exe_names,
                     -- don't clobber enrichment (igdb/art) with nulls on refresh
                     igdb_id      = COALESCE(games.igdb_id, excluded.igdb_id),
                     art_path     = COALESCE(games.art_path, excluded.art_path)",
                rusqlite::params![
                    app_id,
                    g.igdb_id,
                    g.name,
                    g.install_path,
                    g.art_path,
                    g.source.as_str(),
                    exe_json,
                    now,
                ],
            )?;
            let id: i64 = conn.query_row(
                "SELECT id FROM games WHERE steam_app_id = ?1",
                [app_id],
                |r| r.get(0),
            )?;
            Ok(id)
        } else {
            conn.execute(
                "INSERT INTO games
                    (steam_app_id, igdb_id, name, install_path, art_path,
                     source, exe_names, created_at)
                 VALUES (NULL, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    g.igdb_id,
                    g.name,
                    g.install_path,
                    g.art_path,
                    g.source.as_str(),
                    exe_json,
                    now,
                ],
            )?;
            Ok(conn.last_insert_rowid())
        }
    }

    /// All games, most-recently-played first, then newest (§12 ordering).
    pub fn list_games(&self) -> Result<Vec<Game>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT g.id, g.steam_app_id, g.igdb_id, g.name, g.install_path,
                    g.art_path, g.source, g.exe_names, g.created_at
             FROM games g
             LEFT JOIN (
                 SELECT game_id, MAX(started_at) AS last_played
                 FROM sessions GROUP BY game_id
             ) s ON s.game_id = g.id
             ORDER BY s.last_played DESC NULLS LAST, g.created_at DESC",
        )?;
        let rows = stmt
            .query_map([], row_to_game)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_game(&self, id: i64) -> Result<Option<Game>> {
        let conn = self.lock();
        let g = conn
            .query_row(
                "SELECT id, steam_app_id, igdb_id, name, install_path, art_path,
                        source, exe_names, created_at
                 FROM games WHERE id = ?1",
                [id],
                row_to_game,
            )
            .optional()?;
        Ok(g)
    }

    // -----------------------------------------------------------------------
    // Sessions
    // -----------------------------------------------------------------------

    /// Open an in-progress session and persist it immediately (§9 crash recovery:
    /// in-progress state must be on disk from the start, not just in memory).
    pub fn start_session(&self, game_id: i64, started_at: DateTime<Utc>) -> Result<i64> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO sessions
                (game_id, started_at, ended_at, playtime_delta, status, capture_state)
             VALUES (?1, ?2, NULL, NULL, ?3, ?4)",
            rusqlite::params![
                game_id,
                started_at.to_rfc3339(),
                SessionStatus::InProgress,
                CaptureState::Pending,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Close a session: set ended_at, playtime, mark completed, and record whether
    /// it qualifies for a prompt. `capture_state` is chosen by the caller (the
    /// watcher passes `NotPrompted` for sub-threshold sessions §8; the capture
    /// flow later moves it to `pending`/`skipped`/`captured`).
    pub fn complete_session(
        &self,
        session_id: i64,
        ended_at: DateTime<Utc>,
        playtime_delta_minutes: Option<i64>,
        capture_state: CaptureState,
    ) -> Result<()> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE sessions
                SET ended_at = ?2, playtime_delta = ?3,
                    status = ?4, capture_state = ?5
              WHERE id = ?1",
            rusqlite::params![
                session_id,
                ended_at.to_rfc3339(),
                playtime_delta_minutes,
                SessionStatus::Completed,
                capture_state,
            ],
        )?;
        if n == 0 {
            return Err(StoreError::Message(format!(
                "no session with id {session_id}"
            )));
        }
        Ok(())
    }

    /// Update only a session's capture state — used by the capture flow to move a
    /// `pending` session to `skipped`/`captured` without touching its timing.
    pub fn set_capture_state(&self, session_id: i64, state: CaptureState) -> Result<()> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE sessions SET capture_state = ?2 WHERE id = ?1",
            rusqlite::params![session_id, state],
        )?;
        if n == 0 {
            return Err(StoreError::Message(format!("no session with id {session_id}")));
        }
        Ok(())
    }

    /// Total recorded playtime for a game, in minutes (recap view, §11).
    pub fn total_playtime_minutes(&self, game_id: i64) -> Result<i64> {
        let conn = self.lock();
        let total: i64 = conn.query_row(
            "SELECT COALESCE(SUM(playtime_delta), 0) FROM sessions WHERE game_id = ?1",
            [game_id],
            |r| r.get(0),
        )?;
        Ok(total)
    }

    /// Look up a game row by its Steam app id (watcher → game_id resolution).
    pub fn game_by_steam_app_id(&self, app_id: i64) -> Result<Option<Game>> {
        let conn = self.lock();
        let g = conn
            .query_row(
                "SELECT id, steam_app_id, igdb_id, name, install_path, art_path,
                        source, exe_names, created_at
                 FROM games WHERE steam_app_id = ?1",
                [app_id],
                row_to_game,
            )
            .optional()?;
        Ok(g)
    }

    /// Set enrichment fields (IGDB id and/or local art path) for a game (§13).
    /// Only overwrites a column when a value is provided.
    pub fn set_enrichment(
        &self,
        game_id: i64,
        igdb_id: Option<i64>,
        art_path: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "UPDATE games
                SET igdb_id  = COALESCE(?2, igdb_id),
                    art_path = COALESCE(?3, art_path)
              WHERE id = ?1",
            rusqlite::params![game_id, igdb_id, art_path],
        )?;
        Ok(())
    }

    /// Games still missing cover art — the work list for IGDB enrichment (§13).
    pub fn games_missing_art(&self) -> Result<Vec<Game>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, steam_app_id, igdb_id, name, install_path, art_path,
                    source, exe_names, created_at
             FROM games WHERE art_path IS NULL
             ORDER BY created_at DESC",
        )?;
        let rows = stmt
            .query_map([], row_to_game)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// One-shot manual log (§5, §12): create a completed session and, if the user
    /// authored anything, its note — the shared write path the manual button and
    /// the watcher's capture flow both funnel through. Returns the session id.
    pub fn log_manual_session(
        &self,
        game_id: i64,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
        playtime_delta_minutes: Option<i64>,
        note: &NoteInput,
    ) -> Result<i64> {
        let capture_state = if note.is_authored() {
            CaptureState::Captured
        } else {
            CaptureState::Skipped
        };

        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO sessions
                (game_id, started_at, ended_at, playtime_delta, status, capture_state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                game_id,
                started_at.to_rfc3339(),
                ended_at.to_rfc3339(),
                playtime_delta_minutes,
                SessionStatus::Completed,
                capture_state,
            ],
        )?;
        let session_id = tx.last_insert_rowid();

        if note.is_authored() {
            insert_note_tx(&tx, session_id, note)?;
        }
        tx.commit()?;
        Ok(session_id)
    }

    /// Sessions for a game, newest first — powers the recap history list (§11).
    pub fn sessions_for_game(&self, game_id: i64) -> Result<Vec<Session>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, game_id, started_at, ended_at, playtime_delta,
                    status, capture_state
             FROM sessions WHERE game_id = ?1
             ORDER BY started_at DESC",
        )?;
        let rows = stmt
            .query_map([game_id], row_to_session)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// In-progress sessions whose app died without a clean exit — the launch-time
    /// crash-recovery query (§9). Phase 1 exposes it; the late-recap prompt that
    /// consumes it is built in a later phase.
    pub fn orphaned_in_progress(&self) -> Result<Vec<Session>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, game_id, started_at, ended_at, playtime_delta,
                    status, capture_state
             FROM sessions WHERE status = 'in_progress'
             ORDER BY started_at ASC",
        )?;
        let rows = stmt
            .query_map([], row_to_session)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    // -----------------------------------------------------------------------
    // Notes
    // -----------------------------------------------------------------------

    /// Attach (or replace) the note for a session. Empty tiers are stored as NULL.
    pub fn set_note(&self, session_id: i64, note: &NoteInput) -> Result<i64> {
        let conn = self.lock();
        // One note per session in practice; clear any prior one first.
        conn.execute("DELETE FROM notes WHERE session_id = ?1", [session_id])?;
        insert_note_tx(&conn, session_id, note)?;
        Ok(conn.last_insert_rowid())
    }

    /// The note attached to a single session, if any.
    pub fn note_for_session(&self, session_id: i64) -> Result<Option<Note>> {
        let conn = self.lock();
        let n = conn
            .query_row(
                "SELECT id, session_id, where_am_i, whats_next, dont_forget,
                        one_line, created_at
                 FROM notes WHERE session_id = ?1
                 ORDER BY created_at DESC LIMIT 1",
                [session_id],
                row_to_note,
            )
            .optional()?;
        Ok(n)
    }

    /// The most recent note for a game — the hero content of the recap view (§11).
    pub fn latest_note_for_game(&self, game_id: i64) -> Result<Option<Note>> {
        let conn = self.lock();
        let n = conn
            .query_row(
                "SELECT n.id, n.session_id, n.where_am_i, n.whats_next,
                        n.dont_forget, n.one_line, n.created_at
                 FROM notes n
                 JOIN sessions s ON s.id = n.session_id
                 WHERE s.game_id = ?1
                 ORDER BY n.created_at DESC
                 LIMIT 1",
                [game_id],
                row_to_note,
            )
            .optional()?;
        Ok(n)
    }

    // -----------------------------------------------------------------------
    // Misc / health
    // -----------------------------------------------------------------------

    /// Table row counts — used by the Phase 1 UI to prove the store round-trips.
    pub fn counts(&self) -> Result<(i64, i64, i64)> {
        let conn = self.lock();
        let games: i64 = conn.query_row("SELECT COUNT(*) FROM games", [], |r| r.get(0))?;
        let sessions: i64 =
            conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
        let notes: i64 = conn.query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))?;
        Ok((games, sessions, notes))
    }
}

// ---------------------------------------------------------------------------
// Row mappers & helpers
// ---------------------------------------------------------------------------

fn parse_utc(s: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))
}

fn row_to_game(row: &Row<'_>) -> rusqlite::Result<Game> {
    let exe_names_json: String = row.get("exe_names")?;
    let exe_names: Vec<String> = serde_json::from_str(&exe_names_json).unwrap_or_default();
    let created: String = row.get("created_at")?;
    Ok(Game {
        id: row.get("id")?,
        steam_app_id: row.get("steam_app_id")?,
        igdb_id: row.get("igdb_id")?,
        name: row.get("name")?,
        install_path: row.get("install_path")?,
        art_path: row.get("art_path")?,
        source: row.get::<_, GameSource>("source")?,
        exe_names,
        created_at: parse_utc(&created)?,
    })
}

fn row_to_session(row: &Row<'_>) -> rusqlite::Result<Session> {
    let started: String = row.get("started_at")?;
    let ended: Option<String> = row.get("ended_at")?;
    Ok(Session {
        id: row.get("id")?,
        game_id: row.get("game_id")?,
        started_at: parse_utc(&started)?,
        ended_at: match ended {
            Some(s) => Some(parse_utc(&s)?),
            None => None,
        },
        playtime_delta: row.get("playtime_delta")?,
        status: row.get::<_, SessionStatus>("status")?,
        capture_state: row.get::<_, CaptureState>("capture_state")?,
    })
}

fn row_to_note(row: &Row<'_>) -> rusqlite::Result<Note> {
    let created: String = row.get("created_at")?;
    Ok(Note {
        id: row.get("id")?,
        session_id: row.get("session_id")?,
        where_am_i: row.get("where_am_i")?,
        whats_next: row.get("whats_next")?,
        dont_forget: row.get("dont_forget")?,
        one_line: row.get("one_line")?,
        created_at: parse_utc(&created)?,
    })
}

/// Normalise blank strings to NULL, then insert. Works on any `Connection`-like
/// (plain connection or an open transaction).
fn insert_note_tx(conn: &Connection, session_id: i64, note: &NoteInput) -> rusqlite::Result<()> {
    let clean = |o: &Option<String>| -> Option<String> {
        o.as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    conn.execute(
        "INSERT INTO notes
            (session_id, where_am_i, whats_next, dont_forget, one_line, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            session_id,
            clean(&note.where_am_i),
            clean(&note.whats_next),
            clean(&note.dont_forget),
            clean(&note.one_line),
            Utc::now().to_rfc3339(),
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests — exercise the model end to end without Tauri. Run with `cargo test`.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> Db {
        // A file DB in a temp dir keeps the open() code path identical to prod.
        // Tests run in parallel, so each needs its OWN path — a per-call counter
        // (plus pid) guarantees no two tests share a database.
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("thusfar-test-{}-{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        Db::open(dir.join("t.db")).unwrap()
    }

    #[test]
    fn migrates_and_counts_empty() {
        let db = mem_db();
        assert_eq!(db.counts().unwrap(), (0, 0, 0));
    }

    #[test]
    fn steam_upsert_is_idempotent() {
        let db = mem_db();
        let g = NewGame {
            steam_app_id: Some(220),
            name: "Half-Life 2".into(),
            source: GameSource::Steam,
            exe_names: vec!["hl2.exe".into()],
            ..Default::default()
        };
        let id1 = db.upsert_game(&g).unwrap();
        let id2 = db.upsert_game(&g).unwrap();
        assert_eq!(id1, id2, "same app id must not create a second row");
        assert_eq!(db.counts().unwrap().0, 1);
    }

    #[test]
    fn manual_session_with_note_marks_captured() {
        let db = mem_db();
        let gid = db
            .upsert_game(&NewGame {
                name: "Emulated RPG".into(),
                source: GameSource::Manual,
                ..Default::default()
            })
            .unwrap();
        let start = Utc::now();
        let sid = db
            .log_manual_session(
                gid,
                start,
                start,
                Some(42),
                &NoteInput {
                    where_am_i: Some("In the sunken temple".into()),
                    whats_next: Some("Find the third key".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let note = db.latest_note_for_game(gid).unwrap().unwrap();
        assert_eq!(note.session_id, sid);
        assert_eq!(db.sessions_for_game(gid).unwrap()[0].capture_state, CaptureState::Captured);
    }

    #[test]
    fn crash_recovery_finds_in_progress() {
        let db = mem_db();
        let gid = db
            .upsert_game(&NewGame { name: "X".into(), ..Default::default() })
            .unwrap();
        db.start_session(gid, Utc::now()).unwrap();
        assert_eq!(db.orphaned_in_progress().unwrap().len(), 1);
    }

    #[test]
    fn capture_flow_updates_state_and_note() {
        let db = mem_db();
        let gid = db
            .upsert_game(&NewGame { name: "Y".into(), ..Default::default() })
            .unwrap();
        let start = Utc::now();
        let sid = db.start_session(gid, start).unwrap();
        // Watcher completes it as pending (qualifying exit).
        db.complete_session(sid, start, Some(30), CaptureState::Pending).unwrap();
        // Capture flow: author a note, mark captured.
        db.set_note(sid, &NoteInput { where_am_i: Some("boss door".into()), ..Default::default() })
            .unwrap();
        db.set_capture_state(sid, CaptureState::Captured).unwrap();

        let note = db.note_for_session(sid).unwrap().unwrap();
        assert_eq!(note.where_am_i.as_deref(), Some("boss door"));
        assert_eq!(db.sessions_for_game(gid).unwrap()[0].capture_state, CaptureState::Captured);
        assert_eq!(db.total_playtime_minutes(gid).unwrap(), 30);
    }

    #[test]
    fn enrichment_and_missing_art_worklist() {
        let db = mem_db();
        let gid = db
            .upsert_game(&NewGame {
                steam_app_id: Some(400),
                name: "Portal".into(),
                source: GameSource::Steam,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(db.games_missing_art().unwrap().len(), 1);
        assert!(db.game_by_steam_app_id(400).unwrap().is_some());

        db.set_enrichment(gid, Some(7509), Some("C:/art/400.jpg")).unwrap();
        assert!(db.games_missing_art().unwrap().is_empty(), "art set → off the worklist");
        let g = db.get_game(gid).unwrap().unwrap();
        assert_eq!(g.igdb_id, Some(7509));
        assert_eq!(g.art_path.as_deref(), Some("C:/art/400.jpg"));

        // A refresh (upsert) must NOT wipe enrichment.
        db.upsert_game(&NewGame {
            steam_app_id: Some(400),
            name: "Portal".into(),
            source: GameSource::Steam,
            ..Default::default()
        })
        .unwrap();
        let g = db.get_game(gid).unwrap().unwrap();
        assert_eq!(g.art_path.as_deref(), Some("C:/art/400.jpg"), "upsert preserved art");
    }
}
