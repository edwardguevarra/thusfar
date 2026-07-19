// Phase 1 frontend. Talks to the Rust core over Tauri's `invoke`. No build step,
// no framework — a static page is enough to prove the store round-trips end to
// end. React + the real capture/recap UI land in later phases.

const invoke = window.__TAURI__.core.invoke;

const $ = (id) => document.getElementById(id);

// --- Store health ----------------------------------------------------------

async function refreshHealth() {
  try {
    const h = await invoke("db_health");
    $("db-path").textContent = h.db_path;
    $("c-games").textContent = h.games;
    $("c-sessions").textContent = h.sessions;
    $("c-notes").textContent = h.notes;
    setWatching(h.watching);
  } catch (err) {
    $("db-path").textContent = "error: " + err;
  }
}

// --- Watching indicator (tray + UI share the same flag) --------------------

function setWatching(on) {
  $("watch-dot").classList.toggle("off", !on);
  $("watch-label").textContent = on ? "watching" : "paused";
  $("watch-toggle").textContent = on ? "Pause" : "Resume";
}

$("watch-toggle").addEventListener("click", async () => {
  const on = $("watch-label").textContent === "paused"; // about to turn on?
  const now = await invoke("set_watching", { on });
  setWatching(now);
});

// --- Library ---------------------------------------------------------------

function fmtDate(iso) {
  if (!iso) return "never";
  const d = new Date(iso);
  return d.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function recapLine(note) {
  if (!note) return null;
  if (note.one_line) return note.one_line;
  if (note.where_am_i) return note.where_am_i;
  if (note.whats_next) return "Next: " + note.whats_next;
  return null;
}

async function refreshGames() {
  const games = await invoke("list_games");
  const list = $("games");
  list.innerHTML = "";
  $("games-empty").classList.toggle("hidden", games.length > 0);

  for (const g of games) {
    // Pull the latest recap + sessions per game so the row hints at content —
    // a small preview of the real library/recap view (§11, §12).
    const [note, sessions] = await Promise.all([
      invoke("latest_note", { gameId: g.id }),
      invoke("sessions_for_game", { gameId: g.id }),
    ]);
    const last = sessions[0];
    const recap = recapLine(note);

    const li = document.createElement("li");
    li.className = "game";
    li.innerHTML = `
      <div class="game-main">
        <div class="game-name">${escapeHtml(g.name)}<span class="badge">${g.source}</span></div>
        <div class="game-sub">
          ${sessions.length} session${sessions.length === 1 ? "" : "s"} ·
          last played ${fmtDate(last && last.started_at)}
        </div>
        ${recap ? `<div class="game-recap">“${escapeHtml(recap)}”</div>` : ""}
      </div>
      <button class="ghost" data-log="${g.id}" data-name="${escapeHtml(g.name)}">Log a session</button>
    `;
    list.appendChild(li);
  }

  list.querySelectorAll("[data-log]").forEach((btn) => {
    btn.addEventListener("click", () => openLogDialog(Number(btn.dataset.log), btn.dataset.name));
  });
}

// --- Add a game ------------------------------------------------------------

$("add-game-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const name = $("game-name").value.trim();
  const msg = $("add-game-msg");
  if (!name) return;
  try {
    await invoke("add_manual_game", { name });
    $("game-name").value = "";
    msg.textContent = `Added “${name}”.`;
    msg.className = "msg ok";
    await Promise.all([refreshGames(), refreshHealth()]);
  } catch (err) {
    msg.textContent = String(err);
    msg.className = "msg err";
  }
});

// --- Log a session ---------------------------------------------------------

let logGameId = null;

function openLogDialog(gameId, name) {
  logGameId = gameId;
  $("log-title").textContent = `Log a session — ${name}`;
  $("log-minutes").value = 30;
  $("log-where").value = "";
  $("log-next").value = "";
  $("log-forget").value = "";
  $("log-dialog").showModal();
}

$("log-form").addEventListener("submit", async (e) => {
  // The dialog form has two submit buttons; only "save" writes.
  const action = e.submitter && e.submitter.value;
  if (action !== "save") return; // cancel just closes
  if (logGameId == null) return;

  await invoke("log_session", {
    gameId: logGameId,
    minutes: Number($("log-minutes").value) || 0,
    note: {
      where_am_i: $("log-where").value,
      whats_next: $("log-next").value,
      dont_forget: $("log-forget").value,
      one_line: null,
    },
  });
  await Promise.all([refreshGames(), refreshHealth()]);
});

$("refresh").addEventListener("click", () => Promise.all([refreshHealth(), refreshGames()]));

// --- Steam library refresh (§7) -------------------------------------------

$("refresh-steam").addEventListener("click", async () => {
  const btn = $("refresh-steam");
  const status = $("steam-status");
  btn.disabled = true;
  btn.textContent = "Scanning…";
  try {
    const r = await invoke("refresh_steam_library");
    if (!r.steam_found) {
      status.textContent = "Steam not found — use manual add/log.";
    } else {
      status.textContent = `Steam: ${r.discovered} found, ${r.synced} synced.`;
    }
    await Promise.all([refreshGames(), refreshHealth()]);
  } catch (err) {
    status.textContent = String(err);
  } finally {
    btn.disabled = false;
    btn.textContent = "Refresh Steam library";
  }
});

// --- utils -----------------------------------------------------------------

function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c])
  );
}

// --- boot ------------------------------------------------------------------

refreshHealth();
refreshGames();
