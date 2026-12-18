//! Per-frame gaze -> "what is the user doing right now", with time.
//!
//! Owns: the One Euro dot filter, the I-DT (dispersion) fixation detector, blink and
//! face-loss timers. Emits two things to `Core`: a probe request when a
//! fixation needs a window identity, and non-window activities
//! (`Present`, `OffScreen`, `Away`) with the moment they really began.
//!
//! Classification table (rows checked top to bottom):
//!
//! | frame                         | duration so far                 | result                         |
//! |-------------------------------|---------------------------------|--------------------------------|
//! | Face, EyesClosed              | < 400 ms                        | blink: hold previous, no output |
//! | Face, EyesClosed              | >= 400 ms                       | OffScreen (eyes shut / looking down at keyboard) |
//! | Face, OffScreen               | any                             | OffScreen candidate            |
//! | Face, OnScreen, no fixation   | < 1 s                           | hold previous (no probe)       |
//! | Face, OnScreen, no fixation   | >= 1 s                          | Probe(median of last 1 s)      |
//! | Face, OnScreen, fixation      | new fixation or 2 s since probe | Probe(fixation centroid)       |
//! | Face, no model (uncalibrated) | any                             | Present                        |
//! | NoFace                        | < away_after                    | hold previous                  |
//! | NoFace, input within grace    | >= away_after                   | Present                        |
//! | NoFace, idle                  | >= away_after                   | Away, since = first NoFace frame |
//!
//! Fixation = I-DT over a *time* window, not I-VT over frame pairs: points
//! within 2.0 deg dispersion spanning >= 150 ms. Velocity thresholds are
//! exceeded by landmark jitter alone (1-2 deg/frame is 20-40 deg/s at 20 fps)
//! and mean different things at 5 vs 20 fps; a time window does not. If
//! jitter prevents any fixation for 1 s, the median fallback still probes, so
//! attribution degrades to coarser, never to nothing.
//!
//! Input idleness never *creates* Away while a face is visible: reading and
//! watching video are idle-input, face-present, attending.

use std::collections::VecDeque;
use std::time::Duration;

use crate::gaze::{DesktopPoint, GazeEstimate, GazeModel, MonitorId, Observation, OneEuro2, ScreenLayout};

use super::usage::Activity;
use super::{Mono, Now};

/// Coarse phase for `pacing`; deliberately smaller than the classification table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// A face was seen in the last frame.
    Tracking,
    /// Face lost less than `away_after` ago (or input still active): sample faster to reacquire.
    Reacquiring,
    /// Face lost for at least `away_after` with idle input.
    Away,
}

#[derive(Default)]
pub(super) struct Step {
    /// Where to look up the window, and the monitor it is on (for the probe radius).
    pub probe: Option<(DesktopPoint, MonitorId)>,
    /// A non-window activity and when it began (backdated, e.g. Away starts at the first face-less frame).
    pub activity: Option<(Activity, Mono)>,
}

impl Step {
    fn activity(a: Activity, since: Mono) -> Self {
        Step { probe: None, activity: Some((a, since)) }
    }
}

const BLINK_MAX: Duration = Duration::from_millis(400);
const FIXATION_MIN: Duration = Duration::from_millis(150);
const FIXATION_DISPERSION_DEG: f32 = 2.0;
const FIXATION_REPROBE: Duration = Duration::from_secs(2);
const FALLBACK_AFTER: Duration = Duration::from_secs(1);
const RECENT_WINDOW: Duration = Duration::from_secs(1);

struct Fixation {
    started: Mono,
    monitor: MonitorId,
    /// Running centroid of the raw (unfiltered) points in this fixation.
    sum: [f64; 2],
    count: u32,
    last_probe: Option<Mono>,
}

impl Fixation {
    fn centroid(&self) -> DesktopPoint {
        DesktopPoint { x: (self.sum[0] / f64::from(self.count)) as i32, y: (self.sum[1] / f64::from(self.count)) as i32 }
    }
}

pub(super) struct Presence {
    dot_filter: OneEuro2,
    dot: Option<(DesktopPoint, f32)>,
    /// Last 1 s of on-screen points, for the no-fixation median fallback.
    recent: VecDeque<(DesktopPoint, MonitorId, Mono)>,
    fixation: Option<Fixation>,
    last_probe: Option<Mono>,
    /// What the last probe stands for: the fixation start, or the start of the median window.
    probe_began: Option<Mono>,
    eyes_closed_since: Option<Mono>,
    no_face_since: Option<Mono>,
    phase: Phase,
}

impl Presence {
    pub fn new() -> Self {
        Presence {
            dot_filter: OneEuro2::for_gaze(),
            dot: None,
            recent: VecDeque::with_capacity(32),
            fixation: None,
            last_probe: None,
            probe_began: None,
            eyes_closed_since: None,
            no_face_since: None,
            phase: Phase::Reacquiring,
        }
    }

    /// `model` is `None` when uncalibrated: presence still works (face / no
    /// face), gaze does not.
    pub fn on_frame(
        &mut self,
        now: Now,
        captured: Mono,
        obs: &Observation,
        model: Option<(&GazeModel, &ScreenLayout)>,
        away_after: Duration,
        input_grace: Duration,
    ) -> Step {
        let face = match obs {
            Observation::NoFace => {
                self.no_face_since.get_or_insert(captured);
                self.lose_gaze();
                self.eyes_closed_since = None;
                return self.face_lost_step(now, away_after, input_grace);
            }
            Observation::Face(f) => f,
        };
        self.no_face_since = None;
        self.phase = Phase::Tracking;
        let Some((model, layout)) = model else { return Step::activity(Activity::Present, captured) };
        match model.estimate(face, layout) {
            GazeEstimate::EyesClosed => {
                let since = *self.eyes_closed_since.get_or_insert(captured);
                if captured.since(since) >= BLINK_MAX {
                    self.lose_gaze();
                    Step::activity(Activity::OffScreen, since)
                } else {
                    Step::default()
                }
            }
            GazeEstimate::OffScreen => {
                self.eyes_closed_since = None;
                self.lose_gaze();
                Step::activity(Activity::OffScreen, captured)
            }
            GazeEstimate::OnScreen { monitor, point, confidence } => {
                self.eyes_closed_since = None;
                self.dot = Some((self.dot_filter.filter(point, captured.0), confidence.clamp(0.0, 1.0)));
                self.recent.push_back((point, monitor, captured));
                while self.recent.front().is_some_and(|r| captured.since(r.2) > RECENT_WINDOW) {
                    self.recent.pop_front();
                }
                let threshold = layout.px_per_degree(monitor, face.head.eye_mid_mm[2]) * FIXATION_DISPERSION_DEG;
                self.extend_fixation(point, monitor, captured, threshold);
                self.probe_decision(captured)
            }
        }
    }

    fn extend_fixation(&mut self, p: DesktopPoint, monitor: MonitorId, at: Mono, threshold_px: f32) {
        if let Some(f) = &mut self.fixation {
            let c = f.centroid();
            let d = (((p.x - c.x) as f32).powi(2) + ((p.y - c.y) as f32).powi(2)).sqrt();
            if f.monitor == monitor && d <= threshold_px {
                f.sum[0] += f64::from(p.x);
                f.sum[1] += f64::from(p.y);
                f.count += 1;
                return;
            }
        }
        self.fixation = Some(Fixation { started: at, monitor, sum: [f64::from(p.x), f64::from(p.y)], count: 1, last_probe: None });
    }

    fn probe_decision(&mut self, now: Mono) -> Step {
        if let Some(f) = &mut self.fixation {
            if now.since(f.started) >= FIXATION_MIN && f.last_probe.is_none_or(|t| now.since(t) >= FIXATION_REPROBE) {
                f.last_probe = Some(now);
                self.last_probe = Some(now);
                self.probe_began = Some(f.started);
                return Step { probe: Some((f.centroid(), f.monitor)), activity: None };
            }
            if f.last_probe.is_some() {
                return Step::default();
            }
        }
        let window_full = self.recent.front().is_some_and(|r| now.since(r.2) >= FALLBACK_AFTER - Duration::from_millis(100));
        if window_full && self.last_probe.is_none_or(|t| now.since(t) >= FALLBACK_AFTER) {
            let (mut xs, mut ys): (Vec<i32>, Vec<i32>) = self.recent.iter().map(|r| (r.0.x, r.0.y)).unzip();
            xs.sort_unstable();
            ys.sort_unstable();
            let median = DesktopPoint { x: xs[xs.len() / 2], y: ys[ys.len() / 2] };
            let monitor = self.recent.back().map(|r| r.1).expect("window_full implies a point");
            self.last_probe = Some(now);
            self.probe_began = self.recent.front().map(|r| r.2);
            return Step { probe: Some((median, monitor)), activity: None };
        }
        Step::default()
    }

    fn lose_gaze(&mut self) {
        self.fixation = None;
        self.dot = None;
        self.dot_filter.reset();
        self.recent.clear();
    }

    fn face_lost_step(&mut self, now: Now, away_after: Duration, input_grace: Duration) -> Step {
        let Some(since) = self.no_face_since else { return Step::default() };
        if now.mono.since(since) < away_after {
            self.phase = Phase::Reacquiring;
            return Step::default();
        }
        if now.input_idle < input_grace {
            self.phase = Phase::Reacquiring;
            return Step::activity(Activity::Present, since);
        }
        self.phase = Phase::Away;
        let last_input = Mono(now.mono.0.saturating_sub(now.input_idle.as_millis() as u64));
        Step::activity(Activity::Away, since.max(last_input))
    }

    /// Timeouts that must fire without frames (sparse processing while away, none while asleep).
    pub fn on_time(&mut self, now: Now, away_after: Duration, input_grace: Duration) -> Step {
        self.face_lost_step(now, away_after, input_grace)
    }

    /// Start of what the last probe stands for (fixation start or fallback window start).
    pub fn probe_began(&self) -> Option<Mono> {
        self.probe_began
    }

    pub fn dot(&self) -> Option<(DesktopPoint, f32)> {
        self.dot
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Time since the first face-less frame; zero while a face is tracked.
    pub fn away_for(&self, now: Mono) -> Duration {
        self.no_face_since.map_or(Duration::ZERO, |s| now.since(s))
    }

    /// When `on_time` would next change something (away transition), if ever.
    pub fn next_timeout(&self, away_after: Duration) -> Option<Mono> {
        match self.phase {
            Phase::Away => None,
            _ => self.no_face_since.map(|s| s.plus(away_after)),
        }
    }

    /// After environment change or calibration: pixel-space state is meaningless.
    pub fn reset(&mut self) {
        self.lose_gaze();
        self.eyes_closed_since = None;
        self.last_probe = None;
        self.probe_began = None;
    }

    /// After a pause: face timers from before it are meaningless too.
    pub fn restart(&mut self) {
        self.reset();
        self.no_face_since = None;
        self.phase = Phase::Reacquiring;
    }
}
