//! The imperative shell: every Win32 / Media Foundation / SQLite call, and
//! the one loop that drives `policy::Core`.
//!
//! Threads:
//! - **Engine thread** (spawned by the dashboard app, which keeps the main
//!   thread for its window and tray). Owns *all* mutable tracking state:
//!   `Core`, `Vision` (ORT sessions run inline here), `Store`, `Overlay`,
//!   `Camera`, `WindowProbe`, hotkeys. Nothing here is `Sync`; nothing needs a lock.
//! - **Media Foundation callback thread** (MF's work queue, not ours). Runs
//!   only `OnReadSample`, which boxes the sample and `PostMessageW`s the box
//!   to the control window. Ownership moves through the message.
//! - **UI side** talks to the engine through `EngineHandle`: commands go in
//!   over a channel plus a wake-up message; status and preview come out
//!   through `Shared`, two single-slot mailboxes the UI polls. The engine never
//!   waits on the UI.
//!
//! Worst-case loop stall per frame (budget: frame-to-dot < 100 ms): vision
//! 4-7 ms (reacquire), probe < 0.1 ms (cache hit) / ~0.1 ms (miss), store
//! upsert < 1 ms (WAL, no fsync), overlay update < 0.2 ms; about 8 ms
//! against a 33 ms frame interval at 30 fps.

mod camera;
mod control;
mod hotkeys;
mod overlay;
mod probe;
mod system;

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::config::{Config, Paths};
use crate::gaze::{CalibrationFingerprint, MonitorId, Observation, ScreenLayout};
use crate::policy::{Activity, Core, Effect, Event, Mono, Notice, PauseReason, SessionId, UserAction};

pub use control::{CONTROL_CLASS, WM_APP_SHOW};
pub use hotkeys::{Chord, HotkeyAction, HotkeyBindings};
pub use overlay::OverlayStyle;
pub use system::{SingleInstance, attach_parent_console};

/// Messages window procedures hand to the loop. Window procs translate and
/// enqueue; they never touch `App` (except through the urgent hook, see `control.rs`).
pub(crate) enum ShellMsg {
    Frame(camera::Delivery),
    /// WM_HOTKEY id; mapped to an action by `Hotkeys::action_for`, which owns the id table.
    Hotkey(i32),
    /// Commands are waiting in the UI channel.
    Ui,
    ShowDashboard,
    User(UserAction),
    Pause(PauseReason, bool),
    DisplaysChanged,
    /// Raised by `reconcile` when opening/streaming fails; delivered as `Event::CameraFailed`
    /// on the next loop turn (not recursively from inside `feed`).
    CameraFailed,
}

/// From the dashboard and the tray.
#[derive(Clone, Copy, Debug)]
pub enum UiCommand {
    User(UserAction),
    Dashboard { open: bool, preview: bool },
}

/// Called on the engine thread; implementations must not block.
pub trait UiSink: Send + Sync + 'static {
    fn open_dashboard(&self);
    fn notice(&self, text: &str);
    /// The engine thread is ending (after Quit, or on a fatal error).
    fn stopped(&self, error: Option<String>);
}

/// What the UI reads. Each slot holds only the latest value.
#[derive(Default)]
pub struct Shared {
    pub status: Mutex<EngineStatus>,
    /// Encoded by `encode_preview`; taken (not cloned) by the reader.
    pub preview: Mutex<Option<Vec<u8>>>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct EngineStatus {
    pub camera: Option<String>,
    /// "off", or the native rate and processing ratio.
    pub camera_state: String,
    pub paused: bool,
    pub dot_visible: bool,
    pub calibrated: bool,
    pub calibrating: Option<(usize, usize)>,
    pub phase: String,
    pub gaze: Option<GazePoint>,
    pub activity: String,
    pub window: Option<WindowInfo>,
    pub median_error_deg: Option<f32>,
    pub p90_error_deg: Option<f32>,
    pub last_fit: Option<String>,
    pub monitors: Vec<MonitorInfo>,
    pub face: bool,
    pub eye_distance_mm: Option<f32>,
    pub brightness: f32,
    pub fps: f32,
    pub vision_ms: f32,
    pub cpu_pct: f32,
    pub rss_mb: f32,
    pub notice: Option<String>,
    pub hotkeys: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GazePoint {
    pub x: i32,
    pub y: i32,
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct WindowInfo {
    pub exe: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MonitorInfo {
    pub id: u8,
    /// left, top, width, height in desktop px.
    pub rect: [i32; 4],
    pub radius_px: Option<u16>,
}

pub struct EngineHandle {
    tx: Sender<UiCommand>,
    hwnd: isize,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl EngineHandle {
    pub fn send(&self, cmd: UiCommand) {
        if self.tx.send(cmd).is_ok() {
            // SAFETY: posting to a window of another thread is allowed; a dead window just fails.
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), control::WM_APP_UI, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Waits for the engine thread to finish (after `UserAction::Quit`).
    pub fn join(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts the engine thread; returns once its windows exist, or with the
/// error that prevented startup (no camera is *not* such an error).
pub fn spawn(cfg: Config, paths: Paths, sink: Arc<dyn UiSink>) -> anyhow::Result<EngineHandle> {
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = Arc::new(Shared::default());
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let engine_shared = shared.clone();
    let thread = std::thread::Builder::new().name("gazedot-engine".into()).spawn(move || {
        let result = run_engine(cfg, &paths, rx, engine_shared, sink.clone(), ready_tx);
        if let Err(e) = &result {
            tracing::error!("engine stopped: {e:#}");
        }
        sink.stopped(result.err().map(|e| format!("{e:#}")));
    })?;
    let hwnd = ready_rx.recv().map_err(|_| anyhow::anyhow!("engine thread ended during startup"))?.map_err(anyhow::Error::msg)?;
    Ok(EngineHandle { tx, hwnd, shared, thread: Some(thread) })
}

/// Asks an already running instance to show its dashboard; false if none answers.
pub fn signal_running_instance() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    // SAFETY: lookup and post only; the target window may vanish, in which case the post fails.
    unsafe {
        match FindWindowW(CONTROL_CLASS, None) {
            Ok(h) => PostMessageW(Some(h), WM_APP_SHOW, WPARAM(0), LPARAM(0)).is_ok(),
            Err(_) => false,
        }
    }
}

/// The current monitor layout with the configured camera mount, as the engine builds it.
pub fn screen_layout(mount: crate::gaze::CameraMount) -> ScreenLayout {
    ScreenLayout::new(system::displays(), mount)
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|a| f(a.borrow_mut().as_mut().expect("App is installed for the whole loop")))
}

fn run_engine(
    cfg: Config,
    paths: &Paths,
    rx: Receiver<UiCommand>,
    shared: Arc<Shared>,
    sink: Arc<dyn UiSink>,
    ready: SyncSender<Result<isize, String>>,
) -> anyhow::Result<()> {
    let app = match App::start(cfg, paths, rx, shared, sink) {
        Ok(app) => {
            let _ = ready.send(Ok(app.control.hwnd().0 as isize));
            app
        }
        Err(e) => {
            let _ = ready.send(Err(format!("{e:#}")));
            return Err(e);
        }
    };
    APP.with(|a| *a.borrow_mut() = Some(app));
    control::set_urgent_handler(|u| {
        APP.with(|a| match a.try_borrow_mut() {
            Ok(mut slot) => slot.as_mut().map(|app| app.urgent(u)).is_some(),
            Err(_) => false,
        })
    });
    with_app(|app| {
        let e = app.environment_event();
        app.feed(e);
        app.publish();
    });
    loop {
        let timeout = with_app(|app| app.wait_timeout());
        let alive = control::pump(timeout);
        while let Some(m) = control::next_message() {
            with_app(|app| app.dispatch(m));
        }
        if with_app(|app| app.after_turn()) || !alive {
            break;
        }
    }
    let app = APP.with(|a| a.borrow_mut().take());
    drop(app);
    // SAFETY: balanced with `App::start` on this thread; every MF object is released above.
    unsafe {
        let _ = windows::Win32::Media::MediaFoundation::MFShutdown();
        windows::Win32::System::Com::CoUninitialize();
    }
    Ok(())
}

/// Everything the loop owns. Field order = drop order: camera stops before
/// vision unloads, hotkeys unregister while the control window still exists,
/// store closes last.
struct App {
    camera: camera::Camera,
    vision: crate::vision::Vision,
    overlay: overlay::Overlay,
    hotkeys: hotkeys::Hotkeys,
    probe: probe::WindowProbe,
    control: control::ControlWindow,
    core: Core,
    effects: Vec<Effect>,
    clock: system::Clock,
    metrics: system::Metrics,
    store: crate::store::Store,
    session: SessionId,
    camera_mount: crate::gaze::CameraMount,
    rects: Vec<(MonitorId, [i32; 4])>,
    rx: Receiver<UiCommand>,
    shared: Arc<Shared>,
    sink: Arc<dyn UiSink>,
    hotkey_labels: Vec<(String, String)>,
    calibration_dump: std::path::PathBuf,
    /// Kept apart from `notice` so later notices do not hide it.
    hotkey_notice: Option<String>,
    preview: bool,
    face: Option<f32>,
    brightness: f32,
    notice: Option<String>,
    last_processed: Option<Mono>,
    last_publish: Instant,
    wake_at: Option<Mono>,
    quit: bool,
}

impl App {
    fn start(cfg: Config, paths: &Paths, rx: Receiver<UiCommand>, shared: Arc<Shared>, sink: Arc<dyn UiSink>) -> anyhow::Result<App> {
        use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup};
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};

        // SAFETY: thread-level initialisation, undone at the end of `run_engine`.
        unsafe {
            // Desktop pixels must be physical: WindowFromPoint, the overlay and the
            // layout all share them, whatever awareness the host process declared.
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        }
        let clock = system::Clock::new();
        let now = clock.now();
        let mut store = crate::store::Store::open(&paths.database)?;
        let session = store.begin_session(now.wall, env!("CARGO_PKG_VERSION"))?;
        let control = control::ControlWindow::create()?;
        control.register_notifications();
        let overlay = overlay::Overlay::create(cfg.overlay.clone())?;
        let (hotkeys, failed) = hotkeys::Hotkeys::register(control.hwnd(), cfg.hotkeys.clone());
        let hotkey_labels = cfg.hotkeys.chords.iter().map(|(a, c)| (hotkey_label(*a).to_owned(), c.to_string())).collect();
        let probe = probe::WindowProbe::new(overlay.hwnd());
        let camera = camera::Camera::new(control.hwnd(), cfg.camera_name.as_deref());
        let vision = crate::vision::Vision::load()?;
        let core = Core::new(cfg.core.clone(), session, now);
        let hotkey_notice = (!failed.is_empty()).then(|| {
            let list: Vec<String> = failed.iter().map(|(a, c)| format!("{} ({c})", hotkey_label(*a))).collect();
            format!("Atalhos em uso por outro app: {}", list.join(", "))
        });
        Ok(App {
            camera,
            vision,
            overlay,
            hotkeys,
            probe,
            control,
            core,
            effects: Vec::with_capacity(16),
            metrics: system::Metrics::new(now.mono),
            clock,
            store,
            session,
            camera_mount: cfg.camera_mount,
            rects: Vec::new(),
            rx,
            shared,
            sink,
            hotkey_labels,
            calibration_dump: paths.calibration_dump.clone(),
            hotkey_notice,
            preview: false,
            face: None,
            brightness: 0.0,
            notice: None,
            last_processed: None,
            last_publish: Instant::now(),
            wake_at: None,
            quit: false,
        })
    }

    /// The single entry point into policy. Hands the event to the core, then
    /// executes effects in order, then reconciles `Desired`.
    ///
    /// Shell contract (relied on by `Core`): every `Effect::Probe` is
    /// answered with `Event::WindowAt` before any other event is fed.
    fn feed(&mut self, event: Event) {
        let now = self.clock.now();
        self.core.handle(now, event, &mut self.effects);
        let mut i = 0;
        while i < self.effects.len() {
            match &self.effects[i] {
                Effect::Probe { at, radius_px } => {
                    let (at, radius) = (*at, *radius_px);
                    let window = self.probe.at(at, radius);
                    self.core.handle(self.clock.now(), Event::WindowAt { point: at, window }, &mut self.effects);
                }
                Effect::Persist(op) => {
                    if let Err(e) = self.store.apply(op) {
                        tracing::warn!("store write failed: {e:#}");
                    }
                }
                Effect::Notify(n) => {
                    if matches!(n, Notice::NeedsCalibration) {
                        self.sink.open_dashboard();
                    }
                    let text = notice_text(n);
                    self.sink.notice(&text);
                    self.notice = Some(text);
                }
                Effect::RecordCalibration(set) => {
                    let unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
                    let path = self.calibration_dump.join(format!("{unix_ms}.json"));
                    let written = std::fs::create_dir_all(&self.calibration_dump)
                        .map_err(anyhow::Error::from)
                        .and_then(|()| Ok(std::fs::write(&path, serde_json::to_vec(set)?)?));
                    if let Err(e) = written {
                        tracing::warn!("writing {}: {e:#}", path.display());
                    }
                }
                Effect::Quit => self.quit = true,
            }
            i += 1;
        }
        self.effects.clear();
        self.reconcile();
    }

    /// Apply `Desired`. Every step is a diff against what is already applied,
    /// so calling this after every event costs nothing when nothing changed.
    fn reconcile(&mut self) {
        let d = self.core.desired();
        self.overlay.show(&d.overlay);
        if let Err(e) = self.camera.reconcile(&d.camera) {
            tracing::warn!("camera: {e}");
            control::enqueue(ShellMsg::CameraFailed);
        }
        self.hotkeys.set_escape(d.escape_cancels);
        self.wake_at = d.wake_at;
    }

    fn dispatch(&mut self, msg: ShellMsg) {
        match msg {
            ShellMsg::Frame(d) => self.on_frame(d),
            ShellMsg::Hotkey(id) => match self.hotkeys.action_for(id) {
                Some(HotkeyAction::User(a)) => self.feed(Event::User(a)),
                Some(HotkeyAction::OpenDashboard) => self.sink.open_dashboard(),
                None => {}
            },
            ShellMsg::Ui => self.drain_ui(),
            ShellMsg::ShowDashboard => self.sink.open_dashboard(),
            ShellMsg::User(a) => self.feed(Event::User(a)),
            ShellMsg::Pause(r, on) => self.feed(Event::Pause(r, on)),
            ShellMsg::DisplaysChanged => {
                let e = self.environment_event();
                self.feed(e);
            }
            ShellMsg::CameraFailed => self.feed(Event::CameraFailed),
        }
    }

    fn drain_ui(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                UiCommand::User(a) => self.feed(Event::User(a)),
                UiCommand::Dashboard { open, preview } => {
                    self.preview = open && preview;
                    if !self.preview {
                        *self.shared.preview.lock().expect("preview lock") = None;
                    }
                    self.feed(Event::Dashboard { open, preview });
                }
            }
        }
    }

    /// One camera delivery: lock buffer -> vision -> core. The frame borrow
    /// ends inside this function; the sample is released on return.
    fn on_frame(&mut self, d: camera::Delivery) {
        let now = self.clock.now();
        let locked = match self.camera.take(d) {
            Err(e) => {
                tracing::warn!("camera: {e}");
                self.feed(Event::CameraFailed);
                return;
            }
            Ok(None) => return,
            Ok(Some(locked)) => locked,
        };
        let since = self.last_processed.map_or(Duration::MAX, |t| now.mono.since(t));
        let frame = locked.frame();
        let t0 = Instant::now();
        let observation = self.vision.observe(&frame, since);
        self.metrics.frame(t0.elapsed());
        self.brightness = frame.mean_luma();
        self.face = match &observation {
            Observation::Face(f) => Some(f.head.eye_mid_mm[2]),
            Observation::NoFace => None,
        };
        if self.preview {
            let bytes = encode_preview(&frame, self.vision.last_landmarks());
            *self.shared.preview.lock().expect("preview lock") = Some(bytes);
        }
        drop(locked);
        self.last_processed = Some(now.mono);
        self.feed(Event::Frame { captured: now.mono, observation });
    }

    /// Runs once per loop turn. Returns true when the loop should end.
    fn after_turn(&mut self) -> bool {
        self.drain_ui();
        let now = self.clock.now();
        if self.wake_at.is_some_and(|t| now.mono >= t) {
            self.feed(Event::Tick);
        }
        let rolled = self.metrics.roll(now.mono);
        if rolled || self.last_publish.elapsed() >= Duration::from_millis(100) {
            self.publish();
        }
        self.quit
    }

    /// Milliseconds until `wake_at`, capped so the dashboard's figures refresh once a second.
    fn wait_timeout(&self) -> u32 {
        let now = self.clock.now().mono;
        let until = self.wake_at.map_or(1000, |t| t.0.saturating_sub(now.0));
        until.min(1000) as u32
    }

    fn publish(&mut self) {
        let c = self.core.status();
        let radii = self.core.radii();
        let (activity, window) = match &c.activity {
            Some(Activity::Attending(w)) => ("attending".to_owned(), Some(WindowInfo { exe: w.exe.to_string(), title: w.title.clone() })),
            Some(a) => (a.kind().as_str().to_owned(), None),
            None => ("-".to_owned(), None),
        };
        let status = EngineStatus {
            camera: self.camera.device().map(|d| d.identity()),
            camera_state: match c.camera {
                crate::policy::CameraDemand::Off => "off".into(),
                crate::policy::CameraDemand::Stream { fps, process_every } => {
                    let native = self.camera.native_fps().unwrap_or(fps);
                    if process_every > 1 { format!("{native} fps, 1 in {process_every}") } else { format!("{native} fps") }
                }
            },
            paused: c.paused,
            dot_visible: c.dot_visible,
            calibrated: c.calibrated,
            calibrating: c.calibrating,
            phase: c.phase.into(),
            gaze: c.gaze.map(|(p, conf)| GazePoint { x: p.x, y: p.y, confidence: conf }),
            activity,
            window,
            median_error_deg: c.quality.map(|q| q.median_error_deg),
            p90_error_deg: c.quality.map(|q| q.p90_error_deg),
            last_fit: c.last_fit.map(|r| match r {
                Ok(q) => format!("ok: {:.1} deg median, {:.1} deg p90", q.median_error_deg, q.p90_error_deg),
                Err(e) => format!("failed: {e}"),
            }),
            monitors: self
                .rects
                .iter()
                .map(|(id, rect)| MonitorInfo { id: id.0, rect: *rect, radius_px: radii.iter().find(|r| r.0 == *id).map(|r| r.1) })
                .collect(),
            face: self.face.is_some(),
            eye_distance_mm: self.face,
            brightness: self.brightness,
            fps: self.metrics.fps,
            vision_ms: self.metrics.vision_ms,
            cpu_pct: self.metrics.cpu_pct,
            rss_mb: self.metrics.rss_mb,
            notice: match (&self.notice, &self.hotkey_notice) {
                (Some(n), Some(h)) => Some(format!("{n} {h}")),
                (n, h) => n.clone().or_else(|| h.clone()),
            },
            hotkeys: self.hotkey_labels.clone(),
        };
        *self.shared.status.lock().expect("status lock") = status;
        self.last_publish = Instant::now();
    }

    /// Sent messages that must act before the window procedure returns.
    fn urgent(&mut self, u: &control::Urgent) {
        match u {
            control::Urgent::Suspend => self.feed(Event::Pause(PauseReason::Suspended, true)),
            control::Urgent::EndSession => self.feed(Event::Shutdown),
        }
    }

    /// I/O half of an environment change: enumerate displays, build the
    /// layout, compute the fingerprint, look up a stored calibration for it.
    /// The pure half (fit, accept/reject) happens in `Core`.
    fn environment_event(&mut self) -> Event {
        let layout = ScreenLayout::new(system::displays(), self.camera_mount.clone());
        self.rects = layout.rects();
        let spec = crate::vision::CAPTURE;
        let fingerprint = CalibrationFingerprint {
            layout: layout.fingerprint(),
            camera: self.camera.device().map_or_else(|| "none".to_owned(), |d| d.identity()),
            frame_width: spec.width,
            frame_height: spec.height,
            landmark_model: self.vision.landmark_model_sha256().to_owned(),
        };
        let stored = self.store.calibration_for(&fingerprint).unwrap_or_else(|e| {
            tracing::warn!("reading calibration: {e:#}");
            None
        });
        Event::Environment { layout, fingerprint, stored }
    }
}

impl Drop for App {
    /// Normal exit path (Quit): `Core` already emitted the closing upsert; here
    /// the camera is released (LED off) and the session row gets `ended_ms`.
    fn drop(&mut self) {
        let _ = self.camera.reconcile(&crate::policy::CameraDemand::Off);
        let _ = self.store.end_session(self.session, self.clock.now().wall);
    }
}

fn hotkey_label(a: HotkeyAction) -> &'static str {
    match a {
        HotkeyAction::User(UserAction::ToggleDot) => "Mostrar/ocultar ponto",
        HotkeyAction::User(UserAction::Calibrate) => "Calibrar",
        HotkeyAction::User(UserAction::TogglePause) => "Pausar/retomar",
        HotkeyAction::User(UserAction::CancelCalibration) => "Cancelar calibração",
        HotkeyAction::User(UserAction::Quit) => "Sair",
        HotkeyAction::OpenDashboard => "Abrir painel",
    }
}

fn quality_detail(q: &crate::gaze::FitQuality) -> String {
    let mut s = String::from(if q.validated { " nos pontos de validação" } else { "" });
    match q.dropped_targets {
        0 => {}
        1 => s.push_str("; 1 alvo descartado por não ter sido olhado a tempo"),
        n => s.push_str(&format!("; {n} alvos descartados por não terem sido olhados a tempo")),
    }
    s
}

fn notice_text(n: &Notice) -> String {
    match n {
        Notice::NeedsCalibration => "Sem calibração para estes monitores e esta câmera: calibre para ver o ponto do olhar.".into(),
        Notice::CalibrationSaved(q) if q.median_error_deg > crate::gaze::LOW_ACCURACY_DEG => format!(
            "Calibração salva com baixa precisão: erro mediano {:.1}°, p90 {:.1}°{}. Janelas pequenas podem ser atribuídas errado; recalibrar com a cabeça se movendo naturalmente pode melhorar.",
            q.median_error_deg,
            q.p90_error_deg,
            quality_detail(q)
        ),
        Notice::CalibrationSaved(q) => format!("Calibração salva: erro mediano {:.1}°, p90 {:.1}°{}.", q.median_error_deg, q.p90_error_deg, quality_detail(q)),
        Notice::CalibrationFailed(e) => format!("Calibração falhou: {e}"),
        Notice::CameraUnavailable => "Câmera indisponível (em uso por outro app ou desconectada).".into(),
    }
}

/// Preview wire format, little-endian: u16 width, u16 height, u16 landmark
/// count, u16 zero, then width*height luma bytes, then count (x, y) f32 pairs
/// in preview pixels. Half resolution: enough to judge landmark fit.
fn encode_preview(frame: &crate::vision::Frame<'_>, landmarks: Option<&[[f32; 3]]>) -> Vec<u8> {
    let (w, h) = (frame.width() / 2, frame.height() / 2);
    let n = landmarks.map_or(0, <[_]>::len);
    let mut out = Vec::with_capacity(8 + (w * h) as usize + n * 8);
    for v in [w as u16, h as u16, n as u16, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            out.push(frame.luma(x * 2, y * 2));
        }
    }
    for p in landmarks.unwrap_or(&[]) {
        out.extend_from_slice(&(p[0] / 2.0).to_le_bytes());
        out.extend_from_slice(&(p[1] / 2.0).to_le_bytes());
    }
    out
}

/// `gazedot bench`: streams the camera at each logging-relevant native rate
/// for `seconds`, runs vision on every frame, and prints delivered fps, vision
/// time per frame, face detection rate, the estimated eye distance, process
/// CPU (share of the whole machine) and working set.
pub fn bench(cfg: &Config, seconds: u64) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};

    use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    use crate::gaze::Observation;

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
    }
    let mut vision = crate::vision::Vision::load()?;
    let control = control::ControlWindow::create()?;
    let mut camera = camera::Camera::new(control.hwnd(), cfg.camera_name.as_deref());
    let Some(device) = camera.device() else { anyhow::bail!("no camera found") };
    println!("camera: {}", device.identity());
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
    let (_, rss_loaded) = system::process_usage();
    println!("working set after loading models: {:.1} MB", rss_loaded as f64 / 1_048_576.0);

    for fps in [30u32, 10, 5] {
        camera.reconcile(&crate::policy::CameraDemand::Stream { fps, process_every: 1 })?;
        let mut last_processed: Option<Instant> = None;
        let mut run = |camera: &mut camera::Camera, until: Instant, record: &mut dyn FnMut(Duration, &Observation, f32)| -> anyhow::Result<()> {
            while Instant::now() < until {
                control::pump(100);
                while let Some(m) = control::next_message() {
                    if let ShellMsg::Frame(d) = m {
                        if let Some(f) = camera.take(d)? {
                            let since = last_processed.map_or(Duration::MAX, |t| t.elapsed());
                            let t0 = Instant::now();
                            let frame = f.frame();
                            let obs = vision.observe(&frame, since);
                            record(t0.elapsed(), &obs, frame.mean_luma());
                            last_processed = Some(Instant::now());
                        }
                    }
                }
            }
            Ok(())
        };
        run(&mut camera, Instant::now() + Duration::from_secs(2), &mut |_, _, _| {})?;
        let (cpu0, _) = system::process_usage();
        let start = Instant::now();
        let mut times = Vec::new();
        let mut faces = 0u32;
        let mut depth_mm = Vec::new();
        let mut luma = 0.0f64;
        run(&mut camera, start + Duration::from_secs(seconds), &mut |t, obs, l| {
            times.push(t);
            luma += f64::from(l);
            if let Observation::Face(f) = obs {
                faces += 1;
                depth_mm.push(f.head.eye_mid_mm[2]);
            }
        })?;
        let wall = start.elapsed().as_secs_f64();
        let (cpu1, rss) = system::process_usage();
        times.sort();
        depth_mm.sort_by(f32::total_cmp);
        let pct = |q: f64| times.get(((times.len() as f64 - 1.0) * q) as usize).copied().unwrap_or_default();
        println!(
            "native {:>2} fps: {:>5.1} fps processed, brightness {:>3.0}/235, vision p50 {:.1} ms p95 {:.1} ms, face {:>3.0}%, eye distance ~{:.0} mm, CPU {:.2}% of machine, working set {:.1} MB",
            camera.native_fps().unwrap_or(0),
            times.len() as f64 / wall,
            luma / times.len().max(1) as f64,
            pct(0.5).as_secs_f64() * 1000.0,
            pct(0.95).as_secs_f64() * 1000.0,
            100.0 * f64::from(faces) / times.len().max(1) as f64,
            depth_mm.get(depth_mm.len() / 2).copied().unwrap_or(0.0),
            (cpu1 - cpu0).as_secs_f64() / wall / cpus * 100.0,
            rss as f64 / 1_048_576.0
        );
    }
    camera.reconcile(&crate::policy::CameraDemand::Off)?;
    Ok(())
}
