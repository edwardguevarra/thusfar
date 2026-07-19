//! Steam library reader (BUILD_SPEC §7).
//!
//! No Steam API or auth — everything is read from local files on disk:
//!   1. Find the Steam install (registry, then the default path).
//!   2. Parse `steamapps/libraryfolders.vdf` for every library folder (users
//!      spread games across drives).
//!   3. In each, parse `steamapps/appmanifest_*.acf` for `appid`, `name`,
//!      `installdir`.
//!   4. Resolve candidate executable name(s) by inspecting the install dir — a
//!      supporting hint for process-matching; the Steam **app id** stays the
//!      primary identifier (§8).
//!
//! This crate is deliberately free of any DB/UI dependency: it returns plain
//! [`SteamApp`] values, and the caller persists them through the store. That
//! keeps the parsing logic unit-testable with fixtures (see the tests below),
//! with no running Steam required.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

/// One installed Steam game discovered on disk.
#[derive(Debug, Clone, Serialize)]
pub struct SteamApp {
    /// Steam application id — the primary, robust identifier (§8).
    pub app_id: i64,
    pub name: String,
    /// The `installdir` value from the manifest (folder name under `common/`).
    pub install_dir: String,
    /// Absolute install path: `<library>/steamapps/common/<installdir>`.
    pub install_path: PathBuf,
    /// Candidate executable name(s) for process-matching (best-effort hint).
    pub exe_names: Vec<String>,
}

// App ids that ship as `appmanifest` files but are not games — runtimes,
// redistributables, Proton, etc. Filtered out so they never enter the library.
const NON_GAME_APP_IDS: &[i64] = &[
    228980,  // Steamworks Common Redistributables
    1070560, // Steam Linux Runtime 1.0 (scout)
    1391110, // Steam Linux Runtime 2.0 (soldier)
    1628350, // Steam Linux Runtime 3.0 (sniper)
    1493710, // Proton Experimental
    2348590, // Proton 9.0
    1580130, // Proton 6.3 / assorted
];

/// Discover every installed Steam game, locating Steam automatically.
/// Returns an empty vec if Steam can't be found (not an error — the app is fully
/// usable without Steam and falls back to manual logging, §15).
pub fn discover() -> Vec<SteamApp> {
    match find_steam_root() {
        Some(root) => discover_from_root(&root),
        None => Vec::new(),
    }
}

/// Discover games given an explicit Steam root (the folder containing
/// `steamapps/`). Split out from [`discover`] so tests can point at a fixture
/// tree instead of the real install.
pub fn discover_from_root(steam_root: &Path) -> Vec<SteamApp> {
    // The primary library is always the Steam root itself; additional libraries
    // (other drives) come from libraryfolders.vdf. Reading the default library
    // works even if that file is missing or in a legacy format.
    let mut libraries: Vec<PathBuf> = vec![steam_root.to_path_buf()];

    let lf = steam_root.join("steamapps").join("libraryfolders.vdf");
    if let Ok(content) = fs::read_to_string(&lf) {
        for path in parse_library_paths(&content) {
            if !libraries.iter().any(|l| l == &path) {
                libraries.push(path);
            }
        }
    }

    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for lib in &libraries {
        for app in apps_in_library(lib) {
            // Same app id can appear once per library scan; keep the first.
            if seen.insert(app.app_id) {
                apps.push(app);
            }
        }
    }
    apps
}

/// Locate the Steam install directory (the folder that contains `steamapps/`).
#[cfg(windows)]
pub fn find_steam_root() -> Option<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    let has_steamapps = |p: &Path| p.join("steamapps").is_dir();

    // HKCU\Software\Valve\Steam\SteamPath — the current user's active install.
    if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam") {
        if let Ok(p) = key.get_value::<String, _>("SteamPath") {
            let pb = PathBuf::from(p);
            if has_steamapps(&pb) {
                return Some(pb);
            }
        }
    }

    // HKLM\SOFTWARE\WOW6432Node\Valve\Steam\InstallPath — machine-wide install.
    if let Ok(key) =
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\WOW6432Node\Valve\Steam")
    {
        if let Ok(p) = key.get_value::<String, _>("InstallPath") {
            let pb = PathBuf::from(p);
            if has_steamapps(&pb) {
                return Some(pb);
            }
        }
    }

    // Default install location.
    let default = PathBuf::from(r"C:\Program Files (x86)\Steam");
    has_steamapps(&default).then_some(default)
}

/// Non-Windows stub (v1 is Windows-only; keeps the crate cross-compilable).
#[cfg(not(windows))]
pub fn find_steam_root() -> Option<PathBuf> {
    None
}

/// Parse the library-folder paths out of `libraryfolders.vdf`.
///
/// Modern (2021+) format nests each entry as an object with a `path` key:
/// ```text
/// "libraryfolders" { "0" { "path" "C:\\..." ... } "1" { "path" "D:\\..." } }
/// ```
/// We deserialize the numbered entries and pull `path`. Anything that doesn't
/// fit (legacy string-valued format, stray metadata keys) is skipped rather than
/// failing the whole scan — the default library is handled separately.
fn parse_library_paths(vdf: &str) -> Vec<PathBuf> {
    use std::collections::HashMap;

    #[derive(Deserialize)]
    struct Entry {
        path: String,
    }

    match keyvalues_serde::from_str::<HashMap<String, Entry>>(vdf) {
        Ok(map) => map.into_values().map(|e| PathBuf::from(e.path)).collect(),
        Err(_) => Vec::new(),
    }
}

/// All games installed in a single library folder.
fn apps_in_library(library: &Path) -> Vec<SteamApp> {
    let steamapps = library.join("steamapps");
    let mut out = Vec::new();

    let Ok(entries) = fs::read_dir(&steamapps) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if fname.starts_with("appmanifest_") && fname.ends_with(".acf") {
            if let Ok(content) = fs::read_to_string(&path) {
                if let Some((app_id, name, install_dir)) = parse_app_state(&content) {
                    if NON_GAME_APP_IDS.contains(&app_id) || is_non_game_name(&name) {
                        continue;
                    }
                    let install_path = steamapps.join("common").join(&install_dir);
                    let exe_names = resolve_exes(&install_path);
                    out.push(SteamApp {
                        app_id,
                        name,
                        install_dir,
                        install_path,
                        exe_names,
                    });
                }
            }
        }
    }
    out
}

/// Pull `(appid, name, installdir)` out of an `appmanifest_*.acf`. Unknown/nested
/// fields (UserConfig, InstalledDepots, …) are ignored.
fn parse_app_state(acf: &str) -> Option<(i64, String, String)> {
    #[derive(Deserialize)]
    struct AppState {
        appid: String,
        name: String,
        installdir: String,
    }

    let st: AppState = keyvalues_serde::from_str(acf).ok()?;
    let app_id: i64 = st.appid.trim().parse().ok()?;
    Some((app_id, st.name, st.installdir))
}

fn is_non_game_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.starts_with("proton")
        || n.starts_with("steam linux runtime")
        || n.contains("steamworks common redistributables")
}

// Path components (case-insensitive) that mark bundled redistributables rather
// than the game itself — exes under these are skipped.
const REDIST_DIR_COMPONENTS: &[&str] = &[
    "_commonredist",
    "commonredist",
    "redist",
    "redistributable",
    "redistributables",
    "directx",
    "dotnet",
    "vcredist",
    "vc_redist",
];

// Executable name fragments (case-insensitive) that are installers/helpers, not
// the game binary.
const EXE_NAME_DENY: &[&str] = &[
    "unins",
    "crashhandler",
    "crashreport",
    "crash_reporter",
    "vcredist",
    "vc_redist",
    "dxsetup",
    "dxwebsetup",
    "oalinst",
    "dotnetfx",
    "uninstall",
];

/// Best-effort list of candidate game executables under an install dir. Shallower
/// files first (the real launcher is usually near the top), redist/helper exes
/// filtered out, capped so a pathological tree can't produce hundreds.
fn resolve_exes(install_path: &Path) -> Vec<String> {
    if !install_path.is_dir() {
        return Vec::new();
    }

    let mut found: Vec<(usize, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for entry in WalkDir::new(install_path)
        .max_depth(4)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();

        let is_exe = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        if !is_exe {
            continue;
        }

        let in_redist = path.components().any(|c| {
            let s = c.as_os_str().to_string_lossy().to_lowercase();
            REDIST_DIR_COMPONENTS.contains(&s.as_str())
        });
        if in_redist {
            continue;
        }

        let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let flower = fname.to_lowercase();
        if EXE_NAME_DENY.iter().any(|d| flower.contains(d)) {
            continue;
        }

        if seen.insert(flower) {
            found.push((entry.depth(), fname.to_string()));
        }
    }

    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    found.into_iter().map(|(_, n)| n).take(12).collect()
}

// ---------------------------------------------------------------------------
// Tests — fixture-driven, no real Steam install needed.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    const LIBRARYFOLDERS: &str = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
		"contentid"		"123456"
		"totalsize"		"0"
		"apps"
		{
			"220"		"4"
			"440"		"5"
		}
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
		"label"		""
		"apps"
		{
			"570"		"6"
		}
	}
}
"#;

    const ACF_HL2: &str = r#"
"AppState"
{
	"appid"		"220"
	"universe"		"1"
	"name"		"Half-Life 2"
	"StateFlags"		"4"
	"installdir"		"Half-Life 2"
	"LastUpdated"		"1700000000"
	"UserConfig"
	{
		"language"		"english"
	}
	"InstalledDepots"
	{
		"221"
		{
			"manifest"		"1234567890"
			"size"		"1000"
		}
	}
}
"#;

    #[test]
    fn parses_library_paths_modern_format() {
        let mut paths: Vec<String> = parse_library_paths(LIBRARYFOLDERS)
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        paths.sort();
        assert_eq!(paths.len(), 2, "expected two library folders");
        assert!(paths.iter().any(|p| p.contains("SteamLibrary")));
        assert!(paths.iter().any(|p| p.contains("Steam")));
    }

    #[test]
    fn parses_app_manifest_ignoring_nested_fields() {
        let (app_id, name, installdir) =
            parse_app_state(ACF_HL2).expect("should parse AppState");
        assert_eq!(app_id, 220);
        assert_eq!(name, "Half-Life 2");
        assert_eq!(installdir, "Half-Life 2");
    }

    #[test]
    fn garbage_manifest_is_skipped_not_panicked() {
        assert!(parse_app_state("not a vdf file at all").is_none());
        assert!(parse_library_paths("garbage").is_empty());
    }

    #[test]
    fn resolve_exes_filters_redist_and_helpers() {
        // Build a fake install tree in a temp dir.
        let dir = std::env::temp_dir().join(format!("thusfar-steam-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let game = dir.join("common").join("MyGame");
        fs::create_dir_all(game.join("_CommonRedist").join("vcredist")).unwrap();
        fs::create_dir_all(game.join("bin")).unwrap();
        fs::write(game.join("MyGame.exe"), b"x").unwrap();
        fs::write(game.join("unins000.exe"), b"x").unwrap();
        fs::write(game.join("bin").join("helper.exe"), b"x").unwrap();
        fs::write(game.join("_CommonRedist").join("vcredist").join("vc_redist.x64.exe"), b"x").unwrap();

        let exes = resolve_exes(&game);
        assert!(exes.contains(&"MyGame.exe".to_string()), "keeps the top-level game exe");
        assert!(exes.contains(&"helper.exe".to_string()), "keeps nested non-redist exes");
        assert!(!exes.iter().any(|e| e.contains("unins")), "drops uninstaller");
        assert!(!exes.iter().any(|e| e.contains("vc_redist")), "drops redist exe");
        // Top-level exe should sort before the deeper one.
        assert_eq!(exes[0], "MyGame.exe");
    }

    #[test]
    fn discover_from_fixture_tree() {
        // A realistic on-disk layout: <root>/steamapps/{libraryfolders.vdf,
        // appmanifest_220.acf, common/Half-Life 2/hl2.exe}
        let root = std::env::temp_dir().join(format!("thusfar-steam-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let steamapps = root.join("steamapps");
        fs::create_dir_all(steamapps.join("common").join("Half-Life 2")).unwrap();
        // libraryfolders.vdf that points only at this root (path "0").
        let lf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            root.to_string_lossy().replace('\\', "\\\\")
        );
        fs::write(steamapps.join("libraryfolders.vdf"), lf).unwrap();
        fs::write(steamapps.join("appmanifest_220.acf"), ACF_HL2).unwrap();
        fs::write(steamapps.join("common").join("Half-Life 2").join("hl2.exe"), b"x").unwrap();

        let apps = discover_from_root(&root);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app_id, 220);
        assert_eq!(apps[0].name, "Half-Life 2");
        assert!(apps[0].exe_names.contains(&"hl2.exe".to_string()));
    }
}
