//! "Which top-level window is at this desktop point?" without ever answering
//! "our own overlay". The dashboard is a normal window and is attributed like any other.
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
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

use crate::gaze::DesktopPoint;
use crate::policy::WindowIdentity;

const EXE_CACHE: usize = 32;
const EXE_REVALIDATE_S: u64 = 60;

pub(super) struct WindowProbe {
    /// The gaze overlay's window, as a raw handle value.
    overlay: isize,
    /// pid -> image path, move-to-front, 32 entries, entries older than 60 s
    /// re-validated (pid reuse). Most probes hit: the user looks at a handful of apps.
    exe_cache: Vec<(u32, Arc<str>, Instant)>,
}

impl WindowProbe {
    pub fn new(overlay: HWND) -> Self {
        WindowProbe { overlay: overlay.0 as isize, exe_cache: Vec::with_capacity(EXE_CACHE) }
    }

    /// Votes over `p` and four points on a circle of `radius_px` around it;
    /// ties go to the foreground window when it is a candidate, else to the
    /// centre. On the far monitor the radius is larger, so ambiguous gaze
    /// defers to focus instead of flickering between tiles.
    pub fn at(&mut self, p: DesktopPoint, radius_px: u16) -> Option<WindowIdentity> {
        let r = i32::from(radius_px);
        let points = [p, DesktopPoint { x: p.x + r, y: p.y }, DesktopPoint { x: p.x - r, y: p.y }, DesktopPoint { x: p.x, y: p.y + r }, DesktopPoint { x: p.x, y: p.y - r }];
        let mut votes: Vec<(WindowIdentity, u32, bool)> = Vec::with_capacity(5);
        for (i, q) in points.iter().enumerate() {
            let Some(w) = self.root_at(*q) else { continue };
            match votes.iter_mut().find(|v| v.0 == w) {
                Some(v) => v.1 += 1,
                None => votes.push((w, 1, i == 0)),
            }
        }
        // SAFETY: plain query.
        let foreground = unsafe { GetForegroundWindow() }.0 as u64;
        let best = votes.iter().map(|v| v.1).max()?;
        let mut tied: Vec<_> = votes.into_iter().filter(|v| v.1 == best).collect();
        if let Some(i) = tied.iter().position(|v| v.0.hwnd == foreground) {
            return Some(tied.swap_remove(i).0);
        }
        let i = tied.iter().position(|v| v.2).unwrap_or(0);
        Some(tied.swap_remove(i).0)
    }

    /// One point -> resolved root window, skipping our own windows.
    fn root_at(&mut self, p: DesktopPoint) -> Option<WindowIdentity> {
        // SAFETY: window queries only; none sends messages to other processes.
        unsafe {
            let hwnd = WindowFromPoint(POINT { x: p.x, y: p.y });
            if hwnd.is_invalid() {
                return None;
            }
            let mut root = GetAncestor(hwnd, GA_ROOT);
            let mut pid = 0u32;
            GetWindowThreadProcessId(root, Some(&mut pid));
            if root.0 as isize == self.overlay {
                (root, pid) = self.below_overlay(root, p)?;
            }
            let mut class = [0u16; 64];
            let n = GetClassNameW(root, &mut class) as usize;
            let class = String::from_utf16_lossy(&class[..n]);
            if class == "Progman" || class == "WorkerW" {
                return Some(WindowIdentity { hwnd: 0, pid: 0, exe: Arc::from("<desktop>"), title: String::new() });
            }
            let mut exe = self.exe(pid);
            if exe.ends_with("ApplicationFrameHost.exe") {
                if let Some(real) = uwp_child_pid(root, pid) {
                    pid = real;
                    exe = self.exe(pid);
                }
            }
            let mut title = [0u16; 256];
            let n = GetWindowTextW(root, &mut title) as usize;
            Some(WindowIdentity { hwnd: root.0 as u64, pid, exe, title: String::from_utf16_lossy(&title[..n]) })
        }
    }

    /// First visible, uncloaked top-level window below the overlay that contains `p`.
    fn below_overlay(&self, overlay: HWND, p: DesktopPoint) -> Option<(HWND, u32)> {
        // SAFETY: z-order walk with plain queries.
        unsafe {
            let mut w = GetWindow(overlay, GW_HWNDNEXT).ok()?;
            loop {
                let mut pid = 0u32;
                GetWindowThreadProcessId(w, Some(&mut pid));
                let mut rect = RECT::default();
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
                if IsWindowVisible(w).as_bool()
                    && cloaked == 0
                    && GetWindowRect(w, &mut rect).is_ok()
                    && p.x >= rect.left
                    && p.x < rect.right
                    && p.y >= rect.top
                    && p.y < rect.bottom
                {
                    return Some((w, pid));
                }
                w = GetWindow(w, GW_HWNDNEXT).ok()?;
            }
        }
    }

    /// OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION) + QueryFullProcessImageNameW.
    /// Works for elevated processes; protected processes yield "?".
    fn exe(&mut self, pid: u32) -> Arc<str> {
        if let Some(i) = self.exe_cache.iter().position(|e| e.0 == pid && e.2.elapsed().as_secs() < EXE_REVALIDATE_S) {
            let e = self.exe_cache.remove(i);
            let path = e.1.clone();
            self.exe_cache.insert(0, e);
            return path;
        }
        self.exe_cache.retain(|e| e.0 != pid);
        let path: Arc<str> = image_path(pid).map_or_else(|| Arc::from("?"), Arc::from);
        self.exe_cache.insert(0, (pid, path.clone(), Instant::now()));
        self.exe_cache.truncate(EXE_CACHE);
        path
    }
}

fn image_path(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed before returning.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// UWP apps live in a child window of ApplicationFrameHost owned by the app's own process.
fn uwp_child_pid(host: HWND, host_pid: u32) -> Option<u32> {
    unsafe extern "system" fn visit(child: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points at the (host_pid, found) pair below for the whole enumeration.
        unsafe {
            let state = &mut *(data.0 as *mut (u32, Option<u32>));
            let mut pid = 0u32;
            GetWindowThreadProcessId(child, Some(&mut pid));
            if pid != 0 && pid != state.0 {
                state.1 = Some(pid);
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut state = (host_pid, None::<u32>);
    // SAFETY: synchronous enumeration over `host`'s children.
    unsafe {
        let _ = EnumChildWindows(Some(host), Some(visit), LPARAM(&mut state as *mut _ as isize));
    }
    state.1
}
