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

/// EnumDisplayMonitors + GetMonitorInfoW (MONITORINFOEXW for the device name,
/// rcMonitor in physical px under per-monitor DPI v2) + CreateDCW/GetDeviceCaps
/// HORZSIZE/VERTSIZE for millimetres.
pub(super) fn displays() -> Vec<DisplayInfo> {
    todo!()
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

/// `--stats`: one log line per minute, per presence phase, so the CPU budget
/// can be checked for each regime separately (see RATIONALE.md).
pub(super) struct Stats {
    window_start: Mono,
    frames: u32,
    vision_us_total: u64,
    vision_us_max: u32,
    stale_discards: u32,
    cpu_100ns_at_start: u64,
}

impl Stats {
    pub fn new(now: Now) -> Self {
        todo!()
    }

    pub fn frame(&mut self, now: Now) {
        todo!()
    }

    /// Every 60 s: GetProcessTimes (kernel+user delta / wall / logical CPUs = machine %),
    /// GetProcessMemoryInfo (WorkingSetSize, PrivateUsage), fps, vision µs avg/max.
    pub fn maybe_emit(&mut self, now: Now, phase_label: &str) {
        todo!()
    }
}
