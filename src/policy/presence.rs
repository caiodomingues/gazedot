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

use crate::gaze::{DesktopPoint, GazeModel, MonitorId, Observation, OneEuro2, ScreenLayout};

use super::usage::Activity;
use super::{Mono, Now};

/// Coarse phase for `pacing`; deliberately smaller than the classification table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    /// A face was seen in the last frame.
    Tracking,
    /// Face lost less than `away_after` ago: sample faster to reacquire.
    Reacquiring,
    /// Face lost for at least `away_after`.
    Away,
}

pub(super) struct Step {
    /// Where to look up the window, and the monitor it is on (for the probe radius).
    pub probe: Option<(DesktopPoint, MonitorId)>,
    /// A non-window activity and when it began (backdated, e.g. Away starts at the first face-less frame).
    pub activity: Option<(Activity, Mono)>,
}

/// Last 1 s of on-screen points, for the no-fixation median fallback.
struct Recent {
    points: std::collections::VecDeque<(DesktopPoint, Mono)>,
}

struct Fixation {
    started: Mono,
    /// Running centroid of the raw (unfiltered) points in this fixation.
    sum: [f64; 2],
    count: u32,
    last_probe: Option<Mono>,
}

pub(super) struct Presence {
    dot_filter: OneEuro2,
    dot: Option<(DesktopPoint, f32)>,
    recent: Recent,
    fixation: Option<Fixation>,
    eyes_closed_since: Option<Mono>,
    no_face_since: Option<Mono>,
    phase: Phase,
}

impl Presence {
    pub fn new() -> Self {
        todo!()
    }

    /// `model` is `None` when uncalibrated: presence still works (face / no
    /// face), gaze does not.
    pub fn on_frame(
        &mut self,
        now: Now,
        captured: Mono,
        obs: &Observation,
        model: Option<(&GazeModel, &ScreenLayout)>,
        away_after: std::time::Duration,
        input_grace: std::time::Duration,
    ) -> Step {
        // TODO (I-DT on raw points; the 2.0 deg dispersion is converted to px with layout.px_per_degree(eye_z)):
        //   match obs {
        //     NoFace => { no_face_since.get_or_insert(captured); fixation = None; dot = None;
        //                 return self.face_lost_step(now, away_after, input_grace) }
        //     Face(f) => { no_face_since = None; phase = Tracking;
        //       let Some((m, layout)) = model else { return activity(Present, captured) };
        //       match m.estimate(f, layout) {
        //         EyesClosed => { eyes_closed_since.get_or_insert(captured);
        //                         if captured - since >= 400ms { fixation = None; activity(OffScreen, since) } else { hold } }
        //         OffScreen  => { eyes_closed_since = None; fixation = None; dot = None; activity(OffScreen, captured) }
        //         OnScreen { point, confidence, .. } => {
        //           eyes_closed_since = None;
        //           dot = Some((dot_filter.filter(point, captured.0), confidence));
        //           push (point, captured) into a 1 s ring of recent points
        //           if point within 2.0 deg of the fixation centroid { extend } else { start new candidate fixation at point }
        //           if fixation spans >= 150 ms (first time) or last_probe older than 2 s => probe(centroid)
        //           else if no fixation for >= 1 s and last_probe older than 1 s => probe(median of ring)
        //         }
        //       }
        //     }
        //   }
        todo!()
    }

    /// Timeouts that must fire without frames (1 Hz processing while away, none while asleep).
    pub fn on_time(&mut self, now: Now, away_after: std::time::Duration, input_grace: std::time::Duration) -> Step {
        todo!()
    }

    pub fn fixation_start(&self) -> Option<Mono> {
        self.fixation.as_ref().map(|f| f.started)
    }

    pub fn dot(&self) -> Option<(DesktopPoint, f32)> {
        self.dot
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Time since the first face-less frame; zero while a face is tracked.
    pub fn away_for(&self, now: Mono) -> std::time::Duration {
        todo!()
    }

    /// When `on_time` would next change something (away transition), if ever.
    pub fn next_timeout(&self, away_after: std::time::Duration) -> Option<Mono> {
        todo!()
    }

    /// After environment change or calibration: pixel-space state is meaningless.
    pub fn reset(&mut self) {
        todo!()
    }
}
