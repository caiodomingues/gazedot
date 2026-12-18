//! Observation -> fixed-length feature vector for the angle regression.
//! Private to `gaze`: only `model.rs` calls it, so fit and predict can never
//! use two different feature functions.

use super::observation::{EyeObservation, FaceObservation};

/// Feature count, including the bias term. Eye-only on purpose: head pose is
/// *not* a regression input. Calibration barely excites head rotation (the user
/// holds still), so ridge would shrink head weights to ~0 and rotation would go
/// uncorrected; instead the model predicts eye-in-head angles and composes them
/// with the measured head rotation geometrically (see `model.rs`).
/// 6 parameters per output against 18 targets. Changing this function is free
/// for users: calibrations persist raw observations and are refit at load.
pub(super) const N: usize = 6;

pub(super) type Features = [f32; N];

/// Per eye, in an eye-local frame (origin = midpoint of the corners, x along
/// outer->inner corner, rotated to remove head roll, scaled by corner distance):
///   u = iris x, v = iris y relative to the lid midline.
/// Averaging both eyes halves landmark noise; keeping the per-eye difference
/// (vergence-ish) did not seem worth 2 more features and is left out.
///
/// Layout: [1, u, v, u*u, v*v, u*v]
pub(super) fn features(face: &FaceObservation) -> Features {
    // TODO:
    //   let (u0, v0) = eye_local(&face.eyes[0], face.head.roll);
    //   let (u1, v1) = eye_local(&face.eyes[1], face.head.roll);
    //   weight each eye by its openness (a squinting eye's iris landmarks are noisier)
    //   u = weighted mean(u0, u1), v = weighted mean(v0, v1)
    //   assemble array in the documented order
    todo!()
}

fn eye_local(eye: &EyeObservation, roll: f32) -> (f32, f32) {
    todo!()
}
