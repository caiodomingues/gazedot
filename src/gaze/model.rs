//! The per-user calibrated mapping: Observation -> on-screen point.
//!
//! Single source of truth: the persisted `CalibrationSet` (raw samples +
//! fingerprint). `GazeModel` is *derived* by `fit` every time it is needed
//! (startup, display change, end of calibration). It is never stored, so
//! there is no "model file out of sync with samples" state.

use serde::{Deserialize, Serialize};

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
    /// Leave-one-target-out error, degrees of visual angle, median over targets.
    pub median_error_deg: f32,
    /// Same, 90th percentile. The far edge of the far monitor dominates this.
    pub p90_error_deg: f32,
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
/// whenever the layout changes (they live in one struct, see `policy::Environment`).
pub struct GazeModel {
    /// Ridge weights: eye features -> (yaw, pitch) of the gaze ray in the *head* frame.
    angle_weights: [[f32; N]; 2],
    /// Per-monitor 2x3 affine applied to the projected pixel, fitted on the
    /// residuals after the angle model. Absorbs angled side monitors and camera offset error.
    residual: Vec<(MonitorId, [[f32; 3]; 2])>,
    /// Per-monitor leave-one-target-out median error in px: the window probe's vote radius.
    radius_px: Vec<(MonitorId, u16)>,
    pub quality: FitQuality,
}

impl GazeModel {
    /// Fit from samples. Pure and fast (≈ 500 samples, `features::N` features: microseconds).
    ///
    /// Acceptance: at least 6 targets per monitor with ≥ 8 stable samples each;
    /// median LOTO error ≤ 4.0 deg (from the grounding's 2-4 deg physical range).
    pub fn fit(set: &CalibrationSet, layout: &ScreenLayout) -> Result<GazeModel, FitError> {
        // TODO:
        //   1. Per sample: target px -> (monitor, target_mm) via layout.to_mm;
        //      dir_cam = normalize(target_mm - face.head.eye_mid_mm)
        //      dir_head = R_head(face.head)ᵀ · dir_cam          // undo measured head rotation
        //      (yaw, pitch) = angles(dir_head); x = features::features(&sample.face)
        //   2. Ridge per output: w = (XᵀWX + λI)⁻¹ XᵀW y, W = diag(sample.face.score),
        //      λ chosen from {1e-3, 1e-2, 1e-1} by leave-one-TARGET-out error (not leave-one-sample:
        //      samples of one target are correlated and would make every λ look perfect).
        //      Bias term (index 0) not penalised.
        //   3. Project each sample's predicted ray with layout.intersect -> predicted px.
        //      Per monitor, least-squares 2x3 affine from predicted px -> target px, heavily
        //      shrunk toward identity (it must correct, not replace, the angle model).
        //   4. Quality = LOTO error converted to degrees using each sample's eye distance.
        //   5. Reject per FitError rules.
        todo!()
    }

    /// Calibrated error on `monitor`, in px (falls back to the worst monitor's).
    pub fn radius_px(&self, monitor: MonitorId) -> u16 {
        todo!()
    }

    /// Hot path, once per processed frame. Allocation-free.
    pub fn estimate(&self, face: &FaceObservation, layout: &ScreenLayout) -> GazeEstimate {
        // TODO:
        //   if face.eyes_closed() { return EyesClosed }
        //   (yaw, pitch) = W · features(face)                 // eye-in-head
        //   dir = R_head(face.head) · dir_from(yaw, pitch)      // head rotation composed geometrically
        //   match layout.intersect(face.head.eye_mid_mm, dir, slack_px = 80) {
        //       None => OffScreen,
        //       Some((m, p)) => OnScreen { monitor: m, point: apply residual[m] to p,
        //                                  confidence: face.score * monitor_confidence(m) }
        //   }
        //   monitor_confidence: derived from quality per monitor (far monitor < 1.0).
        todo!()
    }
}
