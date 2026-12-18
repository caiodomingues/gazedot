//! "Which top-level window is at this desktop point?" without ever answering
//! "our own overlay".
//!
//! Primary: `WindowFromPoint` skips layered + WS_EX_TRANSPARENT windows, so
//! the overlay is invisible to it. Defence in depth (the overlay's styles are
//! one edit away from breaking this): if the root window's pid is our own,
//! walk the z-order below it with `GetWindow(GW_HWNDNEXT)` and take the first
//! visible, non-cloaked (`DWMWA_CLOAKED`), non-own top-level window whose
//! rect contains the point.
//!
//! Never blocks on another process: `GetWindowTextW` on a window of another
//! process reads the cached caption without sending WM_GETTEXT, so a hung
//! app cannot stall the loop. No `SendMessage*` anywhere in this module.

use std::sync::Arc;

use crate::policy::WindowIdentity;
use crate::gaze::DesktopPoint;

pub(super) struct WindowProbe {
    own_pid: u32,
    /// pid -> image path, move-to-front, 32 entries, entries older than 60 s
    /// re-validated (pid reuse). Most probes hit: the user looks at a handful of apps.
    exe_cache: Vec<(u32, Arc<str>, u64)>,
}

impl WindowProbe {
    pub fn new() -> Self {
        todo!()
    }

    /// Votes over `p` and four points on a circle of `radius_px` around it
    /// (clamped to the desktop); ties go to the foreground window when it is a
    /// candidate, else to the centre. On the far monitor the radius is larger,
    /// so ambiguous gaze defers to focus instead of flickering between tiles.
    pub fn at(&mut self, p: DesktopPoint, radius_px: u16) -> Option<WindowIdentity> {
        // TODO: for each of the 5 points, root_at(point); skip None; vote; tiebreak GetForegroundWindow().
        //   Progman / WorkerW roots become one "<desktop>" identity.
        todo!()
    }

    /// One point -> resolved root window, skipping our own windows.
    fn root_at(&mut self, p: DesktopPoint) -> Option<WindowIdentity> {
        // TODO:
        //   let hwnd = WindowFromPoint(POINT { x: p.x, y: p.y });
        //   let mut root = GetAncestor(hwnd, GA_ROOT);
        //   let mut pid = GetWindowThreadProcessId(root);
        //   if pid == self.own_pid { (root, pid) = self.below_own(root, p) }
        //   // UWP: ApplicationFrameHost.exe hosts the real app in a child CoreWindow of another pid
        //   if exe(pid) ends with "ApplicationFrameHost.exe" { pid = first child window's pid with a different pid, if any }
        //   WindowIdentity { hwnd: root as u64, pid, exe: self.exe(pid), title: GetWindowTextW(root) (≤ 255 chars) }
        todo!()
    }

    fn below_own(&self, own_root: windows::Win32::Foundation::HWND, p: DesktopPoint) -> (windows::Win32::Foundation::HWND, u32) {
        todo!()
    }

    /// OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION) + QueryFullProcessImageNameW.
    /// Works for elevated processes; protected processes yield "?".
    fn exe(&mut self, pid: u32) -> Arc<str> {
        todo!()
    }
}
