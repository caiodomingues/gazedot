//! Frame -> model input tensors, sampled directly from YUY2.
//!
//! The full frame is never converted to RGB: only the 128x128 detector input
//! (letterboxed whole frame) or the 256x256 landmarker input (rotated ROI) is
//! produced, by inverse-mapping each output pixel into the frame.

use super::frame::Frame;
use super::roi::Roi;

pub(super) const DETECTOR_SIZE: u32 = 128;
pub(super) const LANDMARKER_SIZE: u32 = 256;

/// Preallocated input tensors (NHWC f32).
pub(super) struct Scratch {
    /// 1x128x128x3 in [-1, 1].
    pub detector_input: Vec<f32>,
    /// 1x256x256x3 in [0, 1].
    pub landmarker_input: Vec<f32>,
}

impl Scratch {
    pub fn new() -> Self {
        let n = |s: u32| (s * s * 3) as usize;
        Scratch { detector_input: vec![0.0; n(DETECTOR_SIZE)], landmarker_input: vec![0.0; n(LANDMARKER_SIZE)] }
    }
}

/// 2x3 affine from tensor pixel to frame pixel.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Warp {
    pub m: [[f32; 3]; 2],
}

impl Warp {
    /// Whole frame scaled to fit `size` with its aspect kept, centred (padding black).
    pub fn letterbox(frame_w: u32, frame_h: u32, size: u32) -> Self {
        let scale = frame_w.max(frame_h) as f32 / size as f32;
        let ox = (frame_w as f32 - size as f32 * scale) / 2.0;
        let oy = (frame_h as f32 - size as f32 * scale) / 2.0;
        Warp { m: [[scale, 0.0, ox], [0.0, scale, oy]] }
    }

    /// The ROI's rotated square spread over a `size` x `size` tensor. Tensor +x
    /// runs along the ROI's angle, so the eye line is horizontal in the crop.
    pub fn from_roi(roi: &Roi, size: u32) -> Self {
        let s = roi.size / size as f32;
        let (sin, cos) = roi.angle.sin_cos();
        let half = size as f32 / 2.0;
        // frame = c + R * (t - half) * s
        let (a, b, c, d) = (cos * s, -sin * s, sin * s, cos * s);
        Warp { m: [[a, b, roi.cx - a * half - b * half], [c, d, roi.cy - c * half - d * half]] }
    }

    #[inline]
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let m = &self.m;
        (m[0][0] * x + m[0][1] * y + m[0][2], m[1][0] * x + m[1][1] * y + m[1][2])
    }

    /// Scale from tensor px to frame px (uniform for both warps).
    pub fn scale(&self) -> f32 {
        (self.m[0][0] * self.m[0][0] + self.m[1][0] * self.m[1][0]).sqrt()
    }
}

/// Fills `out` (size*size*3) by sampling `frame` through `warp`; out-of-frame
/// pixels are black. `range` maps 0..=1 RGB onto the model's input range.
pub(super) fn warp_into(frame: &Frame<'_>, warp: &Warp, size: u32, range: (f32, f32), out: &mut [f32]) {
    let (lo, hi) = range;
    let span = hi - lo;
    let (w, h) = (frame.width() as f32, frame.height() as f32);
    let mut i = 0;
    for ty in 0..size {
        let (mut fx, mut fy) = warp.apply(0.5, ty as f32 + 0.5);
        let (dx, dy) = (warp.m[0][0], warp.m[1][0]);
        for _ in 0..size {
            let rgb = if fx >= 0.0 && fy >= 0.0 && fx < w && fy < h { frame.rgb_at(fx - 0.5, fy - 0.5) } else { [0.0; 3] };
            out[i] = lo + rgb[0] * span;
            out[i + 1] = lo + rgb[1] * span;
            out[i + 2] = lo + rgb[2] * span;
            i += 3;
            fx += dx;
            fy += dy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_centres_a_wide_frame() {
        let w = Warp::letterbox(640, 480, 128);
        assert_eq!(w.apply(0.0, 0.0), (0.0, -80.0));
        assert_eq!(w.apply(128.0, 128.0), (640.0, 560.0));
    }

    #[test]
    fn roi_warp_maps_centre_and_axis() {
        let roi = Roi { cx: 300.0, cy: 200.0, size: 100.0, angle: std::f32::consts::FRAC_PI_2 };
        let w = Warp::from_roi(&roi, 256);
        let (x, y) = w.apply(128.0, 128.0);
        assert!((x - 300.0).abs() < 1e-3 && (y - 200.0).abs() < 1e-3);
        // Tensor +x points along the ROI angle (down the frame here).
        let (x, y) = w.apply(256.0, 128.0);
        assert!((x - 300.0).abs() < 1e-3 && (y - 250.0).abs() < 1e-3);
        assert!((w.scale() - 100.0 / 256.0).abs() < 1e-6);
    }
}
