//! The per-user calibrated mapping: Observation -> on-screen point.
//!
//! Single source of truth: the persisted `CalibrationSet` (raw samples +
//! fingerprint). `GazeModel` is *derived* by `fit` every time it is needed
//! (startup, display change, end of calibration). It is never stored, so
//! there is no "model file out of sync with samples" state.

use serde::{Deserialize, Serialize};

pub mod diagnose;

use super::features::{self, Features, N};
use super::geometry::{DesktopPoint, MonitorId, ScreenLayout};
use super::observation::FaceObservation;

/// Identity under which a calibration is valid. Any field differing means the
/// calibration does not apply (it is kept in the store, keyed by this, so
/// re-docking to a known setup restores it without recalibrating).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CalibrationFingerprint {
    /// `ScreenLayout::fingerprint()`: monitor device paths, rects, physical sizes, camera mount.
    pub layout: String,
    /// USB vid:pid + friendly name, not the symbolic link: moving the camera
    /// to another USB port must not invalidate the calibration.
    pub camera: String,
    pub frame_width: u32,
    pub frame_height: u32,
    /// SHA-256 of the landmark model file, computed when it is loaded. A
    /// different model places landmarks differently, so raw observations are
    /// not comparable; hashing makes that impossible to forget.
    pub landmark_model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CalibrationSample {
    pub face: FaceObservation,
    pub target: DesktopPoint,
    /// Shown only to measure the fit: kept out of training while the error
    /// is measured, so the reported error is what unseen points get.
    #[serde(default)]
    pub validation: bool,
}

/// What gets persisted. Invariant: every sample was captured under `fingerprint`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CalibrationSet {
    pub fingerprint: CalibrationFingerprint,
    pub samples: Vec<CalibrationSample>,
}

/// Result of classifying one face observation through the model.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum GazeEstimate {
    OnScreen { monitor: MonitorId, point: DesktopPoint, confidence: f32 },
    /// Eyes open, gaze ray misses every monitor (keyboard, phone, second room).
    OffScreen,
    /// Eyes closed this frame; no gaze. Blink vs. drowsy vs. reading-low is decided by duration in core.
    EyesClosed,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FitQuality {
    /// Error on the validation targets (leave-one-target-out on runs that
    /// have too few of them), degrees of visual angle, median over targets.
    pub median_error_deg: f32,
    /// Same, 90th percentile. The far edge of the far monitor dominates this.
    pub p90_error_deg: f32,
    /// Whether the error comes from validation targets.
    pub validated: bool,
    /// Training targets dropped as outliers before the final fit.
    pub dropped_targets: u8,
}

#[derive(Debug, thiserror::Error)]
pub enum FitError {
    #[error("only {usable} of {required} calibration targets produced stable samples")]
    TooFewTargets { usable: usize, required: usize },
    #[error("calibration error {0:.1} deg exceeds the acceptance limit")]
    TooInaccurate(f32),
}

/// Fitted model. Holds no reference to the layout: the caller passes the same
/// `ScreenLayout` it fit against; `Core` guarantees this by dropping the model
/// whenever the layout changes (they live in one struct).
pub struct GazeModel {
    /// Feature standardisation (bias column untouched).
    mean: Features,
    std: Features,
    /// Ridge weights: standardised features -> tangent of the gaze direction
    /// in the head frame, (x / -z, y / -z).
    weights: [Features; 2],
    /// Per-monitor 2x3 affine on monitor-centred kilopixels, fitted on the
    /// residuals after the ray cast. Absorbs camera offset and monitor angle.
    residual: Vec<(MonitorId, [[f64; 3]; 2])>,
    /// Per-monitor leave-one-target-out median error in px: the window probe's vote radius.
    radius_px: Vec<(MonitorId, u16)>,
    pub quality: FitQuality,
    /// Training targets the outlier pass removed, for diagnostics.
    dropped_at: Vec<DesktopPoint>,
}

/// A ray that lands this far outside every monitor is off-screen.
const SLACK_PX: i32 = 80;
const MIN_SAMPLES_PER_TARGET: usize = 6;
const MIN_TARGETS: usize = 6;
/// Above this the fit is garbage (wrong person, face lost, targets ignored).
/// Below it a poor fit is still kept: its per-monitor radius widens the
/// window vote, and coarse attribution beats none.
const MAX_MEDIAN_ERROR_DEG: f32 = 12.0;
/// Fits worse than this are kept but flagged to the user.
pub const LOW_ACCURACY_DEG: f32 = 6.0;
const LAMBDAS: [f64; 4] = [1e-3, 1e-2, 1e-1, 1.0];
/// Fewer usable validation targets than this and the error falls back to
/// leave-one-target-out over the training targets.
const MIN_VALIDATION_TARGETS: usize = 3;
/// A training target whose in-sample error exceeds this multiple of the
/// median target's (and `OUTLIER_MIN_DEG`) is a target the user did not
/// look at in time; it is dropped and the fit redone.
const OUTLIER_RATIO: f32 = 2.5;
const OUTLIER_MIN_DEG: f32 = 3.0;
const MAX_DROPPED_TARGETS: usize = 2;
/// Pull of the residual affine toward identity, per sample.
const AFFINE_PRIOR: f64 = 0.05;

impl GazeModel {
    /// Fit from samples. Pure and fast (hundreds of samples, `features::N` features).
    pub fn fit(set: &CalibrationSet, layout: &ScreenLayout) -> Result<GazeModel, FitError> {
        let prepared = prepare(set, layout);
        let targets = group_targets(&prepared);
        let usable = |validation: bool| -> Vec<&Vec<usize>> {
            targets.iter().filter(|t| t.len() >= MIN_SAMPLES_PER_TARGET && prepared[t[0]].validation == validation).collect()
        };
        let (mut train_targets, validation) = (usable(false), usable(true));
        if train_targets.len() < MIN_TARGETS {
            return Err(FitError::TooFewTargets { usable: train_targets.len(), required: MIN_TARGETS });
        }
        let too_few = || FitError::TooFewTargets { usable: 0, required: MIN_TARGETS };
        let distance = median(prepared.iter().map(|s| s.eye[2]).collect()).unwrap_or(600.0);
        let deg = |m: MonitorId, px: f32| (px * layout.mm_per_px(m) / distance).atan().to_degrees();
        let target_error = |model: &GazeModel, t: &[usize]| median(t.iter().map(|&i| model.error_px(&prepared[i], layout)).collect());

        let dropped = {
            let all: Vec<usize> = train_targets.iter().flat_map(|t| t.iter().copied()).collect();
            let model = fit_once(&prepared, &all, 1e-2, layout).ok_or_else(too_few)?;
            let errs: Vec<f32> = train_targets
                .iter()
                .map(|t| target_error(&model, t).map_or(f32::MAX, |px| deg(prepared[t[0]].monitor, px)))
                .collect();
            let limit = (median(errs.clone()).unwrap_or(f32::MAX) * OUTLIER_RATIO).max(OUTLIER_MIN_DEG);
            let mut worst: Vec<usize> = (0..errs.len()).filter(|&i| errs[i] > limit).collect();
            worst.sort_by(|a, b| errs[*b].total_cmp(&errs[*a]));
            worst.truncate(MAX_DROPPED_TARGETS.min(train_targets.len() - MIN_TARGETS));
            worst.sort_unstable_by(|a, b| b.cmp(a));
            let mut at = Vec::new();
            for &i in &worst {
                at.push(prepared[train_targets.remove(i)[0]].target);
            }
            at
        };
        let train: Vec<usize> = train_targets.iter().flat_map(|t| t.iter().copied()).collect();

        // Choose λ by leave-one-target-out error; samples of one target are
        // correlated, so leave-one-sample-out would make every λ look perfect.
        // (lambda, per-target LOTO errors, median error)
        type Candidate = (f64, Vec<(MonitorId, f32)>, f64);
        let mut best: Option<Candidate> = None;
        for lambda in LAMBDAS {
            let errors: Vec<(MonitorId, f32)> = train_targets
                .iter()
                .filter_map(|held| {
                    let rest: Vec<usize> = train.iter().copied().filter(|i| !held.contains(i)).collect();
                    let model = fit_once(&prepared, &rest, lambda, layout)?;
                    Some((prepared[held[0]].monitor, target_error(&model, held)?))
                })
                .collect();
            let Some(med) = median(errors.iter().map(|e| e.1).collect()) else { continue };
            if best.as_ref().is_none_or(|b| f64::from(med) < b.2) {
                best = Some((lambda, errors, f64::from(med)));
            }
        }
        let (lambda, loto_errors, _) = best.ok_or_else(too_few)?;

        let validated = validation.len() >= MIN_VALIDATION_TARGETS;
        let errors: Vec<(MonitorId, f32)> = if validated {
            let model = fit_once(&prepared, &train, lambda, layout).ok_or_else(too_few)?;
            validation.iter().filter_map(|t| Some((prepared[t[0]].monitor, target_error(&model, t)?))).collect()
        } else {
            loto_errors.clone()
        };
        // Once measured, the validation samples also train the final model.
        let all: Vec<usize> = train.iter().copied().chain(validation.iter().flat_map(|t| t.iter().copied())).collect();
        let mut model = fit_once(&prepared, &all, lambda, layout).ok_or_else(too_few)?;

        let mut degs: Vec<f32> = errors.iter().map(|(m, px)| deg(*m, *px)).collect();
        degs.sort_by(f32::total_cmp);
        let quality = FitQuality {
            median_error_deg: degs[degs.len() / 2],
            p90_error_deg: degs[(degs.len() * 9 / 10).min(degs.len() - 1)],
            validated,
            dropped_targets: dropped.len() as u8,
        };
        if quality.median_error_deg > MAX_MEDIAN_ERROR_DEG {
            return Err(FitError::TooInaccurate(quality.median_error_deg));
        }
        // Validation targets sit inside the grid, where the fit interpolates;
        // leave-one-out includes the edges. The radius takes the worse of the two.
        let per_monitor = |errs: &[(MonitorId, f32)], m: MonitorId| median(errs.iter().filter(|e| e.0 == m).map(|e| e.1).collect());
        model.radius_px = layout
            .monitor_ids()
            .map(|m| {
                let px = per_monitor(&errors, m).into_iter().chain(per_monitor(&loto_errors, m)).fold(f32::NAN, f32::max);
                (m, if px.is_nan() { 150 } else { px.clamp(30.0, 400.0) as u16 })
            })
            .collect();
        model.quality = quality;
        model.dropped_at = dropped;
        Ok(model)
    }

    /// Calibrated error on `monitor`, in px (the worst monitor's when unknown).
    pub fn radius_px(&self, monitor: MonitorId) -> u16 {
        self.radius_px
            .iter()
            .find(|r| r.0 == monitor)
            .map(|r| r.1)
            .unwrap_or_else(|| self.radius_px.iter().map(|r| r.1).max().unwrap_or(150))
    }

    /// Per-monitor calibrated error in px, for display.
    pub fn radii(&self) -> &[(MonitorId, u16)] {
        &self.radius_px
    }

    /// Hot path, once per processed frame. Allocation-free.
    pub fn estimate(&self, face: &FaceObservation, layout: &ScreenLayout) -> GazeEstimate {
        if face.eyes_closed() {
            return GazeEstimate::EyesClosed;
        }
        let Some((monitor, raw)) = self.cast(face, layout) else { return GazeEstimate::OffScreen };
        let point = self.correct(monitor, raw, layout);
        let best = self.radius_px.iter().map(|r| r.1).min().unwrap_or(1);
        let confidence = face.score * f32::from(best) / f32::from(self.radius_px(monitor).max(1));
        GazeEstimate::OnScreen { monitor, point, confidence }
    }

    fn tangents(&self, x: &Features) -> (f64, f64) {
        let mut z = [0.0; N];
        for i in 0..N {
            z[i] = if i == 0 { 1.0 } else { (x[i] - self.mean[i]) / self.std[i] };
        }
        let dot = |w: &Features| w.iter().zip(z.iter()).map(|(a, b)| a * b).sum::<f64>();
        (dot(&self.weights[0]), dot(&self.weights[1]))
    }

    /// Head-frame tangents -> camera ray -> monitor plane, before the residual.
    fn cast(&self, face: &FaceObservation, layout: &ScreenLayout) -> Option<(MonitorId, DesktopPoint)> {
        let (a, b) = self.tangents(&features::features(face));
        let d = face.head.to_camera([a as f32, b as f32, -1.0]);
        layout.intersect(face.head.eye_mid_mm, d, SLACK_PX)
    }

    fn correct(&self, monitor: MonitorId, p: DesktopPoint, layout: &ScreenLayout) -> DesktopPoint {
        let Some(rect) = layout.rects().into_iter().find(|r| r.0 == monitor).map(|r| r.1) else { return p };
        let [x, y] = self.affine(monitor, [p.x as f64, p.y as f64], rect);
        DesktopPoint {
            x: (x as i32).clamp(rect[0] - SLACK_PX, rect[0] + rect[2] - 1 + SLACK_PX),
            y: (y as i32).clamp(rect[1] - SLACK_PX, rect[1] + rect[3] - 1 + SLACK_PX),
        }
    }

    fn affine(&self, monitor: MonitorId, p: [f64; 2], rect: [i32; 4]) -> [f64; 2] {
        let Some((_, a)) = self.residual.iter().find(|r| r.0 == monitor) else { return p };
        let (cx, cy) = (rect[0] as f64 + rect[2] as f64 / 2.0, rect[1] as f64 + rect[3] as f64 / 2.0);
        let (u, v) = ((p[0] - cx) / 1000.0, (p[1] - cy) / 1000.0);
        [(a[0][0] * u + a[0][1] * v + a[0][2]) * 1000.0 + cx, (a[1][0] * u + a[1][1] * v + a[1][2]) * 1000.0 + cy]
    }

    /// Ray hit on the target's own monitor plane, before the residual, unclamped.
    fn plane_px(&self, s: &Prepared, layout: &ScreenLayout) -> Option<[f64; 2]> {
        let (a, b) = self.tangents(&s.x);
        let d = s.face.head.to_camera([a as f32, b as f32, -1.0]);
        layout.plane_px(s.face.head.eye_mid_mm, d, s.monitor)
    }

    /// Unclamped distance to the target; a ray that never meets the plane
    /// counts as a miss far beyond any acceptable error.
    fn error_px(&self, s: &Prepared, layout: &ScreenLayout) -> f32 {
        const MISS_PX: f32 = 10_000.0;
        let Some(rect) = layout.rects().into_iter().find(|r| r.0 == s.monitor).map(|r| r.1) else { return MISS_PX };
        let Some(raw) = self.plane_px(s, layout) else { return MISS_PX };
        let p = self.affine(s.monitor, raw, rect);
        (((p[0] - f64::from(s.target.x)).powi(2) + (p[1] - f64::from(s.target.y)).powi(2)).sqrt() as f32).min(MISS_PX)
    }
}

/// One calibration sample with its derived quantities.
struct Prepared {
    face: FaceObservation,
    target: DesktopPoint,
    validation: bool,
    monitor: MonitorId,
    eye: [f32; 3],
    x: Features,
    /// Head-frame tangents of the direction from the eye to the target.
    y: [f64; 2],
}

fn prepare(set: &CalibrationSet, layout: &ScreenLayout) -> Vec<Prepared> {
    set.samples
        .iter()
        .filter(|s| !s.face.eyes_closed())
        .filter_map(|s| {
            let (monitor, t) = layout.to_mm(s.target)?;
            let e = s.face.head.eye_mid_mm;
            let d = s.face.head.to_head([t[0] - e[0], t[1] - e[1], t[2] - e[2]]);
            if d[2] >= -1e-3 {
                return None;
            }
            let y = [f64::from(d[0] / -d[2]), f64::from(d[1] / -d[2])];
            Some(Prepared { face: s.face.clone(), target: s.target, validation: s.validation, monitor, eye: e, x: features::features(&s.face), y })
        })
        .collect()
}

/// Sample indices grouped by target point, in first-seen order.
fn group_targets(p: &[Prepared]) -> Vec<Vec<usize>> {
    let mut groups: Vec<(DesktopPoint, Vec<usize>)> = Vec::new();
    for (i, s) in p.iter().enumerate() {
        match groups.iter_mut().find(|g| g.0 == s.target) {
            Some(g) => g.1.push(i),
            None => groups.push((s.target, vec![i])),
        }
    }
    groups.into_iter().map(|g| g.1).collect()
}

fn fit_once(p: &[Prepared], train: &[usize], lambda: f64, layout: &ScreenLayout) -> Option<GazeModel> {
    if train.len() < N * 2 {
        return None;
    }
    let n = train.len() as f64;
    let mut mean = [0.0; N];
    let mut std = [1.0; N];
    for j in 1..N {
        mean[j] = train.iter().map(|&i| p[i].x[j]).sum::<f64>() / n;
        let var = train.iter().map(|&i| (p[i].x[j] - mean[j]).powi(2)).sum::<f64>() / n;
        std[j] = var.sqrt().max(1e-6);
    }
    let z = |i: usize| -> Features {
        let mut out = [1.0; N];
        for j in 1..N {
            out[j] = (p[i].x[j] - mean[j]) / std[j];
        }
        out
    };
    let mut xtx = nalgebra::SMatrix::<f64, N, N>::zeros();
    let mut xty = [nalgebra::SVector::<f64, N>::zeros(); 2];
    for &i in train {
        let zi = nalgebra::SVector::<f64, N>::from(z(i));
        xtx += zi * zi.transpose();
        for k in 0..2 {
            xty[k] += zi * p[i].y[k];
        }
    }
    for j in 1..N {
        xtx[(j, j)] += lambda * n;
    }
    let chol = xtx.cholesky()?;
    let w0 = chol.solve(&xty[0]);
    let w1 = chol.solve(&xty[1]);
    let mut model = GazeModel {
        mean,
        std,
        weights: [w0.into(), w1.into()],
        residual: Vec::new(),
        radius_px: Vec::new(),
        dropped_at: Vec::new(),
        quality: FitQuality { median_error_deg: 0.0, p90_error_deg: 0.0, validated: false, dropped_targets: 0 },
    };

    // Residual affine per monitor, shrunk toward identity.
    let rects = layout.rects();
    for (m, rect) in rects {
        let (cx, cy) = (rect[0] as f64 + rect[2] as f64 / 2.0, rect[1] as f64 + rect[3] as f64 / 2.0);
        let mut a = nalgebra::Matrix3::<f64>::zeros();
        let mut b = [nalgebra::Vector3::<f64>::zeros(); 2];
        let mut count = 0.0;
        for &i in train.iter().filter(|&&i| p[i].monitor == m) {
            let Some(raw) = model.plane_px(&p[i], layout) else { continue };
            let q = nalgebra::Vector3::new((raw[0] - cx) / 1000.0, (raw[1] - cy) / 1000.0, 1.0);
            a += q * q.transpose();
            b[0] += q * ((p[i].target.x as f64 - cx) / 1000.0);
            b[1] += q * ((p[i].target.y as f64 - cy) / 1000.0);
            count += 1.0;
        }
        if count < 3.0 {
            continue;
        }
        let prior = AFFINE_PRIOR * count;
        a += nalgebra::Matrix3::identity() * prior;
        b[0] += nalgebra::Vector3::new(prior, 0.0, 0.0);
        b[1] += nalgebra::Vector3::new(0.0, prior, 0.0);
        let Some(c) = a.cholesky() else { continue };
        let r0 = c.solve(&b[0]);
        let r1 = c.solve(&b[1]);
        model.residual.push((m, [[r0[0], r0[1], r0[2]], [r1[0], r1[1], r1[2]]]));
    }
    Some(model)
}

fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    Some(v[v.len() / 2])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gaze::geometry::tests::two_monitors;
    use crate::gaze::observation::{EyeObservation, HeadPose, Px2};

    /// A face at `eye` (camera mm) looking at desktop point `target`, with
    /// the iris displaced in proportion to the head-frame gaze tangents.
    pub(crate) fn synthetic_face(layout: &ScreenLayout, eye: [f32; 3], target: DesktopPoint, noise: f32, seed: u32) -> FaceObservation {
        synthetic_face_turned(layout, eye, 0.0, target, noise, seed)
    }

    /// As `synthetic_face`, with the head turned `yaw_deg` about the camera's y axis;
    /// the iris offset follows the gaze direction in the *head* frame.
    pub(crate) fn synthetic_face_turned(layout: &ScreenLayout, eye: [f32; 3], yaw_deg: f32, target: DesktopPoint, noise: f32, seed: u32) -> FaceObservation {
        let (sy, cy) = yaw_deg.to_radians().sin_cos();
        let rotation = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
        let head = HeadPose { rotation, roll: 0.0, eye_mid_mm: eye };
        let (_, t) = layout.to_mm(target).unwrap();
        let d = head.to_head([t[0] - eye[0], t[1] - eye[1], t[2] - eye[2]]);
        let (a, b) = (d[0] / -d[2], d[1] / -d[2]);
        let jitter = |k: u32| {
            let h = (seed.wrapping_mul(2654435761).wrapping_add(k.wrapping_mul(40503))) % 1000;
            (h as f32 / 1000.0 - 0.5) * noise
        };
        let eye_at = |cx: f32, k: u32| {
            let width = 30.0;
            EyeObservation {
                iris_center: Px2 { x: cx + width * 0.35 * a + jitter(k), y: 240.0 + width * 0.25 * b + jitter(k + 1) },
                iris_diameter_px: 12.0,
                inner_corner: Px2 { x: cx + 15.0, y: 240.0 },
                outer_corner: Px2 { x: cx - 15.0, y: 240.0 },
                upper_lid: Px2 { x: cx, y: 234.0 },
                lower_lid: Px2 { x: cx, y: 246.0 },
                openness: 0.3 + 0.1 * b,
            }
        };
        FaceObservation {
            eyes: [eye_at(290.0, 1), eye_at(350.0, 3)],
            head,
            score: 0.9,
        }
    }

    pub(crate) fn calibration(layout: &ScreenLayout, eye: [f32; 3]) -> CalibrationSet {
        let mut samples = Vec::new();
        for (ti, target) in layout.calibration_targets().into_iter().enumerate() {
            for k in 0..20 {
                samples.push(CalibrationSample { face: synthetic_face(layout, eye, target.at, 0.6, (ti * 100 + k) as u32), target: target.at, validation: target.validation });
            }
        }
        CalibrationSet {
            fingerprint: CalibrationFingerprint {
                layout: layout.fingerprint(),
                camera: "test".into(),
                frame_width: 640,
                frame_height: 480,
                landmark_model: "test".into(),
            },
            samples,
        }
    }

    #[test]
    fn fit_recovers_synthetic_gaze_and_survives_head_translation() {
        let layout = two_monitors();
        let model = GazeModel::fit(&calibration(&layout, [0.0, 250.0, 600.0]), &layout).unwrap();
        assert!(model.quality.median_error_deg < 2.0, "{:?}", model.quality);
        for (eye, target) in [
            ([0.0, 250.0, 600.0], DesktopPoint { x: 700, y: 400 }),
            ([60.0, 230.0, 650.0], DesktopPoint { x: 2600, y: 700 }),
        ] {
            let face = synthetic_face(&layout, eye, target, 0.0, 7);
            match model.estimate(&face, &layout) {
                GazeEstimate::OnScreen { point, .. } => {
                    let err = (((point.x - target.x).pow(2) + (point.y - target.y).pow(2)) as f32).sqrt();
                    assert!(err < 120.0, "{eye:?} {target:?} -> {point:?}");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn head_rotation_after_calibration_is_handled_geometrically() {
        let layout = two_monitors();
        let model = GazeModel::fit(&calibration(&layout, [0.0, 250.0, 600.0]), &layout).unwrap();
        for (yaw, target) in [(15.0, DesktopPoint { x: 900, y: 500 }), (-15.0, DesktopPoint { x: 2800, y: 300 })] {
            let face = synthetic_face_turned(&layout, [20.0, 250.0, 620.0], yaw, target, 0.0, 3);
            let GazeEstimate::OnScreen { point, .. } = model.estimate(&face, &layout) else { panic!("yaw {yaw}") };
            let err = (((point.x - target.x).pow(2) + (point.y - target.y).pow(2)) as f32).sqrt();
            assert!(err < 120.0, "yaw {yaw}: {target:?} -> {point:?}");
        }
    }

    #[test]
    fn error_is_measured_on_validation_targets() {
        let layout = two_monitors();
        let q = GazeModel::fit(&calibration(&layout, [0.0, 250.0, 600.0]), &layout).unwrap().quality;
        assert!(q.validated && q.dropped_targets == 0 && q.median_error_deg < 1.5, "{q:?}");
    }

    #[test]
    fn a_target_looked_away_from_is_dropped() {
        let layout = two_monitors();
        let mut set = calibration(&layout, [0.0, 250.0, 600.0]);
        let bad = set.samples.iter().find(|s| !s.validation).unwrap().target;
        let elsewhere = DesktopPoint { x: bad.x + 500, y: bad.y + 400 };
        for (k, s) in set.samples.iter_mut().filter(|s| s.target == bad).enumerate() {
            s.face = synthetic_face(&layout, [0.0, 250.0, 600.0], elsewhere, 0.6, 9000 + k as u32);
        }
        let q = GazeModel::fit(&set, &layout).unwrap().quality;
        assert!(q.dropped_targets == 1 && q.median_error_deg < 1.5, "{q:?}");
    }

    #[test]
    fn too_few_targets_is_an_error() {
        let layout = two_monitors();
        let mut set = calibration(&layout, [0.0, 250.0, 600.0]);
        set.samples.truncate(60);
        assert!(matches!(GazeModel::fit(&set, &layout), Err(FitError::TooFewTargets { .. })));
    }

    #[test]
    fn closed_eyes_give_no_point() {
        let layout = two_monitors();
        let model = GazeModel::fit(&calibration(&layout, [0.0, 250.0, 600.0]), &layout).unwrap();
        let mut face = synthetic_face(&layout, [0.0, 250.0, 600.0], DesktopPoint { x: 100, y: 100 }, 0.0, 1);
        for e in &mut face.eyes {
            e.openness = 0.05;
        }
        assert_eq!(model.estimate(&face, &layout), GazeEstimate::EyesClosed);
    }
}
