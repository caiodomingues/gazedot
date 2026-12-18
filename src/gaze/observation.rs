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
    /// face) and z (into the head) axes in camera coordinates: `R * v_head = v_cam`.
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
        let r = &self.rotation;
        [
            r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
            r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
            r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
        ]
    }

    /// Rotates a camera-frame direction into the head frame (Rᵀ).
    pub fn to_head(&self, v: [f32; 3]) -> [f32; 3] {
        let r = &self.rotation;
        [
            r[0][0] * v[0] + r[1][0] * v[1] + r[2][0] * v[2],
            r[0][1] * v[0] + r[1][1] * v[1] + r[2][1] * v[2],
            r[0][2] * v[0] + r[1][2] * v[1] + r[2][2] * v[2],
        ]
    }
}
