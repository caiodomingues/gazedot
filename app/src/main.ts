import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Status = {
  camera: string | null;
  camera_state: string;
  paused: boolean;
  dot_visible: boolean;
  calibrated: boolean;
  calibrating: [number, number] | null;
  phase: string;
  gaze: { x: number; y: number; confidence: number } | null;
  activity: string;
  window: { exe: string; title: string } | null;
  median_error_deg: number | null;
  p90_error_deg: number | null;
  last_fit: string | null;
  monitors: { id: number; rect: [number, number, number, number]; radius_px: number | null }[];
  face: boolean;
  eye_distance_mm: number | null;
  brightness: number;
  fps: number;
  vision_ms: number;
  cpu_pct: number;
  rss_mb: number;
  notice: string | null;
  hotkeys: [string, string][];
};

type Line = { label: string; total_ms: number; spans: number };
type DayView = { day: string; by_activity: [string, number][]; top_apps: Line[]; top_windows: Line[] };

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const ACTIVITY_NAMES: Record<string, string> = {
  attending: "olhando uma janela",
  present: "presente",
  off_screen: "fora da tela",
  away: "ausente",
  paused: "pausado",
  unavailable: "câmera indisponível",
  "-": "-",
};
const PHASE_NAMES: Record<string, string> = { tracking: "rastreando", reacquiring: "procurando rosto", away: "ausente" };

const IRIS = new Set([468, 469, 470, 471, 472, 473, 474, 475, 476, 477]);

let last: Status | null = null;

function hm(ms: number): string {
  const m = Math.floor(ms / 60000);
  return `${Math.floor(m / 60)}h${String(m % 60).padStart(2, "0")}`;
}

function exeName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

function facts(el: HTMLElement, rows: [string, string][]) {
  el.replaceChildren(
    ...rows.map(([k, v]) => {
      const d = document.createElement("div");
      const dt = document.createElement("dt");
      const dd = document.createElement("dd");
      dt.textContent = k;
      dd.textContent = v;
      dd.title = v;
      d.append(dt, dd);
      return d;
    }),
  );
}

function chip(text: string, kind: "ok" | "bad" | "warn" | "" = "", on = true): HTMLElement {
  const s = document.createElement("span");
  s.className = `chip ${kind} ${on ? "on" : ""}`;
  s.textContent = text;
  return s;
}

function renderStatus(s: Status) {
  last = s;
  $("chips").replaceChildren(
    chip(s.camera ? s.camera_state : "sem câmera", s.camera ? (s.camera_state === "off" ? "warn" : "ok") : "bad"),
    chip(s.face ? "rosto visível" : "sem rosto", s.face ? "ok" : "warn"),
    chip(PHASE_NAMES[s.phase] ?? s.phase),
    ...(s.paused ? [chip("pausado", "warn")] : []),
    chip(s.calibrated ? "calibrado" : "sem calibração", s.calibrated ? "ok" : "bad"),
  );
  $("btn-dot").setAttribute("aria-pressed", String(s.dot_visible));
  $("btn-dot").textContent = s.dot_visible ? "Ocultar ponto" : "Mostrar ponto";
  $("btn-pause").textContent = s.paused ? "Retomar" : "Pausar";
  $("btn-calibrate").textContent = s.calibrating ? "Cancelar" : s.calibrated ? "Recalibrar" : "Calibrar";

  const dark = s.camera_state !== "off" && s.fps > 0 && s.brightness < 20;
  facts($("camera-facts"), [
    ["Dispositivo", s.camera ?? "nenhum"],
    ["Taxa nativa", s.camera_state],
    ["Processado", `${s.fps.toFixed(1)} fps`],
    ["Visão por frame", `${s.vision_ms.toFixed(1)} ms`],
    ["Brilho", dark ? `${s.brightness.toFixed(0)}/235 (imagem preta)` : `${s.brightness.toFixed(0)}/235`],
    ["Distância", s.eye_distance_mm ? `${(s.eye_distance_mm / 10).toFixed(0)} cm` : "-"],
  ]);

  const w = $("now-window");
  if (s.window) {
    w.innerHTML = "";
    const exe = document.createElement("div");
    exe.className = "exe";
    exe.textContent = exeName(s.window.exe);
    const title = document.createElement("div");
    title.className = "title";
    title.textContent = s.window.title || "(sem título)";
    title.title = s.window.title;
    w.append(exe, title);
  } else {
    w.innerHTML = `<div class="exe">${ACTIVITY_NAMES[s.activity] ?? s.activity}</div><div class="title">${
      s.calibrated ? "nenhuma janela sob o olhar" : "calibre para atribuir o olhar a janelas"
    }</div>`;
  }
  facts($("live-facts"), [
    ["Atividade", ACTIVITY_NAMES[s.activity] ?? s.activity],
    ["Olhar", s.gaze ? `${s.gaze.x}, ${s.gaze.y}` : "-"],
    ["Confiança", s.gaze ? `${Math.round(s.gaze.confidence * 100)}%` : "-"],
    ["CPU (máquina)", `${s.cpu_pct.toFixed(2)}%`],
    ["Memória", `${s.rss_mb.toFixed(0)} MB`],
  ]);
  drawMap(s);
  renderCalibration(s);

  const notice = $("notice");
  notice.hidden = !s.notice;
  notice.textContent = s.notice ?? "";
  $("keys").replaceChildren(
    ...s.hotkeys.map(([label, chord]) => {
      const span = document.createElement("span");
      span.innerHTML = chord
        .split("+")
        .map((k) => `<kbd>${k}</kbd>`)
        .join("+");
      span.append(` ${label}`);
      return span;
    }),
  );
}

function renderCalibration(s: Status) {
  const body = $("calib-body");
  if (s.calibrating) {
    const [i, n] = s.calibrating;
    body.innerHTML = `
      <div class="big">Alvo ${Math.min(i + 1, n)} de ${n}</div>
      <div class="progress"><div style="width:${(100 * i) / n}%"></div></div>
      <p>Olhe para o centro de cada alvo até o anel fechar, mexendo só os olhos. <kbd>Esc</kbd> cancela.</p>`;
    return;
  }
  const rows: string[] = [];
  if (s.calibrated && s.median_error_deg != null) {
    rows.push(`<div class="big">${s.median_error_deg.toFixed(1)}° <span class="muted" style="font-size:13px">erro mediano · p90 ${s.p90_error_deg?.toFixed(1)}°</span></div>`);
    const radii = s.monitors.filter((m) => m.radius_px != null).map((m) => `monitor ${m.id + 1}: ±${m.radius_px} px`);
    if (radii.length) rows.push(`<p>${radii.join(" · ")}</p>`);
  } else {
    rows.push(
      `<p>Alvos aparecem em sequência em cada monitor (cerca de 50 s); os últimos de cada monitor medem a precisão. Olhe para o centro de cada um como faria normalmente, virando a cabeça quando precisar. A calibração também corrige a posição da câmera, então ela não precisa estar centralizada.</p>`,
    );
  }
  if (s.last_fit) rows.push(`<p>Última tentativa: ${s.last_fit}</p>`);
  body.innerHTML = rows.join("");
}

function drawMap(s: Status) {
  const c = $("map") as HTMLCanvasElement;
  const dpr = window.devicePixelRatio || 1;
  const cssW = c.clientWidth || 560;
  const cssH = 200;
  if (c.width !== Math.round(cssW * dpr)) {
    c.width = Math.round(cssW * dpr);
    c.height = Math.round(cssH * dpr);
    c.style.height = `${cssH}px`;
  }
  const g = c.getContext("2d")!;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, cssW, cssH);
  if (!s.monitors.length) return;
  const minX = Math.min(...s.monitors.map((m) => m.rect[0]));
  const minY = Math.min(...s.monitors.map((m) => m.rect[1]));
  const maxX = Math.max(...s.monitors.map((m) => m.rect[0] + m.rect[2]));
  const maxY = Math.max(...s.monitors.map((m) => m.rect[1] + m.rect[3]));
  const pad = 6;
  const k = Math.min((cssW - 2 * pad) / (maxX - minX), (cssH - 2 * pad) / (maxY - minY));
  const ox = (cssW - (maxX - minX) * k) / 2;
  const oy = (cssH - (maxY - minY) * k) / 2;
  const X = (x: number) => ox + (x - minX) * k;
  const Y = (y: number) => oy + (y - minY) * k;
  for (const m of s.monitors) {
    const [l, t, w, h] = m.rect;
    g.fillStyle = "#12151a";
    g.strokeStyle = "#323844";
    g.lineWidth = 1;
    g.beginPath();
    g.roundRect(X(l) + 2, Y(t) + 2, w * k - 4, h * k - 4, 5);
    g.fill();
    g.stroke();
    g.fillStyle = "#5c6474";
    g.font = "11px Segoe UI, sans-serif";
    g.fillText(`${m.id + 1}`, X(l) + 10, Y(t) + 18);
  }
  if (s.gaze) {
    const r = s.monitors.find((m) => m.radius_px != null)?.radius_px ?? 0;
    const x = X(s.gaze.x);
    const y = Y(s.gaze.y);
    if (r) {
      g.fillStyle = "#ff3b3022";
      g.beginPath();
      g.arc(x, y, r * k, 0, Math.PI * 2);
      g.fill();
    }
    g.fillStyle = "#ff3b30";
    g.globalAlpha = 0.4 + 0.6 * s.gaze.confidence;
    g.beginPath();
    g.arc(x, y, 5, 0, Math.PI * 2);
    g.fill();
    g.globalAlpha = 1;
  }
}

const off = document.createElement("canvas");
function drawPreview(buf: ArrayBuffer) {
  const canvas = $("preview") as HTMLCanvasElement;
  const empty = $("preview-empty");
  if (buf.byteLength < 8) return;
  const v = new DataView(buf);
  const w = v.getUint16(0, true);
  const h = v.getUint16(2, true);
  const n = v.getUint16(4, true);
  const luma = new Uint8Array(buf, 8, w * h);
  off.width = w;
  off.height = h;
  const ctx = off.getContext("2d")!;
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
  // Mirror, so the preview moves like a mirror does.
  g.setTransform(-1, 0, 0, 1, canvas.width, 0);
  g.imageSmoothingEnabled = true;
  g.drawImage(off, 0, 0, canvas.width, canvas.height);
  const pts = new Float32Array(buf.slice(8 + w * h, 8 + w * h + n * 8));
  for (let i = 0; i < n; i++) {
    const x = pts[i * 2] * 2;
    const y = pts[i * 2 + 1] * 2;
    const iris = IRIS.has(i);
    g.fillStyle = iris ? "#ff3b30" : "#34c75999";
    g.fillRect(x - (iris ? 1.5 : 1), y - (iris ? 1.5 : 1), iris ? 3 : 2, iris ? 3 : 2);
  }
  g.setTransform(1, 0, 0, 1, 0, 0);
  const dark = last != null && last.brightness < 20;
  empty.hidden = !dark;
  empty.textContent = dark ? "Imagem preta: a câmera parece tampada, ou a imagem está bloqueada pelo driver." : "";
}

async function pollStatus() {
  try {
    renderStatus(await invoke<Status>("status"));
  } catch (e) {
    console.error(e);
  }
  setTimeout(pollStatus, 200);
}

let previewOn = true;
async function pollPreview() {
  if (previewOn) {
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
    const d = await invoke<DayView>("day_summary", { day: null });
    renderToday(d);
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
      .map(([k, ms]) => {
        const seg = document.createElement("div");
        seg.style.width = `${(100 * ms) / Math.max(total, 1)}%`;
        seg.style.background = `var(--${k})`;
        seg.title = `${ACTIVITY_NAMES[k] ?? k}: ${hm(ms)}`;
        return seg;
      }),
  );
  $("today-legend").replaceChildren(
    ...d.by_activity.map(([k, ms]) => {
      const s = document.createElement("span");
      s.style.setProperty("--c", `var(--${k})`);
      s.innerHTML = `${ACTIVITY_NAMES[k] ?? k} <b>${hm(ms)}</b>`;
      return s;
    }),
  );
  const list = (el: HTMLElement, lines: Line[], label: (l: Line) => string) => {
    const max = Math.max(1, ...lines.map((l) => l.total_ms));
    if (!lines.length) {
      el.innerHTML = `<li class="empty">Nada registrado ainda hoje.</li>`;
      return;
    }
    el.replaceChildren(
      ...lines.map((l) => {
        const li = document.createElement("li");
        const name = document.createElement("span");
        name.className = "label";
        name.textContent = label(l);
        name.title = l.label;
        const t = document.createElement("span");
        t.className = "time";
        t.textContent = hm(l.total_ms);
        const meter = document.createElement("div");
        meter.className = "meter";
        meter.innerHTML = `<div style="width:${(100 * l.total_ms) / max}%"></div>`;
        li.append(name, t, meter);
        return li;
      }),
    );
  };
  list($("today-apps"), d.top_apps, (l) => exeName(l.label));
  list($("today-windows"), d.top_windows, (l) => l.label);
}

function wire() {
  const previewBox = $("preview-on") as HTMLInputElement;
  const announce = () => invoke("dashboard", { open: true, preview: previewOn });
  previewBox.addEventListener("change", () => {
    previewOn = previewBox.checked;
    if (!previewOn) {
      const c = $("preview") as HTMLCanvasElement;
      c.getContext("2d")!.clearRect(0, 0, c.width, c.height);
    }
    announce();
  });
  $("btn-dot").addEventListener("click", () => invoke("action", { name: "toggle_dot" }));
  $("btn-pause").addEventListener("click", () => invoke("action", { name: "toggle_pause" }));
  $("btn-calibrate").addEventListener("click", () =>
    invoke("action", { name: last?.calibrating ? "cancel_calibration" : "calibrate" }),
  );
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
setInterval(loadToday, 20000);
