use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::gaze::DesktopPoint;
use crate::policy::OverlayView;

#[derive(Clone, Debug)]
pub struct OverlayStyle {
    pub target_rgb: [u8; 3],
    pub dot_opacity: f32,
    pub show_in_capture: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpriteKey {
    Lens { radius_step: u16, dpi: u32 },
    Target { dpi: u32, progress_step: u8 },
}

const SURFACE: i32 = (crate::policy::LENS_RADIUS_PX.1 as f32 * (2.0 + TAIL_MAX_RADII)) as i32 + 128;
const LENS_STEP: u16 = 10;
const TAIL_TAU_S: f32 = 0.09;
const TAIL_MAX_RADII: f32 = 1.2;
const TAIL_SETTLED_RADII: f32 = 0.12;
const TARGET_RADIUS: f32 = 22.0;

pub(super) struct Overlay {
    hwnd: HWND,
    style: OverlayStyle,
    shown: OverlayView,
    sprite: Option<(SpriteKey, i32)>,
    tail: Option<([f32; 2], Instant)>,
    surface: Surface,
    last_topmost_assert: Instant,
    restyled: bool,
}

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
            // WS_EX_LAYERED | WS_EX_TRANSPARENT makes the window click-through and invisible to WindowFromPoint.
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
            let mut overlay = Overlay {
                hwnd,
                style: style.clone(),
                shown: OverlayView::Hidden,
                sprite: None,
                tail: None,
                surface: Surface { dc, bitmap, old, bits: bits.cast() },
                last_topmost_assert: Instant::now(),
                restyled: false,
            };
            overlay.set_style(style.dot_opacity, style.show_in_capture);
            Ok(overlay)
        }
    }

    pub fn set_style(&mut self, opacity: f32, show_in_capture: bool) {
        self.style.dot_opacity = opacity;
        self.style.show_in_capture = show_in_capture;
        let affinity = if show_in_capture { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        // SAFETY: own window.
        unsafe {
            if let Err(e) = SetWindowDisplayAffinity(self.hwnd, affinity) {
                tracing::warn!("overlay capture affinity: {e}");
            }
        }
        self.restyled = true;
    }

    pub fn excluded_from_capture(&self) -> bool {
        let mut affinity = 0u32;
        // SAFETY: own window; writes one u32.
        unsafe {
            let _ = GetWindowDisplayAffinity(self.hwnd, &mut affinity);
        }
        affinity == WDA_EXCLUDEFROMCAPTURE.0
    }

    pub fn show(&mut self, view: &OverlayView) {
        let restyled = std::mem::take(&mut self.restyled);
        if *view == self.shown && self.tail_settled() && !restyled {
            return;
        }
        if !matches!(view, OverlayView::Dot { .. }) {
            self.tail = None;
        }
        if let OverlayView::Dot { at, radius_px, alpha } = *view {
            if let Some((top_left, size)) = self.render_tail(at, f32::from(radius_px), dpi_at(at)) {
                self.present(top_left, size, true, alpha * self.style.dot_opacity);
                self.shown = view.clone();
                return;
            }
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
        self.present(POINT { x: at.x - size / 2, y: at.y - size / 2 }, (size, size), fresh, alpha);
        self.shown = view.clone();
    }

    fn tail_settled(&self) -> bool {
        match (&self.tail, &self.shown) {
            (Some((t, _)), OverlayView::Dot { at, radius_px, .. }) => {
                (t[0] - at.x as f32).hypot(t[1] - at.y as f32) < f32::from(*radius_px) * TAIL_SETTLED_RADII
            }
            _ => true,
        }
    }

    fn render_tail(&mut self, at: DesktopPoint, radius: f32, dpi: u32) -> Option<(POINT, (i32, i32))> {
        let head = [at.x as f32, at.y as f32];
        let now = Instant::now();
        let mut tail = match self.tail {
            Some((t, last)) => {
                let k = 1.0 - (-now.duration_since(last).as_secs_f32() / TAIL_TAU_S).exp();
                [t[0] + (head[0] - t[0]) * k, t[1] + (head[1] - t[1]) * k]
            }
            None => head,
        };
        let (dx, dy) = (tail[0] - head[0], tail[1] - head[1]);
        let len = dx.hypot(dy);
        let max = radius * TAIL_MAX_RADII;
        if len > max {
            tail = [head[0] + dx * max / len, head[1] + dy * max / len];
        }
        if len.min(max) < radius * TAIL_SETTLED_RADII {
            self.tail = Some((head, now));
            return None;
        }
        self.tail = Some((tail, now));
        let scale = dpi as f32 / 96.0;
        let pad = (LENS_PAD * scale).ceil();
        let x0 = (head[0].min(tail[0]) - radius - pad).floor();
        let y0 = (head[1].min(tail[1]) - radius - pad).floor();
        let w = ((head[0].max(tail[0]) + radius + pad).ceil() - x0) as i32;
        let h = ((head[1].max(tail[1]) + radius + pad).ceil() - y0) as i32;
        let (w, h) = (w.min(SURFACE), h.min(SURFACE));
        // SAFETY: `bits` covers SURFACE*SURFACE u32s for the life of the DIB.
        let px = unsafe { std::slice::from_raw_parts_mut(self.surface.bits, (SURFACE * SURFACE) as usize) };
        px.fill(0);
        lens(px, (w, h), [head[0] - x0, head[1] - y0], [tail[0] - x0, tail[1] - y0], radius, scale);
        self.sprite = None;
        Some((POINT { x: x0 as i32, y: y0 as i32 }, (w, h)))
    }

    fn present(&mut self, top_left: POINT, size: (i32, i32), fresh: bool, alpha: f32) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let sz = SIZE { cx: size.0, cy: size.1 };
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
    }

    fn render(&mut self, key: SpriteKey) -> i32 {
        // SAFETY: `bits` covers SURFACE*SURFACE u32s for the life of the DIB.
        let px = unsafe { std::slice::from_raw_parts_mut(self.surface.bits, (SURFACE * SURFACE) as usize) };
        px.fill(0);
        match key {
            SpriteKey::Lens { radius_step, dpi } => {
                let (radius, scale) = (f32::from(radius_step * LENS_STEP), dpi as f32 / 96.0);
                let size = ((radius + LENS_PAD * scale) * 2.0).ceil().min(SURFACE as f32) as i32;
                let c = size as f32 / 2.0;
                lens(px, (size, size), [c, c], [c, c], radius, scale);
                size
            }
            SpriteKey::Target { dpi, progress_step } => target(px, f32::from(progress_step) / 31.0, dpi as f32 / 96.0, self.style.target_rgb),
        }
    }
}

/// UpdateLayeredWindow with AC_SRC_ALPHA requires premultiplied alpha.
fn put(px: &mut [u32], x: i32, y: i32, rgb: [f32; 3], a: f32) {
    let a = a.clamp(0.0, 1.0);
    if a > 0.0 {
        let p = |v: f32| (v * a).round().clamp(0.0, 255.0) as u32;
        px[(y * SURFACE + x) as usize] = ((a * 255.0).round() as u32) << 24 | p(rgb[0]) << 16 | p(rgb[1]) << 8 | p(rgb[2]);
    }
}

const LENS_PAD: f32 = 28.0;

fn lens(px: &mut [u32], size: (i32, i32), head: [f32; 2], tail: [f32; 2], radius: f32, scale: f32) {
    let (ax, ay) = (tail[0] - head[0], tail[1] - head[1]);
    let h = ax.hypot(ay);
    let (ux, uy) = if h > 1e-3 { (ax / h, ay / h) } else { (0.0, 1.0) };
    let r2 = radius - (0.55 * radius).min(0.6 * h);
    let rim = 1.6 * scale;
    let feather = 1.5 * scale;
    for y in 0..size.1 {
        for x in 0..size.0 {
            let (px_, py_) = (x as f32 + 0.5 - head[0], y as f32 + 0.5 - head[1]);
            let (u, v) = ((px_ * uy - py_ * ux).abs(), px_ * ux + py_ * uy);
            let d = uneven_capsule(u, v, radius, r2, h);
            let (gx, gy) = (px_, py_);
            let light = 0.5 + 0.5 * ((-gx - gy) / (gx.hypot(gy).max(1.0) * std::f32::consts::SQRT_2));
            if d <= 0.0 {
                let depth = -d;
                let inside = (depth / feather).clamp(0.0, 1.0);
                let sheen = 0.30 * (-depth / (7.0 * scale)).exp() * inside;
                let rim_a = coverage(rim - (depth - rim).abs()) * (0.5 + 0.5 * light);
                put(px, x, y, [255.0; 3], (sheen + rim_a).min(1.0));
            } else {
                let glow = 0.38 * (-d / (11.0 * scale)).exp() * (0.6 + 0.4 * light);
                let shade = 0.30 * (-((d - 3.0 * scale) / (4.0 * scale)).powi(2)).exp();
                let a = glow + shade * (1.0 - glow);
                if a > 0.0 {
                    let white = 255.0 * glow / a;
                    put(px, x, y, [white; 3], a);
                }
            }
        }
    }
}

fn uneven_capsule(u: f32, v: f32, r1: f32, r2: f32, h: f32) -> f32 {
    if h < 1e-3 {
        return u.hypot(v) - r1;
    }
    let b = (r1 - r2) / h;
    let a = (1.0 - b * b).max(0.0).sqrt();
    let k = -b * u + a * v;
    if k < 0.0 {
        u.hypot(v) - r1
    } else if k > a * h {
        u.hypot(v - h) - r2
    } else {
        a * u + b * v - r1
    }
}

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
