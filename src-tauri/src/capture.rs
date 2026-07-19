//! Capture prompt (BUILD_SPEC §10) — the heart of the app.
//!
//! When a qualifying session ends (or a crashed session is recovered, §9), a
//! request is enqueued and a dedicated always-on-top window is shown on the
//! primary monitor with focus grabbed, so it appears over a dying fullscreen
//! game rather than behind it. Prompts are never stacked — a second qualifying
//! exit queues behind the first (§10).
//!
//! The self-authored notes are the hero here (§2): the window centers the
//! player's own words (Where am I? / What's next? / Don't forget, or a one-line),
//! with auto-context (playtime, last-played) as supporting scaffolding only.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use thusfar_core::models::{CaptureState, NoteInput};

use crate::AppState;

/// Why a capture is being requested — changes the prompt's framing.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureKind {
    /// Normal capture-on-exit.
    Normal,
    /// Late recap after a crash/force-shutdown recovery (§9).
    Late,
}

#[derive(Debug, Clone)]
pub struct CaptureRequest {
    pub session_id: i64,
    pub game_id: i64,
    pub kind: CaptureKind,
}

/// FIFO queue of pending captures. Prompts are shown one at a time (§10).
#[derive(Default)]
pub struct CaptureQueue(Mutex<VecDeque<CaptureRequest>>);

impl CaptureQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<CaptureRequest>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn push(&self, r: CaptureRequest) {
        self.lock().push_back(r);
    }
    pub fn head(&self) -> Option<CaptureRequest> {
        self.lock().front().cloned()
    }
    pub fn pop(&self) -> Option<CaptureRequest> {
        self.lock().pop_front()
    }
    pub fn len(&self) -> usize {
        self.lock().len()
    }
}

/// Enqueue a capture and make sure the prompt window is up and focused. Safe to
/// call from any thread (window ops are marshalled to the main thread).
pub fn enqueue(app: &AppHandle, req: CaptureRequest) {
    app.state::<AppState>().capture.push(req);
    show_window(app);
}

/// Show (creating if needed) the capture window: always-on-top, centered on the
/// primary monitor, focused — the load-bearing foreground behaviour of §10.
pub fn show_window(app: &AppHandle) {
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(win) = app.get_webview_window("capture") {
            let _ = win.show();
            let _ = win.unminimize();
            let _ = win.set_always_on_top(true);
            let _ = win.set_focus();
            // Already open on a previous request — tell it to reload the head.
            let _ = win.emit("capture:refresh", ());
            return;
        }

        let build = WebviewWindowBuilder::new(&app, "capture", WebviewUrl::App("capture.html".into()))
            .title("Thusfar")
            .inner_size(460.0, 600.0)
            .min_inner_size(420.0, 520.0)
            .center()
            .resizable(false)
            .always_on_top(true)
            .focused(true)
            .decorations(true)
            .build();

        match build {
            Ok(win) => {
                // Belt-and-suspenders: some fullscreen games only yield focus a
                // beat after they die, so re-assert it once the window exists.
                let _ = win.set_focus();
                let _ = win.set_always_on_top(true);
            }
            Err(e) => eprintln!("[thusfar] failed to build capture window: {e}"),
        }
    });
}

// ---------------------------------------------------------------------------
// Commands the capture window calls
// ---------------------------------------------------------------------------

/// Everything the prompt needs to render the current (head) request.
#[derive(Debug, Serialize)]
pub struct CaptureView {
    pub session_id: i64,
    pub game_id: i64,
    pub name: String,
    pub art_path: Option<String>,
    /// This session's playtime, minutes (may be null for recovered sessions).
    pub minutes: Option<i64>,
    /// Previous session's date (ISO-8601 UTC), if any.
    pub last_played: Option<String>,
    pub late: bool,
    /// How many more prompts are queued behind this one.
    pub remaining: usize,
}

fn view_for(state: &AppState, req: &CaptureRequest) -> Result<Option<CaptureView>, String> {
    let Some(game) = state.db.get_game(req.game_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let sessions = state.db.sessions_for_game(req.game_id).map_err(|e| e.to_string())?;

    let minutes = sessions
        .iter()
        .find(|s| s.id == req.session_id)
        .and_then(|s| s.playtime_delta);

    // Most recent *other* session — "last played" before this one.
    let last_played = sessions
        .iter()
        .filter(|s| s.id != req.session_id)
        .map(|s| s.started_at)
        .max()
        .map(|d| d.to_rfc3339());

    Ok(Some(CaptureView {
        session_id: req.session_id,
        game_id: req.game_id,
        name: game.name,
        art_path: game.art_path,
        minutes,
        last_played,
        late: matches!(req.kind, CaptureKind::Late),
        remaining: state.capture.len().saturating_sub(1),
    }))
}

/// The current prompt to display, or `None` if the queue is empty.
#[tauri::command]
pub fn capture_current(state: tauri::State<'_, AppState>) -> Result<Option<CaptureView>, String> {
    match state.capture.head() {
        Some(req) => view_for(&state, &req),
        None => Ok(None),
    }
}

#[derive(Debug, Deserialize)]
pub struct CaptureSubmit {
    pub session_id: i64,
    /// True = user skipped (records auto-context only, §10 tier 1).
    pub skip: bool,
    #[serde(default)]
    pub note: NoteInput,
}

/// Apply the user's answer for the head prompt, advance the queue, and return the
/// next prompt (or `None` when done — the window then closes itself).
#[tauri::command]
pub fn capture_submit(
    state: tauri::State<'_, AppState>,
    payload: CaptureSubmit,
) -> Result<Option<CaptureView>, String> {
    if payload.skip || !payload.note.is_authored() {
        state
            .db
            .set_capture_state(payload.session_id, CaptureState::Skipped)
            .map_err(|e| e.to_string())?;
    } else {
        state
            .db
            .set_note(payload.session_id, &payload.note)
            .map_err(|e| e.to_string())?;
        state
            .db
            .set_capture_state(payload.session_id, CaptureState::Captured)
            .map_err(|e| e.to_string())?;
    }

    // Drop the head we just handled (only if it's the one we were shown).
    if let Some(head) = state.capture.head() {
        if head.session_id == payload.session_id {
            state.capture.pop();
        }
    }

    match state.capture.head() {
        Some(req) => view_for(&state, &req),
        None => Ok(None),
    }
}
