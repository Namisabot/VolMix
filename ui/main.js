// VolMix Oberfläche: holt jede Sekunde den Zustand aus Rust und schickt Änderungen zurück.
const { invoke } = window.__TAURI__.core;

// Zustand für die Glas-Flächen (siehe scheduleGlass weiter unten)
let glassPending = false;
let lastGlass = "";

// ---------- Symbole (eigene, einfache SVGs) ----------
const ICONS = {
  speaker0: '<svg viewBox="0 0 24 24"><path d="M4 9.5h3.2L12 5.2v13.6l-4.8-4.3H4z"/></svg>',
  speaker1: '<svg viewBox="0 0 24 24"><path d="M4 9.5h3.2L12 5.2v13.6l-4.8-4.3H4z"/><path d="M15 9.2a4 4 0 0 1 0 5.6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>',
  speaker2: '<svg viewBox="0 0 24 24"><path d="M4 9.5h3.2L12 5.2v13.6l-4.8-4.3H4z"/><path d="M15 9.2a4 4 0 0 1 0 5.6M17.6 6.6a7.6 7.6 0 0 1 0 10.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>',
  muted: '<svg viewBox="0 0 24 24"><path d="M4 9.5h3.2L12 5.2v13.6l-4.8-4.3H4z"/><path d="M15.5 9.5l5 5m0-5l-5 5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>',
  builtin: '<svg viewBox="0 0 24 24"><path d="M5 6.5A1.5 1.5 0 0 1 6.5 5h11A1.5 1.5 0 0 1 19 6.5V15H5z" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M2.5 17h19l-1 2h-17z"/></svg>',
  bluetooth: '<svg viewBox="0 0 24 24"><path d="M4.5 15v-2.5a7.5 7.5 0 0 1 15 0V15" fill="none" stroke="currentColor" stroke-width="1.8"/><rect x="3.5" y="13.5" width="4" height="6.5" rx="1.6"/><rect x="16.5" y="13.5" width="4" height="6.5" rx="1.6"/></svg>',
  usb: '<svg viewBox="0 0 24 24"><rect x="6" y="4" width="12" height="16" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.8"/><circle cx="12" cy="14" r="2.8"/><circle cx="12" cy="8" r="1.3"/></svg>',
  hdmi: '<svg viewBox="0 0 24 24"><rect x="3" y="4.5" width="18" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8.5 20h7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>',
  airplay: '<svg viewBox="0 0 24 24"><path d="M7 16.5a7 7 0 1 1 10 0" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M9.6 13.6a3.3 3.3 0 1 1 4.8 0" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M12 15l4 5H8z"/></svg>',
  other: '<svg viewBox="0 0 24 24"><rect x="6" y="3.5" width="12" height="17" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.8"/><circle cx="12" cy="14.5" r="3"/><circle cx="12" cy="7.5" r="1.2"/></svg>',
  eye: '<svg viewBox="0 0 24 24"><path d="M2.8 12s3.3-6 9.2-6 9.2 6 9.2 6-3.3 6-9.2 6-9.2-6-9.2-6z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><circle cx="12" cy="12" r="2.7"/></svg>',
  eyeOff: '<svg viewBox="0 0 24 24"><path d="M2.8 12s3.3-6 9.2-6 9.2 6 9.2 6-3.3 6-9.2 6-9.2-6-9.2-6z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><circle cx="12" cy="12" r="2.7"/><path d="M4.5 4.5l15 15" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>',
};
const speakerIcon = (muted, v) => (muted || v === 0 ? ICONS.muted : v < 0.34 ? ICONS.speaker0 : v < 0.67 ? ICONS.speaker1 : ICONS.speaker2);
const pctText = (v) => Math.round(v * 100) + " %";

// ---------- Befehle an Rust: pro Regler immer nur der neueste Wert, in Reihenfolge ----------
const queues = new Map();
function send(id, cmd, args) {
  let q = queues.get(id);
  if (!q) queues.set(id, (q = { busy: false, next: null }));
  q.next = { cmd, args };
  if (!q.busy) pump(q);
}
async function pump(q) {
  q.busy = true;
  while (q.next) {
    const { cmd, args } = q.next;
    q.next = null;
    try { await invoke(cmd, args); } catch (e) { flashError(String(e)); }
  }
  q.busy = false;
}

// Während der Nutzer etwas ändert, Werte vom Server kurz ignorieren (sonst springt der Regler).
const holdUntil = new Map();
const hold = (id) => holdUntil.set(id, Date.now() + 900);
const held = (id) => (holdUntil.get(id) || 0) > Date.now();

function setFill(slider, v) { slider.style.setProperty("--p", Math.round(v * 100) + "%"); }

const errorBox = document.getElementById("error");
function showError(msg) {
  msg = msg || "";
  if (errorBox.textContent === msg && errorBox.hidden === !msg) return;
  errorBox.textContent = msg;
  errorBox.hidden = !msg;
  scheduleGlass();
}
// Fehler aus der Oberfläche selbst bleiben ein paar Sekunden stehen.
let localError = "";
let localErrorUntil = 0;
function flashError(msg) {
  localError = msg;
  localErrorUntil = Date.now() + 6000;
  showError(msg);
}

// ---------- Systembereich ----------
const out = {
  name: document.getElementById("deviceName"),
  btn: document.getElementById("deviceBtn"),
  mute: document.getElementById("outMute"),
  slider: document.getElementById("outSlider"),
  pct: document.getElementById("outPct"),
  list: document.getElementById("deviceList"),
  state: null,
};

out.slider.addEventListener("input", () => {
  const v = out.slider.value / 100;
  hold("out");
  out.state.volume = v;
  if (out.state.muted && v > 0 && out.state.can_mute) {
    out.state.muted = false;
    send("outmute", "set_output_muted", { muted: false });
  }
  paintOutput();
  send("outvol", "set_output_volume", { volume: v });
});
out.mute.addEventListener("click", () => {
  if (!out.state) return;
  hold("out");
  out.state.muted = !out.state.muted;
  paintOutput();
  send("outmute", "set_output_muted", { muted: out.state.muted });
});
const moreBtn = document.getElementById("moreBtn");
const moreList = document.getElementById("moreList");
function closeDrawers() {
  out.list.hidden = true;
  moreList.hidden = true;
  out.btn.classList.remove("active");
  moreBtn.classList.remove("active");
  scheduleGlass();
}
out.btn.addEventListener("click", () => {
  const open = out.list.hidden;
  closeDrawers();
  out.list.hidden = !open;
  out.btn.classList.toggle("active", open);
  if (open) paintDevices();
  scheduleGlass();
});
moreBtn.addEventListener("click", () => {
  const open = moreList.hidden;
  closeDrawers();
  moreList.hidden = !open;
  moreBtn.classList.toggle("active", open);
  if (open) loadLogin();
  scheduleGlass();
});
document.getElementById("quitBtn").addEventListener("click", () => invoke("quit"));

// ---------- Beim Anmelden starten ----------
const loginBtn = document.getElementById("loginBtn");
const loginHint = document.getElementById("loginHint");
let login = null;
function paintLogin() {
  if (!login) return;
  loginBtn.classList.toggle("on", login.enabled);
  loginBtn.setAttribute("aria-checked", String(login.enabled));
  let hint = "";
  if (login.needs_approval) hint = "Bitte in den Systemeinstellungen erlauben";
  else if (login.not_installed && !login.enabled) hint = "Zuerst in den Ordner „Programme“ ziehen";
  loginHint.textContent = hint;
  loginHint.hidden = !hint;
  loginBtn.title = login.needs_approval ? "Öffnet Systemeinstellungen > Anmeldeobjekte" : "";
  scheduleGlass();
}
async function loadLogin() {
  try {
    login = await invoke("get_login_item");
    paintLogin();
  } catch (e) {
    flashError(String(e));
  }
}
loginBtn.addEventListener("click", async () => {
  if (!login) return;
  if (login.needs_approval) {
    invoke("open_login_settings").catch(() => {});
    return;
  }
  try {
    login = await invoke("set_login_item", { enabled: !login.enabled });
    paintLogin();
  } catch (e) {
    flashError(String(e));
    loadLogin();
  }
});
if (window.__TAURI__.app) {
  Promise.all([window.__TAURI__.app.getVersion(), invoke("build_label").catch(() => null)])
    .then(([v, label]) => (document.getElementById("version").textContent = "VolMix " + v + (label ? " · " + label : "")))
    .catch(() => {});
}

function paintOutput() {
  const s = out.state;
  if (!s) return;
  const cur = s.devices.find((d) => d.id === s.current);
  out.name.textContent = cur ? cur.name : "Kein Ausgabegerät";
  out.btn.innerHTML = ICONS[cur ? cur.kind : "other"] || ICONS.other;
  const hasVol = s.volume !== null && s.volume !== undefined;
  out.slider.disabled = !hasVol;
  out.mute.disabled = !s.can_mute;
  const v = hasVol ? s.volume : 0;
  if (!held("out")) out.slider.value = Math.round(v * 100);
  setFill(out.slider, v);
  out.pct.textContent = !hasVol ? "–" : s.muted ? "stumm" : pctText(v);
  out.mute.innerHTML = speakerIcon(s.muted, v);
  out.mute.title = s.muted ? "Ton einschalten" : "Stumm schalten";
}

function paintDevices() {
  const s = out.state;
  if (!s) return;
  out.list.replaceChildren(
    ...s.devices.map((d) => {
      const b = document.createElement("button");
      b.className = "drawer-item" + (d.id === s.current ? " current" : "");
      b.innerHTML = `<span class="item-icon">${ICONS[d.kind] || ICONS.other}</span><span class="item-name"></span>`;
      b.querySelector(".item-name").textContent = d.name;
      b.addEventListener("click", async () => {
        s.current = d.id;
        closeDrawers();
        paintOutput();
        try { await invoke("set_output_device", { id: d.id }); } catch (e) { flashError(String(e)); }
        refresh();
      });
      return b;
    })
  );
}

// ---------- Apps ----------
const list = document.getElementById("apps");
const empty = document.getElementById("empty");
const rows = new Map(); // key -> Zeile

// App aus- oder wieder einblenden. Die Oberfläche reagiert sofort, Rust speichert es.
async function setHidden(key, hidden) {
  try {
    await invoke("set_hidden", { key, hidden });
  } catch (e) {
    flashError(String(e));
  }
  refresh();
}

function makeRow(app) {
  const el = document.createElement("div");
  el.className = "tile glass app";
  el.innerHTML = `
    ${app.icon ? `<img class="app-icon" alt="" src="${app.icon}">` : `<div class="app-icon placeholder"></div>`}
    <div class="app-main">
      <div class="app-head"><span class="app-name"></span><button class="hide-btn" title="Ausblenden">${ICONS.eyeOff}</button><span class="pct"></span></div>
      <div class="slider-row">
        <button class="icon-btn mute"></button>
        <input type="range" min="0" max="100" step="1">
      </div>
    </div>`;
  const r = {
    el,
    app,
    name: el.querySelector(".app-name"),
    pct: el.querySelector(".pct"),
    mute: el.querySelector(".mute"),
    slider: el.querySelector("input"),
  };
  r.slider.setAttribute("aria-label", "Lautstärke " + app.name);
  const hideBtn = el.querySelector(".hide-btn");
  hideBtn.setAttribute("aria-label", app.name + " ausblenden");
  hideBtn.addEventListener("click", () => {
    rows.delete(app.key);
    el.remove();
    empty.hidden = rows.size > 0;
    scheduleGlass();
    setHidden(app.key, true);
  });

  r.slider.addEventListener("input", () => {
    const v = r.slider.value / 100;
    hold(app.key);
    r.app.volume = v;
    if (r.app.muted && v > 0) {
      r.app.muted = false;
      send("mute:" + app.key, "set_muted", { key: app.key, muted: false });
    }
    paintRow(r);
    send("vol:" + app.key, "set_volume", { key: app.key, volume: v });
  });
  r.mute.addEventListener("click", () => {
    hold(app.key);
    r.app.muted = !r.app.muted;
    paintRow(r);
    send("mute:" + app.key, "set_muted", { key: app.key, muted: r.app.muted });
  });
  return r;
}

function paintRow(r) {
  const a = r.app;
  r.name.textContent = a.name;
  r.pct.textContent = a.muted ? "stumm" : pctText(a.volume);
  if (!held(a.key)) r.slider.value = Math.round(a.volume * 100);
  setFill(r.slider, a.volume);
  r.mute.innerHTML = speakerIcon(a.muted, a.volume);
  r.mute.title = a.muted ? "Ton einschalten" : "Stumm schalten";
  r.el.classList.toggle("muted", a.muted);
  const isSystem = a.key === "system";
  r.el.classList.toggle("idle", !a.playing && !isSystem);
  r.el.title = isSystem
    ? "Systemtöne, Hinweise und andere macOS-Dienste"
    : a.playing ? "" : "Spielt gerade keinen Ton ab. Die Einstellung gilt, sobald die App Ton ausgibt.";
}

// ---------- Ausgeblendete Apps (im ⋯-Menü) ----------
const hiddenSection = document.getElementById("hiddenSection");
const hiddenList = document.getElementById("hiddenList");
let lastHidden = "";
function paintHidden(apps) {
  const key = JSON.stringify(apps.map((a) => [a.key, a.name, a.icon ? 1 : 0]));
  if (key === lastHidden) return;
  lastHidden = key;
  hiddenSection.hidden = apps.length === 0;
  hiddenList.replaceChildren(
    ...apps.map((a) => {
      const b = document.createElement("button");
      b.className = "drawer-item hidden-app";
      b.title = "Wieder einblenden";
      b.innerHTML = `<span class="item-icon">${a.icon ? `<img alt="" src="${a.icon}">` : ICONS.eyeOff}</span><span class="item-name"></span><span class="item-action">${ICONS.eye}</span>`;
      b.querySelector(".item-name").textContent = a.name;
      b.setAttribute("aria-label", a.name + " wieder einblenden");
      b.addEventListener("click", () => {
        b.remove();
        setHidden(a.key, false);
      });
      return b;
    })
  );
  scheduleGlass();
}

// ---------- Daten holen ----------
// Die Reihenfolge der Apps wird nur beim Öffnen übernommen. Solange das Fenster offen
// ist, springen die Zeilen nicht (neue Apps kommen ans Ende).
let reorder = true;
let inflight = false;
async function refresh() {
  if (inflight) return; // nie mehrere Abfragen gleichzeitig
  inflight = true;
  try {
    await refreshInner();
  } finally {
    inflight = false;
  }
}
async function refreshInner() {
  let snap;
  try {
    snap = await invoke("get_state");
  } catch (e) {
    showError(String(e));
    return;
  }
  showError(snap.error || (Date.now() < localErrorUntil ? localError : ""));

  if (!held("out")) out.state = snap.output;
  else if (out.state) {
    out.state.devices = snap.output.devices;
    out.state.current = snap.output.current;
  }
  paintOutput();
  if (!out.list.hidden) paintDevices();

  const seen = new Set();
  for (const app of snap.apps) {
    seen.add(app.key);
    let r = rows.get(app.key);
    if (!r) rows.set(app.key, (r = makeRow(app)));
    if (!held(app.key)) r.app = app;
    else r.app.playing = app.playing;
    paintRow(r);
    if (reorder || !r.el.isConnected) list.append(r.el);
  }
  reorder = false;
  for (const [key, r] of rows) {
    if (!seen.has(key)) {
      r.el.remove();
      rows.delete(key);
    }
  }
  const hidden = snap.hidden || [];
  paintHidden(hidden);
  empty.hidden = snap.apps.length > 0;
  empty.textContent = hidden.length
    ? "Alle Apps sind ausgeblendet. Über ⋯ lassen sie sich wieder einblenden."
    : "Keine geöffneten Apps gefunden.";
  scheduleGlass();
}

// ---------- Echte Glas-Flächen hinter die Bubbles legen ----------
// Rust legt an genau diese Stellen je eine macOS-Glasfläche (Liquid Glass).
function scheduleGlass() {
  if (glassPending) return;
  glassPending = true;
  requestAnimationFrame(() => {
    glassPending = false;
    const rects = [...document.querySelectorAll(".glass")]
      .filter((el) => el.offsetParent !== null)
      .map((el) => {
        const b = el.getBoundingClientRect();
        const radius = parseFloat(getComputedStyle(el).borderTopLeftRadius) || 0;
        return { x: b.left, y: b.top, w: b.width, h: b.height, r: Math.min(radius, b.height / 2) };
      });
    const key = JSON.stringify(rects);
    if (key === lastGlass) return;
    lastGlass = key;
    invoke("set_glass", { rects })
      .then((native) => document.body.classList.toggle("no-native-glass", !native))
      .catch(() => document.body.classList.add("no-native-glass"));
  });
}
{
  document.getElementById("root").addEventListener("scroll", scheduleGlass, { passive: true });
  window.addEventListener("resize", scheduleGlass);
}

// ---------- Fensterhöhe an Inhalt anpassen ----------
const root = document.getElementById("root");
let lastHeight = 0;
new ResizeObserver(() => {
  const h = Math.ceil(root.scrollHeight);
  if (Math.abs(h - lastHeight) >= 1) {
    lastHeight = h;
    invoke("fit_window", { height: h }).catch(() => {});
  }
  scheduleGlass();
}).observe(root);

// Escape schließt das Fenster-Menü bzw. die Geräteliste
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") closeDrawers();
});

refresh();
// Jede Sekunde aktualisieren, aber nur, solange das Fenster zu sehen ist.
setInterval(() => {
  if (!document.hidden) refresh();
}, 1000);
document.addEventListener("visibilitychange", () => {
  if (document.hidden) reorder = true;
  else refresh();
});
window.addEventListener("focus", refresh);
window.addEventListener("blur", () => {
  reorder = true;
  closeDrawers();
});
