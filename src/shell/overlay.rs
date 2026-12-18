//! The single overlay window: a small sprite-sized layered window that is
//! moved, never a full-screen surface that is repainted.
//!
//! Window: WS_POPUP with WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST |
//! WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE. Layered + transparent makes it
//! invisible to hit testing (click-through, and skipped by `WindowFromPoint`);
//! tool window keeps it off the taskbar and Alt-Tab; no-activate means it
//! never steals focus. `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`
//! keeps it out of screenshots and screen shares.
//!
//! Cost model: per frame, one `UpdateLayeredWindow` call with `hdcSrc = NULL`
//! (position + constant alpha only, no pixels uploaded). Pixels are uploaded
//! only when the sprite changes (dot <-> target, target progress, DPI of the
//! monitor under the sprite).

use windows::Win32::Foundation::HWND;

use crate::policy::OverlayView;

/// Validated from config.
#[derive(Clone, Debug)]
pub struct OverlayStyle {
    pub dot_diameter_px: u32,
    pub dot_rgb: [u8; 3],
    pub dot_opacity: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpriteKey {
    Dot { dpi: u32 },
    /// Progress quantised to 32 steps so the ring re-renders at most 32 times per target.
    Target { dpi: u32, progress_step: u8 },
}

pub(super) struct Overlay {
    hwnd: HWND,
    style: OverlayStyle,
    /// What is on screen now; `show` diffs against it.
    shown: OverlayView,
    sprite: Option<SpriteKey>,
    /// 32bpp premultiplied DIB section + memory DC, reused across sprites (max 64x64 at 100% scale).
    surface: Surface,
    last_topmost_assert: u64,
}

struct Surface {
    // TODO: HDC mem_dc, HBITMAP dib, *mut u32 bits, size
}

impl Overlay {
    pub fn create(style: OverlayStyle) -> anyhow::Result<Self> {
        // TODO:
        //   RegisterClassExW { lpfnWndProc: DefWindowProcW, hCursor: null, hbrBackground: null }
        //   CreateWindowExW(ex = LAYERED|TRANSPARENT|TOPMOST|TOOLWINDOW|NOACTIVATE, WS_POPUP, 0,0,1,1)
        //   SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
        //   allocate Surface; start hidden
        todo!()
    }

    /// Idempotent: same view => no calls.
    pub fn show(&mut self, view: &OverlayView) {
        // TODO:
        //   match view {
        //     Hidden => if shown != Hidden { ShowWindow(SW_HIDE) }
        //     Dot { at, alpha } | Target { at, .. } => {
        //        let dpi = GetDpiForMonitor(MonitorFromPoint(at)) ; key = sprite key for view
        //        if Some(key) != self.sprite { render sprite into surface (anti-aliased disc / ring with progress arc);
        //                                       UpdateLayeredWindow(hwnd, screen_dc, &topleft, &size, mem_dc, &(0,0), 0, &blend, ULW_ALPHA) }
        //        else { UpdateLayeredWindow(hwnd, None, Some(&topleft), None, None, None, 0, Some(&blend), ULW_ALPHA) }  // move + alpha only
        //        if was hidden { ShowWindow(SW_SHOWNOACTIVATE) }
        //        every 5 s while visible: SetWindowPos(HWND_TOPMOST, .., SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE)
        //            (another topmost window, e.g. Task Manager, may have been raised above us)
        //     }
        //   }
        //   topleft = at - size/2: the sprite is centred on the gaze point.
        todo!()
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}
