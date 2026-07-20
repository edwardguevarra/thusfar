//! Thusfar application core.
//!
//! Wires together the store, the tray, autostart-on-login, the background window
//! behaviour, the Steam library refresh (§7), the process watcher (§8), crash
//! recovery (§9), the capture prompt (§10), and IGDB enrichment (§13). Everything
//! communicates only through the store (§5).

pub mod capture;
pub mod commands;
pub mod config;
pub mod enrich;
pub mod steam_sync;
pub mod tray;
pub mod watcher;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{Manager, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

use thusfar_core::Db;

/// Shared application state, managed by Tauri and accessed from commands + tray.
pub struct AppState {
    pub db: Db,
    /// Whether the process watcher is active (tray/UI pause-resume, §14).
    watching: AtomicBool,
    /// Pending capture prompts, shown one at a time (§10).
    pub capture: capture::CaptureQueue,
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
        // Single instance MUST be the first plugin (§14: exactly one always-on
        // tray app). If the app is already running, a second launch — a manual
        // double-click, or the login autostart racing an open window — hands off
        // here and exits; the running instance just surfaces its window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }))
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

            app.manage(AppState {
                db: store,
                // Watching defaults on — the app's whole point is to be watching.
                watching: AtomicBool::new(true),
                capture: capture::CaptureQueue::default(),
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
            //    few minutes so newly installed games appear. Own thread, blocking
            //    disk IO — never touches the UI thread.
            let bg = handle.clone();
            std::thread::spawn(move || loop {
                {
                    let outcome = steam_sync::refresh(&bg.state::<AppState>().db);
                    if outcome.steam_found {
                        eprintln!(
                            "[thusfar] steam: discovered {}, synced {}.",
                            outcome.discovered, outcome.synced
                        );
                    }
                    // After each refresh, fill in any missing art from IGDB (§13);
                    // no-op & silent when unconfigured or offline.
                    enrich::enrich_missing(&bg);
                }
                std::thread::sleep(Duration::from_secs(300));
            });

            // 6. Reconcile persisted sessions (crash recovery + adoption, §9) and
            //    start the live process watcher (§8).
            watcher::start(handle.clone());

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
            commands::game_detail,
            commands::igdb_status,
            commands::save_igdb_credentials,
            commands::enrich_now,
            commands::clear_igdb_credentials,
            commands::open_external,
            capture::capture_current,
            capture::capture_submit,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Thusfar");
}
