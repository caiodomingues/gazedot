//! Observation -> fixed-length feature vector for the angle regression.
//! Private to `gaze`: only `model.rs` calls it, so fit and predict can never
//! use two different feature functions.

use super::observation::{EyeObservation, FaceObservation};

/// Feature count, including the bias term. Eye-only on purpose: head pose is
/// not a regression input. Head rotation during calibration is whatever the
/// user needs to reach each target, so it is confounded with target position
/// and ridge cannot separate the two; instead the model predicts eye-in-head
/// angles and composes them with the measured head rotation geometrically.
/// Changing this function is free for users: calibrations persist raw
/// observations and are refit at load.
pub(super) const N: usize = 7;

pub(super) type Features = [f64; N];

/// Per eye, in an eye-local frame (origin = midpoint of the corners, axes
/// rotated by head roll, scaled by corner distance): u = iris x, v = iris y.
/// Both eyes are averaged, weighted by openness (a squinting eye's iris
/// landmarks are noisier). Lid aperture rides along because the lids follow
/// vertical gaze, which the iris alone resolves poorly.
///
/// Layout: [1, u, v, u*u, v*v, u*v, aperture]
pub(super) fn features(face: &FaceObservation) -> Features {
    let (sin, cos) = face.head.roll.sin_cos();
    let mut acc = [0.0f64; 3];
    let mut weight = 0.0f64;
    for eye in &face.eyes {
        let w = f64::from(eye.openness.max(0.02));
        let (u, v) = eye_local(eye, sin, cos);
        acc[0] += w * u;
        acc[1] += w * v;
        acc[2] += w * f64::from(eye.openness);
        weight += w;
    }
    let (u, v, a) = (acc[0] / weight, acc[1] / weight, acc[2] / weight);
    [1.0, u, v, u * u, v * v, u * v, a]
}

fn eye_local(eye: &EyeObservation, sin: f32, cos: f32) -> (f64, f64) {
    let mx = (eye.inner_corner.x + eye.outer_corner.x) / 2.0;
    let my = (eye.inner_corner.y + eye.outer_corner.y) / 2.0;
    let width = ((eye.inner_corner.x - eye.outer_corner.x).powi(2) + (eye.inner_corner.y - eye.outer_corner.y).powi(2))
        .sqrt()
        .max(1.0);
    let (dx, dy) = (eye.iris_center.x - mx, eye.iris_center.y - my);
    let u = (dx * cos + dy * sin) / width;
    let v = (-dx * sin + dy * cos) / width;
    (f64::from(u), f64::from(v))
}
