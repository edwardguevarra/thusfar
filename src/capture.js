// Capture prompt window (§10). Loads the head of the capture queue, lets the
// player answer in one line or three structured fields (or skip), then advances
// to the next queued prompt or closes. The player's own words are the whole
// point (§2), so the text fields lead and auto-context is secondary.

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen, emit } = window.__TAURI__.event;
const { getCurrentWindow } = window.__TAURI__.window;
const $ = (id) => document.getElementById(id);

let current = null; // the CaptureView being shown

function fmtDur(min) {
  if (min == null) return null;
  if (min < 60) return `${min}m`;
  const h = Math.floor(min / 60), m = min % 60;
  return m ? `${h}h ${m}m` : `${h}h`;
}
function fmtDate(iso) {
  return iso ? new Date(iso).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" }) : null;
}

function artNode(path, name) {
  const url = path ? convertFileSrc(path) : null;
  if (url) return `<img src="${url}" alt="" />`;
  const initial = ((name || "?").trim()[0] || "?").toUpperCase();
  return `<span class="cap-art-initial">${initial}</span>`;
}

function clearFields() {
  $("cap-oneline").value = "";
  $("cap-where").value = "";
  $("cap-next").value = "";
  $("cap-forget").value = "";
  $("detail").classList.add("hidden");
  $("toggle-detail").textContent = "＋ Add structured detail";
}

async function load() {
  try {
    current = await invoke("capture_current");
  } catch (e) {
    current = null;
  }
  if (!current) {
    getCurrentWindow().close();
    return;
  }

  $("cap-name").textContent = current.name;
  $("cap-art").innerHTML = artNode(current.art_path, current.name);
  $("late-banner").classList.toggle("hidden", !current.late);

  const bits = [];
  const dur = fmtDur(current.minutes);
  if (dur) bits.push(`Played <strong>${dur}</strong> this session`);
  const last = fmtDate(current.last_played);
  if (last) bits.push(`last played ${last}`);
  $("cap-context").innerHTML = bits.join(" · ");

  $("cap-remaining").textContent = current.remaining > 0
    ? `${current.remaining} more queued`
    : "";

  clearFields();
  setTimeout(() => $("cap-oneline").focus(), 40);
}

function collectNote() {
  return {
    where_am_i: $("cap-where").value,
    whats_next: $("cap-next").value,
    dont_forget: $("cap-forget").value,
    one_line: $("cap-oneline").value,
  };
}

async function submit(skip) {
  if (!current) return;
  const payload = { session_id: current.session_id, skip, note: skip ? {} : collectNote() };
  let next;
  try {
    next = await invoke("capture_submit", { payload });
  } catch (e) {
    // Even on error, don't trap the user — close.
    next = null;
  }
  emit("library:refresh");
  if (next) {
    current = next;
    // Re-render for the next queued game without reloading the window.
    await load();
  } else {
    getCurrentWindow().close();
  }
}

// --- interactions ----------------------------------------------------------

$("toggle-detail").addEventListener("click", () => {
  const d = $("detail");
  const open = d.classList.toggle("hidden") === false;
  $("toggle-detail").textContent = open ? "– Hide detail" : "＋ Add structured detail";
  if (open) setTimeout(() => $("cap-where").focus(), 30);
});

$("cap-save").addEventListener("click", () => submit(false));
$("cap-skip").addEventListener("click", () => submit(true));

document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") { e.preventDefault(); submit(true); }
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submit(false); }
});

// If the window is reused for a newly-enqueued prompt while already open.
listen("capture:refresh", load);

load();
