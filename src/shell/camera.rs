//! Media Foundation capture, streaming at a negotiated native rate.
//!
//! The source reader runs in asynchronous mode (`MF_SOURCE_READER_ASYNC_CALLBACK`).
//! Exactly one `ReadSample` is pending while open: it is re-issued as soon as a
//! delivery is taken, so the reader never queues frames and every delivery is
//! the newest one. The callback only posts the result to the control window.
//!
//! Format: `vision::CAPTURE` (YUY2 640x480) at the lowest native rate >= the
//! demanded fps, with converters disabled so no hidden decode or colour
//! conversion runs. Frames are processed one in `process_every`; the rest are
//! released without being locked.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{GUID, HRESULT, PWSTR, implement};

use crate::policy::CameraDemand;
use crate::vision::{CAPTURE, CaptureSpec, Frame, PixelFormat};

use super::control::WM_APP_FRAME;

/// What the MF thread hands over, moved through `PostMessageW` as a raw `Box`.
pub(crate) struct Delivery {
    status: HRESULT,
    stream_flags: u32,
    sample: Option<IMFSample>,
}

// SAFETY: Media Foundation samples are free-threaded; ownership moves wholesale
// from the MF work-queue thread to the loop thread and is never shared.
unsafe impl Send for Delivery {}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CameraError {
    #[error("no camera found")]
    NotFound,
    #[error("camera does not offer {0:?}")]
    FormatUnsupported(CaptureSpec),
    #[error("camera stream error (unplugged or taken by another app)")]
    StreamError,
    #[error("media foundation: {0}")]
    Mf(#[from] windows::core::Error),
}

struct NativeMode {
    media_type: IMFMediaType,
    /// Frames per second, rounded down (7.5 fps reads as 7).
    fps: u32,
}

enum State {
    Closed,
    Open {
        source: IMFMediaSource,
        reader: IMFSourceReader,
        modes: Vec<NativeMode>,
        /// Index into `modes` currently set.
        mode: usize,
        process_every: u8,
        /// Deliveries since open, for `process_every`.
        seq: u64,
    },
}

pub(crate) struct Camera {
    notify: HWND,
    device: Option<DeviceInfo>,
    state: State,
}

pub(crate) struct DeviceInfo {
    pub friendly_name: String,
    symbolic_link: String,
}

impl DeviceInfo {
    /// USB `vid:pid` parsed from the symbolic link plus the friendly name.
    /// Unlike the symbolic link it survives moving the camera to another port.
    pub fn identity(&self) -> String {
        let link = self.symbolic_link.to_ascii_lowercase();
        let field = |key: &str| link.split(key).nth(1).map(|s| s.chars().take(4).collect::<String>());
        match (field("vid_"), field("pid_")) {
            (Some(v), Some(p)) => format!("{v}:{p} {}", self.friendly_name),
            _ => self.friendly_name.clone(),
        }
    }
}

impl Camera {
    /// Enumerates devices but does not open one: the LED stays off until frames are wanted.
    /// MF must already be started on this thread's apartment.
    pub fn new(notify: HWND, name_filter: Option<&str>) -> Self {
        let device = match find_device(name_filter) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(%e, "camera enumeration failed");
                None
            }
        };
        Camera { notify, device, state: State::Closed }
    }

    pub fn device(&self) -> Option<&DeviceInfo> {
        self.device.as_ref()
    }

    /// Native rate currently streaming, if open.
    pub fn native_fps(&self) -> Option<u32> {
        match &self.state {
            State::Open { modes, mode, .. } => Some(modes[*mode].fps),
            State::Closed => None,
        }
    }

    /// Make the device match `demand`. Idempotent: an unchanged demand does nothing.
    /// Opening and changing the native rate block for up to a few hundred ms.
    pub fn reconcile(&mut self, demand: &CameraDemand) -> Result<(), CameraError> {
        match *demand {
            CameraDemand::Off => {
                self.close();
                Ok(())
            }
            CameraDemand::Stream { fps, process_every } => {
                if matches!(self.state, State::Closed) {
                    self.open()?;
                }
                let State::Open { reader, modes, mode, process_every: pe, .. } = &mut self.state else {
                    unreachable!("opened above")
                };
                *pe = process_every.max(1);
                let want = pick_mode(modes, fps);
                if want != *mode {
                    // SAFETY: COM calls on a live reader owned by this thread.
                    let switched = unsafe {
                        reader.SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &modes[want].media_type)
                    };
                    match switched {
                        Ok(()) => *mode = want,
                        Err(e) => {
                            // Some drivers refuse a type change mid-stream; reopening applies it.
                            tracing::debug!(%e, "native rate change refused mid-stream; reopening");
                            self.close();
                            self.open()?;
                            if let State::Open { reader, modes, mode, process_every: pe, .. } = &mut self.state {
                                *pe = process_every.max(1);
                                unsafe {
                                    reader.SetCurrentMediaType(
                                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                                        None,
                                        &modes[want].media_type,
                                    )?
                                };
                                *mode = want;
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }

    /// Accept a delivery and immediately re-issue `ReadSample`. `Ok(None)` for
    /// stream ticks, frames skipped by `process_every`, and deliveries that
    /// arrive after the camera was closed.
    pub fn take(&mut self, d: Delivery) -> Result<Option<LockedFrame>, CameraError> {
        let State::Open { reader, process_every, seq, .. } = &mut self.state else {
            return Ok(None);
        };
        if d.status.is_err() || d.stream_flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
            self.close();
            return Err(CameraError::StreamError);
        }
        // SAFETY: async reader; a new request while none is pending.
        unsafe { reader.ReadSample(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0, None, None, None, None)? };
        let Some(sample) = d.sample else { return Ok(None) };
        *seq += 1;
        if *seq % u64::from(*process_every) != 0 {
            return Ok(None);
        }
        LockedFrame::lock(sample).map(Some)
    }

    fn open(&mut self) -> Result<(), CameraError> {
        let device = self.device.as_ref().ok_or(CameraError::NotFound)?;
        // SAFETY: plain COM/MF calls; every out-pointer is a local.
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or(CameraError::NotFound)?;
            attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
            let link: Vec<u16> = device.symbolic_link.encode_utf16().chain(Some(0)).collect();
            attrs.SetString(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, windows::core::PCWSTR(link.as_ptr()))?;
            let source = MFCreateDeviceSource(&attrs)?;

            let mut rattrs = None;
            MFCreateAttributes(&mut rattrs, 2)?;
            let rattrs = rattrs.ok_or(CameraError::NotFound)?;
            let callback: IMFSourceReaderCallback = ReaderCallback { notify: self.notify.0 as isize }.into();
            rattrs.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)?;
            rattrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &rattrs)?;

            let modes = native_modes(&reader)?;
            if modes.is_empty() {
                return Err(CameraError::FormatUnsupported(CAPTURE));
            }
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let mode = modes.len() - 1;
            reader.SetCurrentMediaType(stream, None, &modes[mode].media_type)?;
            reader.ReadSample(stream, 0, None, None, None, None)?;
            self.state = State::Open { source, reader, modes, mode, process_every: 1, seq: 0 };
        }
        Ok(())
    }

    fn close(&mut self) {
        if let State::Open { source, reader, .. } = std::mem::replace(&mut self.state, State::Closed) {
            drop(reader);
            // Shutting the source down releases the device (LED off) now rather than at final release.
            unsafe {
                let _ = source.Shutdown();
            }
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.close();
    }
}

/// Lowest native rate >= `fps`, else the fastest. `modes` is sorted ascending by fps.
fn pick_mode(modes: &[NativeMode], fps: u32) -> usize {
    modes.iter().position(|m| m.fps >= fps).unwrap_or(modes.len() - 1)
}

/// YUY2 640x480 native types, one per distinct rate, ascending.
unsafe fn native_modes(reader: &IMFSourceReader) -> Result<Vec<NativeMode>, CameraError> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut modes: Vec<NativeMode> = Vec::new();
    for i in 0.. {
        let Ok(t) = (unsafe { reader.GetNativeMediaType(stream, i) }) else { break };
        let (subtype, size, rate) = unsafe { (t.GetGUID(&MF_MT_SUBTYPE), t.GetUINT64(&MF_MT_FRAME_SIZE), t.GetUINT64(&MF_MT_FRAME_RATE)) };
        let (Ok(subtype), Ok(size), Ok(rate)) = (subtype, size, rate) else { continue };
        let (w, h) = ((size >> 32) as u32, size as u32);
        let (num, den) = ((rate >> 32) as u32, (rate as u32).max(1));
        if subtype != MFVideoFormat_YUY2 || w != CAPTURE.width || h != CAPTURE.height {
            continue;
        }
        let fps = num / den;
        if fps > 0 && !modes.iter().any(|m| m.fps == fps) {
            modes.push(NativeMode { media_type: t, fps });
        }
    }
    modes.sort_by_key(|m| m.fps);
    Ok(modes)
}

fn find_device(name_filter: Option<&str>) -> windows::core::Result<Option<DeviceInfo>> {
    // SAFETY: MFEnumDeviceSources allocates the array with CoTaskMemAlloc; each
    // element is moved out before the array is freed.
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let Some(attrs) = attrs else { return Ok(None) };
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut array, &mut count)?;
        let mut devices = Vec::new();
        for i in 0..count as usize {
            if let Some(a) = (*array.add(i)).take() {
                devices.push(DeviceInfo {
                    friendly_name: allocated_string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_default(),
                    symbolic_link: allocated_string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                        .unwrap_or_default(),
                });
            }
        }
        CoTaskMemFree(Some(array as *const _));
        Ok(match name_filter {
            Some(f) => {
                let f = f.to_lowercase();
                devices.into_iter().find(|d| d.friendly_name.to_lowercase().contains(&f))
            }
            None => devices.into_iter().next(),
        })
    }
}

unsafe fn allocated_string(a: &IMFActivate, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    unsafe {
        a.GetAllocatedString(key, &mut p, &mut len).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// A locked sample buffer. `frame()` borrows it; `Drop` unlocks.
pub(crate) struct LockedFrame {
    buffer: IMFMediaBuffer,
    two_d: Option<IMF2DBuffer>,
    _sample: IMFSample,
    scan0: *const u8,
    pitch: usize,
}

impl LockedFrame {
    fn lock(sample: IMFSample) -> Result<Self, CameraError> {
        // SAFETY: the buffer stays locked (and alive, via `buffer`) until Drop.
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let row = CAPTURE.width as usize * 2;
            if let Ok(two_d) = windows::core::Interface::cast::<IMF2DBuffer>(&buffer) {
                let mut scan0 = std::ptr::null_mut();
                let mut pitch = 0i32;
                two_d.Lock2D(&mut scan0, &mut pitch)?;
                if pitch < row as i32 {
                    two_d.Unlock2D()?;
                    return Err(CameraError::FormatUnsupported(CAPTURE));
                }
                return Ok(LockedFrame { buffer, two_d: Some(two_d), _sample: sample, scan0, pitch: pitch as usize });
            }
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len))?;
            if (len as usize) < row * CAPTURE.height as usize {
                buffer.Unlock()?;
                return Err(CameraError::FormatUnsupported(CAPTURE));
            }
            Ok(LockedFrame { buffer, two_d: None, _sample: sample, scan0: ptr, pitch: row })
        }
    }

    pub fn frame(&self) -> Frame<'_> {
        let len = self.pitch * (CAPTURE.height as usize - 1) + CAPTURE.width as usize * 2;
        // SAFETY: the locked region covers `len` bytes (checked in `lock`) and outlives the borrow.
        let data = unsafe { std::slice::from_raw_parts(self.scan0, len) };
        Frame::new(data, CAPTURE.width, CAPTURE.height, self.pitch, PixelFormat::Yuy2)
            .expect("lock validated the buffer size")
    }
}

impl Drop for LockedFrame {
    fn drop(&mut self) {
        unsafe {
            let _ = match &self.two_d {
                Some(t) => t.Unlock2D(),
                None => self.buffer.Unlock(),
            };
        }
    }
}

#[implement(IMFSourceReaderCallback)]
struct ReaderCallback {
    /// HWND as an integer: the callback object must be Send for MF's work queue.
    notify: isize,
}

impl IMFSourceReaderCallback_Impl for ReaderCallback_Impl {
    fn OnReadSample(
        &self,
        hrstatus: HRESULT,
        _stream: u32,
        stream_flags: u32,
        _timestamp: i64,
        sample: windows::core::Ref<IMFSample>,
    ) -> windows::core::Result<()> {
        let d = Box::new(Delivery { status: hrstatus, stream_flags, sample: sample.cloned() });
        let ptr = Box::into_raw(d);
        // SAFETY: on success the loop thread takes ownership back with Box::from_raw.
        unsafe {
            if PostMessageW(Some(HWND(self.notify as _)), WM_APP_FRAME, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                drop(Box::from_raw(ptr));
            }
        }
        Ok(())
    }

    fn OnFlush(&self, _stream: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnEvent(&self, _stream: u32, _event: windows::core::Ref<IMFMediaEvent>) -> windows::core::Result<()> {
        Ok(())
    }
}
