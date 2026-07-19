# Build Spec — Thusfar

**Product name:** Thusfar &nbsp;·&nbsp; **Tagline / internal descriptor:** "Where was I?" &nbsp;·&nbsp; **Repo name:** `thusfar`

*Thusfar* — from "the story thus far" — is a desktop app that solves the *"where was I?"*
problem in games. When you put a game down for weeks or months, you forget what you were
doing and either restart or abandon it. This app captures a short recap **the moment you
stop playing** — while the session is still fresh — and shows you a **"get back in" view**
next time, replacing the 30-minute menu stare.

> Naming note: "Thusfar" was checked against app stores, GitHub, npm, and software
> trademarks with no conflicts found in the software/gaming space (one unrelated apparel
> brand exists, different industry). Before any trademark registration or domain purchase,
> confirm against a trademark database and a domain registrar — web checks can't fully
> clear those.

This document is the build spec. It makes all the technical and scope decisions for a
**polished Windows-only v1**. Build to this spec; where something is explicitly deferred
to v2, do not build it, but do not architect in a way that blocks it.

---

## 1. The core insight (do not lose this)

**Capture-on-exit, not recap-on-return.** The app detects a game closing and prompts
the user right then, while the session is fresh — never weeks later when they've
forgotten. Every design decision serves this. If a choice would reintroduce
"interrupt me while I'm playing" friction, or would let an exit go uncaptured, it's
the wrong choice.

Two supporting principles:
- **Even skipping leaves a useful record.** Auto-captured context (art, playtime,
  last-played, timestamp) is always saved, so a skipped prompt still produces a real
  entry.
- **When unsure, log the session but don't prompt.** Better to silently record a
  session than to nag at the wrong moment.

---

## 2. Positioning & differentiation (read before building anything)

There is an adjacent feature in the market — Microsoft's **Xbox PC "Postgame Recaps"**
(began Insider testing Feb 2026) — that also shows a summary after you exit a game and
also runs from the system tray. On the surface it sounds like this app. It is not, and
the difference is the entire reason this product exists. Build deliberately toward the
gap, not into the overlap.

**What that feature is (and what we are NOT):**
- It is an **auto-generated highlights reel**: screenshots/clips you captured,
  achievements you unlocked, playtime, "relevant in-game events."
- It is oriented toward **sharing and re-engagement**, and even surfaces
  **recommendations for other games** on first play.
- It is **passive** — generated *from* achievements and captures, requiring nothing from
  the player.
- It is **Xbox-ecosystem bound** — works with Microsoft Store / Xbox-service games and
  achievements, not the Steam backlog where most PC players actually keep paused games.

**What THIS app is (our defensible core):**
- A **recap-first, self-authored, memory-recovery tool.** The value is the player's own
  words about *where they were* and *what's next* — not a machine-generated montage of
  what happened.
- The payoff is **getting back into a paused game** after weeks or months, replacing the
  30-minute menu stare — not reviewing or sharing a session's highlights.
- The **three structured fields** (*Where am I? · What's next? · Don't forget*) and the
  **"get back in" view** are THE PRODUCT. The auto-context (art, playtime) is only
  supporting scaffolding around them.
- **Steam-library-centric**, covering the storefront the highlights feature does not.

**Design consequences — enforce these throughout the build:**
1. The self-authored notes are the hero of both the capture prompt and the recap view.
   Auto-context must never visually or conceptually outrank them.
2. Do **not** drift toward an achievements/highlights/montage framing, ever. No
   "your session in review," no auto-generated event reels, no game recommendations.
3. The recap view must answer *"where was I and what was I about to do?"* at a glance —
   that question, specifically, is the thing no adjacent feature answers.
4. Keep the capture genuinely low-effort but genuinely *authored* — the point is a fresh
   human memory-dump at exit, which is exactly what a passive highlights feature cannot
   produce.

If a proposed feature would make this app more like an automatic highlights reel, it is
out of scope regardless of how easy it is to build.

---

## 3. What v1 is (scope)

**In scope:**
- Windows only.
- Automatic detection of Steam games starting and stopping.
- A capture prompt that appears on game exit, reliably in the foreground.
- Tiered capture effort: Skip / one-line / three structured fields.
- Automatic context capture: game art, playtime, last-played, timestamp.
- A recap ("get back in") view per game.
- A library/home view listing tracked games with their latest recap.
- Manual "log a session" button for anything not auto-detected (console play,
  emulators, non-Steam games).
- Runs as a lightweight background tray app that auto-starts on login.

**Explicitly deferred to v2 (do not build):**
- Exit-screenshot capture.
- Voice-to-text capture.
- Input-activity monitoring (to detect AFK / idle sessions).
- macOS and Linux support.
- Epic / GOG / other storefront auto-detection (these use the manual-log fallback in v1).
- Emulator game identification (routed to manual-log fallback in v1).
- Cloud sync / accounts. v1 is fully local.

---

## 4. Tech stack (decided)

- **Tauri** (Rust core + web frontend). Chosen over Electron because the process-watcher
  and Steam-library reading are native OS operations that belong in Rust, while the
  prompt and recap UI want fast web-frontend iteration. Also yields a small binary
  suitable for an always-on background app.
- **Frontend:** React + TypeScript inside the Tauri webview. Keep it simple and clean;
  this is a polished consumer app, not a dashboard.
- **Local store:** SQLite via `rusqlite` in the Rust core. All data is local. No network
  except the IGDB metadata calls.
- **Process enumeration:** the `sysinfo` crate.
- **Metadata/art:** IGDB API (Twitch-owned; requires a free Twitch dev app for OAuth).

If any crate above proves unworkable on Windows during the build, substitute the nearest
equivalent and note it in the code — but keep the Tauri + Rust-core + SQLite shape.

---

## 5. Architecture

Three subsystems that communicate **only through the local SQLite store**. They never
call each other directly — the store is the single coupling point. This lets each be
built and tested in isolation, and lets the manual-log button and the auto-watcher both
write sessions through the same path.

```
  CAPTURE                         STORE                    RECAP
  ────────                        ──────                   ──────
  Process watcher  ─┐
  (Steam watchlist) │
                    ├─► writes ─► SQLite ──► reads ──►  Get-back-in view
  Exit detector     │            (games,                Library / home view
  (debounce+focus)  │             sessions,
                    │             notes)
  Capture prompt   ─┤
  Auto-context     ─┘
  (playtime, art)
  IGDB enricher    ─► writes art/metadata into store (async, non-blocking)
  Manual "log a session" button ─► writes a session directly into store
```

---

## 6. Data model (SQLite)

Three core tables. Store **all timestamps in UTC** (handles clock changes, DST, and
timezone moves for free; convert to local only for display).

**`games`**
- `id` (pk)
- `steam_app_id` (nullable — null for manually added / non-Steam games)
- `igdb_id` (nullable)
- `name`
- `install_path` (nullable)
- `art_path` (nullable — local cached cover image)
- `source` (enum: `steam` | `manual`)
- `exe_names` (the actual executable name(s) associated with this game, used for
  process matching; may be multiple)
- `created_at`

**`sessions`**
- `id` (pk)
- `game_id` (fk → games)
- `started_at`
- `ended_at` (nullable — null means "in progress", see crash recovery §9)
- `playtime_delta` (minutes; see §9 for how this is derived)
- `status` (enum: `in_progress` | `completed`)
- `capture_state` (enum: `pending` | `skipped` | `captured` | `not_prompted`)

**`notes`**
- `id` (pk)
- `session_id` (fk → sessions)
- `where_am_i` (text, nullable)
- `whats_next` (text, nullable)
- `dont_forget` (text, nullable)
- `one_line` (text, nullable — used when the user picks the one-line capture tier)
- `created_at`

Notes hang off sessions so a session with a skipped or un-prompted capture still exists
as a row with auto-context and null notes. A session is never blocked from existing by
the absence of a note.

---

## 7. Steam library reading

No Steam API or auth needed — read local files on disk.

1. Read `steamapps/libraryfolders.vdf` (under the Steam install dir; find it via the
   standard registry key / default `Program Files (x86)\Steam` path). This lists every
   library folder, since users spread games across drives.
2. For each library folder, glob `steamapps/*.acf`. Each `.acf` is one installed game and
   gives `appid`, `name`, and `installdir`.
3. Build/refresh the `games` table from these. Resolve the executable name(s) for
   process-matching by inspecting the install directory. **Store the app ID as the
   primary identifier**, not the exe name — see §8 for why this matters.
4. Refresh the library on app start and periodically (e.g. every few minutes) so newly
   installed games appear.

Use a VDF parser crate (e.g. `keyvalues-parser`) rather than hand-rolling the format.

---

## 8. Process watcher + session identification

**Poll** the running process list on an interval (5s is plenty). Each tick, diff against
the previous tick to detect processes that appeared (possible session start) and
disappeared (possible session end).

**Identify sessions by Steam app ID, not by exe name.** This is the single most important
robustness decision and it solves several edge cases at once (launcher-wrapped games,
shared engine executables like `hl2.exe`, generic launcher exes). Prefer resolving "which
Steam app is currently running" over matching a raw process name. Use, in order of
preference:
- Steam's own running-app signal / the ACF state flags on disk, and/or
- process **parent-child ancestry**: a game launched from Steam descends from `steam.exe`.
  Walk `process.parent()` up the tree; if a long-running process traces back to Steam and
  isn't itself Steam or a known launcher, that process *is* the game whatever it's called.

**Handle launcher-wrapped games** (e.g. Cyberpunk's REDprelauncher, Ubisoft Connect, EA
App, Rockstar launcher). The launcher often spawns the real game and then *exits* — so
"the launcher closed" must NOT end the session. Keep a small **denylist** of known
launcher/helper/anti-cheat executables (e.g. `REDprelauncher.exe`, `UbisoftConnect.exe`,
`EABackgroundService.exe`, `EasyAntiCheat.exe`) so these are never themselves logged as
"the game," and so their exit is ignored while the real game process is still alive.

**Debounce** on the close event: record the session start time; when the game ends, only
fire the capture prompt if the session lasted **longer than 10 minutes**. Sub-threshold
sessions are still **logged** (with `capture_state = not_prompted`) so playtime stays
accurate — they just don't prompt. This transparently covers "launched and quit
immediately" and "ran a benchmark / changed settings only."

**Grace-period merge:** when a game process disappears, don't close the session
instantly — start a short countdown (~30–60s). If a game process for the **same app ID**
reappears within the window, treat it as the same session continuing (absorbs the
launcher→game handoff and games that relaunch themselves after applying settings). Scope
the merge strictly to the **same app ID** so a *different* game launching never merges
into the previous one — that correctly yields two separate sessions and two prompts.

Do **not** add any time-based prompting (e.g. "you've played 3 hours, want to capture?").
Exit is the only trigger. This preserves the no-interruption promise.

---

## 9. Playtime, sleep, and crash recovery

**Playtime:** derive it from **Steam's own playtime counter** (the delta in the ACF /
Steam's records across the session) wherever available, and treat a wall-clock timer as
a fallback only. This makes playtime survive sleep/hibernate — if the user shuts the lid
mid-game, wall-clock would wrongly count the sleep hours, but the Steam counter won't. If
you must use the wall-clock fallback, listen for OS suspend/resume and pause the timer
across sleep.

**Crash / force-shutdown recovery:** persist in-progress session state to the store
immediately at session start (`status = in_progress`, `ended_at = null`). If the machine
loses power or the app is killed with a game running, the close event is never seen. On
next app launch, detect any `in_progress` session whose game is no longer running and
offer a **late recap prompt** ("Looks like you were playing X — want to jot down where you
were?"), then mark it completed. This is why in-progress state must be on disk from the
start, not just in memory.

---

## 10. The capture prompt (critical UX)

Fires on a qualifying game exit (session > 10 min). This is the heart of the app, so it
must be reliable and fast.

**Foreground focus is load-bearing.** Many games run borderless- or exclusive-fullscreen.
On exit the prompt must **reliably grab foreground focus, appear on top, and target the
primary monitor** — otherwise it appears behind the dying game window or on the wrong
screen and the whole capture-on-exit thesis silently fails. Treat this as a first-class
requirement, test it against a real fullscreen game, and handle multi-monitor placement
here too.

**Prompt content:**
- Shows the game (name + art) and auto-captured context (playtime this session,
  last-played) so it's oriented and pleasant even if skipped.
- Offers capture tiers, in increasing effort:
  1. **Skip** — records the session with auto-context only (`capture_state = skipped`).
  2. **One line** — a single freeform text box.
  3. **Three structured fields** — *Where am I?* · *What's next?* · *Don't forget*.
- Fast to dismiss. Keyboard-friendly. Should feel like a 5-second interaction, not a form.
- Never stack multiple prompts; if a second qualifying exit happens, queue it.

---

## 11. The recap / "get back in" view (the payoff)

For a given game, this is what the user opens weeks later instead of staring at a menu.
It shows:
- Game art + name, last-played date, total/last-session playtime.
- The most recent captured notes, prominently: *Where I was*, *What's next*,
  *Don't forget* (or the one-line note).
- A history of prior sessions for that game (lighter weight), so they can page back
  further if needed.

Make this view feel like relief — clear, focused, "oh right, that's where I was." It is
the emotional payoff of the whole product; give it real design attention.

---

## 12. Library / home view

- Lists tracked games, most-recently-played first.
- Each row/card shows art, name, last-played, and a one-glance hint of the latest recap.
- Clicking a game opens its recap view.
- A visible **"Log a session"** button for manual entry (console play, emulators,
  non-Steam games) — opens the same capture flow but lets the user pick/name the game.
- Somewhere accessible: **manually add a game** not found via Steam.

---

## 13. IGDB enrichment

- Requires a free Twitch developer app for OAuth credentials (IGDB is Twitch-owned).
  Document the setup steps in the README; read credentials from a local config /
  environment, never hard-code.
- Resolve games by name to fetch cover art (+ optional summary, igdb_id).
- **Batch** the lookups (resolve many games in a couple of requests, not one-per-game)
  and **cache aggressively** — art and metadata don't change. Cache art locally to
  `art_path`.
- Enrichment is **async and non-blocking**: the app is fully functional with just names
  from the ACF files; IGDB art is progressive enhancement that fills in as it resolves.
  Never block the UI or a capture on IGDB.
- Handle IGDB being unreachable gracefully (missing art → clean placeholder, not a broken
  view).

---

## 14. Background app behavior

- Runs as a **lightweight tray/background process that auto-starts on Windows login.**
  This is essential, not polish: capture-on-exit only works if the watcher is alive at
  the moment the game closes. The user should not have to remember to open the app.
- Tray icon with at least: open main window, pause/resume watching, quit.
- Low idle resource use (it's always running). The 5s poll should be cheap.
- The main window (library + recap) is opened from the tray or on demand; closing the
  window does not quit the app.

---

## 15. Known v1 limitations (accept and state honestly in-app where relevant)

- **Console play** can't be auto-detected → manual "log a session."
- **Emulators** (one exe, many games) can't be identified in v1 → manual "log a session."
- **Non-Steam / Epic / GOG** launches aren't auto-detected in v1 → manual add + manual log.
- **AFK / idle inflation:** a session left running while the user walks away will
  over-count playtime, because input monitoring is deferred to v2. The recap is still
  useful; the playtime number is just approximate. Don't try to solve this in v1.

Where a limitation affects the user directly (e.g. a game we can't auto-track), surface a
gentle hint pointing them to manual logging rather than failing silently.

---

## 16. Build priorities (suggested order)

1. Tauri app skeleton + SQLite store + data model + tray/autostart shell.
2. Steam library read → populate `games`.
3. Process watcher with app-ID identification, launcher denylist, debounce, grace-merge.
4. In-progress session persistence + crash-recovery-on-launch.
5. Capture prompt with reliable fullscreen foreground focus + the three tiers.
6. Library view + recap view.
7. Manual "log a session" + manual add game.
8. IGDB enrichment (async, cached) — art fills in.
9. Polish pass: transitions, empty states, placeholder art, tray UX, resource use.

Ship priorities 1–7 as the functional spine; 8–9 make it the polished daily-use v1.

---

## 17. Definition of done for v1

- Launches on login, sits in the tray, watches automatically.
- Correctly starts/stops sessions for normal AND launcher-wrapped Steam games.
- Fires the capture prompt on qualifying exits, reliably in the foreground over a
  fullscreen game, on the primary monitor.
- Skipping still records a useful entry; capturing stores structured notes.
- Recovers gracefully from a crash/force-shutdown with a late recap prompt.
- Recap view genuinely answers "where was I?" at a glance.
- Manual logging works for console/emulator/non-Steam games.
- Art and metadata fill in from IGDB without ever blocking the app.
- Feels like a polished, pleasant, low-friction daily-use app.
- **The self-authored notes are the hero throughout** — the capture prompt and recap
  view center *the player's own words about where they were and what's next*, and the app
  never drifts into an achievements/highlights/montage or game-recommendation framing
  (see §2).
