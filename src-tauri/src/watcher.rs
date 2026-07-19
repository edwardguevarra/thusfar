//! The live process-watcher loop (BUILD_SPEC §8) and crash recovery (§9).
//!
//! Runs on its own thread, polling every 5s. Each tick it samples which known
//! Steam games are running (by install-path match), feeds the pure
//! [`SessionTracker`], and translates the resulting events into store writes:
//! sessions are persisted `in_progress` at start (so a crash is recoverable, §9)
//! and completed on end, with a capture prompt enqueued for qualifying (>10 min)
//! sessions (§10). Sub-threshold sessions are still logged, just `not_prompted`.

use std::collections::HashMap;
use std::time::Duration;

use chrono::Utc;
use tauri::{AppHandle, Manager};

use thusfar_core::models::CaptureState;
use thusfar_watch::{sample, KnownGame, SessionTracker, System, WatchEvent};

use crate::capture::{self, CaptureKind, CaptureRequest};
use crate::AppState;

const POLL_SECS: u64 = 5;
const GRACE_SECS: i64 = 45;
/// Sessions shorter than this are logged but never prompt (§8 debounce).
const PROMPT_THRESHOLD_MIN: i64 = 10;

/// Reconcile persisted state with reality, then start the watcher thread.
/// Combines crash recovery (§9) with startup adoption so a game that was running
/// when the app died — and is *still* running now — keeps its original session
/// instead of being closed and re-opened.
pub fn start(app: AppHandle) {
    let mut sys = System::new();
    let mut tracker = SessionTracker::new(GRACE_SECS);
    // app_id -> the in_progress session id currently open for it.
    let mut open: HashMap<i64, i64> = HashMap::new();

    reconcile(&app, &mut sys, &mut tracker, &mut open);

    std::thread::spawn(move || loop {
        tick(&app, &mut sys, &mut tracker, &mut open);
        std::thread::sleep(Duration::from_secs(POLL_SECS));
    });
}

/// Startup reconciliation (§9). For each session still marked `in_progress` from
/// a previous run: if its game is running right now, adopt it (seed the tracker,
/// keep the row open); otherwise its clean exit was missed — close it and offer a
/// late recap.
fn reconcile(
    app: &AppHandle,
    sys: &mut System,
    tracker: &mut SessionTracker,
    open: &mut HashMap<i64, i64>,
) {
    let state = app.state::<AppState>();
    let games = state.db.list_games().unwrap_or_default();

    let known: Vec<KnownGame> = games
        .iter()
        .filter_map(|g| match (g.steam_app_id, g.install_path.as_ref()) {
            (Some(app_id), Some(path)) => Some(KnownGame {
                app_id,
                install_path: path.into(),
            }),
            _ => None,
        })
        .collect();

    let running = sample(sys, &known);
    let orphans = state.db.orphaned_in_progress().unwrap_or_default();

    for s in orphans {
        let app_id = games
            .iter()
            .find(|g| g.id == s.game_id)
            .and_then(|g| g.steam_app_id);

        match app_id {
            Some(aid) if running.contains(&aid) => {
                // Still running — adopt so the loop continues the same session.
                tracker.seed(aid, s.started_at);
                open.insert(aid, s.id);
                eprintln!("[thusfar] adopted still-running session {} (app {aid})", s.id);
            }
            _ => {
                if let Err(e) =
                    state
                        .db
                        .complete_session(s.id, s.started_at, None, CaptureState::Pending)
                {
                    eprintln!("[thusfar] crash recovery: close session {} failed: {e}", s.id);
                    continue;
                }
                capture::enqueue(
                    app,
                    CaptureRequest {
                        session_id: s.id,
                        game_id: s.game_id,
                        kind: CaptureKind::Late,
                    },
                );
                eprintln!("[thusfar] recovered crashed session {} (late recap)", s.id);
            }
        }
    }
}

fn tick(
    app: &AppHandle,
    sys: &mut System,
    tracker: &mut SessionTracker,
    open: &mut HashMap<i64, i64>,
) {
    let state = app.state::<AppState>();

    // Honour pause (§14). While paused we neither start nor end sessions; the
    // tracker keeps its state, so a game already open simply resumes accounting
    // when watching is turned back on.
    if !state.watching() {
        return;
    }

    let games = match state.db.list_games() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("[thusfar] watcher: list_games failed: {e}");
            return;
        }
    };

    let known: Vec<KnownGame> = games
        .iter()
        .filter_map(|g| match (g.steam_app_id, g.install_path.as_ref()) {
            (Some(app_id), Some(path)) => Some(KnownGame {
                app_id,
                install_path: path.into(),
            }),
            _ => None,
        })
        .collect();
    let game_id_of: HashMap<i64, i64> = games
        .iter()
        .filter_map(|g| g.steam_app_id.map(|a| (a, g.id)))
        .collect();

    let running = sample(sys, &known);
    let now = Utc::now();

    for ev in tracker.on_tick(&running, now) {
        match ev {
            WatchEvent::SessionStarted { app_id, started_at } => {
                let Some(&game_id) = game_id_of.get(&app_id) else {
                    continue;
                };
                match state.db.start_session(game_id, started_at) {
                    Ok(sid) => {
                        open.insert(app_id, sid);
                        eprintln!("[thusfar] session started: app {app_id} (session {sid})");
                    }
                    Err(e) => eprintln!("[thusfar] watcher start_session failed: {e}"),
                }
            }
            WatchEvent::SessionEnded {
                app_id,
                ended_at,
                minutes,
                ..
            } => {
                let Some(session_id) = open.remove(&app_id) else {
                    continue;
                };
                let qualifies = minutes >= PROMPT_THRESHOLD_MIN;
                let capture_state = if qualifies {
                    CaptureState::Pending
                } else {
                    CaptureState::NotPrompted
                };
                if let Err(e) =
                    state
                        .db
                        .complete_session(session_id, ended_at, Some(minutes), capture_state)
                {
                    eprintln!("[thusfar] watcher complete_session failed: {e}");
                    continue;
                }
                eprintln!(
                    "[thusfar] session ended: app {app_id} ({minutes} min, {})",
                    if qualifies { "prompting" } else { "no prompt" }
                );
                if qualifies {
                    if let Some(&game_id) = game_id_of.get(&app_id) {
                        capture::enqueue(
                            app,
                            CaptureRequest {
                                session_id,
                                game_id,
                                kind: CaptureKind::Normal,
                            },
                        );
                    }
                }
            }
        }
    }
}

