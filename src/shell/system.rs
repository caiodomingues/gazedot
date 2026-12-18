//! Small OS facts: clock, displays, single instance, console, process stats.

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::core::HSTRING;

use crate::gaze::DisplayInfo;
use crate::policy::{Mono, Now, WallMs};

/// QPC-based monotonic clock + wall clock + input idleness, sampled together.
pub(super) struct Clock {
    qpc_freq: i64,
    qpc_origin: i64,
}

impl Clock {
    pub fn new() -> Self {
        let (mut freq, mut origin) = (0i64, 0i64);
        // SAFETY: both always succeed on XP and later.
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
            let _ = QueryPerformanceCounter(&mut origin);
        }
        Clock { qpc_freq: freq.max(1), qpc_origin: origin }
    }

    pub fn now(&self) -> Now {
        let mut qpc = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut qpc);
        }
        let mono = Mono(((qpc - self.qpc_origin) as i128 * 1000 / self.qpc_freq as i128) as u64);
        let wall = WallMs(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        );
        Now { mono, wall, input_idle: input_idle() }
    }
}

/// Time since the last keyboard or mouse input in this session.
pub(super) fn input_idle() -> Duration {
    let mut lii = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: plain out-struct with its size set.
    unsafe {
        if !GetLastInputInfo(&mut lii).as_bool() {
            return Duration::ZERO;
        }
        // dwTime is the low 32 bits of the tick count; it wraps every 49.7 days.
        let now = GetTickCount64() as u32;
        Duration::from_millis(u64::from(now.wrapping_sub(lii.dwTime)))
    }
}

/// Total CPU time used by this process so far, and its working set in bytes.
pub(super) fn process_usage() -> (Duration, usize) {
    // SAFETY: pseudo-handle of the current process; out-structs sized correctly.
    unsafe {
        let p = GetCurrentProcess();
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let cpu = if GetProcessTimes(p, &mut c, &mut e, &mut k, &mut u).is_ok() {
            let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
            Duration::from_nanos((t(k) + t(u)) * 100)
        } else {
            Duration::ZERO
        };
        let mut m = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        let rss = if GetProcessMemoryInfo(p, &mut m, m.cb).is_ok() { m.WorkingSetSize } else { 0 };
        (cpu, rss)
    }
}

/// Every monitor in physical pixels (the calling thread must be per-monitor
/// DPI aware v2) with its physical size from EDID.
pub(super) fn displays() -> Vec<DisplayInfo> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
    use windows::core::{BOOL, PCWSTR};

    unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec passed below, alive for the whole enumeration.
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(m) };
        BOOL(1)
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    let mut out = Vec::new();
    // SAFETY: synchronous enumeration; every out-struct has its size field set.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut handles as *mut _ as isize));
        for h in handles {
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(h, &mut mi.monitorInfo as *mut _ as *mut _).as_bool() {
                continue;
            }
            let device_name = wide_to_string(&mi.szDevice);
            let mut dd = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            let device_path = if EnumDisplayDevicesW(PCWSTR(mi.szDevice.as_ptr()), 0, &mut dd, EDD_GET_DEVICE_INTERFACE_NAME).as_bool() {
                wide_to_string(&dd.DeviceID)
            } else {
                String::new()
            };
            let (width_mm, height_mm) = edid_size_mm(&device_path).unwrap_or((0.0, 0.0));
            let r = mi.monitorInfo.rcMonitor;
            out.push(DisplayInfo {
                device_name,
                device_path,
                left: r.left,
                top: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                width_mm,
                height_mm,
            });
        }
    }
    out.sort_by_key(|d| (d.left, d.top));
    out
}

fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// `\\?\DISPLAY#GSM5B7F#5&abc&0&UID4352#{guid}` -> the EDID stored under
/// `HKLM\SYSTEM\CurrentControlSet\Enum\DISPLAY\GSM5B7F\5&abc&0&UID4352\Device Parameters`.
/// Prefers the detailed timing descriptor (mm) over the basic block (cm).
fn edid_size_mm(device_path: &str) -> Option<(f32, f32)> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};
    use windows::core::{HSTRING, w};

    let inner = device_path.strip_prefix("\\\\?\\")?;
    let mut parts: Vec<&str> = inner.split('#').collect();
    if parts.len() < 3 {
        return None;
    }
    parts.truncate(3);
    let key = format!("SYSTEM\\CurrentControlSet\\Enum\\{}\\Device Parameters", parts.join("\\"));
    let mut buf = [0u8; 256];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and length describe the same allocation.
    let ok = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(key), w!("EDID"), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
    };
    if ok.is_err() || len < 128 {
        return None;
    }
    let dtd_w = f32::from(u16::from(buf[66]) | (u16::from(buf[68] & 0xF0) << 4));
    let dtd_h = f32::from(u16::from(buf[67]) | (u16::from(buf[68] & 0x0F) << 8));
    if dtd_w > 50.0 && dtd_h > 50.0 {
        return Some((dtd_w, dtd_h));
    }
    (buf[21] > 0 && buf[22] > 0).then(|| (f32::from(buf[21]) * 10.0, f32::from(buf[22]) * 10.0))
}

/// Named mutex `Local\gazedot`. Second instance: returns an error the caller
/// turns into a silent exit (and, if `--calibrate` was passed, a tray
/// message to the running instance is out of scope).
pub struct SingleInstance {
    _handle: windows::Win32::Foundation::HANDLE,
}

impl SingleInstance {
    pub fn acquire(name: &str) -> anyhow::Result<Self> {
        // SAFETY: the handle is owned by the returned value and closed on drop.
        unsafe {
            let handle = CreateMutexW(None, true, &HSTRING::from(name))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                anyhow::bail!("another instance is already running");
            }
            Ok(SingleInstance { _handle: handle })
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self._handle);
        }
    }
}

/// `windows_subsystem = "windows"` has no console; CLI verbs borrow the parent's.
pub fn attach_parent_console() {
    // Fails when double-clicked: there is nowhere to print, which is fine.
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
}

/// Rolling once-a-second figures for the dashboard.
pub(super) struct Metrics {
    window_start: Mono,
    frames: u32,
    vision_us: u64,
    cpu_at_start: Duration,
    cpus: f32,
    pub fps: f32,
    pub vision_ms: f32,
    pub cpu_pct: f32,
    pub rss_mb: f32,
}

impl Metrics {
    pub fn new(now: Mono) -> Self {
        Metrics {
            window_start: now,
            frames: 0,
            vision_us: 0,
            cpu_at_start: process_usage().0,
            cpus: std::thread::available_parallelism().map_or(1, |n| n.get()) as f32,
            fps: 0.0,
            vision_ms: 0.0,
            cpu_pct: 0.0,
            rss_mb: process_usage().1 as f32 / 1_048_576.0,
        }
    }

    pub fn frame(&mut self, vision: Duration) {
        self.frames += 1;
        self.vision_us += vision.as_micros() as u64;
    }

    /// Rolls the window when a second has passed; true when the figures changed.
    pub fn roll(&mut self, now: Mono) -> bool {
        let elapsed = now.since(self.window_start);
        if elapsed < Duration::from_secs(1) {
            return false;
        }
        let (cpu, rss) = process_usage();
        let secs = elapsed.as_secs_f32();
        self.fps = self.frames as f32 / secs;
        self.vision_ms = if self.frames > 0 { self.vision_us as f32 / self.frames as f32 / 1000.0 } else { 0.0 };
        self.cpu_pct = (cpu - self.cpu_at_start).as_secs_f32() / secs / self.cpus * 100.0;
        self.rss_mb = rss as f32 / 1_048_576.0;
        *self = Metrics { window_start: now, frames: 0, vision_us: 0, cpu_at_start: cpu, ..*self };
        true
    }
}
