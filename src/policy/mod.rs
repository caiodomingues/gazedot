//! All policy, as one deterministic state machine. No I/O, no clocks, no
//! Win32 or SQLite types: everything arrives as an `Event` (stamped with
//! `Now`) and leaves as either an `Effect` (one-shot command) or `Desired`
//! (declarative target state the shell reconciles toward).
//!
//! Two output channels on purpose:
//! - `Desired` covers everything that is a *state* of the world (dot position,
//!   calibration target, camera on/off and pacing, Esc registration, next
//!   wake-up). The shell diffs and applies it, so applying it twice is a
//!   no-op and missing one application self-heals on the next. Idempotent by
//!   construction (per make-operations-idempotent).
//! - `Effect` covers things that happen once (a probe, a row upsert, a
//!   notification, quitting). Upserts are keyed by (session, seq), so even
//!   effects are safe to re-apply.
//!
//! The shell never decides policy: it does not know what "away" is, how
//! often to sample, when a span closes, or when calibration advances.

mod calibration;
mod pacing;
mod presence;
mod usage;

use std::time::Duration;

use crate::gaze::{CalibrationFingerprint, CalibrationSet, DesktopPoint, FitQuality, GazeModel, Observation, ScreenLayout};

pub use usage::{Activity, ActivityKind, SpanRow, WindowIdentity};

/// Milliseconds on the process's monotonic clock (QPC). All durations and
/// timeouts use this; wall time is only for row timestamps.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mono(pub u64);

impl Mono {
    /// Saturating: an "earlier" that is actually later yields zero.
    pub fn since(self, earlier: Mono) -> Duration {
        Duration::from_millis(self.0.saturating_sub(earlier.0))
    }

    pub fn plus(self, d: Duration) -> Mono {
        Mono(self.0 + d.as_millis() as u64)
    }
}

/// Unix epoch milliseconds (UTC). Only ever written to the database.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WallMs(pub i64);

/// Stamped by the shell on every event. `input_idle` rides along because it
/// costs one `GetLastInputInfo` call and several policies read it.
#[derive(Copy, Clone, Debug)]
pub struct Now {
    pub mono: Mono,
    pub wall: WallMs,
    /// Time since the last keyboard/mouse input, session-wide.
    pub input_idle: Duration,
}

/// Row id of the `sessions` table; one per process run. Spans are keyed (session, seq).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SessionId(pub i64);

/// Validated policy knobs (from `config`). Defaults in RATIONALE.md, "Usage".
#[derive(Clone, Debug)]
pub struct CoreConfig {
    pub switch_dwell: Duration,
    pub off_screen_dwell: Duration,
    pub away_after: Duration,
    /// Face lost but input within this window => `Present`, not `Away` (leaning out of frame, looking down at notes).
    pub input_grace: Duration,
    pub checkpoint_every: Duration,
    pub dot_fps: u32,
    pub log_fps: u32,
    pub reacquire_fps: u32,
    /// Away for this long (no face, no input) closes the camera until the next input.
    pub sleep_after: Duration,
    pub dot_visible_on_start: bool,
}

/// Everything the shell can tell the core.
#[derive(Debug)]
pub enum Event {
    /// Startup and every WM_DISPLAYCHANGE / camera change. The shell has
    /// already looked up the stored calibration for `fingerprint` (I/O), the
    /// core fits it (pure). Replaces the whole environment: a model can never
    /// outlive the layout it was fit against.
    Environment {
        layout: ScreenLayout,
        fingerprint: CalibrationFingerprint,
        stored: Option<CalibrationSet>,
    },
    /// One processed camera frame. `captured` is the delivery time on `Mono`.
    Frame { captured: Mono, observation: Observation },
    /// The camera could not be opened, is held by another app, or reported an
    /// error mid-stream. Logged as `Unavailable`, never as `Away`.
    CameraFailed,
    /// Answer to `Effect::Probe`. `None` only when nothing resolvable is under
    /// the point (secure desktop, UAC prompt); the desktop and taskbar are windows too.
    WindowAt { point: DesktopPoint, window: Option<WindowIdentity> },
    /// Nothing happened, but `Desired::wake_at` passed.
    Tick,
    User(UserAction),
    /// Session lock, suspend, console display off. Each has its own on/off.
    Pause(PauseReason, bool),
    /// WM_ENDSESSION or process exit: close the open span now; the shell applies
    /// the resulting effects synchronously before returning.
    Shutdown,
    /// The dashboard opened, closed, or toggled its camera preview. The
    /// preview keeps the camera streaming fast enough to watch.
    Dashboard { open: bool, preview: bool },
}

/// From hotkeys and the tray menu alike; the shell maps both to this one enum.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UserAction {
    ToggleDot,
    Calibrate,
    CancelCalibration,
    TogglePause,
    Quit,
}

/// Paused iff any reason is active. A set, not a single state, so "locked
/// while user-paused" unwinds correctly in any order.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PauseReason {
    User,
    SessionLocked,
    Suspended,
    DisplayOff,
}

#[derive(Debug)]
pub enum Effect {
    /// Ask "what top-level window is the user looking at?"; the shell answers
    /// with `Event::WindowAt` immediately. `radius_px` is the calibrated error on
    /// that monitor: the shell votes over the centre and four points on that
    /// circle, ties going to the foreground window.
    Probe { at: DesktopPoint, radius_px: u16 },
    Persist(StoreOp),
    Notify(Notice),
    /// Every finished calibration run, accepted or not: the shell keeps the
    /// raw samples of the last run outside the database, for diagnosis.
    RecordCalibration(CalibrationSet),
    Quit,
}

/// The only writes the database ever receives from policy. Each is idempotent.
#[derive(Debug)]
pub enum StoreOp {
    /// Insert-or-replace by (session, seq). Used for open, checkpoint and close alike.
    UpsertSpan(SpanRow),
    /// Insert-or-replace keyed by the set's fingerprint.
    SaveCalibration(CalibrationSet),
}

#[derive(Debug)]
pub enum Notice {
    NeedsCalibration,
    CalibrationSaved(FitQuality),
    CalibrationFailed(String),
    CameraUnavailable,
}

/// Declarative target state. Derived from `Core`'s fields on demand, never stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Desired {
    pub overlay: OverlayView,
    pub camera: CameraDemand,
    /// Latest moment the shell must deliver `Event::Tick` if nothing else arrives.
    pub wake_at: Option<Mono>,
    /// Register Esc as a global hotkey (calibration only; a global Esc otherwise would eat the key system-wide).
    pub escape_cancels: bool,
}

/// Gaze lens radius bounds, physical px: below the minimum it reads as a
/// precise dot it is not; above the maximum it covers too much to be useful.
pub const LENS_RADIUS_PX: (u16, u16) = (60, 300);

/// What the single overlay window shows. One window, three looks.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayView {
    Hidden,
    /// Filtered gaze point drawn as a soft lens whose radius is the calibrated
    /// error on that monitor, so its size says how far to trust it; `alpha`
    /// scales with confidence.
    Dot { at: DesktopPoint, radius_px: u16, alpha: f32 },
    /// Calibration target; `progress` 0..1 drives the shrinking ring.
    Target { at: DesktopPoint, progress: f32 },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CameraDemand {
    /// Device released (LED off).
    Off,
    /// Stream at the lowest native rate >= `fps` and keep exactly one read
    /// pending, so every delivered frame is fresh; process one frame in
    /// `process_every`. Lower rates come from renegotiating the native rate,
    /// never from delaying reads (a delayed read can return a buffered, stale frame).
    Stream { fps: u32, process_every: u8 },
}

/// The calibrated world: layout + optional model fitted *against that layout*.
/// Replaced wholesale by `Event::Environment`, which is what makes "model
/// outlives its layout" unrepresentable.
struct Environment {
    layout: ScreenLayout,
    fingerprint: CalibrationFingerprint,
    calibration: Option<(CalibrationSet, GazeModel)>,
}

enum Mode {
    Tracking,
    Calibrating(calibration::CalibrationRun),
}

pub struct Core {
    cfg: CoreConfig,
    session: SessionId,
    env: Option<Environment>,
    mode: Mode,
    paused: pacing::PauseSet,
    dot_visible: bool,
    preview: bool,
    presence: presence::Presence,
    usage: usage::SpanLog,
    camera_failed_at: Option<Mono>,
    camera_notice_sent: bool,
    last_fit: Option<Result<FitQuality, String>>,
    last_now: Now,
}

/// Read-only view for the dashboard. Cheap to build; nothing here is policy.
#[derive(Clone, Debug)]
pub struct CoreStatus {
    pub paused: bool,
    pub dot_visible: bool,
    pub calibrated: bool,
    /// (current target, target count) while calibrating.
    pub calibrating: Option<(usize, usize)>,
    pub phase: &'static str,
    /// Filtered gaze point and confidence, whether or not the dot is shown.
    pub gaze: Option<(DesktopPoint, f32)>,
    pub activity: Option<Activity>,
    pub quality: Option<FitQuality>,
    /// Result of the last calibration attempt in this run.
    pub last_fit: Option<Result<FitQuality, String>>,
    pub camera: CameraDemand,
}

/// While no frames drive `SpanLog` (paused, away, camera down), the core
/// wakes this often to keep the open span confirmed; must stay well under
/// `usage::MAX_GAP`.
const HOLD_TICK: Duration = Duration::from_secs(1);

impl Core {
    pub fn new(cfg: CoreConfig, session: SessionId, now: Now) -> Self {
        Core {
            usage: usage::SpanLog::new(session, cfg.switch_dwell, cfg.off_screen_dwell),
            dot_visible: cfg.dot_visible_on_start,
            cfg,
            session,
            env: None,
            mode: Mode::Tracking,
            paused: pacing::PauseSet::default(),
            preview: false,
            presence: presence::Presence::new(),
            camera_failed_at: None,
            camera_notice_sent: false,
            last_fit: None,
            last_now: now,
        }
    }

    /// The only way state changes. Appends effects to `out` (caller-owned, reused
    /// across calls so the hot path does not allocate).
    ///
    /// Invariants maintained here:
    /// - Exactly one span is open at any time after the first event (`SpanLog`).
    /// - While paused or calibrating, usage records `Activity::Paused`; gaze
    ///   samples never reach `SpanLog`, so calibration staring can't be logged as app usage.
    /// - Every `Effect::Probe` is answered before the next event (shell contract),
    ///   so at most one probe is outstanding.
    pub fn handle(&mut self, now: Now, event: Event, out: &mut Vec<Effect>) {
        self.last_now = now;
        let mut quitting = false;
        match event {
            Event::Environment { layout, fingerprint, stored } => {
                let calibration = stored
                    .filter(|s| s.fingerprint == fingerprint)
                    .and_then(|s| GazeModel::fit(&s, &layout).ok().map(|m| (s, m)));
                if calibration.is_none() {
                    out.push(Effect::Notify(Notice::NeedsCalibration));
                }
                self.mode = Mode::Tracking;
                self.presence.reset();
                self.env = Some(Environment { layout, fingerprint, calibration });
            }
            Event::Frame { captured, observation } => {
                self.camera_failed_at = None;
                self.camera_notice_sent = false;
                match &mut self.mode {
                    Mode::Calibrating(run) => run.on_frame(captured, &observation),
                    Mode::Tracking if !self.paused.any() => {
                        let model = self
                            .env
                            .as_ref()
                            .and_then(|e| e.calibration.as_ref().map(|(_, m)| (m, &e.layout)));
                        let step = self.presence.on_frame(now, captured, &observation, model, self.cfg.away_after, self.cfg.input_grace);
                        if let (Some((at, monitor)), Some((m, _))) = (step.probe, model) {
                            out.push(Effect::Probe { at, radius_px: m.radius_px(monitor) });
                        }
                        if let Some((a, since)) = step.activity {
                            self.usage.observe(now, a, since, out);
                        }
                    }
                    Mode::Tracking => {}
                }
            }
            Event::WindowAt { window, .. } => {
                if matches!(self.mode, Mode::Tracking) && !self.paused.any() {
                    let a = window.map(Activity::Attending).unwrap_or(Activity::Present);
                    let since = self.presence.probe_began().unwrap_or(now.mono);
                    self.usage.observe(now, a, since, out);
                }
            }
            Event::Tick => {
                if matches!(self.mode, Mode::Tracking) && !self.paused.any() && self.camera_failed_at.is_none() {
                    let step = self.presence.on_time(now, self.cfg.away_after, self.cfg.input_grace);
                    if let Some((a, since)) = step.activity {
                        self.usage.observe(now, a, since, out);
                    }
                }
            }
            Event::User(UserAction::ToggleDot) => self.dot_visible = !self.dot_visible,
            Event::User(UserAction::Calibrate) => {
                if let Some(env) = &self.env {
                    self.mode = Mode::Calibrating(calibration::CalibrationRun::new(env.layout.calibration_targets(), now.mono));
                }
            }
            Event::User(UserAction::CancelCalibration) => {
                if matches!(self.mode, Mode::Calibrating(_)) {
                    self.mode = Mode::Tracking;
                    self.presence.restart();
                }
            }
            Event::User(UserAction::TogglePause) => {
                self.paused.toggle(PauseReason::User);
                self.presence.restart();
            }
            Event::User(UserAction::Quit) | Event::Shutdown => quitting = true,
            Event::Pause(r, on) => {
                if self.paused.has(r) != on {
                    self.paused.set(r, on);
                    self.presence.restart();
                }
            }
            Event::CameraFailed => {
                self.camera_failed_at = Some(now.mono);
                if !self.camera_notice_sent {
                    self.camera_notice_sent = true;
                    out.push(Effect::Notify(Notice::CameraUnavailable));
                }
            }
            Event::Dashboard { open, preview } => self.preview = open && preview,
        }

        if let Mode::Calibrating(run) = &mut self.mode {
            if let calibration::Progress::Finished(samples) = run.on_time(now.mono) {
                self.finish_calibration(samples, out);
            }
        }
        // Single place, so no branch above can forget it.
        if self.paused.any() || matches!(self.mode, Mode::Calibrating(_)) {
            self.usage.observe(now, Activity::Paused, now.mono, out);
        } else if let Some(t) = self.camera_failed_at {
            self.usage.observe(now, Activity::Unavailable, t, out);
        }
        if quitting {
            self.usage.close(now, out);
            out.push(Effect::Quit);
        } else {
            self.usage.checkpoint_if_due(now, self.cfg.checkpoint_every, out);
        }
    }

    fn dot_radius(&self, at: DesktopPoint) -> u16 {
        let Some(env) = &self.env else { return LENS_RADIUS_PX.0 };
        let radius = match (&env.calibration, env.layout.monitor_of(at)) {
            (Some((_, model)), Some(m)) => model.radius_px(m),
            _ => LENS_RADIUS_PX.0,
        };
        radius.clamp(LENS_RADIUS_PX.0, LENS_RADIUS_PX.1)
    }

    /// Pure function of current fields (time-dependent parts use the `Now` of
    /// the last handled event); cheap enough to call after every event.
    pub fn desired(&self) -> Desired {
        let now = self.last_now;
        let overlay = match &self.mode {
            Mode::Calibrating(run) => run.view(now.mono),
            Mode::Tracking if self.dot_visible && !self.paused.any() => self
                .presence
                .dot()
                .map(|(at, conf)| OverlayView::Dot { at, radius_px: self.dot_radius(at), alpha: 0.35 + 0.65 * conf })
                .unwrap_or(OverlayView::Hidden),
            Mode::Tracking => OverlayView::Hidden,
        };
        let inputs = self.pacing_inputs();
        let camera = pacing::camera_demand(&inputs);
        let mut wake = vec![self.usage.next_checkpoint(self.cfg.checkpoint_every)];
        if let Mode::Calibrating(run) = &self.mode {
            wake.push(run.next_deadline().min(now.mono.plus(Duration::from_millis(33))));
        }
        if let Some(t) = self.presence.next_timeout(self.cfg.away_after) {
            wake.push(t);
        }
        if let Some(t) = self.camera_failed_at {
            wake.push(t.plus(pacing::CAMERA_RETRY));
        }
        let holding = self.paused.any() || self.camera_failed_at.is_some() || self.presence.phase() != presence::Phase::Tracking;
        if holding || pacing::asleep(&inputs) {
            wake.push(now.mono.plus(HOLD_TICK));
        }
        Desired {
            overlay,
            camera,
            // A deadline already handled (a Tick ran at or after it) must not keep the loop awake;
            // HOLD_TICK covers every state that still needs periodic attention.
            wake_at: wake.into_iter().filter(|t| *t > now.mono).min(),
            escape_cancels: matches!(self.mode, Mode::Calibrating(_)),
        }
    }

    fn pacing_inputs(&self) -> pacing::Inputs<'_> {
        pacing::Inputs {
            paused: self.paused,
            calibrating: matches!(self.mode, Mode::Calibrating(_)),
            dot_visible: self.dot_visible,
            preview: self.preview,
            phase: self.presence.phase(),
            away_for: self.presence.away_for(self.last_now.mono),
            input_idle: self.last_now.input_idle,
            camera_failed_at: self.camera_failed_at,
            now: self.last_now.mono,
            cfg: &self.cfg,
        }
    }

    pub fn status(&self) -> CoreStatus {
        CoreStatus {
            paused: self.paused.any(),
            dot_visible: self.dot_visible,
            calibrated: self.env.as_ref().is_some_and(|e| e.calibration.is_some()),
            calibrating: match &self.mode {
                Mode::Calibrating(run) => Some(run.position()),
                Mode::Tracking => None,
            },
            phase: match self.presence.phase() {
                presence::Phase::Tracking => "tracking",
                presence::Phase::Reacquiring => "reacquiring",
                presence::Phase::Away => "away",
            },
            gaze: self.presence.dot(),
            activity: self.usage.current().cloned(),
            quality: self.env.as_ref().and_then(|e| e.calibration.as_ref().map(|(_, m)| m.quality)),
            last_fit: self.last_fit.clone(),
            camera: pacing::camera_demand(&self.pacing_inputs()),
        }
    }

    /// The fitted model's per-monitor error radius, for the dashboard.
    pub fn radii(&self) -> Vec<(crate::gaze::MonitorId, u16)> {
        self.env.as_ref().and_then(|e| e.calibration.as_ref()).map(|(_, m)| m.radii().to_vec()).unwrap_or_default()
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    fn finish_calibration(&mut self, samples: Vec<crate::gaze::CalibrationSample>, out: &mut Vec<Effect>) {
        self.mode = Mode::Tracking;
        self.presence.restart();
        let Some(env) = self.env.as_mut() else { return };
        let set = CalibrationSet { fingerprint: env.fingerprint.clone(), samples };
        out.push(Effect::RecordCalibration(set.clone()));
        match GazeModel::fit(&set, &env.layout) {
            Ok(model) => {
                out.push(Effect::Persist(StoreOp::SaveCalibration(set.clone())));
                out.push(Effect::Notify(Notice::CalibrationSaved(model.quality)));
                self.last_fit = Some(Ok(model.quality));
                env.calibration = Some((set, model));
            }
            Err(e) => {
                out.push(Effect::Notify(Notice::CalibrationFailed(e.to_string())));
                self.last_fit = Some(Err(e.to_string()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! Core tests are scripts of (Now, Event) pairs; assertions are on emitted
    //! effects and `desired()`. No camera, no window, no database.

    use std::sync::Arc;

    use super::*;
    use crate::gaze::test_support::{calibration, synthetic_face, two_monitors};

    const EYE: [f32; 3] = [0.0, 250.0, 600.0];

    fn cfg() -> CoreConfig {
        CoreConfig {
            switch_dwell: Duration::from_millis(600),
            off_screen_dwell: Duration::from_millis(1500),
            away_after: Duration::from_secs(4),
            input_grace: Duration::from_secs(10),
            checkpoint_every: Duration::from_secs(30),
            dot_fps: 30,
            log_fps: 10,
            reacquire_fps: 10,
            sleep_after: Duration::from_secs(20 * 60),
            dot_visible_on_start: true,
        }
    }

    /// `idle_ms`: time since the last input, as of `ms`.
    fn t(ms: u64, idle_ms: u64) -> Now {
        Now { mono: Mono(ms), wall: WallMs(1_700_000_000_000 + ms as i64), input_idle: Duration::from_millis(idle_ms) }
    }

    fn environment(calibrated: bool) -> Event {
        let layout = two_monitors();
        let set = calibration(&layout, EYE);
        let fingerprint = set.fingerprint.clone();
        Event::Environment { layout, fingerprint, stored: calibrated.then_some(set) }
    }

    fn chrome() -> WindowIdentity {
        WindowIdentity { hwnd: 42, pid: 7, exe: Arc::from("C:\\chrome.exe"), title: "Docs".into() }
    }

    /// Feeds an event and answers every probe with `window`, as the shell does.
    fn feed(core: &mut Core, now: Now, e: Event, window: &WindowIdentity, spans: &mut Vec<SpanRow>) {
        let mut out = Vec::new();
        core.handle(now, e, &mut out);
        let mut i = 0;
        while i < out.len() {
            match &out[i] {
                Effect::Probe { at, .. } => {
                    let at = *at;
                    core.handle(now, Event::WindowAt { point: at, window: Some(window.clone()) }, &mut out);
                }
                Effect::Persist(StoreOp::UpsertSpan(row)) => {
                    spans.retain(|r| r.seq != row.seq);
                    spans.push(row.clone());
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn looking_at(x: i32, y: i32, ms: u64) -> Event {
        let face = synthetic_face(&two_monitors(), EYE, DesktopPoint { x, y }, 0.4, ms as u32);
        Event::Frame { captured: Mono(ms), observation: Observation::Face(face) }
    }

    #[test]
    fn fixation_attributes_to_the_window_and_absence_backdates_away() {
        let mut core = Core::new(cfg(), SessionId(1), t(0, 0));
        let mut spans = Vec::new();
        feed(&mut core, t(0, 0), environment(true), &chrome(), &mut spans);
        for ms in (0..3000).step_by(100) {
            feed(&mut core, t(ms, 0), looking_at(600, 400, ms), &chrome(), &mut spans);
        }
        assert!(matches!(core.desired().overlay, OverlayView::Dot { .. }));
        let attending = spans.iter().find(|r| r.activity == Activity::Attending(chrome())).expect("attending span");
        assert!(attending.start.0 - 1_700_000_000_000 <= 300, "{attending:?}");

        for ms in (3000..8000).step_by(200) {
            feed(&mut core, t(ms, 60_000), Event::Frame { captured: Mono(ms), observation: Observation::NoFace }, &chrome(), &mut spans);
        }
        let away = spans.last().unwrap();
        assert_eq!(away.activity, Activity::Away);
        assert_eq!(away.start.0 - 1_700_000_000_000, 3000);
        let attending = spans.iter().find(|r| r.activity == Activity::Attending(chrome())).unwrap();
        assert!(attending.end <= away.start);
    }

    #[test]
    fn input_while_face_is_gone_is_present_not_away() {
        let mut core = Core::new(cfg(), SessionId(1), t(0, 0));
        let mut spans = Vec::new();
        feed(&mut core, t(0, 0), environment(true), &chrome(), &mut spans);
        for ms in (0..9000).step_by(200) {
            feed(&mut core, t(ms, 100), Event::Frame { captured: Mono(ms), observation: Observation::NoFace }, &chrome(), &mut spans);
        }
        assert_eq!(spans.last().unwrap().activity, Activity::Present);
        assert!(!spans.iter().any(|r| r.activity == Activity::Away));
    }

    #[test]
    fn calibration_runs_to_a_saved_model_and_logs_as_paused() {
        let mut core = Core::new(cfg(), SessionId(1), t(0, 0));
        let mut spans = Vec::new();
        feed(&mut core, t(0, 0), environment(false), &chrome(), &mut spans);
        assert!(!core.status().calibrated);
        let mut out = Vec::new();
        core.handle(t(10, 0), Event::User(UserAction::Calibrate), &mut out);
        assert!(core.desired().escape_cancels);
        assert_eq!(core.desired().camera, CameraDemand::Stream { fps: 30, process_every: 1 });
        let mut saved = false;
        let mut ms = 10;
        while core.status().calibrating.is_some() && ms < 90_000 {
            ms += 33;
            let OverlayView::Target { at, .. } = core.desired().overlay else { panic!("no target") };
            let face = synthetic_face(&two_monitors(), EYE, at, 0.4, ms as u32);
            out.clear();
            core.handle(t(ms, 0), Event::Frame { captured: Mono(ms), observation: Observation::Face(face) }, &mut out);
            for e in &out {
                match e {
                    Effect::Persist(StoreOp::SaveCalibration(_)) => saved = true,
                    Effect::Persist(StoreOp::UpsertSpan(r)) => assert_eq!(r.activity, Activity::Paused),
                    _ => {}
                }
            }
        }
        assert!(saved, "calibration did not save (ended at {ms} ms, last fit {:?})", core.status().last_fit);
        assert!(ms < 60_000, "30 targets should take about 50 s, took {ms} ms");
        let status = core.status();
        assert!(status.calibrated && status.quality.unwrap().median_error_deg < 2.0, "{status:?}");
    }

    #[test]
    fn pause_turns_the_camera_off_and_keeps_the_span_confirmed() {
        let mut core = Core::new(cfg(), SessionId(1), t(0, 0));
        let mut spans = Vec::new();
        feed(&mut core, t(0, 0), environment(true), &chrome(), &mut spans);
        feed(&mut core, t(100, 0), Event::User(UserAction::TogglePause), &chrome(), &mut spans);
        let d = core.desired();
        assert_eq!(d.camera, CameraDemand::Off);
        assert!(d.wake_at.unwrap() <= Mono(1100));
        let mut now = 100;
        while now < 35_000 {
            now = core.desired().wake_at.unwrap().0;
            feed(&mut core, t(now, now), Event::Tick, &chrome(), &mut spans);
        }
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].activity, Activity::Paused);
        assert!(spans[0].end.0 - 1_700_000_000_000 >= 30_000, "checkpoint extends the span");
    }

    #[test]
    fn wake_at_is_always_in_the_future() {
        let mut core = Core::new(cfg(), SessionId(1), t(0, 0));
        let mut spans = Vec::new();
        feed(&mut core, t(0, 0), environment(true), &chrome(), &mut spans);
        feed(&mut core, t(1, 0), Event::CameraFailed, &chrome(), &mut spans);
        for ms in (0..30_000).step_by(100) {
            // Face gone but typing: present, never away; plus a camera that failed long ago.
            feed(&mut core, t(ms, 50), Event::Frame { captured: Mono(ms), observation: Observation::NoFace }, &chrome(), &mut spans);
            let d = core.desired();
            assert!(d.wake_at.is_none_or(|w| w > Mono(ms)), "wake_at {:?} at {ms}", d.wake_at);
        }
    }

    #[test]
    fn preview_keeps_the_camera_fast_while_away() {
        let mut core = Core::new(cfg(), SessionId(1), t(0, 0));
        let mut spans = Vec::new();
        feed(&mut core, t(0, 0), environment(true), &chrome(), &mut spans);
        for ms in (0..6000).step_by(200) {
            feed(&mut core, t(ms, 60_000), Event::Frame { captured: Mono(ms), observation: Observation::NoFace }, &chrome(), &mut spans);
        }
        assert_eq!(core.desired().camera, CameraDemand::Stream { fps: 5, process_every: 5 });
        feed(&mut core, t(6000, 60_000), Event::Dashboard { open: true, preview: true }, &chrome(), &mut spans);
        assert_eq!(core.desired().camera, CameraDemand::Stream { fps: 15, process_every: 1 });
    }
}
