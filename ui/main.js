// VolMix Oberfläche: holt jede Sekunde den Zustand aus Rust und schickt Änderungen zurück.
const { invoke } = window.__TAURI__.core;

const root = document.getElementById("root");

// ---------- Sprache ----------
// Alle Texte stehen in locales/<sprache>.json; Rust schickt die Tabelle der eingestellten
// Sprache. t(schlüssel, { name: … }) setzt die Platzhalter ein. Im HTML stehen nur die
// Schlüssel (data-i18n: Inhalt, data-i18n-title: Hinweis, data-i18n-label: für VoiceOver).
let texts = {};
let langs = []; // [{ code, name }], zur Auswahl in den Einstellungen
let uiLang = "en";
function t(key, vars) {
  const raw = texts[key] ?? key;
  return vars ? raw.replace(/\{(\w+)\}/g, (m, k) => (k in vars ? String(vars[k]) : m)) : raw;
}
function translatePage() {
  document.documentElement.lang = uiLang;
  for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = t(el.dataset.i18n);
  for (const el of document.querySelectorAll("[data-i18n-title]")) el.title = t(el.dataset.i18nTitle);
  for (const el of document.querySelectorAll("[data-i18n-label]")) el.setAttribute("aria-label", t(el.dataset.i18nLabel));
}
async function loadTexts() {
  try {
    const r = await invoke("get_texts");
    texts = r.texts || {};
    langs = r.langs || [];
    uiLang = r.lang || "en";
  } catch (e) {
    // ohne Tabelle erscheinen die Schlüssel
  }
  translatePage();
}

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
  // Puzzleteil mit kleinem „+“ (Nami-Wunsch): Plugin hinzufügen
  puzzlePlus: '<svg viewBox="0 0 24 24"><path d="M3 9h4.5a2 2 0 1 1 4 0H15v3.5a2 2 0 1 1 0 4V20H3z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M19 2.5v6M16 5.5h6" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>',
  wave: '<svg viewBox="0 0 24 24"><path d="M3 12h2.5l2-5 3 10 3-13 3 13 2-5H21" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  power: '<svg viewBox="0 0 24 24"><path d="M12 4v7" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><path d="M7.5 7a7 7 0 1 0 9 0" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>',
  close: '<svg viewBox="0 0 24 24"><path d="M7 7l10 10M17 7L7 17" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>',
  folder: '<svg viewBox="0 0 24 24"><path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/></svg>',
  arrow: '<svg class="fold-arrow" viewBox="0 0 24 24"><path d="M9.5 6.5l5.5 5.5-5.5 5.5" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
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
// Einstellungen: eigene Bubble links neben „Ton“
const side = document.getElementById("side");
const moreList = document.getElementById("moreList");
function closeDrawers() {
  out.list.hidden = true;
  side.hidden = true;
  langList.hidden = true;
  langBtn.setAttribute("aria-expanded", "false");
  visScreenList.hidden = true;
  visScreenBtn.setAttribute("aria-expanded", "false");
  for (const r of rows.values()) {
    r.outList.hidden = true;
    r.outBtn.classList.remove("active");
    r.outBtn.setAttribute("aria-expanded", "false");
    r.fxPick.hidden = true;
    r.fxBtn.classList.remove("active");
    r.fxBtn.setAttribute("aria-expanded", "false");
  }
  showWheel(false);
  out.btn.classList.remove("active");
  moreBtn.classList.remove("active");
  moreBtn.setAttribute("aria-expanded", "false");
  fitWindow(false);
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
  const open = side.hidden;
  closeDrawers();
  side.hidden = !open;
  moreBtn.classList.toggle("active", open);
  moreBtn.setAttribute("aria-expanded", String(open));
  if (open) {
    loadLogin();
    if (view.plugins_open) loadPlugins(false);
    if (view.vis_open) loadVis();
  }
  fitWindow(false);
});
// Rechts- oder Doppelklick aufs Menüleisten-Symbol: VolMix öffnet die Einstellungen.
window.openSettings = () => {
  if (side.hidden) moreBtn.click();
};
document.getElementById("quitBtn").addEventListener("click", () => invoke("quit"));

// Fehlerbericht: speichert eine Textdatei und zeigt sie im Finder.
const reportBtn = document.getElementById("reportBtn");
const reportDone = document.getElementById("reportDone");
let reportTimer = 0;
reportBtn.addEventListener("click", async () => {
  reportBtn.disabled = true;
  try {
    await invoke("export_report");
    reportDone.textContent = t("settings.reportSaved");
    reportDone.hidden = false;
    clearTimeout(reportTimer);
    reportTimer = setTimeout(() => {
      reportDone.hidden = true;
      scheduleGlass();
    }, 6000);
  } catch (e) {
    flashError(String(e));
  }
  reportBtn.disabled = false;
  scheduleGlass();
});

// ---------- Beim Anmelden starten ----------
const loginBtn = document.getElementById("loginBtn");
const loginHint = document.getElementById("loginHint");
let login = null;
function paintLogin() {
  if (!login) return;
  loginBtn.classList.toggle("on", login.enabled);
  loginBtn.setAttribute("aria-checked", String(login.enabled));
  let hint = "";
  if (login.needs_approval) hint = t("settings.loginApprove");
  else if (login.not_installed && !login.enabled) hint = t("settings.loginMoveFirst");
  loginHint.textContent = hint;
  loginHint.hidden = !hint;
  loginBtn.title = login.needs_approval ? t("settings.loginApproveHint") : "";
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
// Versionsnummer unten in den Einstellungen; Testversionen mit ihrem Stand (Commit)
let appVersion = null;
let buildCommit = null;
function paintVersion() {
  if (!appVersion) return;
  const test = buildCommit ? " · " + t("settings.testVersion", { commit: buildCommit }) : "";
  document.getElementById("version").textContent = "VolMix " + appVersion.split("-")[0] + test;
}
if (window.__TAURI__.app) {
  Promise.all([window.__TAURI__.app.getVersion(), invoke("build_label").catch(() => null)])
    .then(([v, commit]) => {
      appVersion = v;
      buildCommit = commit;
      paintVersion();
    })
    .catch(() => {});
}

// ---------- Darstellung: Größe, Abstand, Farbe, Bubbles, App-Liste ein- und ausklappen ----------
// Rust speichert alles in view.json und wendet die Größe an (wie Zoomen im Browser).
const LAVENDER = "#a993f0";
// lang: null = Systemsprache. *_open: Abschnitte in den Einstellungen aufgeklappt.
const view = {
  scale: 1, gap: 10, expanded: false, accent: null, bubbles: true,
  lang: null, app_open: false, look_open: false, update_open: true, plugins_open: false, hidden_open: false,
  fx_apple_open: false, fx_au_open: false, fx_vst3_open: false, fx_clap_open: false, vis_open: false,
};
const bubblesBtn = document.getElementById("bubblesBtn");
const appsToggle = document.getElementById("appsToggle");
const scaleSlider = document.getElementById("scaleSlider");
const scaleVal = document.getElementById("scaleVal");
const gapSlider = document.getElementById("gapSlider");
const gapVal = document.getElementById("gapVal");
const colorBtn = document.getElementById("colorBtn");
const colorReset = document.getElementById("colorReset");
const colorOk = document.getElementById("colorOk");
const colorPanel = document.getElementById("colorPanel");
const wheel = document.getElementById("wheel");
const wheelDot = document.getElementById("wheelDot");

function hexToRgb(hex) {
  const n = parseInt(hex.slice(1), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}
const rgbToHex = (rgb) => "#" + rgb.map((c) => Math.round(c).toString(16).padStart(2, "0")).join("");
// Farbton (0–360) und Sättigung (0–1) bei voller Helligkeit
function hsToRgb(h, sat) {
  const f = (n) => {
    const k = (n + h / 60) % 6;
    return 255 * (1 - sat * Math.max(0, Math.min(k, 4 - k, 1)));
  };
  return [f(5), f(3), f(1)];
}
function rgbToHs([r, g, b]) {
  const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
  let h = 0;
  if (d) {
    if (max === r) h = ((g - b) / d) % 6;
    else if (max === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
  }
  return [(h * 60 + 360) % 360, max ? d / max : 0];
}

function applyAccent() {
  const st = document.documentElement.style;
  if (view.accent) {
    const [r, g, b] = hexToRgb(view.accent);
    st.setProperty("--lav", view.accent);
    st.setProperty("--lav-knob", `color-mix(in srgb, ${view.accent} 60%, white)`);
    // Dunkle Farbe: helle Schrift darauf
    st.setProperty("--on-lav", 0.299 * r + 0.587 * g + 0.114 * b > 150 ? "#1d1d1f" : "#ffffff");
  } else {
    st.removeProperty("--lav");
    st.removeProperty("--lav-knob");
    st.removeProperty("--on-lav");
  }
  // Punkt im Farbkreis an die aktuelle Farbe setzen
  const [h, sat] = rgbToHs(hexToRgb(view.accent || LAVENDER));
  const a = (h * Math.PI) / 180;
  wheelDot.style.left = 60 + Math.cos(a) * sat * 60 + "px";
  wheelDot.style.top = 60 + Math.sin(a) * sat * 60 + "px";
}

function applyView() {
  document.documentElement.style.setProperty("--gap", view.gap + "px");
  document.body.classList.toggle("collapsed", !view.expanded);
  document.body.classList.toggle("bare", !view.bubbles);
  bubblesBtn.classList.toggle("on", view.bubbles);
  bubblesBtn.setAttribute("aria-checked", String(view.bubbles));
  appsToggle.setAttribute("aria-expanded", String(view.expanded));
  const label = view.expanded ? t("apps.hide") : t("apps.show");
  appsToggle.title = label;
  appsToggle.setAttribute("aria-label", label);
  scaleSlider.value = Math.round(view.scale * 100);
  setFill(scaleSlider, (scaleSlider.value - 70) / 50);
  scaleVal.textContent = scaleSlider.value + " %";
  gapSlider.value = view.gap;
  setFill(gapSlider, (view.gap - 4) / 20);
  gapVal.textContent = view.gap + " px";
  paintFolds();
  applyAccent();
  scheduleGlass();
}

// Speichern, immer eins nach dem anderen. Danach Fenster und Glas neu ausrichten,
// weil sich bei neuer Größe die Umrechnung in Punkte ändert.
let viewChain = Promise.resolve();
function saveView() {
  const args = { prefs: { ...view }, ...contentSize() };
  viewChain = viewChain
    .then(() => invoke("set_view", args))
    .then((saved) => {
      if (saved.scale !== view.scale) Object.assign(view, { scale: saved.scale });
      lastGlass = "";
      fitWindow(true);
    })
    .catch((e) => flashError(String(e)));
  return viewChain;
}

appsToggle.addEventListener("click", () => {
  view.expanded = !view.expanded;
  if (view.expanded) reorder = true; // beim Ausklappen spielende Apps nach oben
  applyView();
  saveView();
  if (view.expanded) refresh();
});
scaleSlider.addEventListener("input", () => {
  setFill(scaleSlider, (scaleSlider.value - 70) / 50);
  scaleVal.textContent = scaleSlider.value + " %";
});
// Die Größe erst beim Loslassen anwenden, sonst wandert der Regler unter der Maus weg.
scaleSlider.addEventListener("change", () => {
  view.scale = scaleSlider.value / 100;
  saveView();
});
gapSlider.addEventListener("input", () => {
  view.gap = Number(gapSlider.value);
  applyView();
});
gapSlider.addEventListener("change", saveView);
bubblesBtn.addEventListener("click", () => {
  view.bubbles = !view.bubbles;
  applyView();
  saveView();
});

// Farbkreis: Farbton rundherum, nach außen kräftiger
function drawWheel() {
  const ctx = wheel.getContext("2d");
  const n = wheel.width, c = n / 2, R = n / 2;
  const img = ctx.createImageData(n, n);
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) {
      const dx = x + 0.5 - c, dy = y + 0.5 - c;
      const r = Math.hypot(dx, dy);
      if (r > R) continue;
      const h = ((Math.atan2(dy, dx) * 180) / Math.PI + 360) % 360;
      const [cr, cg, cb] = hsToRgb(h, Math.min(1, r / R));
      const i = (y * n + x) * 4;
      img.data[i] = cr;
      img.data[i + 1] = cg;
      img.data[i + 2] = cb;
      img.data[i + 3] = Math.round(255 * Math.min(1, R - r + 0.5));
    }
  }
  ctx.putImageData(img, 0, 0);
}
// Der Farbkreis zeigt die Farbe sofort als Vorschau. Gespeichert wird erst mit „OK“;
// wer ohne „OK“ schließt, bekommt die vorige Farbe zurück.
let wheelDrawn = false;
let savedAccent = null;
function showWheel(open) {
  if (open === !colorPanel.hidden) return;
  if (open) savedAccent = view.accent;
  else if (view.accent !== savedAccent) {
    view.accent = savedAccent;
    applyAccent();
  }
  colorPanel.hidden = !open;
  colorBtn.setAttribute("aria-expanded", String(open));
  if (open && !wheelDrawn) {
    drawWheel();
    wheelDrawn = true;
  }
  scheduleGlass();
}
function pickColor(e) {
  const b = wheel.getBoundingClientRect();
  const dx = e.clientX - b.left - b.width / 2, dy = e.clientY - b.top - b.height / 2;
  const h = ((Math.atan2(dy, dx) * 180) / Math.PI + 360) % 360;
  const sat = Math.min(1, Math.hypot(dx, dy) / (b.width / 2));
  view.accent = rgbToHex(hsToRgb(h, sat));
  applyAccent();
}
let picking = false;
wheel.addEventListener("pointerdown", (e) => {
  picking = true;
  wheel.setPointerCapture(e.pointerId);
  pickColor(e);
});
wheel.addEventListener("pointermove", (e) => picking && pickColor(e));
const endPick = () => (picking = false);
wheel.addEventListener("pointerup", endPick);
wheel.addEventListener("pointercancel", endPick);
colorBtn.addEventListener("click", () => showWheel(colorPanel.hidden));
colorReset.addEventListener("click", () => {
  view.accent = null;
  applyAccent();
});
colorOk.addEventListener("click", () => {
  savedAccent = view.accent;
  showWheel(false);
  saveView();
});

// ---------- Aufklappbare Abschnitte in den Einstellungen (Zustand in view.json) ----------
const folds = [
  { prop: "app_open", toggle: document.getElementById("appToggle"), body: document.getElementById("appBody") },
  { prop: "look_open", toggle: document.getElementById("lookToggle"), body: document.getElementById("lookBody") },
  { prop: "update_open", toggle: document.getElementById("updateToggle"), body: document.getElementById("updateBody") },
  { prop: "plugins_open", toggle: document.getElementById("pluginToggle"), body: document.getElementById("pluginBody") },
  { prop: "vis_open", toggle: document.getElementById("visToggle"), body: document.getElementById("visBody") },
  { prop: "hidden_open", toggle: document.getElementById("hiddenToggle"), body: document.getElementById("hiddenList") },
];
function paintFolds() {
  for (const f of folds) {
    f.body.hidden = !view[f.prop];
    f.toggle.setAttribute("aria-expanded", String(view[f.prop]));
  }
}
for (const f of folds) {
  f.toggle.addEventListener("click", () => {
    view[f.prop] = !view[f.prop];
    if (!view.look_open) showWheel(false);
    if (!view.app_open) langList.hidden = true;
    if (f.prop === "plugins_open" && view.plugins_open) loadPlugins(false);
    if (f.prop === "vis_open" && view.vis_open) loadVis();
    if (!view.vis_open) visScreenList.hidden = true;
    paintFolds();
    saveView();
    fitWindow(false);
  });
}

// ---------- Sprache wählen: Systemsprache, Deutsch, English … ----------
const langBtn = document.getElementById("langBtn");
const langList = document.getElementById("langList");
const langValue = document.getElementById("langValue");
const CHECK = '<svg viewBox="0 0 24 24"><path d="M5.5 12.5l4 4 9-9" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>';
function langName(code) {
  const l = langs.find((x) => x.code === code);
  return code && l ? l.name : t("settings.languageSystem");
}
function paintLang() {
  langValue.textContent = langName(view.lang);
  langBtn.setAttribute("aria-expanded", String(!langList.hidden));
  const choices = [null, ...langs.map((l) => l.code)];
  langList.replaceChildren(
    ...choices.map((code) => {
      const b = document.createElement("button");
      const current = code === view.lang;
      b.className = "drawer-item sub" + (current ? " current" : "");
      b.setAttribute("role", "menuitemradio");
      b.setAttribute("aria-checked", String(current));
      b.innerHTML = `<span class="item-name"></span><span class="item-action">${current ? CHECK : ""}</span>`;
      b.querySelector(".item-name").textContent = langName(code);
      if (code) b.lang = code;
      b.addEventListener("click", () => chooseLanguage(code));
      return b;
    })
  );
}
langBtn.addEventListener("click", () => {
  langList.hidden = !langList.hidden;
  paintLang();
  fitWindow(false);
});
async function chooseLanguage(code) {
  langList.hidden = true;
  if (code !== view.lang) {
    view.lang = code;
    await saveView(); // Rust stellt die Sprache um (auch im Menü am Symbol)
    await loadTexts();
    repaintTexts();
  }
  paintLang();
  fitWindow(false);
}
// Nach einem Sprachwechsel alles neu beschriften
function repaintTexts() {
  translatePage();
  applyView();
  paintLang();
  paintVersion();
  paintLogin();
  paintOutput();
  if (upd) paintUpdate(upd);
  for (const r of rows.values()) {
    paintRow(r);
    if (!r.outList.hidden) paintAppOutputs(r);
    if (!r.fxPick.hidden) paintFxPick(r);
  }
  paintPluginSettings();
  paintVisBar();
  paintVisNow();
  paintVis();
  lastHidden = "";
  refresh();
}

// ---------- Aktualisierung ----------
const autoUpdBtn = document.getElementById("autoUpdBtn");
const installNowBtn = document.getElementById("installNowBtn");
const snapshotsBtn = document.getElementById("snapshotsBtn");
const updText = document.getElementById("updText");
const updBtn = document.getElementById("updBtn");
const updBanner = document.getElementById("updBanner");
const bannerText = document.getElementById("bannerText");
let upd = null;
let laterFor = null; // „Später“ gedrückt für diese Version

// „0.6.1-snapshot.57“ → „0.6.1 (Testversion)“
const niceVersion = (v) => (v && v.includes("-snapshot") ? t("update.testVersion", { version: v.split("-")[0] }) : v || "");

function setSwitch(btn, on) {
  btn.classList.toggle("on", on);
  btn.setAttribute("aria-checked", String(on));
}

function paintUpdate(u) {
  if (!u) return;
  upd = u;
  setSwitch(autoUpdBtn, u.auto);
  setSwitch(installNowBtn, u.install_now);
  setSwitch(snapshotsBtn, u.snapshots);
  installNowBtn.hidden = !u.auto;
  const v = niceVersion(u.version);
  let text = "";
  let button = t("update.check");
  let action = "check";
  switch (u.phase) {
    case "checking": text = t("update.checking"); action = null; break;
    case "up_to_date": text = t("update.upToDate"); break;
    case "downloading":
      text = t("update.downloading", { version: v }) + (u.percent != null ? ` ${u.percent} %` : "");
      action = null;
      break;
    case "ready": text = t("update.ready", { version: v }); button = t("update.install"); action = "install"; break;
    case "installing": text = t("update.installing", { version: v }); action = null; break;
    // Geladen, wird von selbst installiert, sobald es passt; der Knopf macht es gleich.
    case "waiting": text = t("update.waiting", { version: v }); button = t("update.install"); action = "install"; break;
    case "installed":
      text = t("update.installed", { version: v });
      button = t("update.restart");
      action = "install";
      break;
    case "failed":
      text = u.detail ? t("update.failedWith", { detail: u.detail }) : t("update.failed");
      button = t("update.checkAgain");
      break;
  }
  updText.textContent = text;
  updBtn.hidden = !action;
  updBtn.textContent = button;
  updBtn.classList.toggle("ok", action === "install");
  updBtn.dataset.action = action || "";
  // Hinweis oben, wenn ein geladenes Update auf „Installieren“ wartet
  const ask = u.phase === "ready" && laterFor !== u.version;
  if (ask) bannerText.textContent = t("update.banner", { version: v });
  if (updBanner.hidden === ask) {
    updBanner.hidden = !ask;
    scheduleGlass();
  }
}

async function saveUpdatePrefs(change) {
  if (!upd) return;
  const next = { auto: upd.auto, installNow: upd.install_now, snapshots: upd.snapshots, ...change };
  try {
    paintUpdate(await invoke("set_update_prefs", next));
  } catch (e) {
    flashError(String(e));
  }
}
autoUpdBtn.addEventListener("click", () => upd && saveUpdatePrefs({ auto: !upd.auto }));
installNowBtn.addEventListener("click", () => upd && saveUpdatePrefs({ installNow: !upd.install_now }));
snapshotsBtn.addEventListener("click", () => upd && saveUpdatePrefs({ snapshots: !upd.snapshots }));

async function installUpdate() {
  updBtn.disabled = true;
  try {
    await invoke("install_update"); // VolMix startet danach neu
  } catch (e) {
    flashError(String(e));
  }
  updBtn.disabled = false;
  refresh();
}
updBtn.addEventListener("click", async () => {
  if (updBtn.dataset.action === "install") return installUpdate();
  if (updBtn.dataset.action === "check") {
    try { await invoke("check_update"); } catch (e) { flashError(String(e)); }
    setTimeout(refresh, 300);
  }
});
document.getElementById("bannerInstall").addEventListener("click", installUpdate);
document.getElementById("bannerLater").addEventListener("click", () => {
  laterFor = upd && upd.version;
  updBanner.hidden = true;
  scheduleGlass();
});

function paintOutput() {
  const s = out.state;
  if (!s) return;
  const cur = s.devices.find((d) => d.id === s.current);
  out.name.textContent = cur ? cur.name : t("sound.noDevice");
  out.btn.innerHTML = ICONS[cur ? cur.kind : "other"] || ICONS.other;
  const hasVol = s.volume !== null && s.volume !== undefined;
  out.slider.disabled = !hasVol;
  out.mute.disabled = !s.can_mute;
  const v = hasVol ? s.volume : 0;
  if (!held("out")) out.slider.value = Math.round(v * 100);
  setFill(out.slider, v);
  out.pct.textContent = !hasVol ? "–" : s.muted ? t("sound.muted") : pctText(v);
  out.mute.innerHTML = speakerIcon(s.muted, v);
  out.mute.title = s.muted ? t("sound.unmute") : t("sound.mute");
  out.mute.setAttribute("aria-label", out.mute.title);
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
  el.className = "tile glass vol app";
  el.innerHTML = `
    ${app.icon ? `<img class="app-icon" alt="" src="${app.icon}">` : `<div class="app-icon placeholder"></div>`}
    <div class="app-main">
      <div class="app-head"><span class="app-name"></span><button class="fx-btn" aria-expanded="false">${ICONS.puzzlePlus}</button><button class="hide-btn">${ICONS.eyeOff}</button><button class="out-btn" aria-expanded="false"></button><span class="pct"></span></div>
      <div class="slider-row">
        <button class="icon-btn mute"></button>
        <input type="range" min="0" max="100" step="1">
      </div>
      <div class="drawer app-out" hidden></div>
      <div class="drawer app-fx-pick" hidden></div>
      <div class="fx-list" hidden></div>
    </div>`;
  const r = {
    el,
    app,
    name: el.querySelector(".app-name"),
    pct: el.querySelector(".pct"),
    mute: el.querySelector(".mute"),
    slider: el.querySelector("input"),
    hideBtn: el.querySelector(".hide-btn"),
    outBtn: el.querySelector(".out-btn"),
    outList: el.querySelector(".app-out"),
    fxBtn: el.querySelector(".fx-btn"),
    fxPick: el.querySelector(".app-fx-pick"),
    fxList: el.querySelector(".fx-list"),
    fxKey: "",
  };
  setupFxMove(r);
  // Puzzleteil: Auswahl der aktivierten Plugins unter dem Regler auf- und zuklappen
  r.fxBtn.addEventListener("click", () => {
    const open = r.fxPick.hidden;
    closeDrawers();
    r.fxPick.hidden = !open;
    r.fxBtn.classList.toggle("active", open);
    r.fxBtn.setAttribute("aria-expanded", String(open));
    if (open) {
      paintFxPick(r);
      loadPlugins(false).then(() => !r.fxPick.hidden && paintFxPick(r));
    }
    fitWindow(false);
  });
  // Eigenes Ausgabegerät: Liste unter dem Regler auf- und zuklappen
  r.outBtn.addEventListener("click", () => {
    const open = r.outList.hidden;
    closeDrawers();
    r.outList.hidden = !open;
    r.outBtn.classList.toggle("active", open);
    r.outBtn.setAttribute("aria-expanded", String(open));
    if (open) paintAppOutputs(r);
    fitWindow(false);
  });
  r.hideBtn.addEventListener("click", () => {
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
  const isSystem = a.key === "system";
  const name = isSystem ? t("app.system") : a.name;
  r.name.textContent = name;
  r.pct.textContent = a.muted ? t("sound.muted") : pctText(a.volume);
  if (!held(a.key)) r.slider.value = Math.round(a.volume * 100);
  setFill(r.slider, a.volume);
  r.slider.setAttribute("aria-label", t("app.volume", { name }));
  r.mute.innerHTML = speakerIcon(a.muted, a.volume);
  r.mute.title = a.muted ? t("sound.unmute") : t("sound.mute");
  r.mute.setAttribute("aria-label", r.mute.title);
  r.fxBtn.title = t("plugins.add");
  r.fxBtn.setAttribute("aria-label", t("plugins.addNamed", { name }));
  r.hideBtn.title = t("app.hide");
  r.hideBtn.setAttribute("aria-label", t("app.hideNamed", { name }));
  r.el.classList.toggle("muted", a.muted);
  paintOutButton(r);
  paintFx(r);
  r.el.classList.toggle("idle", !a.playing && !isSystem);
  r.el.title = isSystem ? t("app.systemHint") : a.playing ? "" : t("app.idleHint");
}

// ---------- Eigenes Ausgabegerät pro App ----------
// Ohne eigenes Gerät spielt die App auf der Systemausgabe (Auswahl in „Ton“).
// AirPlay-Geräte fehlen in der Liste: macOS lässt sie dafür nicht zuverlässig zu.
function systemDevice() {
  const s = out.state;
  return s && s.devices.find((d) => d.id === s.current);
}
function deviceKind(uid) {
  const d = out.state && out.state.devices.find((x) => x.uid === uid);
  return d ? d.kind : "other";
}
function paintOutButton(r) {
  const o = r.app.output;
  const sys = systemDevice();
  const b = r.outBtn;
  b.innerHTML = ICONS[o ? deviceKind(o.uid) : sys ? sys.kind : "other"] || ICONS.other;
  b.classList.toggle("custom", !!o && o.connected);
  b.classList.toggle("missing", !!o && !o.connected);
  const label = !o
    ? sys ? t("output.currentSystemNamed", { device: sys.name }) : t("output.currentSystem")
    : o.connected
      ? t("output.current", { device: o.name })
      : t("output.missing", { device: o.name });
  b.title = label;
  b.setAttribute("aria-label", label);
}
function paintAppOutputs(r) {
  const a = r.app;
  const o = a.output;
  const sys = systemDevice();
  const item = (icon, name, hint, current, uid) => {
    const b = document.createElement("button");
    b.className = "drawer-item" + (current ? " current" : "");
    b.innerHTML = `<span class="item-icon">${icon}</span><span class="item-name"><span></span>${hint ? '<span class="item-hint"></span>' : ""}</span>`;
    b.querySelector(".item-name span").textContent = name;
    if (hint) b.querySelector(".item-hint").textContent = hint;
    b.addEventListener("click", async () => {
      closeDrawers();
      const dev = out.state && out.state.devices.find((d) => d.uid === uid);
      r.app.output = uid ? { uid, name: dev ? dev.name : name, connected: true } : null;
      paintOutButton(r);
      try { await invoke("set_app_output", { key: a.key, uid }); } catch (e) { flashError(String(e)); }
      refresh();
    });
    return b;
  };
  const items = [item(ICONS[sys ? sys.kind : "other"] || ICONS.other, t("output.system"), sys ? sys.name : "", !o, null)];
  for (const d of (out.state ? out.state.devices : []).filter((d) => d.kind !== "airplay")) {
    items.push(item(ICONS[d.kind] || ICONS.other, d.name, "", !!o && o.uid === d.uid, d.uid));
  }
  if (o && !o.connected) items.push(item(ICONS.other, o.name, t("output.notConnected"), true, o.uid));
  r.outList.replaceChildren(...items);
}

// Schalter „Ausgabe pro App merken“ (Standard: an)
const rememberBtn = document.getElementById("rememberBtn");
let remember = true;
let rememberHeldUntil = 0;
function paintRemember(on, now) {
  if (!now && Date.now() < rememberHeldUntil) return; // gerade geklickt: nicht zurückspringen
  remember = on;
  rememberBtn.classList.toggle("on", on);
  rememberBtn.setAttribute("aria-checked", String(on));
}
rememberBtn.addEventListener("click", async () => {
  paintRemember(!remember, true);
  rememberHeldUntil = Date.now() + 1500;
  try { await invoke("set_remember_outputs", { on: remember }); } catch (e) { flashError(String(e)); }
});

// ---------- Plugins (Audio Units) ----------
// In den Einstellungen aktiviert man gefundene Plugins; beim Puzzleteil einer App stehen
// nur diese zur Wahl. Gewählte Plugins stehen unter dem Regler, ein Klick öffnet ihr Fenster.
const MAX_FX = 8;
let plugins = null; // { remember, plugins: [{ id, name, maker, enabled }] }
let pluginsLoading = null;
function loadPlugins(rescan) {
  if (pluginsLoading && !rescan) return pluginsLoading;
  pluginsLoading = invoke("get_plugins", { rescan })
    .then((list) => {
      plugins = list;
      paintPluginSettings();
    })
    .catch((e) => flashError(String(e)))
    .finally(() => (pluginsLoading = null));
  return pluginsLoading;
}

// Das mitgelieferte Plugin „VolMix Visualizer“ (siehe volmix_core::vis::PLUGIN_ID)
const VIS_PLUGIN = "clap:com.namisabot.volmix.visualizer";
// Plugin-Format aus der Kennung („au:…“, „vst3:…“, „clap:…“) als kleines Schild.
const FORMATS = { au: "AU", vst3: "VST3", clap: "CLAP" };
function formatBadge(id) {
  const f = FORMATS[String(id).split(":")[0]] || "";
  return f ? `<span class="fmt">${f}</span>` : "";
}

const pluginList = document.getElementById("pluginList");
const folderList = document.getElementById("folderList");
const addFolderBtn = document.getElementById("addFolderBtn");
const pluginCount = document.getElementById("pluginCount");
const rescanBtn = document.getElementById("rescanBtn");
const rememberFxBtn = document.getElementById("rememberFxBtn");
// Gefundene Plugins in vier aufklappbaren Gruppen: Audio Units von Apple, Audio Units
// anderer Hersteller, VST3, CLAP. Darin nach Hersteller. Auf- und zugeklappt wird in
// view.json gemerkt (fx_<Gruppe>_open).
const PLUGIN_GROUPS = [
  { key: "apple", title: "plugins.groupApple", none: "plugins.groupNoneAu", has: (id) => id.startsWith("au:") && id.endsWith(":appl") },
  { key: "au", title: "plugins.groupAu", none: "plugins.groupNoneAu", has: (id) => id.startsWith("au:") && !id.endsWith(":appl") },
  { key: "vst3", title: "plugins.groupVst3", none: "plugins.groupNone", has: (id) => id.startsWith("vst3:"), always: true },
  { key: "clap", title: "plugins.groupClap", none: "plugins.groupNone", has: (id) => id.startsWith("clap:"), always: true },
];
function pluginSwitch(p) {
  const b = document.createElement("button");
  b.className = "drawer-item";
  b.setAttribute("role", "switch");
  b.innerHTML = '<span class="item-name"></span><span class="switch" aria-hidden="true"></span>';
  b.querySelector(".item-name").textContent = p.name;
  b.title = p.maker ? p.name + " · " + p.maker : p.name;
  setSwitch(b, p.enabled);
  // Das mitgelieferte Visualizer-Plugin steht immer zur Wahl.
  if (p.id === VIS_PLUGIN) {
    b.disabled = true;
    b.title = t("vis.pluginBuiltIn");
    return b;
  }
  b.addEventListener("click", async () => {
    p.enabled = !p.enabled;
    setSwitch(b, p.enabled);
    paintPluginCount();
    paintGroupCounts();
    try { await invoke("set_plugin_enabled", { id: p.id, on: p.enabled }); } catch (e) { flashError(String(e)); }
  });
  return b;
}
function groupCount(g) {
  const list = plugins.plugins.filter((p) => g.has(p.id));
  return list.length ? t("plugins.groupCount", { active: list.filter((p) => p.enabled).length, found: list.length }) : "";
}
function paintGroupCounts() {
  for (const g of PLUGIN_GROUPS) {
    const c = pluginList.querySelector(`.plug-group[data-group="${g.key}"] .plug-count`);
    if (c) c.textContent = groupCount(g);
  }
}
function paintPluginSettings() {
  if (!plugins) return;
  setSwitch(rememberFxBtn, plugins.remember);
  const all = plugins.plugins;
  const items = [];
  for (const g of PLUGIN_GROUPS) {
    const list = all.filter((p) => g.has(p.id));
    if (!list.length && !g.always) continue;
    const open = !!view[`fx_${g.key}_open`];
    const head = document.createElement("button");
    head.className = "plug-group";
    head.dataset.group = g.key;
    head.setAttribute("aria-expanded", String(open));
    head.innerHTML = `${ICONS.arrow}<span class="plug-title"></span><span class="plug-count"></span>`;
    head.querySelector(".plug-title").textContent = t(g.title);
    head.querySelector(".plug-count").textContent = groupCount(g);
    head.addEventListener("click", () => {
      view[`fx_${g.key}_open`] = !open;
      paintPluginSettings();
      saveView();
    });
    items.push(head);
    if (!open) continue;
    const body = document.createElement("div");
    body.className = "plug-body";
    let maker = null;
    for (const p of list) {
      if (g.key !== "apple" && p.maker !== maker) {
        maker = p.maker;
        const m = document.createElement("div");
        m.className = "fx-group";
        m.textContent = maker || "—";
        body.append(m);
      }
      body.append(pluginSwitch(p));
    }
    if (!list.length) {
      const n = document.createElement("div");
      n.className = "fx-note";
      n.textContent = plugins.scanning && g.always ? t("plugins.scanning") : t(g.none);
      body.append(n);
    }
    items.push(body);
  }
  pluginList.replaceChildren(...items);
  paintFolders();
  paintPluginCount();
  scheduleGlass();
}
// Ordner für VST3 und CLAP: die Standardordner von macOS (immer dabei) und eigene.
function paintFolders() {
  const folders = plugins.folders || [];
  folderList.replaceChildren(
    ...folders.map((f) => {
      const row = document.createElement("div");
      row.className = "drawer-item compact folder-row";
      row.innerHTML = `<span class="item-icon">${ICONS.folder}</span><span class="item-name"><span></span><span class="item-hint"></span></span>`;
      const shown = f.shown || f.path;
      row.querySelector(".item-name span").textContent = f.standard ? t("plugins.folderStandard") : shown.split("/").pop() || shown;
      row.querySelector(".item-hint").textContent = f.standard ? t("plugins.folderStandardHint") : shown;
      row.title = f.standard ? (f.paths || []).join("\n") : f.path;
      if (!f.standard) {
        const x = document.createElement("button");
        x.className = "fx-mini remove";
        x.innerHTML = ICONS.close;
        x.title = t("plugins.removeFolder");
        x.setAttribute("aria-label", t("plugins.removeFolder") + ": " + f.path);
        x.addEventListener("click", async () => {
          try {
            plugins = await invoke("remove_plugin_folder", { path: f.path });
            paintPluginSettings();
          } catch (e) {
            flashError(String(e));
          }
        });
        row.append(x);
      }
      return row;
    }),
  );
}
addFolderBtn.addEventListener("click", async () => {
  try {
    const list = await invoke("add_plugin_folder");
    if (list) {
      plugins = list;
      paintPluginSettings();
    }
  } catch (e) {
    flashError(String(e));
  }
});
function paintPluginCount() {
  if (!plugins) return;
  const found = plugins.plugins.length;
  const active = plugins.plugins.filter((p) => p.enabled).length;
  const count = found ? t("plugins.count", { found, active }) : "";
  pluginCount.textContent = plugins.scanning ? (count ? count + " · " : "") + t("plugins.scanning") : count;
  // Während die Suche läuft, nicht noch einmal starten
  rescanBtn.disabled = !!plugins.scanning;
}
// Die Suche nach VST3 und CLAP läuft im Hintergrund: Ändert sich ihr Stand, die Liste
// neu holen (nur, wenn sie schon einmal geholt wurde).
let scanSeen = null;
function followPluginScan(scan) {
  if (!scan) return;
  const now = scan.version + (scan.running ? "+" : "");
  if (scanSeen !== null && now !== scanSeen && plugins) loadPlugins(false);
  scanSeen = now;
}
rememberFxBtn.addEventListener("click", async () => {
  if (!plugins) return;
  plugins.remember = !plugins.remember;
  setSwitch(rememberFxBtn, plugins.remember);
  try { await invoke("set_remember_plugins", { on: plugins.remember }); } catch (e) { flashError(String(e)); }
});
rescanBtn.addEventListener("click", async () => {
  rescanBtn.disabled = true;
  await loadPlugins(true);
  rescanBtn.disabled = !!(plugins && plugins.scanning);
  refresh();
});

// Auswahl beim Puzzleteil: nur aktivierte Plugins, schon gewählte sind markiert.
function paintFxPick(r) {
  const a = r.app;
  const used = new Set((a.fx || []).map((f) => f.id));
  const enabled = plugins ? plugins.plugins.filter((p) => p.enabled) : [];
  const full = (a.fx || []).length >= MAX_FX;
  const items = enabled.map((p) => {
    const inside = used.has(p.id);
    const b = document.createElement("button");
    b.className = "drawer-item compact" + (inside ? " current used" : "");
    b.innerHTML = `<span class="item-icon">${ICONS.wave}</span><span class="item-name"><span><span></span>${formatBadge(p.id)}</span><span class="item-hint"></span></span>`;
    b.querySelector(".item-name span span").textContent = p.name;
    b.querySelector(".item-hint").textContent = inside ? (p.maker ? p.maker + " · " : "") + t("plugins.added") : p.maker;
    if (inside || full) b.disabled = true;
    b.addEventListener("click", async () => {
      closeDrawers();
      try {
        await invoke("add_plugin", { key: a.key, id: p.id });
      } catch (e) {
        flashError(String(e));
      }
      refresh();
    });
    return b;
  });
  const note = document.createElement("div");
  note.className = "fx-note";
  note.textContent = !plugins ? "" : !enabled.length ? t("plugins.noneEnabled") : full ? t("plugins.full", { max: MAX_FX }) : t("plugins.pickHint");
  r.fxPick.replaceChildren(...items, note);
}

// Gewählte Plugins einer App unter dem Regler (auf- und zuklappbar, wird gemerkt).
// Die Liste wird nur neu gebaut, wenn sich etwas ändert; r.app ist aber jede Sekunde
// ein neues Objekt. Die Knöpfe ändern deshalb immer den aktuellen Stand (r.app), nie
// den vom Zeitpunkt des Bauens.
function currentFx(r, id) {
  return (r.app.fx || []).find((x) => x.id === id);
}
function paintFx(r) {
  if (r.fxDrag) return; // nicht unter den Fingern umbauen
  const a = r.app;
  const fx = a.fx || [];
  const key = JSON.stringify([uiLang, a.fx_open, fx.map((f) => [f.id, f.name, f.maker, f.on, f.status])]);
  if (key === r.fxKey) return;
  r.fxKey = key;
  r.fxList.hidden = fx.length === 0;
  if (!fx.length) {
    r.fxList.replaceChildren();
    return;
  }
  const head = document.createElement("button");
  head.className = "fx-head";
  head.setAttribute("aria-expanded", String(!!a.fx_open));
  head.innerHTML = `${ICONS.arrow}<span></span>`;
  head.querySelector("span").textContent = t("plugins.list", { count: fx.length });
  head.addEventListener("click", () => {
    const now = r.app;
    hold(now.key);
    now.fx_open = !now.fx_open;
    paintFx(r);
    send("fxopen:" + now.key, "set_plugins_open", { key: now.key, open: now.fx_open });
  });
  const items = !a.fx_open ? [] : fx.map((f) => {
    const el = document.createElement("div");
    el.className = "fx-item" + (f.on ? "" : " off") + (f.status !== "ok" ? " " + f.status : "");
    el.dataset.id = f.id;
    el.innerHTML = `<button class="fx-open"><span class="fx-ic">${ICONS.wave}</span><span class="fx-name"><span></span><small></small>${formatBadge(f.id)}</span></button><button class="fx-mini power${f.on ? " on" : ""}">${ICONS.power}</button><button class="fx-mini remove">${ICONS.close}</button>`;
    const open = el.querySelector(".fx-open");
    open.querySelector(".fx-name span").textContent = f.name;
    open.querySelector("small").textContent = f.maker;
    const status = { missing: t("plugins.missing"), failed: t("plugins.failed"), loading: t("plugins.loading") }[f.status];
    // Das Visualizer-Plugin hat kein eigenes Fenster: Seine Einstellungen stehen in VolMix.
    const own = f.id === VIS_PLUGIN ? t("vis.pluginOpen") : t("plugins.open", { name: f.name });
    open.title = (status || own) + (fx.length > 1 ? "\n" + t("plugins.reorderHint") : "");
    open.disabled = f.status === "missing";
    open.addEventListener("click", async () => {
      if (f.id === VIS_PLUGIN) {
        openVisSettings();
        return;
      }
      try {
        await invoke("open_plugin", { key: a.key, id: f.id });
      } catch (e) {
        flashError(String(e));
      }
      refresh();
    });
    const power = el.querySelector(".power");
    power.title = f.on ? t("plugins.turnOff") : t("plugins.turnOn");
    power.setAttribute("aria-label", power.title + ": " + f.name);
    power.addEventListener("click", () => {
      const now = currentFx(r, f.id);
      if (!now) return;
      hold(r.app.key);
      now.on = !now.on;
      paintFx(r);
      send("fxon:" + r.app.key + "/" + f.id, "set_plugin_on", { key: r.app.key, id: f.id, on: now.on });
    });
    const remove = el.querySelector(".remove");
    remove.title = t("plugins.remove");
    remove.setAttribute("aria-label", remove.title + ": " + f.name);
    remove.addEventListener("click", () => {
      hold(r.app.key);
      r.app.fx = (r.app.fx || []).filter((x) => x.id !== f.id);
      paintFx(r);
      send("fxdel:" + r.app.key + "/" + f.id, "remove_plugin", { key: r.app.key, id: f.id });
    });
    return el;
  });
  r.fxList.replaceChildren(head, ...items);
  scheduleGlass();
}

// Reihenfolge ändern: mit gedrückter ⌘-Taste ein Plugin ziehen. Die Liste
// ordnet sich schon beim Ziehen um; erst beim Loslassen geht die neue Stelle an VolMix.
// Der Ton läuft von oben nach unten durch die Plugins.
function setupFxMove(r) {
  r.fxList.addEventListener("pointerdown", (e) => {
    const el = e.target.closest(".fx-item");
    if (!el || !e.metaKey || e.button !== 0 || r.fxList.querySelectorAll(".fx-item").length < 2) return;
    e.preventDefault();
    r.fxDrag = { id: el.dataset.id, el, y: e.clientY, moved: false };
    el.classList.add("dragging");
    hold(r.app.key);
    const move = (ev) => {
      const d = r.fxDrag;
      if (!d) return;
      hold(r.app.key);
      if (!d.moved && Math.abs(ev.clientY - d.y) < 3) return;
      d.moved = true;
      const others = [...r.fxList.querySelectorAll(".fx-item")].filter((x) => x !== d.el);
      const before = others.find((o) => {
        const b = o.getBoundingClientRect();
        return ev.clientY < b.top + b.height / 2;
      });
      if (before ? d.el.nextElementSibling === before : r.fxList.lastElementChild === d.el) return;
      slideFx(r, () => (before ? r.fxList.insertBefore(d.el, before) : r.fxList.append(d.el)));
    };
    const end = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", end);
      window.removeEventListener("pointercancel", end);
      window.removeEventListener("blur", end);
      const d = r.fxDrag;
      if (!d) return;
      r.fxDrag = null;
      d.el.classList.remove("dragging");
      if (!d.moved) return; // nur geklickt: wie ohne ⌘
      // Der Klick direkt nach dem Loslassen soll kein Fenster öffnen und nichts schalten.
      r.fxNoClick = true;
      setTimeout(() => (r.fxNoClick = false), 0);
      const ids = [...r.fxList.querySelectorAll(".fx-item")].map((x) => x.dataset.id);
      finishFxMove(r, d.id, ids);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end);
    window.addEventListener("pointercancel", end);
    window.addEventListener("blur", end);
  });
  r.fxList.addEventListener("click", (e) => {
    if (r.fxNoClick) {
      e.stopPropagation();
      e.preventDefault();
    }
  }, true);
}
// Andere Plugins gleiten an ihre neue Stelle, statt zu springen.
function slideFx(r, change) {
  const items = [...r.fxList.querySelectorAll(".fx-item")];
  const top = new Map(items.map((x) => [x, x.getBoundingClientRect().top]));
  change();
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  for (const x of items) {
    const dy = top.get(x) - x.getBoundingClientRect().top;
    if (!dy) continue;
    x.style.transition = "none";
    x.style.transform = `translateY(${dy}px)`;
    requestAnimationFrame(() => {
      x.style.transition = "transform 140ms ease";
      x.style.transform = "";
    });
  }
}
function finishFxMove(r, id, ids) {
  const a = r.app;
  const fx = ids.map((x) => (a.fx || []).find((f) => f.id === x)).filter(Boolean);
  const to = fx.findIndex((f) => f.id === id);
  const from = (a.fx || []).findIndex((f) => f.id === id);
  r.fxKey = ""; // neu zeichnen (auch zurück an den alten Platz, falls nichts geändert wurde)
  if (to >= 0 && from >= 0 && to !== from) {
    hold(a.key);
    a.fx = fx;
    send("fxmove:" + a.key, "move_plugin", { key: a.key, id, to });
  }
  paintFx(r);
}
// ⌘ gedrückt: Plugins zeigen, dass man sie greifen kann.
for (const type of ["keydown", "keyup", "pointermove"]) {
  document.addEventListener(type, (e) => document.body.classList.toggle("cmd", e.metaKey));
}
window.addEventListener("blur", () => document.body.classList.remove("cmd"));

// ---------- Ausgeblendete Apps (im ⋯-Menü) ----------
const hiddenSection = document.getElementById("hiddenSection");
const hiddenList = document.getElementById("hiddenList");
let lastHidden = "";
// Auf- und zuklappen wie „Darstellung“ (siehe folds), Standard: zu.
const hiddenCount = document.getElementById("hiddenCount");
function paintHidden(apps) {
  const key = JSON.stringify(apps.map((a) => [a.key, a.name, a.icon ? 1 : 0]));
  if (key === lastHidden) return;
  lastHidden = key;
  hiddenSection.hidden = apps.length === 0;
  hiddenCount.textContent = apps.length ? String(apps.length) : "";
  hiddenList.replaceChildren(
    ...apps.map((a) => {
      const b = document.createElement("button");
      b.className = "drawer-item hidden-app";
      b.title = t("settings.showAgain");
      b.innerHTML = `<span class="item-icon">${a.icon ? `<img alt="" src="${a.icon}">` : ICONS.eyeOff}</span><span class="item-name"></span><span class="item-action">${ICONS.eye}</span>`;
      b.querySelector(".item-name").textContent = a.name;
      b.setAttribute("aria-label", t("settings.showAgainNamed", { name: a.name }));
      b.addEventListener("click", () => {
        b.remove();
        setHidden(a.key, false);
      });
      return b;
    })
  );
  scheduleGlass();
}

// ---------- Visualizer: Bilder zur Musik auf dem Desktop ----------
// Oben in der Ton-Bubble: voriges Preset, automatisch wechseln, nächstes Preset (nur zu
// sehen, solange der Visualizer an ist). Alles andere steht in den Einstellungen unter
// „Visualizer“. Rust speichert es in visualizer.json.
const visBar = document.getElementById("visBar");
const visPrev = document.getElementById("visPrev");
const visAuto = document.getElementById("visAuto");
const visNext = document.getElementById("visNext");
const visNow = document.getElementById("visNow");
const visScreenBtn = document.getElementById("visScreenBtn");
const visScreenList = document.getElementById("visScreenList");
const visScreenValue = document.getElementById("visScreenValue");
const visCollectionBtn = document.getElementById("visCollectionBtn");
const visCollectionHint = document.getElementById("visCollectionHint");
const visFolderList = document.getElementById("visFolderList");
// Schalter in den Einstellungen: Knopf und Name der Einstellung
const VIS_SWITCHES = [
  ["visOnBtn", "on"], ["visHdBtn", "hd"], ["visSaverBtn", "saver"], ["visBatteryBtn", "battery"],
  ["visShowFpsBtn", "show_fps"], ["visUpdatesBtn", "updates"],
].map(([id, key]) => ({ btn: document.getElementById(id), key }));
// Regler: Name der Einstellung und wie der Wert daneben steht. „blend“ zählt in Zehntelsekunden.
const VIS_SLIDERS = [
  { id: "visSeconds", key: "seconds", text: (v) => (v ? t("vis.secondsValue", { n: v }) : t("vis.byHand")) },
  { id: "visBlend", key: "blend", text: (v) => t("vis.secondsValue", { n: (v / 10).toLocaleString(uiLang) }) },
  { id: "visFps", key: "fps", text: (v) => t("vis.fpsValue", { n: v }) },
  { id: "visDelay", key: "delay_ms", text: (v) => t("vis.msValue", { n: v }) },
].map((s) => ({ ...s, el: document.getElementById(s.id), val: document.getElementById(s.id + "Val") }));

// Kurzer Stand aus get_state (jede Sekunde): { on, auto, preset, fps, percent }. „fps“ gibt
// es nur mit „Bildrate anzeigen“ und solange das Bild zu sehen ist.
let visNowState = null;
// Alles für die Einstellungen (get_visualizer)
let vis = null;
const megabytes = (bytes) => Math.round(bytes / 1e6).toLocaleString(uiLang);

function paintVisBar() {
  const s = visNowState;
  const on = !!(s && s.on);
  if (visBar.hidden === on) {
    visBar.hidden = !on;
    scheduleGlass();
  }
  if (!on) return;
  visAuto.classList.toggle("on", s.auto);
  visAuto.setAttribute("aria-checked", String(s.auto));
  const label = s.auto ? t("vis.autoOn") : t("vis.autoOff");
  visAuto.title = label;
  visAuto.setAttribute("aria-label", label);
  visBar.title = s.preset ? t("vis.now", { name: s.preset }) : "";
}
function followVis(now) {
  if (!now) return;
  const before = visNowState;
  if (!held("vis")) visNowState = now;
  paintVisBar();
  paintVisNow();
  // Sammlung wird geladen oder ist gerade fertig: die Einstellungen zeigen den Fortschritt
  if (vis && before && (before.percent ?? null) !== (now.percent ?? null)) loadVis();
}
function paintVisNow() {
  const s = visNowState;
  const name = s && s.on ? s.preset : "";
  const fps = name && s.fps !== null && s.fps !== undefined ? " · " + t("vis.fpsValue", { n: s.fps }) : "";
  visNow.textContent = name ? t("vis.now", { name }) + fps : "";
  if (visNow.hidden === !!name) {
    visNow.hidden = !name;
    scheduleGlass();
  }
}
async function stepPreset(dir) {
  try { await invoke("visualizer_step", { dir }); } catch (e) { flashError(String(e)); }
  refresh();
}
visPrev.addEventListener("click", () => stepPreset(-1));
visNext.addEventListener("click", () => stepPreset(1));
visAuto.addEventListener("click", () => {
  if (!visNowState) return;
  visNowState.auto = !visNowState.auto;
  if (vis) vis.auto = visNowState.auto;
  hold("vis");
  paintVisBar();
  send("vis", "set_visualizer", { change: { auto: visNowState.auto } });
});

// Klick auf das Visualizer-Plugin in der Kette einer App: Einstellungen › Visualizer.
function openVisSettings() {
  if (side.hidden) moreBtn.click();
  if (!view.vis_open) document.getElementById("visToggle").click();
  document.getElementById("visSection").scrollIntoView({ block: "nearest" });
}

function loadVis() {
  return invoke("get_visualizer")
    .then((v) => {
      vis = v;
      paintVis();
    })
    .catch((e) => flashError(String(e)));
}
function saveVis(change) {
  Object.assign(vis, change);
  if ("on" in change && visNowState) {
    visNowState.on = change.on;
    hold("vis");
    paintVisBar();
    paintVisNow();
  }
  paintVis();
  send("vis", "set_visualizer", { change });
}
function paintVis() {
  if (!vis) return;
  for (const { btn, key } of VIS_SWITCHES) setSwitch(btn, !!vis[key]);
  for (const s of VIS_SLIDERS) {
    const v = Number(vis[s.key]) || 0;
    if (!held(s.id)) s.el.value = v;
    setFill(s.el, (v - s.el.min) / (s.el.max - s.el.min));
    s.val.textContent = s.text(v);
  }
  // Bildschirm
  visScreenValue.textContent = vis.screen || t("vis.screenMain");
  visScreenBtn.setAttribute("aria-expanded", String(!visScreenList.hidden));
  const screens = ["", ...(vis.screens || [])];
  if (vis.screen && !screens.includes(vis.screen)) screens.push(vis.screen);
  visScreenList.replaceChildren(
    ...screens.map((name) => {
      const b = document.createElement("button");
      const current = name === (vis.screen || "");
      b.className = "drawer-item sub" + (current ? " current" : "");
      b.setAttribute("role", "menuitemradio");
      b.setAttribute("aria-checked", String(current));
      b.innerHTML = `<span class="item-name"></span><span class="item-action">${current ? CHECK : ""}</span>`;
      b.querySelector(".item-name").textContent = name || t("vis.screenMain");
      b.addEventListener("click", () => {
        visScreenList.hidden = true;
        saveVis({ screen: name });
        fitWindow(false);
      });
      return b;
    }),
  );
  // Presets: mitgelieferte, große Sammlung, eigene Ordner
  document.getElementById("visBuiltin").textContent = t("vis.builtin", { count: vis.builtin });
  const c = vis.collection || {};
  const loading = c.percent !== null && c.percent !== undefined;
  const offer = c.offer;
  let hint = "";
  let button = "";
  if (loading) hint = t("vis.collectionLoading", { percent: c.percent });
  else if (c.installed) {
    hint = t("vis.collectionInstalled", { count: c.installed.toLocaleString(uiLang) });
    if (offer) button = t("vis.collectionUpdate");
  } else if (offer) {
    hint = t("vis.collectionOffer", { count: offer.presets.toLocaleString(uiLang), size: megabytes(offer.bytes) });
    button = t("vis.collectionGet");
  } else {
    hint = c.error ? t("vis.collectionFailed") : t("vis.collectionNone");
    button = t("vis.collectionLook");
  }
  visCollectionHint.textContent = hint;
  visCollectionBtn.textContent = button;
  visCollectionBtn.hidden = !button;
  visCollectionBtn.classList.toggle("ok", !!offer && !loading);
  visFolderList.replaceChildren(
    ...(vis.folders || []).map((f) => {
      const row = document.createElement("div");
      row.className = "drawer-item compact folder-row";
      row.innerHTML = `<span class="item-icon">${ICONS.folder}</span><span class="item-name"><span></span><span class="item-hint"></span></span>`;
      const shown = f.shown || f.path;
      row.querySelector(".item-name span").textContent = shown.split("/").pop() || shown;
      row.querySelector(".item-hint").textContent = t("vis.folderCount", { count: f.presets, path: shown });
      row.title = f.path;
      const x = document.createElement("button");
      x.className = "fx-mini remove";
      x.innerHTML = ICONS.close;
      x.title = t("plugins.removeFolder");
      x.setAttribute("aria-label", t("plugins.removeFolder") + ": " + f.path);
      x.addEventListener("click", async () => {
        try {
          vis = await invoke("remove_preset_folder", { path: f.path });
          paintVis();
        } catch (e) {
          flashError(String(e));
        }
      });
      row.append(x);
      return row;
    }),
  );
  scheduleGlass();
}
for (const { btn, key } of VIS_SWITCHES) {
  btn.addEventListener("click", () => {
    if (vis) saveVis({ [key]: !vis[key] });
  });
}
for (const s of VIS_SLIDERS) {
  s.el.addEventListener("input", () => {
    if (!vis) return;
    hold(s.id);
    saveVis({ [s.key]: Number(s.el.value) });
  });
}
visScreenBtn.addEventListener("click", () => {
  visScreenList.hidden = !visScreenList.hidden;
  paintVis();
  fitWindow(false);
});
// Große Sammlung: nachsehen, laden oder auf die neuere wechseln (Rust entscheidet, was dran ist)
visCollectionBtn.addEventListener("click", async () => {
  try {
    vis = await invoke("load_preset_collection");
    paintVis();
  } catch (e) {
    flashError(String(e));
  }
});
document.getElementById("visAddFolderBtn").addEventListener("click", async () => {
  try {
    const v = await invoke("add_preset_folder");
    if (v) {
      vis = v;
      paintVis();
    }
  } catch (e) {
    flashError(String(e));
  }
});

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
    if (!r.outList.hidden) paintAppOutputs(r);
    if (!r.fxPick.hidden) paintFxPick(r);
    if (reorder || !r.el.isConnected) list.append(r.el);
  }
  reorder = false;
  for (const [key, r] of rows) {
    if (!seen.has(key)) {
      r.el.remove();
      rows.delete(key);
    }
  }
  paintRemember(snap.remember_outputs !== false);
  const hidden = snap.hidden || [];
  paintHidden(hidden);
  paintUpdate(snap.update);
  followPluginScan(snap.plugin_scan);
  followVis(snap.visualizer);
  empty.hidden = snap.apps.length > 0;
  empty.textContent = hidden.length ? t("apps.allHidden") : t("apps.none");
  scheduleGlass();
}

// ---------- Echte Glas-Flächen hinter die Bubbles legen ----------
// Rust legt an genau diese Stellen je eine macOS-Glasfläche (Liquid Glass).
function scheduleGlass() {
  if (glassPending) return;
  glassPending = true;
  requestAnimationFrame(() => {
    glassPending = false;
    // Bubbles aus: hinter den Lautstärke-Bubbles (Klasse "vol") kein Glas.
    const bare = document.body.classList.contains("bare");
    const rects = [...document.querySelectorAll(".glass")]
      .filter((el) => el.offsetParent !== null && !(bare && el.classList.contains("vol")))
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

// ---------- Fenstergröße an Inhalt anpassen ----------
// Höhe: die höhere der beiden Spalten. Breite: „Ton“ plus Einstellungen, wenn offen.
// Rust antwortet, wie hoch der Inhalt auf dem Bildschirm höchstens sein darf; darüber scrollt er.
function contentSize() {
  const open = !side.hidden;
  const settings = open ? moreList.scrollHeight + view.gap + 10 : 0;
  return {
    height: Math.ceil(Math.max(root.scrollHeight, settings)),
    side: open ? Math.ceil(side.offsetWidth) : 0,
  };
}
let lastSize = "";
let room = 0;
function fitWindow(force) {
  const size = contentSize();
  const key = size.height + "/" + size.side;
  if (force || key !== lastSize) {
    lastSize = key;
    invoke("fit_window", size)
      .then((max) => {
        if (typeof max === "number" && max !== room) {
          room = max;
          document.documentElement.style.setProperty("--max-h", max + "px");
        }
      })
      .catch(() => {});
  }
  scheduleGlass();
}
{
  const ro = new ResizeObserver(() => fitWindow(false));
  for (const el of [root, side, moreList]) ro.observe(el);
}

// Escape schließt das Fenster-Menü bzw. die Geräteliste
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") closeDrawers();
});

// Start: erst Texte und Darstellung laden, dann den Zustand holen.
Promise.all([
  loadTexts(),
  invoke("load_view").then((v) => Object.assign(view, v)).catch(() => {}),
]).then(() => {
  applyView();
  paintLang();
  paintVersion();
  refresh();
  loadPlugins(false);
  loadVis();
  // Jede Sekunde aktualisieren, aber nur, solange das Fenster zu sehen ist.
  setInterval(() => {
    if (!document.hidden) refresh();
  }, 1000);
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) reorder = true;
  else refresh();
});
window.addEventListener("focus", () => {
  refresh();
  fitWindow(true); // vielleicht auf einem anderen Bildschirm geöffnet
});
window.addEventListener("blur", () => {
  reorder = true;
  closeDrawers();
});
