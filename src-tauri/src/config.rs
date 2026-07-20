//! Local app configuration (BUILD_SPEC §13: read credentials from local config,
//! never hard-code). Stored at `%APPDATA%\com.thusfar.app\config.json`. The only
//! thing in here for v1 is the optional Twitch/IGDB credential pair used for
//! cover-art enrichment; environment variables override the file so CI / power
//! users can inject them without writing to disk.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use thusfar_enrich::Credentials;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub twitch_client_id: String,
    #[serde(default)]
    pub twitch_client_secret: String,
}

fn config_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("config.json"))
}

/// Read the on-disk config (missing/invalid file → defaults).
pub fn load(app: &AppHandle) -> Config {
    config_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Persist config, creating the app-data dir if needed.
pub fn save(app: &AppHandle, cfg: &Config) -> Result<(), String> {
    let path = config_path(app).ok_or("could not resolve config path")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create config dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("write config: {e}"))
}

/// Resolve IGDB credentials: environment first (`TWITCH_CLIENT_ID` /
/// `TWITCH_CLIENT_SECRET`), then the config file. `None` when unconfigured.
pub fn credentials(app: &AppHandle) -> Option<Credentials> {
    if let (Ok(id), Ok(secret)) = (
        std::env::var("TWITCH_CLIENT_ID"),
        std::env::var("TWITCH_CLIENT_SECRET"),
    ) {
        if !id.trim().is_empty() && !secret.trim().is_empty() {
            return Some(Credentials {
                client_id: id.trim().into(),
                client_secret: secret.trim().into(),
            });
        }
    }

    let cfg = load(app);
    let id = cfg.twitch_client_id.trim();
    let secret = cfg.twitch_client_secret.trim();
    if id.is_empty() || secret.is_empty() {
        return None;
    }
    Some(Credentials {
        client_id: id.into(),
        client_secret: secret.into(),
    })
}

/// A privacy-preserving hint of the configured client id, for the settings UI
/// (e.g. `abcd…yz`). `None` when unset.
pub fn client_id_hint(app: &AppHandle) -> Option<String> {
    let creds = credentials(app)?;
    let id = creds.client_id;
    let hint = if id.len() <= 6 {
        format!("{}…", &id[..id.len().min(2)])
    } else {
        format!("{}…{}", &id[..4], &id[id.len() - 2..])
    };
    Some(hint)
}
