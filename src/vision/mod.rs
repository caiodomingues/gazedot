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

use crate::gaze::Observation;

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
    /// SHA-256 (hex) of the landmark model file; part of `CalibrationFingerprint`.
    landmark_model_sha256: String,
}

impl Vision {
    /// Loads both models from `models_dir` (fetched by `scripts/fetch-models.ps1`,
    /// which pins their SHA-256). Fails with the missing path named, so a first
    /// run without models says what to do instead of crashing later.
    pub fn load(models_dir: &std::path::Path) -> anyhow::Result<Self> {
        todo!()
    }

    pub fn landmark_model_sha256(&self) -> &str {
        &self.landmark_model_sha256
    }

    /// `since_last` is the gap since the previous processed frame. Beyond
    /// 400 ms the previous ROI is not trusted (head may have moved more than
    /// the 1.5x ROI margin), so the detector runs. At 5 fps (200 ms) the ROI is reused.
    pub fn observe(&mut self, frame: &Frame<'_>, since_last: Duration) -> Observation {
        // TODO:
        //   let roi = match self.roi.current(since_last) {
        //       Some(r) => r,
        //       None => match self.nets.detect(&mut self.scratch, frame) {   // BlazeFace short-range, 128x128 letterbox
        //           Some(det) => roi::Roi::from_detection(&det),
        //           None => { self.roi.lose(); return Observation::NoFace }
        //       }
        //   };
        //   let lm = self.nets.landmarks(&mut self.scratch, frame, &roi);    // 478 pts in full-frame px + presence score
        //   if lm.score < 0.5 { self.roi.lose(); return Observation::NoFace }
        //   self.roi.update_from(&lm);                                       // next frame's crop, MediaPipe-style
        //   let head = head_pose::estimate(&lm, &self.intrinsics);
        //   Observation::Face(FaceObservation { eyes: eye_subset(&lm), head, score: lm.score })
        todo!()
    }
}
