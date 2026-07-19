//! System tray (BUILD_SPEC §14). The tray is not polish — it's the mechanism that
//! keeps the watcher alive so capture-on-exit can fire. Menu: Open, Pause/Resume
//! watching, Quit. Left-clicking the icon opens the main window. Closing the
//! window hides it rather than quitting (wired in `lib.rs`).

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, Runtime,
};

use crate::AppState;

pub const MENU_OPEN: &str = "open";
pub const MENU_TOGGLE_WATCH: &str = "toggle_watch";
pub const MENU_QUIT: &str = "quit";

/// Build and attach the tray icon. Returns nothing; the icon is owned by the app.
pub fn build<R: Runtime>(app: &AppHandle<R>) -> Result<(), Box<dyn std::error::Error>> {
    let watching = app.state::<AppState>().watching();

    let open = MenuItem::with_id(app, MENU_OPEN, "Open Thusfar", true, None::<&str>)?;
    let toggle = MenuItem::with_id(
        app,
        MENU_TOGGLE_WATCH,
        watch_label(watching),
        true,
        None::<&str>,
    )?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "Quit Thusfar", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&open, &toggle, &sep, &quit])?;

    // Capture a clone of the toggle item into the menu-event handler so its label
    // can be flipped directly — no need to re-look-up the item off the tray.
    let toggle_item = toggle.clone();

    let _tray = TrayIconBuilder::with_id("main")
        .tooltip("Thusfar — where was I?")
        .icon(app.default_window_icon().cloned().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "default window icon missing (check bundle.icon in tauri.conf.json)",
            )
        })?)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            MENU_OPEN => show_main_window(app),
            MENU_TOGGLE_WATCH => {
                let state = app.state::<AppState>();
                let now = !state.watching();
                state.set_watching(now);
                // Reflect the new state in the menu label.
                let _ = toggle_item.set_text(watch_label(now));
            }
            MENU_QUIT => {
                // Explicit quit is the only path that actually exits the app.
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

fn watch_label(watching: bool) -> &'static str {
    if watching {
        "Pause watching"
    } else {
        "Resume watching"
    }
}

/// Show, unminimise, and focus the main window — creating nothing (the window is
/// defined in tauri.conf.json and merely hidden when "closed").
pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}
