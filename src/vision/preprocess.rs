//! Frame -> model input tensors, sampled directly from YUY2.
//!
//! The full frame is never converted to RGB: only the 128x128 detector input
//! (letterboxed whole frame) or the landmarker input (rotated ROI) is
//! produced, by inverse-mapping each output pixel into the frame and
//! sampling YUY2 bilinearly. ~65k samples per landmarker call.

use super::frame::Frame;
use super::roi::Roi;

/// Preallocated input tensors (NHWC f32). Sizes come from the embedded models.
pub(super) struct Scratch {
    pub detector_input: Vec<f32>,   // 1x128x128x3, [-1, 1]
    pub landmarker_input: Vec<f32>, // 1xSxSx3, [0, 1]; S = 256 for the 478-point FaceLandmarker model (to verify)
}

/// 2x3 affine from tensor pixel to frame pixel; its inverse maps landmarks back.
#[derive(Copy, Clone, Debug)]
pub(super) struct Warp {
    pub m: [[f32; 3]; 2],
}

impl Warp {
    pub fn letterbox(frame_w: u32, frame_h: u32, size: u32) -> Self {
        todo!()
    }
    pub fn from_roi(roi: &Roi, size: u32) -> Self {
        todo!()
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        todo!()
    }
}

/// Fills `out` (size*size*3) by sampling `frame` through `warp`; out-of-frame pixels are black.
pub(super) fn warp_into(frame: &Frame<'_>, warp: &Warp, size: u32, range: (f32, f32), out: &mut [f32]) {
    // TODO: for ty in 0..size { for tx in 0..size { (fx, fy) = warp.apply(tx+0.5, ty+0.5);
    //   rgb = frame.rgb_at(fx, fy) (BT.601 limited-range YUV -> RGB); scale to range; write } }
    todo!()
}
