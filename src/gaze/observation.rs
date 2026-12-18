//! What one processed camera frame says about the user. Produced by
//! `vision::Vision::observe`, consumed by `policy` and by calibration.
//!
//! This is also the *persisted* calibration input: calibration stores raw
//! observations, not derived features, so the feature function in
//! `features.rs` can change without invalidating anyone's calibration
//! (the model is refit from these at load; derive instead of sync).

use serde::{Deserialize, Serialize};

/// A point in camera-image pixels (origin top-left of the full frame, not of a crop).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Px2 {
    pub x: f32,
    pub y: f32,
}

/// Exactly one of these per processed frame. There is no "face with unknown
/// eyes" variant: if the landmarker cannot produce eye landmarks, the frame is
/// `NoFace` and the ROI tracker re-detects next frame.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Observation {
    NoFace,
    Face(FaceObservation),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaceObservation {
    /// Index 0 = subject's right eye (image left), 1 = subject's left eye.
    pub eyes: [EyeObservation; 2],
    pub head: HeadPose,
    /// Landmarker face-presence score in [0, 1]. Below the vision threshold
    /// the frame would have been `NoFace`, so this is always "usable" but
    /// still weights calibration samples and dot opacity.
    pub score: f32,
}

/// The subset of the 478 landmarks the gaze features use. Keeping the subset
/// (not all 478) bounds persisted calibration size and documents the contract.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EyeObservation {
    pub iris_center: Px2,
    /// Iris diameter in px (mean of the horizontal and vertical iris landmark spans).
    pub iris_diameter_px: f32,
    pub inner_corner: Px2,
    pub outer_corner: Px2,
    pub upper_lid: Px2,
    pub lower_lid: Px2,
    /// Eye aspect ratio (lid gap / corner distance). ~0.25-0.35 open, < ~0.12 closed.
    pub openness: f32,
}

/// Head pose in the camera frame: +x image right (the user's left), +y image
/// down, +z from the camera into the scene (toward the user). Millimetres.
#[derive(Copy, Clone, Debug, Serialize, Deserialize)]
pub struct HeadPose {
    /// Columns are the head's x (user's right-to-left eye line), y (down the
    /// face) and z (into the head) axes, relative to the line of sight from
    /// the lens to `eye_mid_mm`, not to the optical axis: the landmarker sees
    /// a face crop, so a face off to one side looking straight at the lens
    /// reads as frontal. `to_camera`/`to_head` add the line of sight back.
    /// Frame-to-frame consistent, not anatomically absolute.
    pub rotation: [[f32; 3]; 3],
    /// Image-plane angle of the eye line, radians; removes roll from eye features.
    pub roll: f32,
    /// Midpoint between the two irises. Depth comes from the iris diameter
    /// (anatomical constant ~11.7 mm) and the camera focal length.
    pub eye_mid_mm: [f32; 3],
}

impl FaceObservation {
    /// Both eyes below the openness threshold. Blink vs. sleep vs. looking
    /// down is a *duration* question and therefore core policy, not decided here.
    pub fn eyes_closed(&self) -> bool {
        self.eyes.iter().all(|e| e.openness < CLOSED_OPENNESS)
    }
}

/// Lid gap / corner distance below which an eye counts as closed.
pub const CLOSED_OPENNESS: f32 = 0.12;

impl HeadPose {
    /// Rotates a head-frame direction into the camera frame.
    pub fn to_camera(&self, v: [f32; 3]) -> [f32; 3] {
        mul(&self.camera_rotation(), v)
    }

    /// Rotates a camera-frame direction into the head frame.
    pub fn to_head(&self, v: [f32; 3]) -> [f32; 3] {
        mul(&transpose(&self.camera_rotation()), v)
    }

    /// `rotation` composed with the rotation taking the optical axis (+z) onto
    /// the line of sight to the eyes.
    fn camera_rotation(&self) -> [[f32; 3]; 3] {
        let e = self.eye_mid_mm;
        let n = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
        if n < 1.0 {
            return self.rotation;
        }
        let d = [e[0] / n, e[1] / n, e[2] / n];
        // Rodrigues about z x d; |z x d| = sin(angle), z . d = cos(angle).
        let (kx, ky) = (-d[1], d[0]);
        let (sin, cos) = ((kx * kx + ky * ky).sqrt(), d[2]);
        if sin < 1e-6 {
            return self.rotation;
        }
        let (kx, ky) = (kx / sin, ky / sin);
        let k = [[0.0, 0.0, ky], [0.0, 0.0, -kx], [-ky, kx, 0.0]];
        let mut los = [[0.0f32; 3]; 3];
        for (i, row) in los.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                let kk: f32 = (0..3).map(|m| k[i][m] * k[m][j]).sum();
                *cell = f32::from(u8::from(i == j)) + sin * k[i][j] + (1.0 - cos) * kk;
            }
        }
        let mut out = [[0.0f32; 3]; 3];
        for (i, row) in out.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell = (0..3).map(|m| los[i][m] * self.rotation[m][j]).sum();
            }
        }
        out
    }
}

fn mul(r: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
        r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
        r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
    ]
}

fn transpose(r: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    [[r[0][0], r[1][0], r[2][0]], [r[0][1], r[1][1], r[2][1]], [r[0][2], r[1][2], r[2][2]]]
}

#[cfg(test)]
mod tests {
    use super::HeadPose;

    #[test]
    fn line_of_sight_maps_the_optical_axis_onto_the_eyes() {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let head = HeadPose { rotation: identity, roll: 0.0, eye_mid_mm: [120.0, -60.0, 500.0] };
        let z = head.to_camera([0.0, 0.0, 1.0]);
        let n = (120.0f32 * 120.0 + 60.0 * 60.0 + 500.0 * 500.0).sqrt();
        for (got, want) in z.iter().zip([120.0 / n, -60.0 / n, 500.0 / n]) {
            assert!((got - want).abs() < 1e-5, "{z:?}");
        }
        let back = head.to_head(z);
        assert!((back[2] - 1.0).abs() < 1e-5 && back[0].abs() < 1e-5, "{back:?}");
    }
}
