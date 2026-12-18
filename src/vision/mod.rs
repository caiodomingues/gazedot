//! One camera frame in, one `gaze::Observation` out.
//!
//! Owns: the two ONNX models, the ROI tracker (detector only when tracking is
//! lost), preprocessing straight from YUY2, and head pose / eye depth
//! estimation. Callers see one method, `observe`; which model ran, crop
//! geometry and tensor layout never leave this module.
//!
//! Runs on the owner (loop) thread. Budget per call: ~2-4 ms when tracking
//! (landmarker only), ~4-7 ms when reacquiring (detector + landmarker), to be
//! measured by `--stats` (see RATIONALE.md, "CPU budget validation").

mod frame;
mod head_pose;
mod nets;
mod preprocess;
mod roi;

use std::time::Duration;

pub use frame::{Frame, PixelFormat};

use crate::gaze::{EyeObservation, FaceObservation, Observation, Px2};

/// Capture format the shell must negotiate. Derived here because only vision
/// knows what it can preprocess; the shell asks instead of choosing.
pub const CAPTURE: CaptureSpec = CaptureSpec { width: 640, height: 480, format: PixelFormat::Yuy2 };

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CaptureSpec {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

pub struct Vision {
    nets: nets::Nets,
    roi: roi::RoiTracker,
    intrinsics: head_pose::Intrinsics,
    /// Reused input tensors; `observe` does not allocate after the first call.
    scratch: preprocess::Scratch,
    /// SHA-256 (hex) of the landmark model; part of `CalibrationFingerprint`.
    landmark_model_sha256: String,
}

/// Below this presence probability the landmarks are not a face.
const MIN_PRESENCE: f32 = 0.5;

/// C920 horizontal field of view in its 4:3 modes, degrees. Only scales depth
/// (see `head_pose::Intrinsics`).
const CAMERA_HFOV_DEG: f32 = 64.0;

impl Vision {
    /// Builds both ONNX Runtime sessions from the embedded models.
    pub fn load() -> anyhow::Result<Self> {
        let (nets, landmark_model_sha256) = nets::Nets::load()?;
        Ok(Vision {
            nets,
            roi: roi::RoiTracker::new(),
            intrinsics: head_pose::Intrinsics::nominal(CAPTURE.width, CAPTURE.height, CAMERA_HFOV_DEG),
            scratch: preprocess::Scratch::new(),
            landmark_model_sha256,
        })
    }

    pub fn landmark_model_sha256(&self) -> &str {
        &self.landmark_model_sha256
    }

    /// `since_last` is the gap since the previous processed frame; beyond
    /// 400 ms the previous ROI is not trusted and the detector runs.
    pub fn observe(&mut self, frame: &Frame<'_>, since_last: Duration) -> Observation {
        match self.try_observe(frame, since_last) {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(%e, "vision failed on a frame");
                self.roi.lose();
                Observation::NoFace
            }
        }
    }

    fn try_observe(&mut self, frame: &Frame<'_>, since_last: Duration) -> anyhow::Result<Observation> {
        let roi = match self.roi.current(since_last) {
            Some(r) => r,
            None => match self.nets.detect(&mut self.scratch, frame)? {
                Some(det) => roi::Roi::from_detection(&det),
                None => {
                    self.roi.lose();
                    return Ok(Observation::NoFace);
                }
            },
        };
        let lm = self.nets.landmarks(&mut self.scratch, frame, &roi)?;
        if lm.score < MIN_PRESENCE {
            self.roi.lose();
            return Ok(Observation::NoFace);
        }
        self.roi.update_from(&lm);
        let head = head_pose::estimate(&lm, &self.intrinsics);
        let p = &lm.points[..];
        Ok(Observation::Face(FaceObservation {
            eyes: [
                eye(p, nets::lm::RIGHT_EYE_OUTER, nets::lm::RIGHT_EYE_INNER, nets::lm::RIGHT_EYE_UPPER, nets::lm::RIGHT_EYE_LOWER, nets::lm::RIGHT_IRIS),
                eye(p, nets::lm::LEFT_EYE_OUTER, nets::lm::LEFT_EYE_INNER, nets::lm::LEFT_EYE_UPPER, nets::lm::LEFT_EYE_LOWER, nets::lm::LEFT_IRIS),
            ],
            head,
            score: lm.score,
        }))
    }
}

fn eye(p: &[[f32; 3]], outer: usize, inner: usize, upper: usize, lower: usize, iris: [usize; 5]) -> EyeObservation {
    let px = |i: usize| Px2 { x: p[i][0], y: p[i][1] };
    let dist = |a: usize, b: usize| ((p[a][0] - p[b][0]).powi(2) + (p[a][1] - p[b][1]).powi(2)).sqrt();
    EyeObservation {
        iris_center: px(iris[0]),
        iris_diameter_px: head_pose::iris_diameter_px(p, iris),
        inner_corner: px(inner),
        outer_corner: px(outer),
        upper_lid: px(upper),
        lower_lid: px(lower),
        openness: dist(upper, lower) / dist(outer, inner).max(1.0),
    }
}
