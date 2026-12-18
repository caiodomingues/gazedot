//! Landmarks -> head rotation and 3D eye position (camera frame, mm).
//!
//! Rotation: weighted Procrustes (Kabsch) between ~30 rigid landmarks
//! (forehead, nose bridge, cheekbones; no lips/jaw/eyelids, which move) and
//! the same indices of MediaPipe's canonical face model.
//! Translation: iris diameter is anatomically ~11.7 mm (low variance across
//! adults), so depth z = f_px * 11.7 / iris_px; x, y back-projected from the
//! eye midpoint with the same z. This is what lets the gaze model handle head
//! translation geometrically.

use crate::gaze::HeadPose;

use super::nets::Landmarks;

/// Pinhole intrinsics. Without a checkerboard calibration we derive them
/// from the C920's nominal horizontal FOV at the capture resolution; errors
/// here become a scale error in z that the per-user ridge fit absorbs
/// (the user's distance is roughly constant between calibration and use).
pub(super) struct Intrinsics {
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
}

impl Intrinsics {
    /// C920 at 640x480 (4:3 crop): horizontal FOV ≈ 62° (to verify).
    pub fn nominal(width: u32, height: u32, hfov_deg: f32) -> Self {
        todo!()
    }
}

const IRIS_DIAMETER_MM: f32 = 11.7;

/// Canonical-model coordinates of the rigid subset, from MediaPipe's
/// `canonical_face_model.obj` (Apache-2.0). Indices and positions in one table
/// so they cannot drift apart.
static RIGID: &[(u16, [f32; 3])] = &[
    // (landmark index, canonical xyz in cm) ... ~30 entries, filled at implementation time
];

pub(super) fn estimate(lm: &Landmarks, k: &Intrinsics) -> HeadPose {
    // TODO:
    //   1. Kabsch between lm.points[RIGID idx] (x,y px, z px-scale) and RIGID xyz -> R
    //   2. yaw/pitch/roll from R (camera-frame convention documented on gaze::HeadPose)
    //   3. iris_px = mean over eyes of iris diameter in px; z = k.fx * IRIS_DIAMETER_MM / iris_px
    //   4. eye midpoint px -> (x, y) mm via (u - cx) * z / fx, (v - cy) * z / fy
    todo!()
}
