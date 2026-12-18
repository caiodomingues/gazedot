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

/// What the single overlay window shows. One window, three looks.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayView {
    Hidden,
    /// Filtered gaze point; `alpha` scales with confidence (dimmer on the far monitor).
    Dot { at: DesktopPoint, alpha: f32 },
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
    presence: presence::Presence,
    usage: usage::SpanLog,
    camera_failed_at: Option<Mono>,
    last_now: Now,
}

impl Core {
    pub fn new(cfg: CoreConfig, session: SessionId, now: Now) -> Self {
        todo!()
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
        // TODO:
        // self.last_now = now;
        // match event {
        //   Environment { layout, fingerprint, stored } =>
        //       let calibration = stored.filter(|s| s.fingerprint == fingerprint)
        //                                .and_then(|s| GazeModel::fit(&s, &layout).ok().map(|m| (s, m)));
        //       if calibration.is_none() { out.push(Notify(NeedsCalibration)) }
        //       if let Mode::Calibrating(_) = self.mode { abort it: targets were for the old layout }
        //       self.presence.reset();   // fixation/filter state in old pixel space is meaningless
        //       self.env = Some(Environment { .. })
        //
        //   Frame { captured, observation } =>
        //       self.camera_failed_at = None;
        //       match &mut self.mode {
        //         Calibrating(run) => run.on_frame(captured, &observation),
        //         Tracking if !self.paused.any() =>
        //             let model = self.env.and_then(calibration) ;
        //             let step = self.presence.on_frame(now, captured, &observation, model,
        //                                               self.cfg.away_after, self.cfg.input_grace);
        //             // presence decides when a *new fixation* (or a 2 s refresh of a long one) needs a window identity
        //             if let Some((at, monitor)) = step.probe { out.push(Probe { at, radius_px: model.radius_px(monitor) }) }
        //             if let Some(a) = step.activity { self.usage.observe(now, a, since, out) }  // non-window activities
        //         _ => {}
        //       }
        //
        //   WindowAt { point, window } =>
        //       // drop stale answers: the fixation may have ended between probe and answer only if the
        //       // shell broke its "answer before next event" contract; debug_assert it instead.
        //       let a = window.map(Activity::Attending).unwrap_or(Activity::Present);
        //       self.usage.observe(now, a, since = presence.fixation_start(), out)
        //
        //   Tick => calibration timing (run.on_time) ; presence.on_time (away timeout without frames)
        //
        //   User(ToggleDot) => self.dot_visible ^= true   // tracking + logging continue either way
        //   User(Calibrate) => if env present { self.mode = Calibrating(CalibrationRun::new(env.layout.calibration_targets(), now.mono)) }
        //   User(CancelCalibration) => mode = Tracking
        //   User(TogglePause) => self.paused.toggle(PauseReason::User)
        //   User(Quit) | Shutdown => self.usage.close(now, out); if Quit { out.push(Effect::Quit) }
        //   Pause(r, on) => self.paused.set(r, on);
        //   CameraFailed => self.camera_failed_at = Some(now.mono); out.push(Notify(CameraUnavailable)) (once per outage);
        //                   self.usage.observe(now, Activity::Unavailable, now.mono, out)
        // }
        //
        // After every event (single place, so no branch can forget it):
        //   - if paused or calibrating: self.usage.observe(now, Activity::Paused, now, out)
        //   - calibration finished? => fit, persist, notify, mode = Tracking (see finish_calibration)
        //   - self.usage.checkpoint_if_due(now, self.cfg.checkpoint_every, out)
        todo!()
    }

    /// Pure function of current fields (time-dependent parts use the `Now` of
    /// the last handled event); cheap enough to call after every event.
    pub fn desired(&self) -> Desired {
        // TODO:
        //   overlay = match mode {
        //       Calibrating(run) => run.view(self.last_now.mono),        // Target{..} at the current progress
        //       Tracking if dot_visible && !paused => presence.dot().map(Dot).unwrap_or(Hidden),
        //       _ => Hidden }
        //   camera = pacing::camera_demand(&pacing::Inputs { paused, calibrating, dot_visible,
        //            phase: presence.phase(), input_idle: last_now.input_idle, camera_failed_at, now, cfg })
        //   wake_at = min of: usage.next_checkpoint(), run.next_deadline(), presence.next_timeout(),
        //             camera retry, and now + 1 s while asleep (the shell has no input hook; Tick re-reads input_idle)
        //   escape_cancels = matches!(mode, Calibrating(_))
        todo!()
    }

    fn finish_calibration(&mut self, samples: Vec<crate::gaze::CalibrationSample>, out: &mut Vec<Effect>) {
        // TODO:
        //   let env = self.env.as_mut() (must exist: calibration only starts with an env)
        //   let set = CalibrationSet { fingerprint: env.fingerprint.clone(), samples };
        //   match GazeModel::fit(&set, &env.layout) {
        //     Ok(model) => { out.push(Persist(SaveCalibration(set.clone()))); out.push(Notify(CalibrationSaved(model.quality)));
        //                    env.calibration = Some((set, model)); }
        //     Err(e)    => out.push(Notify(CalibrationFailed(e.to_string())))   // previous calibration kept
        //   }
        //   self.presence.reset(); self.mode = Mode::Tracking;
        todo!()
    }
}

#[cfg(test)]
mod tests {
    //! Core tests are scripts of (Now, Event) pairs; assertions are on emitted
    //! effects and `desired()`. No camera, no window, no database.
    //!
    //! Example shape:
    //!   let mut core = Core::new(cfg(), SessionId(1), t(0));
    //!   core.handle(t(0), env_with_calibration(), &mut out);
    //!   for ms in (0..3000).step_by(200) { core.handle(t(ms), face_looking_at(500, 400), &mut out); answer_probes(&mut core, &mut out, chrome()); }
    //!   assert_span(&out, Activity::Attending(chrome()), from = 0, to >= 2800);
    //!   core.handle(t(3200), Event::Frame { observation: NoFace, .. }, &mut out);
    //!   // still attending: away needs `away_after` without a face
    //!   core.handle(t(7300), Event::Tick, &mut out);
    //!   assert_last_span(&out, Activity::Away, start = 3200);    // backdated to the first face-less frame
}
