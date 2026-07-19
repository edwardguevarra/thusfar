//! Process watcher (BUILD_SPEC §8).
//!
//! Two independently-testable pieces:
//!
//! 1. [`running_app_ids`] / [`match_install_path`] — map the live process list to
//!    the set of Steam app ids currently running, by checking whether a process's
//!    executable lives **under a known game's install path**. Path-prefix matching
//!    is far more robust than raw exe-name matching: it transparently handles
//!    launcher-wrapped games and shared engine executables (§8), because whatever
//!    the process is called, if it runs from the game's folder it *is* that game.
//!    A small denylist keeps known launcher/anti-cheat/helper exes from being
//!    treated as "the game" on their own.
//!
//! 2. [`SessionTracker`] — a pure state machine that turns a stream of
//!    "these app ids are running now" snapshots into `SessionStarted` /
//!    `SessionEnded` events, applying the **grace-period merge** (a game that
//!    briefly disappears and comes back is the same session — absorbs the
//!    launcher→game handoff and settings-relaunches, §8). The debounce/prompt
//!    threshold (10 min) is applied by the consumer, which owns the store.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};

pub use sysinfo::System;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate};

// ---------------------------------------------------------------------------
// Process → app-id matching
// ---------------------------------------------------------------------------

/// A known installed game, as far as the watcher cares.
#[derive(Debug, Clone)]
pub struct KnownGame {
    pub app_id: i64,
    pub install_path: PathBuf,
}

/// Known launcher / anti-cheat / helper executables. When one of these is the
/// only thing running under a game's folder it must NOT start or sustain a
/// session, and its exit must be ignored while the real game is alive (§8). We
/// match on exact basename (lowercased) plus a few crash-handler substrings.
/// Deliberately excludes generic names like `launcher.exe`, which are often the
/// actual game entry point.
const DENYLIST_EXACT: &[&str] = &[
    "steam.exe",
    "steamwebhelper.exe",
    "steamerrorreporter.exe",
    "gameoverlayui.exe",
    "redprelauncher.exe",
    "ubisoftconnect.exe",
    "upc.exe",
    "uplaybrowser.exe",
    "ubisoftgamelauncher.exe",
    "eabackgroundservice.exe",
    "eadesktop.exe",
    "ealauncher.exe",
    "origin.exe",
    "originwebhelperservice.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "beservice.exe",
    "battleye.exe",
    "anticheatinstaller.exe",
    "createdump.exe",
    "vconsole2.exe",
];

const DENYLIST_SUBSTR: &[&str] = &["crashhandler", "crashpad", "crashreport", "crash_reporter"];

/// Is this executable basename a launcher/helper we should never treat as a game?
pub fn is_denylisted(exe_basename: &str) -> bool {
    let n = exe_basename.to_lowercase();
    DENYLIST_EXACT.contains(&n.as_str()) || DENYLIST_SUBSTR.iter().any(|s| n.contains(s))
}

/// Normalise a path for case-insensitive, separator-insensitive prefix matching.
/// Stored install paths can carry mixed slashes (Steam's registry uses `/`), so
/// both sides are lowercased and back-slashed before comparison.
fn norm(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().replace('/', "\\")
}

/// If `exe` lives under one of the known games' install paths, return that app id.
pub fn match_install_path(exe: &Path, games: &[KnownGame]) -> Option<i64> {
    let e = norm(exe);
    for g in games {
        let mut base = norm(&g.install_path);
        if base.is_empty() {
            continue;
        }
        if !base.ends_with('\\') {
            base.push('\\');
        }
        if e.starts_with(&base) {
            return Some(g.app_id);
        }
    }
    None
}

/// Refresh the process list (including executable paths) and return the set of
/// running app ids. The one call the consumer needs per tick — keeps `sysinfo`
/// an implementation detail of this crate.
pub fn sample(sys: &mut System, games: &[KnownGame]) -> HashSet<i64> {
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::everything(),
    );
    running_app_ids(sys, games)
}

/// The set of Steam app ids with at least one non-denylisted process running from
/// their install folder. `sys` must already have had its process list refreshed.
pub fn running_app_ids(sys: &System, games: &[KnownGame]) -> HashSet<i64> {
    let mut out = HashSet::new();
    for proc in sys.processes().values() {
        let Some(exe) = proc.exe() else { continue };
        if let Some(base) = exe.file_name().and_then(|n| n.to_str()) {
            if is_denylisted(base) {
                continue;
            }
        }
        if let Some(app_id) = match_install_path(exe, games) {
            out.insert(app_id);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Session state machine
// ---------------------------------------------------------------------------

/// Events emitted by the tracker as the running set changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// A new session began for `app_id` at `started_at`.
    SessionStarted { app_id: i64, started_at: DateTime<Utc> },
    /// A session ended. `ended_at` is when the game actually disappeared (not when
    /// the grace period expired), so playtime excludes the grace window.
    SessionEnded {
        app_id: i64,
        started_at: DateTime<Utc>,
        ended_at: DateTime<Utc>,
        minutes: i64,
    },
}

#[derive(Debug, Clone)]
struct Active {
    started_at: DateTime<Utc>,
    /// When the game's processes vanished, if they currently have. `None` while
    /// the game is actively running.
    absent_since: Option<DateTime<Utc>>,
}

/// Pure session tracker. Feed it a running-app-id snapshot per tick; it emits
/// start/end events, applying the grace-period merge scoped strictly to the same
/// app id (a *different* game launching never merges into the previous one, §8).
pub struct SessionTracker {
    grace: Duration,
    active: HashMap<i64, Active>,
}

impl SessionTracker {
    /// `grace_secs` is the merge window (spec suggests ~30–60s).
    pub fn new(grace_secs: i64) -> Self {
        Self {
            grace: Duration::seconds(grace_secs),
            active: HashMap::new(),
        }
    }

    /// Currently-tracked app ids (running or within their grace window).
    pub fn active_app_ids(&self) -> Vec<i64> {
        self.active.keys().copied().collect()
    }

    /// Pre-seed an already-open session (adopted from a persisted `in_progress`
    /// row at startup, §9) so the next tick continues it instead of emitting a
    /// fresh `SessionStarted`. No-op if the app id is already tracked.
    pub fn seed(&mut self, app_id: i64, started_at: DateTime<Utc>) {
        self.active.entry(app_id).or_insert(Active {
            started_at,
            absent_since: None,
        });
    }

    /// Advance the state machine one tick and return any events.
    pub fn on_tick(&mut self, running: &HashSet<i64>, now: DateTime<Utc>) -> Vec<WatchEvent> {
        let mut events = Vec::new();

        // Appearances / continuations.
        for &app_id in running {
            match self.active.get_mut(&app_id) {
                None => {
                    self.active.insert(
                        app_id,
                        Active {
                            started_at: now,
                            absent_since: None,
                        },
                    );
                    events.push(WatchEvent::SessionStarted {
                        app_id,
                        started_at: now,
                    });
                }
                Some(a) => {
                    // Came back within (or exactly at) the grace window → same
                    // session continues.
                    a.absent_since = None;
                }
            }
        }

        // Disappearances / grace expiry.
        let mut ended = Vec::new();
        for (&app_id, a) in self.active.iter_mut() {
            if running.contains(&app_id) {
                continue;
            }
            match a.absent_since {
                None => a.absent_since = Some(now),
                Some(since) => {
                    if now - since >= self.grace {
                        let minutes = (since - a.started_at).num_minutes().max(0);
                        events.push(WatchEvent::SessionEnded {
                            app_id,
                            started_at: a.started_at,
                            ended_at: since,
                            minutes,
                        });
                        ended.push(app_id);
                    }
                }
            }
        }
        for app_id in ended {
            self.active.remove(&app_id);
        }

        events
    }
}

// ---------------------------------------------------------------------------
// Tests — pure logic, no real processes.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn t(base: DateTime<Utc>, secs: i64) -> DateTime<Utc> {
        base + Duration::seconds(secs)
    }
    fn set(ids: &[i64]) -> HashSet<i64> {
        ids.iter().copied().collect()
    }

    #[test]
    fn denylist_matches_launchers_not_games() {
        assert!(is_denylisted("REDprelauncher.exe"));
        assert!(is_denylisted("EpicWebHelper.exe"));
        assert!(is_denylisted("crashpad_handler.exe"));
        assert!(!is_denylisted("Cyberpunk2077.exe"));
        assert!(!is_denylisted("launcher.exe")); // generic — often the game
    }

    #[test]
    fn install_path_matches_with_mixed_slashes() {
        let games = vec![KnownGame {
            app_id: 1091500,
            install_path: PathBuf::from("c:/program files (x86)/steam\\steamapps\\common\\Cyberpunk 2077"),
        }];
        let exe = Path::new(
            "C:\\Program Files (x86)\\Steam\\steamapps\\common\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe",
        );
        assert_eq!(match_install_path(exe, &games), Some(1091500));

        let unrelated = Path::new("C:\\Windows\\explorer.exe");
        assert_eq!(match_install_path(unrelated, &games), None);
    }

    #[test]
    fn install_path_does_not_match_sibling_prefix() {
        // "Portal" must not match a process under "Portal 2".
        let games = vec![KnownGame {
            app_id: 400,
            install_path: PathBuf::from("D:\\SteamLibrary\\steamapps\\common\\Portal"),
        }];
        let exe = Path::new("D:\\SteamLibrary\\steamapps\\common\\Portal 2\\portal2.exe");
        assert_eq!(match_install_path(exe, &games), None);
    }

    #[test]
    fn start_then_clean_exit_after_grace() {
        let base = Utc::now();
        let mut tr = SessionTracker::new(45);

        let e = tr.on_tick(&set(&[570]), base);
        assert!(matches!(e[..], [WatchEvent::SessionStarted { app_id: 570, .. }]));

        // Still running 20 min later.
        assert!(tr.on_tick(&set(&[570]), t(base, 1200)).is_empty());

        // Disappears — no event yet (grace pending).
        assert!(tr.on_tick(&set(&[]), t(base, 1205)).is_empty());
        // Still within grace.
        assert!(tr.on_tick(&set(&[]), t(base, 1240)).is_empty());
        // Grace elapsed → ends, with ~20 min playtime (grace excluded).
        let e = tr.on_tick(&set(&[]), t(base, 1260)).into_iter().next().unwrap();
        match e {
            WatchEvent::SessionEnded { app_id, minutes, .. } => {
                assert_eq!(app_id, 570);
                assert_eq!(minutes, 20, "playtime = start→disappear, not incl. grace");
            }
            _ => panic!("expected SessionEnded"),
        }
        assert!(tr.active_app_ids().is_empty());
    }

    #[test]
    fn grace_merge_absorbs_brief_disappearance() {
        let base = Utc::now();
        let mut tr = SessionTracker::new(45);
        tr.on_tick(&set(&[1091500]), base); // launcher-era start
        tr.on_tick(&set(&[]), t(base, 5)); // launcher exits
        // Real game reappears within grace → NO new start, NO end.
        let e = tr.on_tick(&set(&[1091500]), t(base, 20));
        assert!(e.is_empty(), "reappearance within grace must not emit events");
        // Runs a while, then really quits.
        tr.on_tick(&set(&[1091500]), t(base, 700));
        tr.on_tick(&set(&[]), t(base, 705));
        let e = tr.on_tick(&set(&[]), t(base, 800));
        // One continuous session from `base`.
        match e.into_iter().next().unwrap() {
            WatchEvent::SessionEnded { started_at, .. } => assert_eq!(started_at, base),
            _ => panic!("expected SessionEnded"),
        }
    }

    #[test]
    fn different_game_does_not_merge() {
        let base = Utc::now();
        let mut tr = SessionTracker::new(45);
        tr.on_tick(&set(&[570]), base);
        tr.on_tick(&set(&[]), t(base, 5));
        // A DIFFERENT app id appears within the window → separate start, and the
        // first still ends on its own grace expiry.
        let e = tr.on_tick(&set(&[440]), t(base, 20));
        assert!(e.iter().any(|ev| matches!(ev, WatchEvent::SessionStarted { app_id: 440, .. })));
        let e = tr.on_tick(&set(&[440]), t(base, 60));
        assert!(e.iter().any(|ev| matches!(ev, WatchEvent::SessionEnded { app_id: 570, .. })));
    }
}
