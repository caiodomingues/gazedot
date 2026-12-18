//! One calibration run: walk the targets, collect raw observations while the
//! user fixates each, hand the samples back. Fitting is `gaze::GazeModel::fit`;
//! persisting is `Effect::Persist(SaveCalibration)` emitted by `Core`.
//!
//! Timing per target: 700 ms settle (target shrinks in, saccade lands, no
//! samples) + 900 ms collect at 30 fps (~27 frames). 18 targets (3x3 per
//! monitor on this machine) ≈ 29 s. Advancing is time-driven, not
//! frame-driven, so a dropped frame shortens a target's sample count rather
//! than stalling the run.

use crate::gaze::{CalibrationSample, DesktopPoint, Observation};

use super::{Mono, OverlayView};

enum Phase {
    Settling { until: Mono },
    Collecting { until: Mono },
}

pub(super) enum Progress {
    Running,
    /// All targets visited. Samples are already outlier-trimmed per target.
    Finished(Vec<CalibrationSample>),
}

pub(super) struct CalibrationRun {
    targets: Vec<DesktopPoint>,
    index: usize,
    phase: Phase,
    samples: Vec<CalibrationSample>,
    /// Start of the current target's samples in `samples`, for per-target trimming.
    target_first_sample: usize,
}

impl CalibrationRun {
    pub fn new(targets: Vec<DesktopPoint>, now: Mono) -> Self {
        todo!()
    }

    /// Accept the frame only while Collecting and only if it is a Face with
    /// open eyes. NoFace frames are skipped, not counted as failures: the
    /// target's sample count tells the fit whether the target is usable.
    pub fn on_frame(&mut self, captured: Mono, obs: &Observation) {
        todo!()
    }

    /// Advance phases by time; returns Finished after the last target's collect window.
    pub fn on_time(&mut self, now: Mono) -> Progress {
        // TODO:
        //   Settling and now >= until  -> Collecting { until: now + 900 ms }
        //   Collecting and now >= until -> trim_current_target(); index += 1;
        //       if index == targets.len() { Finished(take(samples)) } else { Settling { until: now + 700 ms } }
        todo!()
    }

    /// Drop samples of the current target whose iris features lie beyond
    /// 2.5 MAD of the target's median (late saccades, blinks the openness
    /// threshold missed).
    fn trim_current_target(&mut self) {
        todo!()
    }

    pub fn view(&self, now: Mono) -> OverlayView {
        // TODO: Settling => Target { at, progress: 0 → 0.5 over settle }, Collecting => Target { at, progress: 0.5 → 1 }
        todo!()
    }

    pub fn next_deadline(&self) -> Mono {
        todo!()
    }
}
