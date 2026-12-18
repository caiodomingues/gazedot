//! One calibration run: walk the targets, collect raw observations while the
//! user fixates each, hand the samples back. Fitting is `gaze::GazeModel::fit`;
//! persisting is `Effect::Persist(SaveCalibration)` emitted by `Core`.
//!
//! Timing per target: 700 ms settle (target shrinks in, saccade lands, no
//! samples) + 900 ms collect at 30 fps (~27 frames); the first target on each
//! monitor settles 1500 ms, because reaching it takes a head turn. 30 targets
//! (4x3 training + 3 validation per monitor on this machine) ≈ 50 s. Advancing is time-driven, not
//! frame-driven, so a dropped frame shortens a target's sample count rather
//! than stalling the run.

use std::time::Duration;

use crate::gaze::{CalibrationSample, CalibrationTarget, Observation};

use super::{Mono, OverlayView};

const SETTLE: Duration = Duration::from_millis(700);
/// The first target of the run and of each monitor also waits for the user
/// to find it and turn toward it.
const FIRST_SETTLE: Duration = Duration::from_millis(1500);
const COLLECT: Duration = Duration::from_millis(900);
const TRIM_MAD: f32 = 2.5;

#[derive(Copy, Clone)]
enum Phase {
    Settling { from: Mono, until: Mono },
    Collecting { from: Mono, until: Mono },
}

pub(super) enum Progress {
    Running,
    /// All targets visited. Samples are already outlier-trimmed per target.
    Finished(Vec<CalibrationSample>),
}

pub(super) struct CalibrationRun {
    targets: Vec<CalibrationTarget>,
    index: usize,
    phase: Phase,
    samples: Vec<CalibrationSample>,
    /// Start of the current target's samples in `samples`, for per-target trimming.
    target_first_sample: usize,
}

impl CalibrationRun {
    pub fn new(targets: Vec<CalibrationTarget>, now: Mono) -> Self {
        CalibrationRun {
            targets,
            index: 0,
            phase: Phase::Settling { from: now, until: now.plus(FIRST_SETTLE) },
            samples: Vec::with_capacity(512),
            target_first_sample: 0,
        }
    }

    /// Accept the frame only while Collecting and only if it is a Face with
    /// open eyes. NoFace frames are skipped, not counted as failures: the
    /// target's sample count tells the fit whether the target is usable.
    pub fn on_frame(&mut self, _captured: Mono, obs: &Observation) {
        if let (Phase::Collecting { .. }, Observation::Face(face)) = (self.phase, obs) {
            if !face.eyes_closed() {
                let t = self.targets[self.index];
                self.samples.push(CalibrationSample { face: face.clone(), target: t.at, validation: t.validation });
            }
        }
    }

    /// Advance phases by time; returns Finished after the last target's collect window.
    pub fn on_time(&mut self, now: Mono) -> Progress {
        loop {
            match self.phase {
                Phase::Settling { until, .. } if now >= until => {
                    self.phase = Phase::Collecting { from: until, until: until.plus(COLLECT) };
                }
                Phase::Collecting { until, .. } if now >= until => {
                    self.trim_current_target();
                    self.index += 1;
                    self.target_first_sample = self.samples.len();
                    if self.index == self.targets.len() {
                        return Progress::Finished(std::mem::take(&mut self.samples));
                    }
                    let settle = if self.targets[self.index].monitor == self.targets[self.index - 1].monitor { SETTLE } else { FIRST_SETTLE };
                    self.phase = Phase::Settling { from: now, until: now.plus(settle) };
                    return Progress::Running;
                }
                _ => return Progress::Running,
            }
        }
    }

    /// Drop samples of the current target whose iris position lies beyond
    /// 2.5 MAD of the target's median (late saccades, blinks the openness
    /// threshold missed).
    fn trim_current_target(&mut self) {
        let first = self.target_first_sample;
        let feature = |s: &CalibrationSample| {
            let mut acc = [0.0f32; 2];
            for e in &s.face.eyes {
                acc[0] += e.iris_center.x - (e.inner_corner.x + e.outer_corner.x) / 2.0;
                acc[1] += e.iris_center.y - (e.inner_corner.y + e.outer_corner.y) / 2.0;
            }
            [acc[0] / 2.0, acc[1] / 2.0]
        };
        let values: Vec<[f32; 2]> = self.samples[first..].iter().map(feature).collect();
        if values.len() < 4 {
            return;
        }
        let mut keep = vec![true; values.len()];
        for axis in 0..2 {
            let mut v: Vec<f32> = values.iter().map(|f| f[axis]).collect();
            v.sort_by(f32::total_cmp);
            let med = v[v.len() / 2];
            let mut dev: Vec<f32> = v.iter().map(|x| (x - med).abs()).collect();
            dev.sort_by(f32::total_cmp);
            let mad = dev[dev.len() / 2].max(0.3);
            for (k, f) in values.iter().enumerate() {
                if (f[axis] - med).abs() > TRIM_MAD * mad {
                    keep[k] = false;
                }
            }
        }
        let mut k = 0;
        self.samples.retain(|_| {
            let i = k;
            k += 1;
            i < first || keep[i - first]
        });
    }

    pub fn view(&self, now: Mono) -> OverlayView {
        let frac = |from: Mono, until: Mono| (now.since(from).as_secs_f32() / until.since(from).as_secs_f32().max(1e-3)).clamp(0.0, 1.0);
        let progress = match self.phase {
            Phase::Settling { from, until } => 0.5 * frac(from, until),
            Phase::Collecting { from, until } => 0.5 + 0.5 * frac(from, until),
        };
        OverlayView::Target { at: self.targets[self.index.min(self.targets.len() - 1)].at, progress }
    }

    pub fn next_deadline(&self) -> Mono {
        match self.phase {
            Phase::Settling { until, .. } | Phase::Collecting { until, .. } => until,
        }
    }

    /// (current target index, target count), for the dashboard.
    pub fn position(&self) -> (usize, usize) {
        (self.index, self.targets.len())
    }
}
