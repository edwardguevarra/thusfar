//! IGDB enrichment orchestration (BUILD_SPEC §13).
//!
//! Async and non-blocking: this runs on the background refresh thread, never the
//! UI thread, and never blocks a capture. It fills in cover art for games that
//! don't have it yet — progressive enhancement over the names already read from
//! Steam. Credentials come from local config/env (never hard-coded); with none
//! present, or IGDB unreachable, it silently does nothing and the UI shows a
//! clean placeholder.

use std::path::PathBuf;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use thusfar_enrich::{cover_url, download, fetch_token, resolve_cover};

use crate::{config, AppState};

/// Cap per pass so a large first-run library trickles in politely rather than
/// hammering IGDB (rate limit ~4 req/s; we also space requests out below).
const MAX_PER_PASS: usize = 40;

fn art_dir(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_data_dir().ok()?.join("art");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Resolve and cache cover art for games currently missing it. Returns how many
/// covers were fetched this pass. Emits `library:refresh` as art lands so the UI
/// fills in progressively. Safe to call repeatedly — games with art are excluded
/// by the query, so it converges and then does almost nothing.
pub fn enrich_missing(app: &AppHandle) -> usize {
    let Some(creds) = config::credentials(app) else {
        return 0; // unconfigured — silent no-op (§13)
    };

    let state = app.state::<AppState>();
    let missing = match state.db.games_missing_art() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[thusfar] enrich: games_missing_art failed: {e}");
            return 0;
        }
    };
    if missing.is_empty() {
        return 0;
    }

    let token = match fetch_token(&creds) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[thusfar] enrich: IGDB token failed ({e}); skipping this pass.");
            return 0;
        }
    };
    let Some(dir) = art_dir(app) else {
        return 0;
    };

    let mut fetched = 0;
    for game in missing.into_iter().take(MAX_PER_PASS) {
        match resolve_cover(&creds, &token, &game.name) {
            Ok(Some(cover)) => match download(&cover_url(&cover.image_id)) {
                Ok(bytes) => {
                    let dest = dir.join(format!("{}.jpg", game.id));
                    if let Err(e) = std::fs::write(&dest, &bytes) {
                        eprintln!("[thusfar] enrich: write art for {}: {e}", game.name);
                    } else {
                        let _ =
                            state
                                .db
                                .set_enrichment(game.id, Some(cover.igdb_id), dest.to_str());
                        fetched += 1;
                        // Progressive fill-in: nudge the UI to re-render this card.
                        let _ = app.emit("library:refresh", ());
                    }
                }
                Err(e) => eprintln!("[thusfar] enrich: download {}: {e}", game.name),
            },
            Ok(None) => { /* no IGDB match — leave the placeholder */ }
            Err(e) => eprintln!("[thusfar] enrich: resolve {}: {e}", game.name),
        }
        // Space out requests to stay well under IGDB's rate limit.
        std::thread::sleep(Duration::from_millis(250));
    }
    fetched
}
