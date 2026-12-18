//! The two ONNX Runtime sessions. Private to `vision`.
//!
//! Session options are budget-critical (each default below costs CPU or RAM
//! all day if left on):
//! - intra_op_num_threads = 1, inter_op_num_threads = 1: the models are tiny;
//!   a thread pool would cost more in wake-ups than it saves.
//! - `session.intra_op.allow_spinning = "0"` and `session.inter_op.allow_spinning = "0"`:
//!   ORT's default spin-wait burns a core between calls at idle.
//! - `enable_cpu_mem_arena(false)`, memory pattern off: the arena grows to the
//!   high-water mark and never shrinks; inputs are fixed-size anyway.
//! - graph optimization level `All`.

use super::frame::Frame;
use super::preprocess::Scratch;
use super::roi::Roi;

/// BlazeFace short-range output after NMS: the best face only.
pub(super) struct Detection {
    pub score: f32,
    /// Box in full-frame px.
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    /// Right-eye and left-eye keypoints, full-frame px; give the ROI its roll.
    pub right_eye: [f32; 2],
    pub left_eye: [f32; 2],
}

/// Landmarker output mapped back to full-frame px.
pub(super) struct Landmarks {
    /// 478 points (468 mesh + 10 iris), x/y in px, z in px-scale relative depth.
    pub points: Box<[[f32; 3]; 478]>,
    pub score: f32,
}

pub(super) struct Nets {
    detector: ort::session::Session,
    landmarker: ort::session::Session,
}

pub(super) const DETECTOR_FILE: &str = "face_detection_short_range.onnx";
pub(super) const LANDMARKER_FILE: &str = "face_landmarks_detector.onnx";

impl Nets {
    /// Also returns the landmarker's SHA-256. Input/output shapes are checked
    /// against what `preprocess` and `detect`/`landmarks` assume, so a wrong
    /// model file fails here, not as garbage landmarks.
    pub fn load(dir: &std::path::Path) -> anyhow::Result<(Self, String)> {
        // TODO: read both files; sha256 of the landmarker bytes;
        //   Session::builder()?.with_intra_threads(1)?.with_inter_threads(1)?
        //   .with_config_entry("session.intra_op.allow_spinning", "0")? (same for inter_op)
        //   .with_memory_pattern(false)? ; CPU EP with arena disabled; commit_from_memory(bytes)
        todo!()
    }

    /// Whole frame letterboxed to 128x128; anchors decoded, weighted NMS, best face.
    pub fn detect(&mut self, scratch: &mut Scratch, frame: &Frame<'_>) -> Option<Detection> {
        todo!()
    }

    /// Rotated ROI warped to the landmarker input; outputs mapped back through the inverse warp.
    pub fn landmarks(&mut self, scratch: &mut Scratch, frame: &Frame<'_>, roi: &Roi) -> Landmarks {
        todo!()
    }
}
