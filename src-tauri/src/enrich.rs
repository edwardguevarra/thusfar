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

use tauri::{AppHandle, Manager};

use thusfar_enrich::{cover_url, download, fetch_token, resolve_cover, Credentials};

use crate::AppState;

/// Cap per pass so a large first-run library trickles in politely rather than
/// hammering IGDB (rate limit ~4 req/s; we also space requests out below).
const MAX_PER_PASS: usize = 25;

/// Load Twitch/IGDB credentials from the environment or the app-data
/// `config.json` (`{ "twitch_client_id": "...", "twitch_client_secret": "..." }`).
/// Returns `None` when unconfigured — enrichment then no-ops.
fn load_credentials(app: &AppHandle) -> Option<Credentials> {
    if let (Ok(id), Ok(secret)) = (
        std::env::var("TWITCH_CLIENT_ID"),
        std::env::var("TWITCH_CLIENT_SECRET"),
    ) {
        if !id.is_empty() && !secret.is_empty() {
            return Some(Credentials {
                client_id: id,
                client_secret: secret,
            });
        }
    }

    let dir = app.path().app_data_dir().ok()?;
    let text = std::fs::read_to_string(dir.join("config.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let id = v.get("twitch_client_id")?.as_str()?.trim().to_string();
    let secret = v.get("twitch_client_secret")?.as_str()?.trim().to_string();
    if id.is_empty() || secret.is_empty() {
        return None;
    }
    Some(Credentials {
        client_id: id,
        client_secret: secret,
    })
}

fn art_dir(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_data_dir().ok()?.join("art");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Resolve and cache cover art for games currently missing it. Safe to call
/// repeatedly — games with art are excluded by the query, so it converges and
/// then does almost nothing.
pub fn enrich_missing(app: &AppHandle) {
    let Some(creds) = load_credentials(app) else {
        return; // unconfigured — silent no-op (§13)
    };

    let state = app.state::<AppState>();
    let missing = match state.db.games_missing_art() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[thusfar] enrich: games_missing_art failed: {e}");
            return;
        }
    };
    if missing.is_empty() {
        return;
    }

    let token = match fetch_token(&creds) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[thusfar] enrich: IGDB token failed ({e}); skipping this pass.");
            return;
        }
    };
    let Some(dir) = art_dir(app) else {
        return;
    };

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
                    }
                }
                Err(e) => eprintln!("[thusfar] enrich: download {}: {e}", game.name),
            },
            Ok(None) => { /* no IGDB match — leave the placeholder */ }
            Err(e) => eprintln!("[thusfar] enrich: resolve {}: {e}", game.name),
        }
        // Space out requests to stay well under IGDB's rate limit.
        std::thread::sleep(Duration::from_millis(300));
    }
}
