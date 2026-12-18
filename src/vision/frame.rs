//! A borrowed view of one camera frame. The bytes belong to a locked Media
//! Foundation buffer owned by the shell; the borrow ends before the buffer is
//! unlocked, so frames are never copied and never outlive their sample.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// 4:2:2 packed Y0 U Y1 V. Chosen over MJPEG: no decode cost, and the C920
    /// offers it at 640x480@30 within USB 2.0 bandwidth.
    Yuy2,
}

pub struct Frame<'a> {
    bytes: &'a [u8],
    width: u32,
    height: u32,
    /// Bytes per row; may exceed width*2 (`IMF2DBuffer::Lock2D` pitch).
    stride: usize,
    format: PixelFormat,
}

impl<'a> Frame<'a> {
    /// Validates that `bytes` covers every row and that stride ≥ the format's
    /// minimum; invalid buffers are rejected here, not in preprocessing.
    pub fn new(bytes: &'a [u8], width: u32, height: u32, stride: usize, format: PixelFormat) -> Option<Self> {
        let row = match format {
            PixelFormat::Yuy2 => width as usize * 2,
        };
        let needed = stride.checked_mul(height.checked_sub(1)? as usize)?.checked_add(row)?;
        (width % 2 == 0 && stride >= row && bytes.len() >= needed).then_some(Frame { bytes, width, height, stride, format })
    }

    /// Mean luma over a sparse grid, 16..=235 for limited-range video; ~16
    /// means the lens is covered or the scene is dark.
    pub fn mean_luma(&self) -> f32 {
        let (mut sum, mut n) = (0u32, 0u32);
        for y in (0..self.height as i32).step_by(8) {
            for x in (0..self.width as i32).step_by(8) {
                sum += u32::from(self.luma(x, y));
                n += 1;
            }
        }
        sum as f32 / n.max(1) as f32
    }

    /// Luma at an integer pixel (clamped to the frame).
    #[inline]
    pub(super) fn luma(&self, x: i32, y: i32) -> u8 {
        let x = x.clamp(0, self.width as i32 - 1) as usize;
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        match self.format {
            PixelFormat::Yuy2 => self.bytes[y * self.stride + x * 2],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Bilinear RGB sample at a sub-pixel position (used by the crop warp).
    /// Values in 0..=1. Chroma is shared by pixel pairs, so it is sampled at
    /// the nearest pair while luma is interpolated.
    #[inline]
    pub(super) fn rgb_at(&self, x: f32, y: f32) -> [f32; 3] {
        let x0 = x.floor();
        let y0 = y.floor();
        let (fx, fy) = (x - x0, y - y0);
        let (xi, yi) = (x0 as i32, y0 as i32);
        let l = |dx: i32, dy: i32| f32::from(self.luma(xi + dx, yi + dy));
        let luma = (l(0, 0) * (1.0 - fx) + l(1, 0) * fx) * (1.0 - fy) + (l(0, 1) * (1.0 - fx) + l(1, 1) * fx) * fy;
        let (u, v) = self.chroma(x.round() as i32, y.round() as i32);
        yuv_to_rgb(luma, u, v)
    }

    #[inline]
    fn chroma(&self, x: i32, y: i32) -> (f32, f32) {
        let x = x.clamp(0, self.width as i32 - 1) as usize & !1;
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        match self.format {
            PixelFormat::Yuy2 => {
                let i = y * self.stride + x * 2;
                (f32::from(self.bytes[i + 1]), f32::from(self.bytes[i + 3]))
            }
        }
    }
}

/// BT.601 limited range (what UVC webcams emit) to RGB in 0..=1.
#[inline]
fn yuv_to_rgb(y: f32, u: f32, v: f32) -> [f32; 3] {
    let c = (y - 16.0) * 1.164;
    let d = u - 128.0;
    let e = v - 128.0;
    let n = |x: f32| (x / 255.0).clamp(0.0, 1.0);
    [n(c + 1.596 * e), n(c - 0.392 * d - 0.813 * e), n(c + 2.017 * d)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_buffers() {
        let b = vec![0u8; 4 * 2 * 2];
        assert!(Frame::new(&b, 4, 2, 8, PixelFormat::Yuy2).is_some());
        assert!(Frame::new(&b[..15], 4, 2, 8, PixelFormat::Yuy2).is_none());
        assert!(Frame::new(&b, 4, 2, 6, PixelFormat::Yuy2).is_none());
    }

    #[test]
    fn grey_stays_grey() {
        let b = [128u8, 128, 128, 128];
        let f = Frame::new(&b, 2, 1, 4, PixelFormat::Yuy2).unwrap();
        let [r, g, bl] = f.rgb_at(0.5, 0.0);
        assert!((r - g).abs() < 0.01 && (g - bl).abs() < 0.01);
    }
}
