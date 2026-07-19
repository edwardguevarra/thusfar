//! Bridges the Steam reader (`thusfar-steam`) to the store (BUILD_SPEC §7 step 3).
//!
//! Discovery is pure (returns [`thusfar_steam::SteamApp`] values); this module is
//! the thin glue that maps each discovered game to a `NewGame` and upserts it —
//! all writes still go through the store's single coupling point (§5). The upsert
//! is idempotent on `steam_app_id`, so refreshing is safe to run repeatedly.

use thusfar_core::models::{GameSource, NewGame};
use thusfar_core::Db;

/// Result of a library refresh, surfaced to the UI.
#[derive(Debug, Clone, Copy, serde::Serialize, Default)]
pub struct RefreshOutcome {
    /// Games discovered on disk this pass.
    pub discovered: usize,
    /// Rows successfully written (inserted or updated).
    pub synced: usize,
    /// Whether a Steam install was found at all.
    pub steam_found: bool,
}

/// Discover installed Steam games and upsert them into the store. Never blocks on
/// or requires Steam — with no install found it simply reports `steam_found:
/// false` and changes nothing (§15: fall back to manual logging).
pub fn refresh(db: &Db) -> RefreshOutcome {
    let steam_found = thusfar_steam::find_steam_root().is_some();
    let apps = thusfar_steam::discover();

    let mut synced = 0;
    for app in &apps {
        let ng = NewGame {
            steam_app_id: Some(app.app_id),
            igdb_id: None,
            name: app.name.clone(),
            install_path: app.install_path.to_str().map(str::to_string),
            art_path: None,
            source: GameSource::Steam,
            exe_names: app.exe_names.clone(),
        };
        match db.upsert_game(&ng) {
            Ok(_) => synced += 1,
            Err(e) => eprintln!("[thusfar] steam sync: failed to upsert {}: {e}", app.name),
        }
    }

    RefreshOutcome {
        discovered: apps.len(),
        synced,
        steam_found,
    }
}
