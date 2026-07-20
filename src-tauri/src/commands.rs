//! Tauri command surface for Phase 1. These are deliberately thin: they validate
//! input, call the store, and map errors to strings. They exist so the static
//! frontend can prove the store round-trips (health, list, manual add, manual
//! log). Richer commands (recap view, library enrichment) arrive with their
//! phases.

use chrono::Utc;
use serde::Serialize;
use tauri::{Manager, State};

use crate::AppState;
use thusfar_core::models::{Game, GameSource, NewGame, Note, NoteInput, Session};

/// Convert any store error to a plain string for the webview boundary.
fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

#[derive(Serialize)]
pub struct Health {
    pub db_path: String,
    pub games: i64,
    pub sessions: i64,
    pub notes: i64,
    pub watching: bool,
}

/// Basic store + app health, shown on the Phase 1 home screen.
#[tauri::command]
pub fn db_health(state: State<'_, AppState>) -> std::result::Result<Health, String> {
    let (games, sessions, notes) = state.db.counts().map_err(e)?;
    Ok(Health {
        db_path: state.db.path().display().to_string(),
        games,
        sessions,
        notes,
        watching: state.watching(),
    })
}

#[tauri::command]
pub fn list_games(state: State<'_, AppState>) -> std::result::Result<Vec<Game>, String> {
    state.db.list_games().map_err(e)
}

/// Manually add a game not found via Steam (§12). Name is required; everything
/// else is optional and defaults to a manual-source record.
#[tauri::command]
pub fn add_manual_game(
    state: State<'_, AppState>,
    name: String,
    exe_names: Option<Vec<String>>,
) -> std::result::Result<i64, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("game name is required".into());
    }
    state
        .db
        .upsert_game(&NewGame {
            name: name.to_string(),
            source: GameSource::Manual,
            exe_names: exe_names.unwrap_or_default(),
            ..Default::default()
        })
        .map_err(e)
}

/// Manually log a completed session for a game (§12 "Log a session"). Duration is
/// in minutes; the optional note carries any of the capture tiers.
#[tauri::command]
pub fn log_session(
    state: State<'_, AppState>,
    game_id: i64,
    minutes: i64,
    note: Option<NoteInput>,
) -> std::result::Result<i64, String> {
    if minutes < 0 {
        return Err("minutes cannot be negative".into());
    }
    let now = Utc::now();
    let started = now - chrono::Duration::minutes(minutes);
    let note = note.unwrap_or_default();
    state
        .db
        .log_manual_session(game_id, started, now, Some(minutes), &note)
        .map_err(e)
}

/// Prior sessions for a game — the recap history list (§11). Phase 1 returns the
/// raw rows; the styled recap view is a later phase.
#[tauri::command]
pub fn sessions_for_game(
    state: State<'_, AppState>,
    game_id: i64,
) -> std::result::Result<Vec<Session>, String> {
    state.db.sessions_for_game(game_id).map_err(e)
}

/// The latest recap note for a game (§11 hero content).
#[tauri::command]
pub fn latest_note(
    state: State<'_, AppState>,
    game_id: i64,
) -> std::result::Result<Option<Note>, String> {
    state.db.latest_note_for_game(game_id).map_err(e)
}

/// A session paired with its note — a row in the recap history (§11).
#[derive(Serialize)]
pub struct SessionWithNote {
    #[serde(flatten)]
    pub session: Session,
    pub note: Option<Note>,
}

/// Everything the recap / "get back in" view needs in one call (§11): the game,
/// total playtime, and the full session history with each session's notes,
/// newest first. The most recent captured note is the hero (§2).
#[derive(Serialize)]
pub struct GameDetail {
    pub game: Game,
    pub total_minutes: i64,
    pub last_played: Option<String>,
    pub sessions: Vec<SessionWithNote>,
    pub latest_note: Option<Note>,
}

#[tauri::command]
pub fn game_detail(
    state: State<'_, AppState>,
    game_id: i64,
) -> std::result::Result<GameDetail, String> {
    let game = state
        .db
        .get_game(game_id)
        .map_err(e)?
        .ok_or_else(|| format!("no game with id {game_id}"))?;
    let total_minutes = state.db.total_playtime_minutes(game_id).map_err(e)?;
    let sessions = state.db.sessions_for_game(game_id).map_err(e)?;
    let last_played = sessions.first().map(|s| s.started_at.to_rfc3339());

    let sessions_with_notes = sessions
        .into_iter()
        .map(|s| {
            let note = state.db.note_for_session(s.id).map_err(e)?;
            Ok(SessionWithNote { session: s, note })
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;

    let latest_note = state.db.latest_note_for_game(game_id).map_err(e)?;

    Ok(GameDetail {
        game,
        total_minutes,
        last_played,
        sessions: sessions_with_notes,
        latest_note,
    })
}

/// Toggle the (Phase-1 stub) watcher flag. The real process watcher is Phase 3;
/// this wires the tray/UI control so pause/resume is real once it lands.
#[tauri::command]
pub fn set_watching(
    state: State<'_, AppState>,
    on: bool,
) -> std::result::Result<bool, String> {
    state.set_watching(on);
    Ok(state.watching())
}

/// Re-read the local Steam library and upsert discovered games (§7). Runs the
/// blocking disk scan off the UI thread so the window never stalls.
#[tauri::command]
pub async fn refresh_steam_library(
    app: tauri::AppHandle,
) -> std::result::Result<crate::steam_sync::RefreshOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::steam_sync::refresh(&state.db)
    })
    .await
    .map_err(|e| format!("steam refresh task failed: {e}"))
}

// ---------------------------------------------------------------------------
// IGDB cover-art settings (§13) — the in-app setup flow
// ---------------------------------------------------------------------------

/// State of cover-art enrichment, for the settings UI.
#[derive(Serialize)]
pub struct IgdbStatus {
    /// Whether usable credentials are present (env or config).
    pub configured: bool,
    /// Whether the credentials come from environment variables (read-only in UI).
    pub from_env: bool,
    /// A masked hint of the configured client id (e.g. `abcd…yz`).
    pub client_id_hint: Option<String>,
    pub games_total: i64,
    pub games_with_art: i64,
}

fn build_status(app: &tauri::AppHandle, state: &AppState) -> std::result::Result<IgdbStatus, String> {
    let games = state.db.list_games().map_err(e)?;
    let with_art = games.iter().filter(|g| g.art_path.is_some()).count() as i64;
    let from_env = std::env::var("TWITCH_CLIENT_ID").is_ok()
        && std::env::var("TWITCH_CLIENT_SECRET").is_ok();
    Ok(IgdbStatus {
        configured: crate::config::credentials(app).is_some(),
        from_env,
        client_id_hint: crate::config::client_id_hint(app),
        games_total: games.len() as i64,
        games_with_art: with_art,
    })
}

#[tauri::command]
pub fn igdb_status(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> std::result::Result<IgdbStatus, String> {
    build_status(&app, &state)
}

/// Validate and save Twitch/IGDB credentials, then kick off enrichment in the
/// background. Validation actually calls IGDB's token endpoint so the user gets
/// real "Connected ✓ / that didn't work" feedback rather than silent failure.
#[tauri::command]
pub async fn save_igdb_credentials(
    app: tauri::AppHandle,
    client_id: String,
    client_secret: String,
) -> std::result::Result<IgdbStatus, String> {
    let client_id = client_id.trim().to_string();
    let client_secret = client_secret.trim().to_string();
    if client_id.is_empty() || client_secret.is_empty() {
        return Err("Both Client ID and Client Secret are required.".into());
    }

    // Verify the credentials work before persisting (blocking HTTP off-thread).
    let creds = thusfar_enrich::Credentials {
        client_id: client_id.clone(),
        client_secret: client_secret.clone(),
    };
    let check = tauri::async_runtime::spawn_blocking(move || thusfar_enrich::fetch_token(&creds))
        .await
        .map_err(|e| format!("validation task failed: {e}"))?;
    if let Err(msg) = check {
        return Err(format!(
            "Couldn't connect to IGDB. Double-check the Client ID and Secret. ({msg})"
        ));
    }

    crate::config::save(
        &app,
        &crate::config::Config {
            twitch_client_id: client_id,
            twitch_client_secret: client_secret,
        },
    )?;

    // Start filling in art immediately, off the UI thread.
    let bg = app.clone();
    std::thread::spawn(move || {
        crate::enrich::enrich_missing(&bg);
    });

    let state = app.state::<AppState>();
    build_status(&app, &state)
}

/// Trigger an enrichment pass now (e.g. the "Refresh art" button). Returns how
/// many covers were fetched.
#[tauri::command]
pub async fn enrich_now(app: tauri::AppHandle) -> std::result::Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || crate::enrich::enrich_missing(&app))
        .await
        .map_err(|e| format!("enrichment task failed: {e}"))
}

/// Forget saved IGDB credentials (does not delete already-cached art).
#[tauri::command]
pub fn clear_igdb_credentials(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> std::result::Result<IgdbStatus, String> {
    crate::config::save(&app, &crate::config::Config::default())?;
    build_status(&app, &state)
}

/// Open a URL in the user's default browser (used for the Twitch dev-console
/// link in settings). Restricted to http(s).
#[tauri::command]
pub fn open_external(url: String) -> std::result::Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("only http(s) URLs are allowed".into());
    }
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", &url])
        .spawn()
        .map_err(|e| format!("could not open browser: {e}"))?;
    Ok(())
}
