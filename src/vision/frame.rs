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
    stride: u32,
    format: PixelFormat,
}

impl<'a> Frame<'a> {
    /// Validates that `bytes` covers `height * stride` and that stride ≥ the
    /// format's minimum; invalid buffers are rejected here, not in preprocessing.
    pub fn new(bytes: &'a [u8], width: u32, height: u32, stride: u32, format: PixelFormat) -> Option<Self> {
        todo!()
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Bilinear RGB sample at a sub-pixel position (used by the crop warp).
    #[inline]
    pub(super) fn rgb_at(&self, x: f32, y: f32) -> [f32; 3] {
        todo!()
    }
}
