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
//! (position + constant alpha only, no pixels uploaded). Pixels are rendered
//! and uploaded only when the sprite changes (lens radius step, target
//! progress, DPI of the monitor under the sprite).

use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::gaze::DesktopPoint;
use crate::policy::OverlayView;

/// Validated from config.
#[derive(Clone, Debug)]
pub struct OverlayStyle {
    /// Calibration target centre.
    pub dot_rgb: [u8; 3],
    /// Scales the gaze lens.
    pub dot_opacity: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpriteKey {
    /// Radius quantised to `LENS_STEP` px so a drifting radius rarely re-renders.
    Lens { radius_step: u16, dpi: u32 },
    /// Progress quantised to 32 steps so the ring re-renders at most 32 times per target.
    Target { dpi: u32, progress_step: u8 },
}

/// Largest sprite edge: the widest lens plus its shadow. The DIB is
/// allocated once at this size (~1.5 MB).
const SURFACE: i32 = crate::policy::LENS_RADIUS_PX.1 as i32 * 2 + 24;
const LENS_STEP: u16 = 10;
const TARGET_RADIUS: f32 = 22.0;

pub(super) struct Overlay {
    hwnd: HWND,
    style: OverlayStyle,
    /// What is on screen now; `show` diffs against it.
    shown: OverlayView,
    sprite: Option<(SpriteKey, i32)>,
    surface: Surface,
    last_topmost_assert: Instant,
}

/// 32bpp premultiplied top-down DIB section selected into a memory DC.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
}

impl Overlay {
    pub fn create(style: OverlayStyle) -> anyhow::Result<Self> {
        // SAFETY: window and GDI objects are created and destroyed on this thread.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(overlay_proc),
                hInstance: instance.into(),
                lpszClassName: w!("gazedot.overlay"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("gazedot.overlay"),
                w!("gazedot overlay"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: SURFACE,
                    biHeight: -SURFACE,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bitmap.into());
            Ok(Overlay {
                hwnd,
                style,
                shown: OverlayView::Hidden,
                sprite: None,
                surface: Surface { dc, bitmap, old, bits: bits.cast() },
                last_topmost_assert: Instant::now(),
            })
        }
    }

    /// Idempotent: same view => no calls.
    pub fn show(&mut self, view: &OverlayView) {
        if *view == self.shown {
            return;
        }
        let (at, key, alpha) = match *view {
            OverlayView::Hidden => {
                // SAFETY: own window.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.shown = OverlayView::Hidden;
                return;
            }
            OverlayView::Dot { at, radius_px, alpha } => {
                (at, SpriteKey::Lens { radius_step: radius_px / LENS_STEP, dpi: dpi_at(at) }, alpha * self.style.dot_opacity)
            }
            OverlayView::Target { at, progress } => {
                (at, SpriteKey::Target { dpi: dpi_at(at), progress_step: (progress.clamp(0.0, 1.0) * 31.0) as u8 }, 1.0)
            }
        };
        let (size, fresh) = match self.sprite {
            Some((k, size)) if k == key => (size, false),
            _ => {
                let size = self.render(key);
                self.sprite = Some((key, size));
                (size, true)
            }
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let top_left = POINT { x: at.x - size / 2, y: at.y - size / 2 };
        let sz = SIZE { cx: size, cy: size };
        let src = POINT { x: 0, y: 0 };
        // SAFETY: own window; the surface DC holds the sprite in its top-left `size` square.
        unsafe {
            // Without a source DC the window keeps its last uploaded pixels.
            let (sz, dc, src) = if fresh { (Some(&sz as *const SIZE), Some(self.surface.dc), Some(&src as *const POINT)) } else { (None, None, None) };
            let _ = UpdateLayeredWindow(self.hwnd, None, Some(&top_left), sz, dc, src, COLORREF(0), Some(&blend), ULW_ALPHA);
            if matches!(self.shown, OverlayView::Hidden) {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            // Another topmost window (Task Manager, a game overlay) may have been raised above ours.
            if self.last_topmost_assert.elapsed().as_secs() >= 5 {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                self.last_topmost_assert = Instant::now();
            }
        }
        self.shown = view.clone();
    }

    /// Draws the sprite into the surface; returns its edge in px.
    fn render(&mut self, key: SpriteKey) -> i32 {
        // SAFETY: `bits` covers SURFACE*SURFACE u32s for the life of the DIB.
        let px = unsafe { std::slice::from_raw_parts_mut(self.surface.bits, (SURFACE * SURFACE) as usize) };
        px.fill(0);
        match key {
            SpriteKey::Lens { radius_step, dpi } => lens(px, f32::from(radius_step * LENS_STEP), dpi as f32 / 96.0),
            SpriteKey::Target { dpi, progress_step } => target(px, f32::from(progress_step) / 31.0, dpi as f32 / 96.0, self.style.dot_rgb),
        }
    }
}

/// Writes one premultiplied pixel.
fn put(px: &mut [u32], x: i32, y: i32, rgb: [f32; 3], a: f32) {
    let a = a.clamp(0.0, 1.0);
    if a > 0.0 {
        let p = |v: f32| (v * a).round().clamp(0.0, 255.0) as u32;
        px[(y * SURFACE + x) as usize] = ((a * 255.0).round() as u32) << 24 | p(rgb[0]) << 16 | p(rgb[1]) << 8 | p(rgb[2]);
    }
}

/// A glass lens reduced to its edge: the interior is clear except for a
/// faint thickening in the outer fifth, then a thin rim lit toward the
/// top-left and a hairline shadow outside, so it reads on light and dark
/// backgrounds without veiling the content it surrounds.
fn lens(px: &mut [u32], radius: f32, scale: f32) -> i32 {
    let shadow = 10.0 * scale;
    let size = ((radius + shadow) * 2.0).ceil().min(SURFACE as f32) as i32;
    let c = size as f32 / 2.0;
    let rim = 1.4 * scale;
    let feather = 2.5 * scale;
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            let d = (dx * dx + dy * dy).sqrt();
            let t = (d / radius).min(1.0);
            let inside = ((radius - d) / feather).clamp(0.0, 1.0);
            // Veil: clear until 80% of the radius, at most 6% at the edge.
            let veil = 0.06 * ((t - 0.8) / 0.2).max(0.0).powi(2) * inside;
            // Rim, brighter where it faces the top-left light.
            let light = 0.5 + 0.5 * ((-dx - dy) / (d.max(1.0) * std::f32::consts::SQRT_2));
            let rim_a = coverage(rim - (d - radius + rim).abs()) * (0.12 + 0.28 * light);
            // Inner glow just inside the rim, like light caught in the glass edge.
            let glow = (-((radius - d) / (4.0 * scale)).max(0.0)).exp() * 0.05 * inside;
            let white = (veil + rim_a + glow).min(1.0);
            if white > 0.0 && d <= radius + rim {
                put(px, x, y, [255.0, 255.0, 255.0], white);
            } else if d > radius {
                // A dark hairline hugging the rim, then a soft falloff.
                let hairline = coverage(1.0 * scale - (d - radius - rim - 0.6 * scale).abs()) * 0.16;
                let fall = 1.0 - ((d - radius) / shadow).clamp(0.0, 1.0);
                put(px, x, y, [0.0, 0.0, 0.0], hairline.max(0.08 * fall * fall));
            }
        }
    }
    size
}

/// A ring shrinking toward a fixed centre point: the eye follows the ring
/// in, and the centre stays the target.
fn target(px: &mut [u32], progress: f32, scale: f32, rgb: [u8; 3]) -> i32 {
    let size = ((TARGET_RADIUS * 2.0 * scale).ceil() as i32 + 6).min(SURFACE);
    let c = size as f32 / 2.0;
    let ring_r = (TARGET_RADIUS - (TARGET_RADIUS - 6.0) * progress) * scale;
    let rgb = rgb.map(f32::from);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let ring = coverage(1.5 * scale - (d - ring_r).abs());
            let centre = coverage(3.0 * scale - d);
            let halo = coverage(4.5 * scale - (d - ring_r).abs()) * 0.45;
            if centre > 0.0 {
                put(px, x, y, rgb, centre);
            } else if ring > 0.0 {
                put(px, x, y, [255.0; 3], ring);
            } else {
                put(px, x, y, [0.0; 3], halo);
            }
        }
    }
    size
}

impl Overlay {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: objects created in `create` on this thread.
        unsafe {
            SelectObject(self.surface.dc, self.surface.old);
            let _ = DeleteObject(self.surface.bitmap.into());
            let _ = DeleteDC(self.surface.dc);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: windows::Win32::Foundation::WPARAM, lparam: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    // SAFETY: default handling; the overlay processes no messages of its own.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Anti-aliasing: signed distance inside an edge (px) -> alpha.
fn coverage(inside: f32) -> f32 {
    (inside + 0.5).clamp(0.0, 1.0)
}

fn dpi_at(p: DesktopPoint) -> u32 {
    let (mut x, mut y) = (96u32, 96u32);
    // SAFETY: plain queries.
    unsafe {
        let m = MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x.max(96)
}
