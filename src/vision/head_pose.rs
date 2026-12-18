//! Landmarks -> head rotation and 3D eye position (camera frame, mm).
//!
//! Rotation: an orthonormal frame built from the landmarks' own 3D positions
//! (eye corners and cheeks for x, forehead to chin for y). It is not an
//! absolute head pose (no canonical model), but it is consistent from frame
//! to frame, which is all the per-user calibration needs.
//! Translation: the iris diameter is anatomically ~11.7 mm with low variance
//! across adults, so depth z = fx * 11.7 / iris_px.

use crate::gaze::HeadPose;

use super::nets::{Landmarks, lm};

/// Pinhole intrinsics derived from the camera's nominal field of view. Errors
/// here scale depth uniformly; the per-user fit absorbs that because the
/// user's distance is roughly the same during calibration and use.
#[derive(Clone, Copy, Debug)]
pub(super) struct Intrinsics {
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
}

impl Intrinsics {
    pub fn nominal(width: u32, height: u32, hfov_deg: f32) -> Self {
        let fx = width as f32 / 2.0 / (hfov_deg.to_radians() / 2.0).tan();
        Intrinsics { fx, fy: fx, cx: width as f32 / 2.0, cy: height as f32 / 2.0 }
    }
}

pub(super) const IRIS_DIAMETER_MM: f32 = 11.7;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let n = dot(a, a).sqrt().max(1e-6);
    scale(a, 1.0 / n)
}

/// Iris diameter in px: mean of its horizontal and vertical contour spans.
pub(super) fn iris_diameter_px(p: &[[f32; 3]], iris: [usize; 5]) -> f32 {
    let d = |a: usize, b: usize| ((p[a][0] - p[b][0]).powi(2) + (p[a][1] - p[b][1]).powi(2)).sqrt();
    (d(iris[1], iris[3]) + d(iris[2], iris[4])) / 2.0
}

pub(super) fn estimate(landmarks: &Landmarks, k: &Intrinsics) -> HeadPose {
    let p = &landmarks.points;
    let mean = |ids: &[usize]| scale(ids.iter().fold([0.0; 3], |acc, &i| add(acc, p[i])), 1.0 / ids.len() as f32);
    let x = norm(sub(
        mean(&[lm::LEFT_EYE_OUTER, lm::LEFT_EYE_INNER, lm::LEFT_CHEEK]),
        mean(&[lm::RIGHT_EYE_OUTER, lm::RIGHT_EYE_INNER, lm::RIGHT_CHEEK]),
    ));
    let down = sub(p[lm::CHIN], p[lm::FOREHEAD]);
    let y = norm(sub(down, scale(x, dot(down, x))));
    let z = cross(x, y);
    let roll = (p[lm::LEFT_EYE_OUTER][1] - p[lm::RIGHT_EYE_OUTER][1]).atan2(p[lm::LEFT_EYE_OUTER][0] - p[lm::RIGHT_EYE_OUTER][0]);
    let rotation = [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]];

    let iris_px = (iris_diameter_px(&p[..], lm::RIGHT_IRIS) + iris_diameter_px(&p[..], lm::LEFT_IRIS)) / 2.0;
    let depth = k.fx * IRIS_DIAMETER_MM / iris_px.max(1.0);
    let (ex, ey) = (
        (p[lm::RIGHT_IRIS[0]][0] + p[lm::LEFT_IRIS[0]][0]) / 2.0,
        (p[lm::RIGHT_IRIS[0]][1] + p[lm::LEFT_IRIS[0]][1]) / 2.0,
    );
    HeadPose {
        rotation,
        roll,
        eye_mid_mm: [(ex - k.cx) * depth / k.fx, (ey - k.cy) * depth / k.fy, depth],
    }
}
