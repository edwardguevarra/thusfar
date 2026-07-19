//! Thusfar application core (Phase 1).
//!
//! Wires together the store, the tray, autostart-on-login, and the background
//! window behaviour. The process watcher, capture prompt, Steam reader and IGDB
//! enrichment described in the spec sit on top of this in later phases — Phase 1
//! is the skeleton that makes them possible: an always-running tray app with a
//! working local store.

pub mod commands;
pub mod steam_sync;
pub mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{Manager, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

use thusfar_core::Db;

/// Shared application state, managed by Tauri and accessed from commands + tray.
pub struct AppState {
    pub db: Db,
    /// Whether the (Phase-3) process watcher is active. The flag is real now so
    /// the tray + UI pause/resume control works the moment the watcher lands.
    watching: AtomicBool,
}

impl AppState {
    pub fn watching(&self) -> bool {
        self.watching.load(Ordering::Relaxed)
    }
    pub fn set_watching(&self, on: bool) {
        self.watching.store(on, Ordering::Relaxed);
    }
}

/// Resolve the on-disk database path under the OS app-data dir, e.g.
/// `%APPDATA%\com.thusfar.app\thusfar.db` on Windows.
fn db_path(app: &tauri::AppHandle) -> tauri::Result<std::path::PathBuf> {
    let dir = app.path().app_data_dir()?;
    Ok(dir.join("thusfar.db"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Autostart-on-login (§14). LaunchAgent arg is macOS-only; on Windows this
        // registers a Run key. We enable it in `setup` on first run.
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            let handle = app.handle();

            // 1. Open the store and run migrations.
            let path = db_path(handle)?;
            let store = Db::open(&path)?;

            // 2. Crash-recovery probe (§9). Phase 1 logs orphaned in-progress
            //    sessions; the late-recap prompt that clears them is a later phase.
            match store.orphaned_in_progress() {
                Ok(orphans) if !orphans.is_empty() => {
                    eprintln!(
                        "[thusfar] crash recovery: {} in-progress session(s) found from a \
                         previous run; late-recap prompt arrives in a later phase.",
                        orphans.len()
                    );
                }
                Ok(_) => {}
                Err(e) => eprintln!("[thusfar] crash-recovery probe failed: {e}"),
            }

            app.manage(AppState {
                db: store,
                // Watching defaults on — the app's whole point is to be watching.
                // (The watcher itself is Phase 3; the flag is honoured now.)
                watching: AtomicBool::new(true),
            });

            // 3. Enable launch-on-login unless the user has turned it off before.
            let autostart = app.autolaunch();
            match autostart.is_enabled() {
                Ok(false) => {
                    if let Err(e) = autostart.enable() {
                        eprintln!("[thusfar] could not enable autostart: {e}");
                    }
                }
                Ok(true) => {}
                Err(e) => eprintln!("[thusfar] autostart status check failed: {e}"),
            }

            // 4. Build the tray (§14).
            tray::build(handle)?;

            // 5. Steam library refresh (§7 step 4): once on startup, then every
            //    few minutes so newly installed games appear. Runs on its own
            //    thread with blocking disk IO — never touches the UI thread.
            let bg = handle.clone();
            std::thread::spawn(move || loop {
                {
                    let outcome = steam_sync::refresh(&bg.state::<AppState>().db);
                    if !outcome.steam_found {
                        eprintln!("[thusfar] steam: no install found; manual logging only.");
                    } else {
                        eprintln!(
                            "[thusfar] steam: discovered {}, synced {}.",
                            outcome.discovered, outcome.synced
                        );
                    }
                }
                std::thread::sleep(Duration::from_secs(300));
            });

            Ok(())
        })
        // Closing the main window hides it instead of quitting — the watcher must
        // stay alive to catch the next game exit (§14). Quit is only via the tray.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::db_health,
            commands::list_games,
            commands::add_manual_game,
            commands::log_session,
            commands::sessions_for_game,
            commands::latest_note,
            commands::set_watching,
            commands::refresh_steam_library,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Thusfar");
}
