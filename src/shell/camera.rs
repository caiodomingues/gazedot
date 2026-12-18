//! Media Foundation capture, streaming at a negotiated native rate.
//!
//! The source reader runs in *asynchronous* mode (`MF_SOURCE_READER_ASYNC_CALLBACK`).
//! Exactly one `ReadSample` is pending while open: it is re-issued as soon as a
//! delivery is taken, so the reader never queues frames and every delivery is
//! the newest one. The callback posts the result to the control window.
//!
//! Format: `vision::CAPTURE` (YUY2 640x480), native frame rate = the lowest the
//! device offers that is >= `CameraDemand::Stream::fps`. Uncompressed avoids
//! MJPEG decode; a lower native rate reduces USB/driver work. Frames are
//! processed one in `process_every`; the rest are released without being locked.

use windows::Win32::Foundation::HWND;
use windows::Win32::Media::MediaFoundation::{IMF2DBuffer, IMFSample, IMFSourceReader};

use crate::policy::{CameraDemand, Mono};
use crate::vision::{CaptureSpec, Frame};

/// What the MF thread hands over. Moved through `PostMessageW` as a raw `Box`.
pub(crate) struct Delivery {
    status: windows::core::HRESULT,
    stream_flags: u32,
    sample: Option<IMFSample>,
    /// Device timestamp (100 ns) for the staleness check.
    timestamp: i64,
}

// SAFETY: IMFSample is free-threaded (MF objects are agile); ownership moves wholesale
// from the MF thread to the loop thread and is never shared.
unsafe impl Send for Delivery {}

#[derive(Debug, thiserror::Error)]
pub(super) enum CameraError {
    #[error("no matching camera")]
    NotFound,
    #[error("camera does not offer {0:?}")]
    FormatUnsupported(CaptureSpec),
    #[error("media foundation: {0}")]
    Mf(#[from] windows::core::Error),
}

enum State {
    Closed,
    Open {
        reader: IMFSourceReader,
        native_fps: u32,
        process_every: u8,
        /// Deliveries since open, for `process_every`.
        seq: u64,
    },
}

pub(super) struct Camera {
    notify: HWND,
    /// Chosen at construction from `MFEnumDeviceSources`; stable identity for the fingerprint.
    device: Option<DeviceInfo>,
    state: State,
}

struct DeviceInfo {
    symbolic_link: String,
    friendly_name: String,
    /// Native YUY2 640x480 rates the device lists, ascending.
    native_rates: Vec<u32>,
}

impl Camera {
    /// Enumerates devices but does not open one: the LED stays off until the core wants frames.
    pub fn new(notify: HWND, name_filter: Option<&str>) -> Self {
        todo!()
    }

    /// (symbolic link, capture spec) for `CalibrationFingerprint`. "none" if no device.
    pub fn identity(&self) -> (String, CaptureSpec) {
        todo!()
    }

    /// Make the device match `demand`, then request a frame if one is due.
    ///   Off                 => release reader (device closes, LED off).
    ///   Stream{fps, ..}     => open if closed (MFCreateDeviceSource + MFCreateSourceReaderFromMediaSource
    ///                          with MF_SOURCE_READER_ASYNC_CALLBACK = our callback,
    ///                          MF_READWRITE_DISABLE_CONVERTERS = TRUE so no hidden colour converter runs)
    ///                          and issue the first ReadSample;
    ///                          if the lowest native rate >= fps differs from current, SetCurrentMediaType
    ///                          (open and SetCurrentMediaType block the loop for 100s of ms: tolerated, see Tradeoffs).
    ///   Idempotent: an unchanged demand does nothing.
    pub fn reconcile(&mut self, demand: &CameraDemand) -> Result<(), CameraError> {
        todo!()
    }

    /// Accept a delivery and immediately re-issue `ReadSample`. `Ok(None)` for
    /// stream ticks, frames skipped by `process_every`, and samples without a buffer.
    pub fn take(&mut self, d: Delivery) -> Result<Option<LockedFrame>, CameraError> {
        // TODO: if status failed or stream_flags & MF_SOURCE_READERF_ERROR => Err (device unplugged / in use);
        //   ConvertToContiguousBuffer -> cast IMF2DBuffer -> Lock2D -> LockedFrame
        todo!()
    }
}

/// A locked sample buffer. `frame()` borrows it; `Drop` unlocks.
pub(super) struct LockedFrame {
    buffer: IMF2DBuffer,
    _sample: IMFSample,
    scan0: *const u8,
    pitch: i32,
    spec: CaptureSpec,
}

impl LockedFrame {
    pub fn frame(&self) -> Frame<'_> {
        // TODO: Frame::new(slice::from_raw_parts(scan0, pitch * height), w, h, pitch, spec.format)
        //   (bottom-up buffers have negative pitch: YUY2 from UVC is top-down; assert pitch > 0)
        todo!()
    }
}

impl Drop for LockedFrame {
    fn drop(&mut self) {
        // TODO: unsafe { self.buffer.Unlock2D() }
    }
}

/// `IMFSourceReaderCallback` implementation (windows-core `#[implement]`).
/// `OnReadSample`: Box a `Delivery`, `PostMessageW(notify, WM_APP_FRAME, 0, ptr)`;
/// if posting fails (window gone during shutdown) reclaim and drop the box.
/// No other work on this thread, by design.
struct ReaderCallback {
    notify: HWND,
}
