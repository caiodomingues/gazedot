use std::collections::VecDeque;
use std::time::Duration;

use crate::gaze::{DesktopPoint, GazeEstimate, GazeModel, MonitorId, Observation, OneEuro2, ScreenLayout};

use super::usage::Activity;
use super::{Mono, Now};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Tracking,
    Reacquiring,
    Away,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GazeDot {
    pub point: DesktopPoint,
    pub confidence: f32,
}

#[derive(Default)]
pub(super) struct Step {
    pub probe: Option<(DesktopPoint, MonitorId)>,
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
    dot: Option<GazeDot>,
    recent: VecDeque<(DesktopPoint, MonitorId, Mono)>,
    fixation: Option<Fixation>,
    last_probe: Option<Mono>,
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
                self.dot = Some(GazeDot { point: self.dot_filter.filter(point, captured.0), confidence: confidence.clamp(0.0, 1.0) });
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

    pub fn on_time(&mut self, now: Now, away_after: Duration, input_grace: Duration) -> Step {
        self.face_lost_step(now, away_after, input_grace)
    }

    pub fn probe_began(&self) -> Option<Mono> {
        self.probe_began
    }

    pub fn dot(&self) -> Option<GazeDot> {
        self.dot
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn away_for(&self, now: Mono) -> Duration {
        self.no_face_since.map_or(Duration::ZERO, |s| now.since(s))
    }

    pub fn next_timeout(&self, away_after: Duration) -> Option<Mono> {
        match self.phase {
            Phase::Away => None,
            _ => self.no_face_since.map(|s| s.plus(away_after)),
        }
    }

    pub fn reset(&mut self) {
        self.lose_gaze();
        self.eyes_closed_since = None;
        self.last_probe = None;
        self.probe_began = None;
    }

    pub fn restart(&mut self) {
        self.reset();
        self.no_face_since = None;
        self.phase = Phase::Reacquiring;
    }
}
