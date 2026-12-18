import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Settings = {
  show_in_capture: boolean;
  opacity: number;
  visible_on_start: boolean;
  away_after_s: number;
  tracked_display: number | null;
};

type Monitor = { number: number; rect: [number, number, number, number]; tracked: boolean; radius_px: number | null };

type Status = {
  camera: string | null;
  camera_state: string;
  paused: boolean;
  dot_visible: boolean;
  calibrated: boolean;
  calibrating: { index: number; total: number } | null;
  phase: string;
  gaze: { x: number; y: number; confidence: number } | null;
  activity: string;
  window: { exe: string; title: string } | null;
  median_error_deg: number | null;
  p90_error_deg: number | null;
  last_fit: string | null;
  monitors: Monitor[];
  face: boolean;
  eye_distance_mm: number | null;
  brightness: number;
  fps: number;
  vision_ms: number;
  cpu_pct: number;
  rss_mb: number;
  notice: string | null;
  hotkeys: [string, string][];
  settings: Settings | null;
  lens_excluded_from_capture: boolean;
};

type Line = { label: string; total_ms: number; spans: number };
type DayView = { day: string; by_activity: [string, number][]; top_apps: Line[]; top_windows: Line[] };
type Tab = "live" | "today" | "calibration" | "settings";

const SECONDS_PER_MONITOR = 25;
const IRIS = new Set([468, 469, 470, 471, 472, 473, 474, 475, 476, 477]);

const ACTIVITY_NAMES: Record<string, string> = {
  attending: "olhando uma janela",
  present: "presente",
  off_screen: "fora da tela",
  away: "ausente",
  paused: "pausado",
  unavailable: "câmera indisponível",
  "-": "-",
};

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;

let last: Status | null = null;
let tab: Tab = "live";
let previewOn = true;
let settings: Settings | null = null;
let editingUntil = 0;

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className = "", text = ""): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text) e.textContent = text;
  return e;
}

function css(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function hm(ms: number): string {
  const m = Math.floor(ms / 60000);
  return `${Math.floor(m / 60)}h${String(m % 60).padStart(2, "0")}`;
}

function exeName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

function facts(target: HTMLElement, rows: [string, string][]) {
  target.replaceChildren(
    ...rows.map(([k, v]) => {
      const d = el("div");
      const dd = el("dd", "", v);
      dd.title = v;
      d.append(el("dt", "", k), dd);
      return d;
    }),
  );
}

function chip(text: string, kind: "ok" | "warn" | "bad" | "" = ""): HTMLElement {
  return el("span", `chip ${kind}`, text);
}

function combo(chord: string): HTMLElement {
  const c = el("span", "combo");
  c.append(...chord.split("+").map((k) => el("kbd", "", k)));
  return c;
}

function trackedCount(s: Status): number {
  return Math.max(1, s.monitors.filter((m) => m.tracked).length);
}

function renderStatus(s: Status) {
  last = s;
  const pulse = $("pulse");
  pulse.className = `pulse ${!s.camera ? "bad" : s.paused ? "paused" : s.phase === "tracking" && s.face ? "tracking" : ""}`;
  $("chips").replaceChildren(
    s.camera ? chip(s.camera_state === "off" ? "câmera em espera" : `câmera ${s.camera_state}`) : chip("sem câmera", "bad"),
    chip(s.face ? "rosto visível" : "sem rosto", s.face ? "ok" : "warn"),
    ...(s.paused ? [chip("pausado", "warn")] : []),
    s.calibrated && s.median_error_deg != null
      ? chip(`calibrado ±${s.median_error_deg.toFixed(1)}°`, "ok")
      : chip("sem calibração", "bad"),
  );
  $("btn-pause").textContent = s.paused ? "Retomar" : "Pausar";
  $("btn-calibrate").textContent = s.calibrating ? "Cancelar" : s.calibrated ? "Recalibrar" : "Calibrar";

  const notice = $("notice");
  notice.hidden = !s.notice;
  notice.textContent = s.notice ?? "";

  if (tab === "live") renderLive(s);
  if (tab === "calibration") renderCalibration(s);
  if (tab === "settings") renderSettings(s);
}

function renderLive(s: Status) {
  const dark = s.camera_state !== "off" && s.fps > 0 && s.brightness < 20;
  facts($("camera-facts"), [
    ["Processado", `${s.fps.toFixed(1)} fps`],
    ["Visão por frame", `${s.vision_ms.toFixed(1)} ms`],
    ["Brilho", dark ? `${s.brightness.toFixed(0)}/235, imagem preta` : `${s.brightness.toFixed(0)}/235`],
    ["Distância", s.eye_distance_mm ? `${(s.eye_distance_mm / 10).toFixed(0)} cm` : "-"],
  ]);

  const now = $("now");
  if (s.window) {
    const title = el("div", "title", s.window.title || "(sem título)");
    title.title = s.window.title;
    now.replaceChildren(el("div", "exe", exeName(s.window.exe)), title);
  } else {
    now.replaceChildren(
      el("div", "exe", ACTIVITY_NAMES[s.activity] ?? s.activity),
      el("div", "title", s.calibrated ? "nenhuma janela sob o olhar" : "calibre para atribuir o olhar a janelas"),
    );
  }
  facts($("live-facts"), [
    ["Atividade", ACTIVITY_NAMES[s.activity] ?? s.activity],
    ["Confiança", s.gaze ? `${Math.round(s.gaze.confidence * 100)}%` : "-"],
    ["CPU da máquina", `${s.cpu_pct.toFixed(2)}%`],
    ["Memória", `${s.rss_mb.toFixed(0)} MB`],
  ]);
  drawMap(s);
}

function renderCalibration(s: Status) {
  const body = $("calib-body");
  const key = JSON.stringify([s.calibrating, s.calibrated, s.median_error_deg, s.p90_error_deg, s.last_fit, s.monitors]);
  if (body.dataset.key === key) return;
  body.dataset.key = key;
  if (s.calibrating) {
    const { index, total } = s.calibrating;
    const bar = el("div", "progress");
    const fill = el("div");
    fill.style.width = `${(100 * index) / total}%`;
    bar.append(fill);
    const p = el("p");
    p.append("Olhe para o centro de cada alvo até o anel fechar, como olharia normalmente; pode virar a cabeça. ", el("kbd", "", "Esc"), " cancela.");
    body.replaceChildren(el("div", "big", `Alvo ${Math.min(index + 1, total)} de ${total}`), bar, p);
    return;
  }
  const parts: HTMLElement[] = [];
  if (s.calibrated && s.median_error_deg != null) {
    const big = el("div", "big", `${s.median_error_deg.toFixed(1)}°`);
    big.append(el("small", "", `erro mediano · p90 ${s.p90_error_deg?.toFixed(1)}°`));
    parts.push(big);
    const errors = el("div", "monitor-errors");
    for (const m of s.monitors.filter((m) => m.tracked && m.radius_px != null)) {
      errors.append(chip(`monitor ${m.number}: ±${m.radius_px} px`));
    }
    parts.push(errors);
  }
  const monitors = trackedCount(s);
  parts.push(
    el(
      "p",
      "",
      `Alvos aparecem em sequência em ${monitors === 1 ? "cada monitor rastreado" : `cada um dos ${monitors} monitores`} (cerca de ${monitors * SECONDS_PER_MONITOR} s); os últimos medem a precisão. Olhe para o centro de cada um como faria normalmente, virando a cabeça quando precisar. A câmera não precisa estar centralizada.`,
    ),
  );
  if (s.last_fit) parts.push(el("p", "muted", `Última tentativa: ${s.last_fit}`));
  const go = el("button", "btn primary", s.calibrated ? "Recalibrar" : "Calibrar");
  go.type = "button";
  go.addEventListener("click", () => invoke("action", { name: "calibrate" }));
  parts.push(go);
  body.replaceChildren(...parts);
}

function renderSettings(s: Status) {
  if (s.settings && Date.now() > editingUntil) settings = s.settings;
  const v = settings;
  if (!v) return;
  ($("set-visible") as HTMLInputElement).checked = s.dot_visible;
  ($("set-capture") as HTMLInputElement).checked = v.show_in_capture;
  ($("set-start") as HTMLInputElement).checked = v.visible_on_start;
  ($("set-paused") as HTMLInputElement).checked = s.paused;
  const opacity = $("set-opacity") as HTMLInputElement;
  if (document.activeElement !== opacity) opacity.value = String(Math.round(v.opacity * 100));
  $("out-opacity").textContent = `${Math.round(v.opacity * 100)}%`;
  const away = $("set-away") as HTMLInputElement;
  if (document.activeElement !== away) away.value = String(v.away_after_s);
  $("out-away").textContent = `${v.away_after_s} s`;

  const toggle = s.hotkeys.find(([label]) => label.includes("lente"));
  $("hint-toggle").textContent = toggle ? `Atalho ${toggle[1]}.` : "";
  $("hint-capture").textContent = s.lens_excluded_from_capture
    ? "Desligado: a lente some de compartilhamentos e prints; só você a vê."
    : "Ligado: quem assiste ao compartilhamento vê onde você olha.";

  const options: [string, number | null][] = [["Todos", null], ...s.monitors.map((m): [string, number] => [`Monitor ${m.number}`, m.number])];
  const group = $("set-monitor");
  const key = options.map(([l]) => l).join("|");
  if (group.dataset.key !== key) {
    group.dataset.key = key;
    group.replaceChildren(
      ...options.map(([label, value]) => {
        const b = el("button", "", label);
        b.type = "button";
        b.setAttribute("role", "radio");
        b.dataset.value = value == null ? "" : String(value);
        b.addEventListener("click", () => change({ tracked_display: value }, true));
        return b;
      }),
    );
  }
  for (const b of group.querySelectorAll("button")) {
    b.setAttribute("aria-checked", String(b.dataset.value === (v.tracked_display == null ? "" : String(v.tracked_display))));
  }

  $("keys").replaceChildren(
    ...s.hotkeys.map(([label, chord]) => {
      const row = el("div", "key");
      row.append(el("span", "", label), combo(chord));
      return row;
    }),
  );
  $("camera-name").textContent = s.camera ?? "nenhuma encontrada";
}

async function change(patch: Partial<Settings>, persist: boolean) {
  if (!settings) return;
  settings = { ...settings, ...patch };
  editingUntil = Date.now() + 1500;
  if (last) renderSettings(last);
  const error = $("save-error");
  try {
    await invoke("apply_settings", { settings, persist });
    error.hidden = true;
  } catch (e) {
    error.hidden = false;
    error.textContent = `Não foi possível salvar: ${e}`;
  }
}

function drawMap(s: Status) {
  const c = $("map") as HTMLCanvasElement;
  const cssW = c.clientWidth;
  const cssH = c.clientHeight;
  if (!cssW || !cssH) return;
  const dpr = window.devicePixelRatio || 1;
  if (c.width !== Math.round(cssW * dpr) || c.height !== Math.round(cssH * dpr)) {
    c.width = Math.round(cssW * dpr);
    c.height = Math.round(cssH * dpr);
  }
  const g = c.getContext("2d")!;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, cssW, cssH);
  if (!s.monitors.length) return;
  const minX = Math.min(...s.monitors.map((m) => m.rect[0]));
  const minY = Math.min(...s.monitors.map((m) => m.rect[1]));
  const maxX = Math.max(...s.monitors.map((m) => m.rect[0] + m.rect[2]));
  const maxY = Math.max(...s.monitors.map((m) => m.rect[1] + m.rect[3]));
  const pad = 4;
  const k = Math.min((cssW - 2 * pad) / (maxX - minX), (cssH - 2 * pad) / (maxY - minY));
  const ox = (cssW - (maxX - minX) * k) / 2;
  const oy = (cssH - (maxY - minY) * k) / 2;
  const X = (x: number) => ox + (x - minX) * k;
  const Y = (y: number) => oy + (y - minY) * k;
  const accent = css("--accent");
  for (const m of s.monitors) {
    const [l, t, w, h] = m.rect;
    g.fillStyle = m.tracked ? css("--paper") : css("--paper-deep");
    g.strokeStyle = m.tracked ? "#cfc8b8" : css("--line");
    g.lineWidth = 1;
    g.beginPath();
    g.roundRect(X(l) + 3, Y(t) + 3, w * k - 6, h * k - 6, 8);
    g.fill();
    g.stroke();
    g.fillStyle = m.tracked ? css("--ink-2") : css("--ink-3");
    g.font = '11px "Space Mono", monospace';
    g.fillText(m.tracked ? `${m.number}` : `${m.number} · fora`, X(l) + 12, Y(t) + 20);
  }
  if (s.gaze) {
    const on = s.monitors.find((m) => s.gaze!.x >= m.rect[0] && s.gaze!.x < m.rect[0] + m.rect[2] && s.gaze!.y >= m.rect[1] && s.gaze!.y < m.rect[1] + m.rect[3]);
    const r = on?.radius_px ?? 0;
    const x = X(s.gaze.x);
    const y = Y(s.gaze.y);
    if (r) {
      g.fillStyle = `${accent}22`;
      g.beginPath();
      g.arc(x, y, r * k, 0, Math.PI * 2);
      g.fill();
    }
    g.fillStyle = accent;
    g.globalAlpha = 0.4 + 0.6 * s.gaze.confidence;
    g.beginPath();
    g.arc(x, y, 4.5, 0, Math.PI * 2);
    g.fill();
    g.globalAlpha = 1;
  }
}

const offscreen = document.createElement("canvas");
function drawPreview(buf: ArrayBuffer) {
  if (buf.byteLength < 8) return;
  const canvas = $("preview") as HTMLCanvasElement;
  const v = new DataView(buf);
  const w = v.getUint16(0, true);
  const h = v.getUint16(2, true);
  const n = v.getUint16(4, true);
  const luma = new Uint8Array(buf, 8, w * h);
  offscreen.width = w;
  offscreen.height = h;
  const ctx = offscreen.getContext("2d")!;
  const img = ctx.createImageData(w, h);
  for (let i = 0; i < w * h; i++) {
    const y = luma[i];
    img.data[i * 4] = y;
    img.data[i * 4 + 1] = y;
    img.data[i * 4 + 2] = y;
    img.data[i * 4 + 3] = 255;
  }
  ctx.putImageData(img, 0, 0);
  if (canvas.width !== w * 2) {
    canvas.width = w * 2;
    canvas.height = h * 2;
  }
  const g = canvas.getContext("2d")!;
  g.setTransform(-1, 0, 0, 1, canvas.width, 0);
  g.imageSmoothingEnabled = true;
  g.drawImage(offscreen, 0, 0, canvas.width, canvas.height);
  const pts = new Float32Array(buf.slice(8 + w * h, 8 + w * h + n * 8));
  for (let i = 0; i < n; i++) {
    const x = pts[i * 2] * 2;
    const y = pts[i * 2 + 1] * 2;
    const iris = IRIS.has(i);
    g.fillStyle = iris ? "#5eead4" : "rgba(255,255,255,0.35)";
    const r = iris ? 1.5 : 1;
    g.fillRect(x - r, y - r, r * 2, r * 2);
  }
  g.setTransform(1, 0, 0, 1, 0, 0);
  const dark = last != null && last.brightness < 20;
  const empty = $("preview-empty");
  empty.hidden = !dark;
  empty.textContent = dark ? "Imagem preta: a câmera parece tampada, ou o driver está bloqueando a imagem." : "";
}

function clearPreview() {
  const c = $("preview") as HTMLCanvasElement;
  c.getContext("2d")!.clearRect(0, 0, c.width, c.height);
}

function previewWanted(): boolean {
  return tab === "live" && previewOn && !document.hidden;
}

function announce() {
  invoke("dashboard", { open: true, preview: previewWanted() });
}

async function pollStatus() {
  try {
    renderStatus(await invoke<Status>("status"));
  } catch (e) {
    console.error(e);
  }
  setTimeout(pollStatus, 200);
}

async function pollPreview() {
  if (previewWanted()) {
    try {
      const buf = await invoke<ArrayBuffer>("preview");
      if (buf.byteLength) drawPreview(buf);
    } catch (e) {
      console.error(e);
    }
  }
  setTimeout(pollPreview, 66);
}

async function loadToday() {
  try {
    renderToday(await invoke<DayView>("day_summary", { day: null }));
  } catch (e) {
    console.error(e);
  }
}

function renderToday(d: DayView) {
  $("today-day").textContent = d.day;
  const total = d.by_activity.reduce((a, [, ms]) => a + ms, 0);
  $("today-stack").replaceChildren(
    ...d.by_activity
      .filter(([, ms]) => ms > 0)
      .map(([kind, ms]) => {
        const seg = el("div");
        seg.style.width = `${(100 * ms) / Math.max(total, 1)}%`;
        seg.style.background = `var(--${kind})`;
        seg.title = `${ACTIVITY_NAMES[kind] ?? kind}: ${hm(ms)}`;
        return seg;
      }),
  );
  $("today-legend").replaceChildren(
    ...d.by_activity.map(([kind, ms]) => {
      const s = el("span", "", `${ACTIVITY_NAMES[kind] ?? kind} `);
      s.style.setProperty("--c", `var(--${kind})`);
      s.append(el("b", "", hm(ms)));
      return s;
    }),
  );
  const list = (target: HTMLElement, lines: Line[], label: (l: Line) => string) => {
    if (!lines.length) {
      target.replaceChildren(el("li", "empty", "Nada registrado ainda hoje."));
      return;
    }
    const max = Math.max(1, ...lines.map((l) => l.total_ms));
    target.replaceChildren(
      ...lines.map((l) => {
        const li = el("li");
        const name = el("span", "label", label(l));
        name.title = l.label;
        const meter = el("div", "meter");
        const fill = el("div");
        fill.style.width = `${(100 * l.total_ms) / max}%`;
        meter.append(fill);
        li.append(name, el("span", "time", hm(l.total_ms)), meter);
        return li;
      }),
    );
  };
  list($("today-apps"), d.top_apps, (l) => exeName(l.label));
  list($("today-windows"), d.top_windows, (l) => l.label);
}

function selectTab(next: Tab) {
  tab = next;
  for (const b of document.querySelectorAll<HTMLButtonElement>(".tabs button")) {
    b.setAttribute("aria-selected", String(b.dataset.tab === next));
  }
  for (const p of document.querySelectorAll<HTMLElement>(".panel")) {
    p.hidden = p.dataset.panel !== next;
  }
  if (next !== "live") clearPreview();
  if (next === "today") loadToday();
  if (last) renderStatus(last);
  announce();
}

function wire() {
  for (const b of document.querySelectorAll<HTMLButtonElement>(".tabs button")) {
    b.addEventListener("click", () => selectTab(b.dataset.tab as Tab));
  }
  const previewBox = $("preview-on") as HTMLInputElement;
  previewBox.addEventListener("change", () => {
    previewOn = previewBox.checked;
    if (!previewOn) clearPreview();
    announce();
  });
  document.addEventListener("visibilitychange", announce);

  $("btn-pause").addEventListener("click", () => invoke("action", { name: "toggle_pause" }));
  $("btn-calibrate").addEventListener("click", () =>
    invoke("action", { name: last?.calibrating ? "cancel_calibration" : "calibrate" }),
  );

  $("set-visible").addEventListener("change", () => invoke("action", { name: "toggle_dot" }));
  $("set-paused").addEventListener("change", () => invoke("action", { name: "toggle_pause" }));
  $("set-capture").addEventListener("change", (e) => change({ show_in_capture: (e.target as HTMLInputElement).checked }, true));
  $("set-start").addEventListener("change", (e) => change({ visible_on_start: (e.target as HTMLInputElement).checked }, true));
  const opacity = $("set-opacity") as HTMLInputElement;
  opacity.addEventListener("input", () => change({ opacity: Number(opacity.value) / 100 }, false));
  opacity.addEventListener("change", () => change({ opacity: Number(opacity.value) / 100 }, true));
  const away = $("set-away") as HTMLInputElement;
  away.addEventListener("input", () => change({ away_after_s: Number(away.value) }, false));
  away.addEventListener("change", () => change({ away_after_s: Number(away.value) }, true));
  $("btn-folder").addEventListener("click", () => invoke("open_data_folder"));

  listen<string>("notice", (e) => {
    const n = $("notice");
    n.hidden = false;
    n.textContent = e.payload;
    loadToday();
  });
  announce();
}

wire();
pollStatus();
pollPreview();
loadToday();
setInterval(() => tab === "today" && loadToday(), 20000);
