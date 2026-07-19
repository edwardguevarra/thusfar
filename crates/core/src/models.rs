//! Data model — a faithful mapping of BUILD_SPEC §6.
//!
//! Three core tables: `games`, `sessions`, `notes`. Notes hang off sessions so a
//! session with a skipped or un-prompted capture still exists as a row with
//! auto-context and null notes (§6). All timestamps are UTC (§6).

use chrono::{DateTime, Utc};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Enums. Stored as lowercase text so the DB is human-readable and stable across
// schema changes; parsed defensively on the way back in.
// ---------------------------------------------------------------------------

/// Where a game record came from. `steam` for auto-discovered library entries,
/// `manual` for console / emulator / non-Steam games added by hand (§12, §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameSource {
    Steam,
    Manual,
}

impl GameSource {
    pub fn as_str(self) -> &'static str {
        match self {
            GameSource::Steam => "steam",
            GameSource::Manual => "manual",
        }
    }
}

/// Lifecycle of a session. `in_progress` rows are persisted at session start so a
/// crash/force-shutdown can be recovered on next launch (§9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    InProgress,
    Completed,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionStatus::InProgress => "in_progress",
            SessionStatus::Completed => "completed",
        }
    }
}

/// Whether/how the capture prompt was answered for a session (§10).
/// - `pending`      — session ended, prompt is queued/awaiting the user.
/// - `skipped`      — user dismissed; auto-context still recorded.
/// - `captured`     — user authored one-line or structured notes.
/// - `not_prompted` — sub-threshold (<10 min) session, logged but never prompted (§8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    Pending,
    Skipped,
    Captured,
    NotPrompted,
}

impl CaptureState {
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureState::Pending => "pending",
            CaptureState::Skipped => "skipped",
            CaptureState::Captured => "captured",
            CaptureState::NotPrompted => "not_prompted",
        }
    }
}

// Macro to wire up rusqlite ToSql/FromSql for the string-backed enums above.
macro_rules! text_enum_sql {
    ($t:ty, $($variant:path => $s:literal),+ $(,)?) => {
        impl ToSql for $t {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(ToSqlOutput::from(self.as_str()))
            }
        }
        impl FromSql for $t {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                let s = value.as_str()?;
                match s {
                    $($s => Ok($variant),)+
                    other => Err(FromSqlError::Other(
                        format!("invalid {} value: {other:?}", stringify!($t)).into(),
                    )),
                }
            }
        }
    };
}

text_enum_sql!(GameSource, GameSource::Steam => "steam", GameSource::Manual => "manual");
text_enum_sql!(SessionStatus,
    SessionStatus::InProgress => "in_progress",
    SessionStatus::Completed  => "completed");
text_enum_sql!(CaptureState,
    CaptureState::Pending     => "pending",
    CaptureState::Skipped     => "skipped",
    CaptureState::Captured    => "captured",
    CaptureState::NotPrompted => "not_prompted");

// ---------------------------------------------------------------------------
// Row structs
// ---------------------------------------------------------------------------

/// A tracked game. `steam_app_id` is the primary robustness identifier for
/// process matching (§8); `exe_names` is a supporting hint, stored as a JSON
/// array because a game may have multiple executables (§6).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Game {
    pub id: i64,
    pub steam_app_id: Option<i64>,
    pub igdb_id: Option<i64>,
    pub name: String,
    pub install_path: Option<String>,
    pub art_path: Option<String>,
    pub source: GameSource,
    /// The executable name(s) used for process matching. May be empty.
    pub exe_names: Vec<String>,
    pub created_at: DateTime<Utc>,
}

/// A play session. `ended_at == None` together with `status == InProgress` means
/// the session is live (or was live when the app died — see crash recovery §9).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: i64,
    pub game_id: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// Minutes. Derived from Steam's own counter where possible, wall-clock as a
    /// fallback (§9). Nullable until the session ends.
    pub playtime_delta: Option<i64>,
    pub status: SessionStatus,
    pub capture_state: CaptureState,
}

/// The self-authored recap — the hero of the whole product (§2). Any field may be
/// null: a skipped/un-prompted session still owns a row via its session, and the
/// one-line tier populates only `one_line` (§6, §10).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: i64,
    pub session_id: i64,
    pub where_am_i: Option<String>,
    pub whats_next: Option<String>,
    pub dont_forget: Option<String>,
    pub one_line: Option<String>,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Input payloads (used by the store API and Tauri commands)
// ---------------------------------------------------------------------------

/// Fields needed to create a game row. Everything Steam-specific is optional so
/// the same path serves manual adds (§5 — one write path for both).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NewGame {
    pub steam_app_id: Option<i64>,
    pub igdb_id: Option<i64>,
    pub name: String,
    pub install_path: Option<String>,
    pub art_path: Option<String>,
    pub source: GameSource,
    #[serde(default)]
    pub exe_names: Vec<String>,
}

impl Default for GameSource {
    fn default() -> Self {
        GameSource::Manual
    }
}

/// The three structured fields plus the one-line alternative (§10). Empty strings
/// are normalised to `None` by the store so blank tiers don't create noise.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NoteInput {
    pub where_am_i: Option<String>,
    pub whats_next: Option<String>,
    pub dont_forget: Option<String>,
    pub one_line: Option<String>,
}

impl NoteInput {
    /// True when the user actually authored something (any tier). Used to decide
    /// `capture_state` = captured vs skipped.
    pub fn is_authored(&self) -> bool {
        [
            &self.where_am_i,
            &self.whats_next,
            &self.dont_forget,
            &self.one_line,
        ]
        .into_iter()
        .flatten()
        .any(|s| !s.trim().is_empty())
    }
}
