//! MediaPipe-style ROI tracking: the detector runs only when there is no
//! trusted ROI; otherwise the crop is derived from the previous frame's landmarks.

use std::time::Duration;

use super::nets::{Detection, Landmarks};

/// A rotated square in full-frame px.
#[derive(Copy, Clone, Debug)]
pub(super) struct Roi {
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    /// Rotation that makes the eye line horizontal, radians.
    pub angle: f32,
}

impl Roi {
    /// Detection box scaled 1.5x, rotation from the two eye keypoints.
    pub fn from_detection(d: &Detection) -> Self {
        todo!()
    }
}

pub(super) struct RoiTracker {
    last: Option<Roi>,
}

/// Beyond this gap the previous ROI is not trusted.
const MAX_REUSE_GAP: Duration = Duration::from_millis(400);

impl RoiTracker {
    pub fn new() -> Self {
        Self { last: None }
    }

    pub fn current(&self, since_last: Duration) -> Option<Roi> {
        if since_last > MAX_REUSE_GAP { None } else { self.last }
    }

    /// Next crop from this frame's landmarks.
    pub fn update_from(&mut self, lm: &Landmarks) {
        // TODO: bounding box of all 478 points; centre; size = 1.5 * max side;
        //   angle from landmark 33 (right eye outer) -> 263 (left eye outer).
        //   Light smoothing of size/angle only (not centre) to stop crop jitter feeding landmark jitter.
        todo!()
    }

    pub fn lose(&mut self) {
        self.last = None;
    }
}
