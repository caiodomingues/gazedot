//! Small OS facts: clock, displays, single instance, console, process stats.

use std::time::Duration;

use crate::policy::{Mono, Now};
use crate::gaze::DisplayInfo;

/// QPC-based monotonic clock + wall clock + input idleness, sampled together.
pub(super) struct Clock {
    qpc_freq: i64,
    qpc_origin: i64,
}

impl Clock {
    pub fn new() -> Self {
        todo!()
    }

    pub fn now(&self) -> Now {
        // TODO:
        //   mono = (QueryPerformanceCounter - origin) * 1000 / freq
        //   wall = SystemTime::now() since UNIX_EPOCH, ms
        //   input_idle = GetTickCount64() - (lii.dwTime widened against GetTickCount64's high bits; dwTime wraps at 49.7 days)
        todo!()
    }

    pub fn mono_after(&self, from: Mono, d: Duration) -> Mono {
        Mono(from.0 + d.as_millis() as u64)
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
        todo!()
    }
}

/// `windows_subsystem = "windows"` has no console; `gazedot report` borrows the parent's.
pub fn attach_parent_console() {
    // TODO: AttachConsole(ATTACH_PARENT_PROCESS); ignore failure (double-clicked: nowhere to print)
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
