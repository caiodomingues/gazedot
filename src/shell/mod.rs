//! The imperative shell: every Win32 / Media Foundation / SQLite call, and
//! the one loop that drives `policy::Core`.
//!
//! Threads:
//! - **Loop thread** (the main thread). Owns *all* mutable state: `Core`,
//!   `Vision` (ORT sessions run inline here), `Store`, `Overlay`, `Camera`,
//!   `WindowProbe`, hotkeys, tray. Nothing here is `Sync`; nothing needs a lock.
//! - **Media Foundation callback thread** (MF's work queue, not ours). Runs
//!   only `OnReadSample`, which boxes the sample and `PostMessageW`s the box
//!   to the control window. Ownership moves through the message; no shared
//!   mutable state crosses threads.
//!
//! Worst-case loop stall per frame (budget: frame-to-dot < 100 ms):
//!   vision 4-7 ms (reacquire) + probe < 0.1 ms (cache hit) / ~0.1 ms (miss)
//!   + store upsert < 1 ms (WAL, no fsync) + overlay update < 0.2 ms
//!   ≈ 8 ms, against a 50 ms frame interval at 20 fps. A WAL auto-checkpoint
//!   (rare, ≤ ~5 ms on SSD) is the outlier. Hotkeys therefore never wait
//!   noticeably, and there is no reason to buy a second thread with a lock.

mod camera;
mod control;
mod hotkeys;
mod overlay;
mod probe;
mod system;
mod tray;

use std::path::Path;

use crate::config::Config;
use crate::policy::{Core, Effect, Event, Mono, Now, SessionId};

pub use hotkeys::{Chord, HotkeyBindings};
pub use overlay::OverlayStyle;
pub use system::{SingleInstance, attach_parent_console};

pub struct RunOptions {
    pub calibrate_now: bool,
    pub stats: bool,
}

/// Messages window procedures hand to the loop. Window procs translate and
/// enqueue; they never touch `App` (with one exception, `SessionEnding`, see
/// `control.rs`).
pub(crate) enum ShellMsg {
    Frame(camera::Delivery),
    /// WM_HOTKEY id; mapped to an action by `Hotkeys::action_for`, which owns the id table.
    Hotkey(i32),
    /// Tray icon callback (mouse message in the low word of lparam).
    Tray(u32),
    /// WM_COMMAND id from the tray menu.
    Menu(u32),
    User(crate::policy::UserAction),
    Pause(crate::policy::PauseReason, bool),
    DisplaysChanged,
    /// Raised by `reconcile` when opening/streaming fails; delivered as `Event::CameraFailed`
    /// on the next loop turn (not recursively from inside `feed`).
    CameraFailed,
}

/// Everything the loop owns. Field order = drop order: camera stops before
/// vision unloads, store closes last.
struct App {
    core: Core,
    effects: Vec<Effect>,
    camera: camera::Camera,
    vision: crate::vision::Vision,
    overlay: overlay::Overlay,
    probe: probe::WindowProbe,
    hotkeys: hotkeys::Hotkeys,
    tray: tray::Tray,
    control: control::ControlWindow,
    clock: system::Clock,
    stats: Option<system::Stats>,
    store: crate::store::Store,
    session: SessionId,
    camera_mount: crate::gaze::CameraMount,
    last_processed: Option<Mono>,
    wake_at: Option<Mono>,
    quit: bool,
}

pub fn run(cfg: Config, paths: &crate::config::Paths, opts: RunOptions) -> anyhow::Result<()> {
    // TODO:
    //   SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)   // before any window
    //   CoInitializeEx(COINIT_MULTITHREADED); MFStartup(MF_VERSION, MFSTARTUP_LITE)
    //   let clock = Clock::new(); let now = clock.now();
    //   let mut store = Store::open(database)?; let session = store.begin_session(now.wall, VERSION)?;
    //   let control = ControlWindow::create()?;                  // hidden top-level: hotkeys, tray, WTS, power, display, frames
    //   register WTS session + GUID_CONSOLE_DISPLAY_STATE notifications on control.hwnd
    //   let overlay = Overlay::create(cfg.overlay)?;
    //   let hotkeys = Hotkeys::register(control.hwnd(), cfg.hotkeys)  // conflict => tray notice, continue
    //   let camera = Camera::new(control.hwnd(), cfg.camera_name);
    //   let vision = Vision::load(&paths.models_dir)?;
    //   let core = Core::new(cfg.core, session, now);
    //   let mut app = App { .. };
    //   app.feed(app.environment_event());
    //   if opts.calibrate_now { app.feed(Event::User(UserAction::Calibrate)) }
    //   control::install(app)    // moves App into the thread-local slot; see control.rs
    //   control::run_loop()      // returns after Effect::Quit
    //   store.end_session(...)   // via App::drop path
    todo!()
}

impl App {
    /// The single entry point into policy. Hands the event to the core, then
    /// executes effects in order, then reconciles `Desired`.
    ///
    /// Shell contract (relied on by `Core`): every `Effect::Probe` is
    /// answered with `Event::WindowAt` before any other event is fed.
    fn feed(&mut self, event: Event) {
        // TODO:
        //   let now = self.clock.now();
        //   self.core.handle(now, event, &mut self.effects);
        //   let mut i = 0;
        //   while i < self.effects.len() {            // index loop: answering a probe appends more effects
        //       match &self.effects[i] {
        //           Effect::Probe { at, radius_px } => { let w = self.probe.at(*at, *radius_px); self.core.handle(self.clock.now(), Event::WindowAt { point: *at, window: w }, &mut self.effects) }
        //           Effect::Persist(op) => if let Err(e) = self.store.apply(op) { tracing::warn!(...) }   // never fatal: losing a row beats losing the app
        //           Effect::Notify(n) => self.tray.notify(n),
        //           Effect::Quit => self.quit = true,
        //       }
        //       i += 1;
        //   }
        //   self.effects.clear();
        //   self.reconcile(now);
        todo!()
    }

    /// Apply `Desired`. Every step is a diff against what is already applied,
    /// so calling this after every event costs nothing when nothing changed.
    fn reconcile(&mut self, now: Now) {
        // TODO:
        //   let d = self.core.desired();
        //   self.overlay.show(&d.overlay);
        //   if self.camera.reconcile(&d.camera).is_err() { control::enqueue(ShellMsg::CameraFailed) }
        //   self.hotkeys.set_escape(d.escape_cancels);
        //   self.wake_at = d.wake_at;
        todo!()
    }

    /// Handle one inbox message.
    fn dispatch(&mut self, msg: ShellMsg) {
        // TODO:
        //   Frame(d) => self.on_frame(d)
        //   Hotkey(id) => if let Some(a) = self.hotkeys.action_for(id) { self.feed(Event::User(a)) }
        //   User(a) => self.feed(Event::User(a))
        //   Pause(r, on) => self.feed(Event::Pause(r, on))
        //   DisplaysChanged => { let e = self.environment_event(); self.feed(e) }
        //   CameraFailed => self.feed(Event::CameraFailed)
        todo!()
    }

    /// One camera delivery: lock buffer -> vision -> core. The frame borrow
    /// ends inside this function; the sample is released on return.
    fn on_frame(&mut self, d: camera::Delivery) {
        // TODO:
        //   let now = self.clock.now();
        //   match self.camera.take(d) {
        //     Err(_) => self.feed(Event::CameraFailed),
        //     Ok(None) => {}                                    // stream tick, or a frame skipped by process_every
        //     Ok(Some(locked)) => {
        //        let since = self.last_processed.map(|t| now.mono - t).unwrap_or(MAX);
        //        let obs = self.vision.observe(&locked.frame(), since);
        //        drop(locked);
        //        self.last_processed = Some(now.mono);
        //        if let Some(s) = &mut self.stats { s.frame(now) }
        //        self.feed(Event::Frame { captured: now.mono, observation: obs });
        //     }
        //   }
        todo!()
    }

    /// Milliseconds until `wake_at` (INFINITE when `None`), for `MsgWaitForMultipleObjectsEx`.
    fn wait_timeout(&self) -> u32 {
        todo!()
    }

    /// I/O half of an environment change: enumerate displays, build the
    /// layout, compute the fingerprint, look up a stored calibration for it.
    /// The pure half (fit, accept/reject) happens in `Core`.
    fn environment_event(&mut self) -> Event {
        // TODO:
        //   let layout = ScreenLayout::new(system::displays(), self.camera_mount.clone());
        //   let (camera_id, spec) = self.camera.identity();
        //   let fingerprint = CalibrationFingerprint { layout: layout.fingerprint(), camera: camera_id,
        //                     frame_width: spec.width, frame_height: spec.height,
        //                     landmark_model: self.vision.landmark_model_sha256().to_owned() };
        //   let stored = self.store.calibration_for(&fingerprint).unwrap_or(None);
        //   Event::Environment { layout, fingerprint, stored }
        todo!()
    }
}

impl Drop for App {
    /// Normal exit path (Quit): `Core` already emitted the closing upsert; here
    /// the camera is released (LED off) and the session row gets `ended_ms`.
    fn drop(&mut self) {
        // TODO: self.camera.reconcile(&CameraDemand::Off); let _ = self.store.end_session(self.session, self.clock.now().wall);
    }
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
