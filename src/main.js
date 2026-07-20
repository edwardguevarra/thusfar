// Thusfar main window — library + recap ("get back in") views (§11, §12).
// Vanilla JS over Tauri's `invoke`; no build step. The recap view is the payoff,
// so it gets the visual weight; the player's own words are the hero (§2).

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

let gamesCache = [];
let currentGameId = null;

// --- helpers ---------------------------------------------------------------

function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c])
  );
}

function artUrl(path) {
  return path ? convertFileSrc(path) : null;
}

function fmtDate(iso) {
  if (!iso) return "never";
  return new Date(iso).toLocaleDateString(undefined, {
    year: "numeric", month: "short", day: "numeric",
  });
}

function relTime(iso) {
  if (!iso) return "";
  const days = Math.floor((Date.now() - new Date(iso).getTime()) / 86400000);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days ago`;
  if (days < 30) return `${Math.floor(days / 7)} wk ago`;
  if (days < 365) return `${Math.floor(days / 30)} mo ago`;
  return `${Math.floor(days / 365)} yr ago`;
}

function fmtDur(min) {
  if (min == null) return "—";
  if (min < 60) return `${min}m`;
  const h = Math.floor(min / 60), m = min % 60;
  return m ? `${h}h ${m}m` : `${h}h`;
}

function artNode(path, name, cls) {
  const url = artUrl(path);
  if (url) {
    return `<div class="${cls} has-art"><img src="${url}" alt="" loading="lazy" /></div>`;
  }
  const initial = esc((name || "?").trim()[0] || "?").toUpperCase();
  return `<div class="${cls} placeholder"><span>${initial}</span></div>`;
}

let toastTimer = null;
function toast(msg, kind = "") {
  const t = $("toast");
  t.textContent = msg;
  t.className = `toast ${kind}`;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.add("hidden"), 3200);
}

function noteSnippet(note) {
  if (!note) return null;
  return note.one_line || note.where_am_i || (note.whats_next ? "Next: " + note.whats_next : null) || note.dont_forget;
}

// --- views -----------------------------------------------------------------

function showLibrary() {
  currentGameId = null;
  $("view-recap").classList.add("hidden");
  $("view-library").classList.remove("hidden");
}

async function showRecap(gameId) {
  currentGameId = gameId;
  $("view-library").classList.add("hidden");
  $("view-recap").classList.remove("hidden");
  window.scrollTo(0, 0);
  await renderRecap(gameId);
}

// --- library ---------------------------------------------------------------

async function loadLibrary() {
  gamesCache = await invoke("list_games");
  const grid = $("games-grid");
  const empty = $("empty-library");

  empty.classList.toggle("hidden", gamesCache.length > 0);
  $("lib-meta").textContent = gamesCache.length
    ? `${gamesCache.length} game${gamesCache.length === 1 ? "" : "s"}`
    : "";

  // Populate the log dialog's game datalist.
  $("log-game-list").innerHTML = gamesCache
    .map((g) => `<option value="${esc(g.name)}"></option>`)
    .join("");

  // Fetch latest note per game for the card hint (parallel).
  const notes = await Promise.all(
    gamesCache.map((g) => invoke("latest_note", { gameId: g.id }).catch(() => null))
  );

  grid.innerHTML = gamesCache
    .map((g, i) => {
      const snip = noteSnippet(notes[i]);
      return `
      <button class="game-card" data-id="${g.id}">
        ${artNode(g.art_path, g.name, "card-art")}
        <div class="card-body">
          <div class="card-name">${esc(g.name)}</div>
          <div class="card-sub">${g.source === "manual" ? "manual" : "steam"}</div>
          ${snip ? `<div class="card-recap">“${esc(snip)}”</div>` : `<div class="card-recap muted">no recap yet</div>`}
        </div>
      </button>`;
    })
    .join("");

  grid.querySelectorAll(".game-card").forEach((el) =>
    el.addEventListener("click", () => showRecap(Number(el.dataset.id)))
  );
}

// --- recap -----------------------------------------------------------------

function noteBlock(note, late) {
  if (!note) {
    return `<div class="note-empty">
      ${late ? "This session ended unexpectedly. " : ""}No recap captured yet —
      stop playing to capture one, or use <em>Log a session</em>.
    </div>`;
  }
  if (note.one_line && !note.where_am_i && !note.whats_next && !note.dont_forget) {
    return `<div class="note-card wide"><span class="note-label">Recap</span><p>${esc(note.one_line)}</p></div>`;
  }
  const field = (label, val) =>
    val ? `<div class="note-card"><span class="note-label">${label}</span><p>${esc(val)}</p></div>` : "";
  const inner = field("Where I was", note.where_am_i) +
    field("What's next", note.whats_next) +
    field("Don't forget", note.dont_forget) +
    (note.one_line ? field("Note", note.one_line) : "");
  return inner || `<div class="note-empty">Recap saved with no text.</div>`;
}

async function renderRecap(gameId) {
  let d;
  try {
    d = await invoke("game_detail", { gameId });
  } catch (err) {
    toast(String(err), "err");
    return;
  }
  const g = d.game;
  $("recap-art").innerHTML = artNode(g.art_path, g.name, "recap-art-inner");
  $("recap-name").textContent = g.name;

  const lastSession = d.sessions[0];
  $("recap-meta").innerHTML = [
    d.last_played ? `<span>Last played <strong>${fmtDate(d.last_played)}</strong> · ${relTime(d.last_played)}</span>` : `<span>Not played yet</span>`,
    `<span>Total <strong>${fmtDur(d.total_minutes)}</strong></span>`,
    lastSession && lastSession.playtime_delta != null ? `<span>Last session <strong>${fmtDur(lastSession.playtime_delta)}</strong></span>` : "",
    `<span class="src-badge">${g.source}</span>`,
  ].filter(Boolean).join("");

  $("recap-notes").innerHTML = noteBlock(d.latest_note, false);

  // Session history (skip the row whose note is already shown as the hero if it's the latest).
  const rows = d.sessions.map((s) => {
    const snip = noteSnippet(s.note);
    const state = s.capture_state;
    const badge =
      state === "captured" ? `<span class="pill good">captured</span>`
      : state === "skipped" ? `<span class="pill">skipped</span>`
      : state === "pending" ? `<span class="pill warn">pending</span>`
      : `<span class="pill dim">not prompted</span>`;
    return `<li class="session-row">
      <div class="s-date">${fmtDate(s.started_at)}<span class="muted"> · ${relTime(s.started_at)}</span></div>
      <div class="s-dur">${fmtDur(s.playtime_delta)}</div>
      <div class="s-note">${snip ? esc(snip) : `<span class="muted">—</span>`}</div>
      <div class="s-state">${badge}</div>
    </li>`;
  }).join("");
  $("recap-sessions").innerHTML = rows || `<li class="muted">No sessions recorded yet.</li>`;

  $("recap-log").onclick = () => openLogDialog(g.id, g.name);
}

// --- watching toggle -------------------------------------------------------

function paintWatching(on) {
  $("watch-dot").classList.toggle("off", !on);
  $("watch-label").textContent = on ? "watching" : "paused";
}

$("watch-toggle").addEventListener("click", async () => {
  const turningOn = $("watch-label").textContent !== "watching";
  const now = await invoke("set_watching", { on: turningOn });
  paintWatching(now);
});

// --- steam refresh ---------------------------------------------------------

$("btn-refresh-steam").addEventListener("click", async () => {
  const btn = $("btn-refresh-steam");
  btn.disabled = true;
  const old = btn.textContent;
  btn.textContent = "Scanning…";
  try {
    const r = await invoke("refresh_steam_library");
    toast(r.steam_found ? `Steam: ${r.discovered} found, ${r.synced} synced.` : "Steam not found — use manual add/log.",
          r.steam_found ? "ok" : "");
    await loadLibrary();
  } catch (err) {
    toast(String(err), "err");
  } finally {
    btn.disabled = false;
    btn.textContent = old;
  }
});

// --- add game --------------------------------------------------------------

$("btn-add-game").addEventListener("click", () => {
  $("add-name").value = "";
  $("dialog-add-game").showModal();
  setTimeout(() => $("add-name").focus(), 30);
});

$("dialog-add-game").addEventListener("close", async function () {
  if (this.returnValue !== "save") return;
  const name = $("add-name").value.trim();
  if (!name) return;
  try {
    await invoke("add_manual_game", { name });
    toast(`Added “${name}”.`, "ok");
    await loadLibrary();
  } catch (err) {
    toast(String(err), "err");
  }
});

// --- log a session ---------------------------------------------------------

let logGameId = null;

function openLogDialog(gameId = null, gameName = null) {
  logGameId = gameId;
  const row = $("log-game-row");
  if (gameId) {
    row.classList.add("hidden");
    $("log-title").textContent = `Log a session — ${gameName}`;
  } else {
    row.classList.remove("hidden");
    $("log-game").value = "";
    $("log-title").textContent = "Log a session";
  }
  $("log-minutes").value = 30;
  $("log-where").value = "";
  $("log-next").value = "";
  $("log-forget").value = "";
  $("dialog-log").showModal();
}

$("btn-log").addEventListener("click", () => openLogDialog());

$("dialog-log").addEventListener("close", async function () {
  if (this.returnValue !== "save") return;

  let gameId = logGameId;
  if (gameId == null) {
    const name = $("log-game").value.trim();
    if (!name) { toast("Pick or name a game first.", "err"); return; }
    const existing = gamesCache.find((g) => g.name.toLowerCase() === name.toLowerCase());
    try {
      gameId = existing ? existing.id : await invoke("add_manual_game", { name });
    } catch (err) { toast(String(err), "err"); return; }
  }

  try {
    await invoke("log_session", {
      gameId,
      minutes: Number($("log-minutes").value) || 0,
      note: {
        where_am_i: $("log-where").value,
        whats_next: $("log-next").value,
        dont_forget: $("log-forget").value,
        one_line: null,
      },
    });
    toast("Session logged.", "ok");
    await loadLibrary();
    if (currentGameId === gameId) await renderRecap(gameId);
  } catch (err) {
    toast(String(err), "err");
  }
});

// --- navigation ------------------------------------------------------------

$("recap-back").addEventListener("click", showLibrary);
$("brand-home").addEventListener("click", showLibrary);

// --- cover-art settings (IGDB, §13) ----------------------------------------

let igdbStatus = null;
const TWITCH_URL = "https://dev.twitch.tv/console/apps";

async function loadIgdbStatus() {
  try {
    igdbStatus = await invoke("igdb_status");
  } catch { igdbStatus = null; }
  paintNudge();
  return igdbStatus;
}

function paintNudge() {
  const nudge = $("art-nudge");
  const dismissed = localStorage.getItem("artNudgeDismissed") === "1";
  const show = igdbStatus && !igdbStatus.configured && igdbStatus.games_total > 0 && !dismissed;
  nudge.classList.toggle("hidden", !show);
}

function renderSettings() {
  const s = igdbStatus || { configured: false, from_env: false, games_total: 0, games_with_art: 0 };
  const connected = $("settings-connected"), env = $("settings-env"), setup = $("settings-setup");
  connected.classList.add("hidden"); env.classList.add("hidden"); setup.classList.add("hidden");

  if (s.from_env) {
    env.classList.remove("hidden");
  } else if (s.configured) {
    connected.classList.remove("hidden");
    $("connected-text").textContent = s.client_id_hint ? `Connected (key ${s.client_id_hint})` : "Connected";
    const pct = s.games_total ? Math.round((s.games_with_art / s.games_total) * 100) : 0;
    $("art-bar").style.width = pct + "%";
    $("art-count").textContent = `${s.games_with_art} of ${s.games_total} games have art`;
  } else {
    setup.classList.remove("hidden");
    $("btn-cancel-setup").classList.add("hidden");
  }
}

function openSettings() {
  $("settings-msg").textContent = "";
  loadIgdbStatus().then(() => {
    renderSettings();
    $("dialog-settings").showModal();
  });
}

$("btn-settings").addEventListener("click", openSettings);
$("nudge-setup").addEventListener("click", openSettings);
$("nudge-dismiss").addEventListener("click", () => {
  localStorage.setItem("artNudgeDismissed", "1");
  paintNudge();
});

$("btn-open-twitch").addEventListener("click", () =>
  invoke("open_external", { url: TWITCH_URL }).catch((e) => toast(String(e), "err"))
);

$("btn-change-creds").addEventListener("click", () => {
  $("settings-connected").classList.add("hidden");
  $("settings-setup").classList.remove("hidden");
  $("btn-cancel-setup").classList.remove("hidden");
  $("in-client-id").value = "";
  $("in-client-secret").value = "";
});

$("btn-cancel-setup").addEventListener("click", () => { renderSettings(); $("settings-msg").textContent = ""; });

$("btn-connect").addEventListener("click", async () => {
  const client_id = $("in-client-id").value.trim();
  const client_secret = $("in-client-secret").value.trim();
  const msg = $("settings-msg");
  if (!client_id || !client_secret) { msg.className = "settings-msg err"; msg.textContent = "Enter both the Client ID and Client Secret."; return; }
  const btn = $("btn-connect");
  btn.disabled = true; const old = btn.textContent; btn.textContent = "Connecting…";
  msg.className = "settings-msg"; msg.textContent = "Validating with IGDB…";
  try {
    igdbStatus = await invoke("save_igdb_credentials", { clientId: client_id, clientSecret: client_secret });
    msg.className = "settings-msg ok"; msg.textContent = "Connected — fetching cover art…";
    renderSettings();
    paintNudge();
    toast("Cover art connected — filling in…", "ok");
    await loadLibrary();
  } catch (err) {
    msg.className = "settings-msg err"; msg.textContent = String(err);
  } finally {
    btn.disabled = false; btn.textContent = old;
  }
});

async function refreshArt() {
  const ids = ["btn-refresh-art", "btn-refresh-art-env"];
  ids.forEach((i) => { const b = $(i); if (b) b.disabled = true; });
  toast("Fetching cover art…");
  try {
    const n = await invoke("enrich_now");
    toast(n > 0 ? `Added art for ${n} game${n === 1 ? "" : "s"}.` : "No new art found.", "ok");
    await loadIgdbStatus(); renderSettings(); await loadLibrary();
  } catch (err) {
    toast(String(err), "err");
  } finally {
    ids.forEach((i) => { const b = $(i); if (b) b.disabled = false; });
  }
}
$("btn-refresh-art").addEventListener("click", refreshArt);
$("btn-refresh-art-env").addEventListener("click", refreshArt);

$("btn-disconnect").addEventListener("click", async () => {
  try {
    igdbStatus = await invoke("clear_igdb_credentials");
    renderSettings(); paintNudge();
    toast("Disconnected. Cached art is kept.", "ok");
  } catch (err) { toast(String(err), "err"); }
});

// --- live updates ----------------------------------------------------------

// Coalesce the burst of refreshes that enrichment emits (one per cover) so the
// grid re-renders smoothly rather than thrashing.
let refreshTimer = null;
listen("library:refresh", () => {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(async () => {
    await loadLibrary();
    if (currentGameId != null) await renderRecap(currentGameId);
    await loadIgdbStatus();
    if ($("dialog-settings").open) renderSettings();
  }, 350);
});

// Refresh on focus so background watcher/enrichment changes show up.
window.addEventListener("focus", () => {
  loadLibrary().then(() => { if (currentGameId != null) renderRecap(currentGameId); });
  loadIgdbStatus();
});

// --- boot ------------------------------------------------------------------

(async function boot() {
  try {
    const h = await invoke("db_health");
    paintWatching(h.watching);
  } catch {}
  await loadLibrary();
  await loadIgdbStatus();
})();
