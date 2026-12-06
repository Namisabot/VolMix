// VolMix Oberfläche: holt jede Sekunde die App-Liste und schickt Änderungen an Rust.
const { invoke } = window.__TAURI__.core;

const list = document.getElementById("apps");
const empty = document.getElementById("empty");
const errorBox = document.getElementById("error");
const rows = new Map(); // key -> { li, slider, ... }
let dragging = null;     // key des Reglers, der gerade bewegt wird

function speaker(muted, volume) {
  if (muted || volume === 0) return "🔇";
  if (volume < 0.5) return "🔉";
  return "🔊";
}

function makeRow(app) {
  const li = document.createElement("li");
  li.className = "app";

  const icon = app.icon ? Object.assign(document.createElement("img"), { src: app.icon, alt: "" })
                        : Object.assign(document.createElement("div"), { className: "noicon" });

  const name = document.createElement("div");
  name.className = "name";
  const dot = document.createElement("span");
  const label = document.createElement("span");
  const pct = document.createElement("span");
  pct.className = "pct";
  name.append(dot, label, pct);

  const slider = document.createElement("input");
  slider.type = "range";
  slider.min = 0;
  slider.max = 100;

  const mute = document.createElement("button");
  mute.className = "mute";
  mute.title = "Stumm schalten";

  slider.addEventListener("pointerdown", () => (dragging = app.key));
  slider.addEventListener("pointerup", () => (dragging = null));
  slider.addEventListener("input", () => {
    const v = slider.value / 100;
    const r = rows.get(app.key);
    r.app.volume = v;
    if (r.app.muted && v > 0) {
      r.app.muted = false;
      invoke("set_muted", { key: app.key, muted: false });
    }
    paint(r);
    invoke("set_volume", { key: app.key, volume: v });
  });
  mute.addEventListener("click", () => {
    const r = rows.get(app.key);
    r.app.muted = !r.app.muted;
    paint(r);
    invoke("set_muted", { key: app.key, muted: r.app.muted });
  });

  li.append(icon, name, mute, slider);
  return { li, dot, label, pct, slider, mute, app };
}

function paint(r) {
  const { app } = r;
  const p = Math.round(app.volume * 100);
  r.label.textContent = app.name;
  r.dot.className = "dot" + (app.playing ? "" : " off");
  r.pct.textContent = app.muted ? "stumm" : p + " %";
  if (dragging !== app.key) r.slider.value = p;
  r.slider.style.setProperty("--p", p + "%");
  r.mute.textContent = speaker(app.muted, app.volume);
  r.li.classList.toggle("muted", app.muted);
}

async function refresh() {
  let snap;
  try {
    snap = await invoke("get_apps");
  } catch (e) {
    errorBox.textContent = String(e);
    errorBox.hidden = false;
    return;
  }
  errorBox.hidden = !snap.error;
  errorBox.textContent = snap.error || "";

  const seen = new Set();
  for (const app of snap.apps) {
    seen.add(app.key);
    let r = rows.get(app.key);
    if (!r) {
      r = makeRow(app);
      rows.set(app.key, r);
    }
    if (dragging !== app.key) r.app = app;
    paint(r);
    list.append(r.li); // hält die Reihenfolge aus Rust
  }
  for (const [key, r] of rows) {
    if (!seen.has(key)) {
      r.li.remove();
      rows.delete(key);
    }
  }
  empty.hidden = snap.apps.length > 0;
}

refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 1000);
window.addEventListener("focus", refresh);
