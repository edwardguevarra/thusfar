# Thusfar

> **Where was I?** — a Windows tray app that captures a short, self-authored recap
> the moment you stop playing a game, and shows you a *get-back-in* view next
> time, replacing the 30-minute menu stare.

See [`BUILD_SPEC.md`](./BUILD_SPEC.md) for the full product spec. This README covers
setup and how to run/test **Phase 1**.

---

## Status — Phase 1 (skeleton) complete

Phase 1 of the build order (`BUILD_SPEC §16`) is implemented:

- **Tauri v2 app skeleton** — Rust core + a build-free static frontend in the
  webview.
- **SQLite store + full data model** — the three tables (`games`, `sessions`,
  `notes`) exactly per `§6`, with a forward-only migration runner, enums, and a
  typed store API that is the single coupling point for every subsystem (`§5`).
- **Tray + autostart** — runs in the system tray with Open / Pause-resume
  watching / Quit; auto-starts on Windows login; closing the window hides it
  instead of quitting (`§14`).
- **Crash-recovery probe** — on launch the app detects orphaned `in_progress`
  sessions (`§9`); the late-recap prompt that consumes them comes in a later phase.

**Not in Phase 1** (later phases, deliberately stubbed or absent): Steam library
reading, the process watcher, the capture prompt, the styled recap view, and IGDB
enrichment. The Phase 1 UI is a functional panel that exercises the store directly
so the foundation is verifiable on its own.

---

## Prerequisites

### Reference setup (recommended for real dev)

- **Rust** (stable) with the **MSVC** toolchain — `rustup default stable-msvc`.
- **Visual Studio Build Tools** with the *Desktop development with C++* workload
  (provides the linker and the C compiler that `rusqlite`'s bundled SQLite needs).
- **WebView2 Runtime** — preinstalled on Windows 11; otherwise install the
  Evergreen runtime from Microsoft.

With that, from `src-tauri/`:

```powershell
cargo run          # dev run
cargo test         # store/data-model tests
cargo tauri build  # optional: produce an installer (needs the Tauri CLI)
```

> A frontend build step is intentionally **not** required — the Phase 1 UI is
> static HTML/JS under `src/`, pointed at by `frontendDist` in
> `tauri.conf.json`. `withGlobalTauri` exposes `invoke` without a bundler, so
> Node is not needed to run Phase 1. React + a bundler are introduced in a later
> UI phase.

### This machine (no MSVC / no admin) — GNU toolchain

This repo was scaffolded on a box without Visual Studio. The no-admin path uses
Rust's **GNU** toolchain plus a **portable MinGW-w64** (both installed under
`%USERPROFILE%`, no admin required):

- Rust GNU: `rustup-init.exe -y --default-host x86_64-pc-windows-gnu`
- Portable MinGW-w64 (winlibs UCRT) extracted to `%USERPROFILE%\tools\mingw64`.

Then build/run with the toolchains on `PATH`:

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:USERPROFILE\tools\mingw64\bin;$env:Path"
cd src-tauri
cargo run
```

Both paths produce the same app; the only difference is which C toolchain compiles
the bundled SQLite and links the binary.

---

## How to test Phase 1

From `src-tauri/` (with the appropriate toolchain on `PATH`):

**1. Unit tests — data model & store round-trips**

The store lives in its own Tauri-free crate (`crates/core`) precisely so it can be
built and tested in isolation (`§5`):

```powershell
cd crates/core
cargo test
```

Covers: migrations run on a fresh DB, Steam upsert is idempotent (same app id
never duplicates a row), a manual session with a note is marked `captured`, and
the crash-recovery query finds `in_progress` sessions.

> On the reference MSVC toolchain, `cargo test` also runs cleanly for the
> `src-tauri` crate. Under the improvised **GNU** toolchain used to scaffold this
> repo, the *Tauri* crate's test harness fails to launch (a MinGW resource/manifest
> quirk — `multiple non-default manifests`); the app binary itself builds and runs
> fine. Keeping the store in `crates/core` sidesteps this entirely for the tests
> that matter.

**2. Run the app**

```powershell
cargo run
```

Expect:

- A **Thusfar** window opens (library panel + store health).
- A **tray icon** appears. Right-click → *Open Thusfar*, *Pause/Resume watching*,
  *Quit Thusfar*. Left-click opens the window.
- **Close the window** (the X) → it **hides**; the app keeps running in the tray.
  Re-open from the tray. Only *Quit* actually exits.
- In the window:
  - **Store** card shows the DB path (`%APPDATA%\com.thusfar.app\thusfar.db`) and
    live row counts.
  - **Add a game** → type a name → it appears in the Library and the counts bump.
  - **Log a session** on a game row → fill *Where am I? / What's next? / Don't
    forget* → Save. The row shows the recap line; sessions + notes counts bump.
  - The **watching** indicator (top-right) and the tray *Pause/Resume* item share
    one flag — toggling either updates the other on next open.

**3. Verify persistence & autostart**

- Quit from the tray, relaunch → your games/sessions are still there (SQLite on
  disk).
- Autostart: after the first run, check
  `HKCU:\Software\Microsoft\Windows\CurrentVersion\Run` for a `Thusfar` entry
  (registered via the autostart plugin).

**4. Inspect the database directly (optional)**

```powershell
# any SQLite browser, or:
sqlite3 "$env:APPDATA\com.thusfar.app\thusfar.db" ".tables"
```

You should see `games`, `sessions`, `notes`.

---

## Project layout

```
thusfar/
├─ BUILD_SPEC.md            # product spec (source of truth)
├─ src/                     # static frontend (no build step) — Phase 1 UI
│  ├─ index.html
│  ├─ main.js               # talks to the Rust core via Tauri `invoke`
│  └─ styles.css
├─ crates/
│  └─ core/                 # thusfar-core: the store — no Tauri dependency (§5)
│     ├─ Cargo.toml
│     └─ src/
│        ├─ lib.rs          # the store API — single coupling point (§5) + tests
│        ├─ models.rs       # tables, enums, payloads (§6)
│        └─ schema.rs       # migrations
└─ src-tauri/
   ├─ Cargo.toml            # depends on ../crates/core
   ├─ tauri.conf.json
   ├─ build.rs
   ├─ capabilities/default.json
   ├─ icons/                # placeholder app/tray icons
   └─ src/
      ├─ main.rs            # thin launcher
      ├─ lib.rs             # app wiring: state, plugins, tray, window behaviour
      ├─ commands.rs        # Tauri command surface (store-facing)
      └─ tray.rs            # system tray (§14)
```

## Notes on the store shape

- All timestamps are stored as **ISO-8601 UTC text** (`§6`); converted to local
  only for display.
- `sessions` identify by **Steam app id** as the primary key concept (`§8`);
  `exe_names` is a supporting JSON hint.
- The store exposes `start_session` (persists `in_progress` immediately for crash
  recovery) and `log_manual_session` (the one-shot manual write path) so both the
  future watcher and the manual button share exactly one code path (`§5`).
