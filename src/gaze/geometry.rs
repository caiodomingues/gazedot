//! Physical screen geometry in the camera frame, and the virtual-desktop pixel
//! space the overlay and `WindowFromPoint` live in.
//!
//! Assumption (configurable via `CameraMount`): all monitors are coplanar in
//! the z = 0 plane, the camera lens sits on that plane above one monitor. Real
//! setups angle the side monitor inward; `GazeModel`'s per-monitor residual
//! affine absorbs that, so geometry only has to be roughly right.

use serde::{Deserialize, Serialize};

/// A point in virtual-desktop *physical* pixels (the process is per-monitor
/// DPI aware v2, so these equal what `WindowFromPoint`/`SetWindowPos` take).
/// For this machine: x in 0..3840, y in 0..1080.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DesktopPoint {
    pub x: i32,
    pub y: i32,
}

/// Index into `ScreenLayout::monitors`. Only constructed by `ScreenLayout`,
/// so a `MonitorId` from one layout cannot silently address another layout
/// after a display change: the core drops the model (and its ids) whenever
/// the layout changes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MonitorId(pub(crate) u8);

/// One point of a calibration run.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CalibrationTarget {
    pub monitor: MonitorId,
    pub at: DesktopPoint,
    /// Measures the fit instead of training it (see `CalibrationSample::validation`).
    pub validation: bool,
}

/// What the shell reads from Windows for one monitor. Domain type, no HMONITOR.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    /// `\\.\DISPLAY1` etc. Matches `CameraMount::above_display`; not stable enough to fingerprint.
    pub device_name: String,
    /// Monitor device interface path (`EnumDisplayDevicesW` with
    /// `EDD_GET_DEVICE_INTERFACE_NAME`): identifies the physical monitor, so it goes in the fingerprint.
    pub device_path: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Physical size from the monitor's EDID (SetupAPI registry blob; `GetDeviceCaps(HORZSIZE)`
    /// is unreliable on modern Windows). 0 when unknown.
    pub width_mm: f32,
    pub height_mm: f32,
}

/// Where the camera sits. Validated from config; defaults: on display 1, centred, 10 mm above the edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraMount {
    pub above_display: String, // device name, e.g. "\\\\.\\DISPLAY1"
    pub offset_x_mm: f32,
    pub offset_y_mm: f32,
}

#[derive(Debug)]
struct Monitor {
    info: DisplayInfo,
    /// Top-left corner of the active area in desk millimetres (x to the
    /// user's right, y down, origin at the anchor monitor's top-left).
    origin_mm: [f32; 2],
    /// mm per physical pixel along x and y.
    mm_per_px: [f32; 2],
}

/// Immutable once built. Rebuilt (never mutated) on WM_DISPLAYCHANGE.
///
/// Camera frame: +x image right (the user's LEFT, since the camera faces the
/// user), +y down, +z toward the user. The screens lie in z = 0. A desk point
/// (x_d, y_d) is at camera (cam_x - x_d, y_d - cam_y, 0).
#[derive(Debug)]
pub struct ScreenLayout {
    monitors: Vec<Monitor>,
    mount: CameraMount,
    /// Camera lens position in desk millimetres.
    camera_mm: [f32; 2],
}

/// 24" 1080p pixel pitch, used when a monitor reports no physical size.
const FALLBACK_MM_PER_PX: f32 = 0.2767;

impl ScreenLayout {
    /// Monitors are laid out edge to edge as their pixel rectangles are,
    /// using the anchor monitor's pitch for the gaps between them. The camera
    /// sits `mount.offset_y_mm` above the top edge of `mount.above_display`,
    /// `offset_x_mm` right of its centre. Calibration absorbs errors in all of
    /// this: a wrong offset shifts every hit by the same amount, which the
    /// per-monitor affine removes.
    pub fn new(displays: Vec<DisplayInfo>, mount: CameraMount) -> Self {
        let pitch = |d: &DisplayInfo| {
            if d.width_mm > 0.0 && d.height_mm > 0.0 {
                [d.width_mm / d.width as f32, d.height_mm / d.height as f32]
            } else {
                [FALLBACK_MM_PER_PX; 2]
            }
        };
        let anchor = displays
            .iter()
            .find(|d| d.device_name.eq_ignore_ascii_case(&mount.above_display))
            .or_else(|| displays.iter().find(|d| d.left == 0 && d.top == 0))
            .or(displays.first())
            .cloned();
        let (a_left, a_top, a_pitch, a_width) = match &anchor {
            Some(a) => (a.left, a.top, pitch(a), a.width),
            None => (0, 0, [FALLBACK_MM_PER_PX; 2], 0),
        };
        let monitors = displays
            .into_iter()
            .map(|d| Monitor {
                origin_mm: [(d.left - a_left) as f32 * a_pitch[0], (d.top - a_top) as f32 * a_pitch[1]],
                mm_per_px: pitch(&d),
                info: d,
            })
            .collect();
        let camera_mm = [a_width as f32 / 2.0 * a_pitch[0] + mount.offset_x_mm, -mount.offset_y_mm];
        ScreenLayout { monitors, mount, camera_mm }
    }

    fn id(i: usize) -> MonitorId {
        MonitorId(i as u8)
    }

    pub fn monitor_ids(&self) -> impl Iterator<Item = MonitorId> + '_ {
        (0..self.monitors.len()).map(Self::id)
    }

    /// Intersects a gaze ray with the screen plane. Returns the monitor hit
    /// and the desktop pixel, or `None` when the ray misses every monitor
    /// (keyboard, phone): that is `OffScreen`, not an error. Up to `slack_px`
    /// outside a monitor still counts as on it (clamped), because 2-4 degrees
    /// of error near an edge is normal.
    pub fn intersect(&self, origin_mm: [f32; 3], dir: [f32; 3], slack_px: i32) -> Option<(MonitorId, DesktopPoint)> {
        if dir[2] >= -1e-6 || origin_mm[2] <= 0.0 {
            return None;
        }
        let t = -origin_mm[2] / dir[2];
        let hit = [origin_mm[0] + t * dir[0], origin_mm[1] + t * dir[1]];
        self.desk_to_px([self.camera_mm[0] - hit[0], self.camera_mm[1] + hit[1]], slack_px)
    }

    /// Where a ray meets the screen plane, in `monitor`'s desktop pixel
    /// coordinates, extrapolated past its edges (no clamping). Used for
    /// fitting and validation, where clamping would hide large errors.
    pub fn plane_px(&self, origin_mm: [f32; 3], dir: [f32; 3], monitor: MonitorId) -> Option<[f64; 2]> {
        let m = self.monitors.get(monitor.0 as usize)?;
        if dir[2] >= -1e-6 || origin_mm[2] <= 0.0 {
            return None;
        }
        let t = -origin_mm[2] / dir[2];
        let desk = [self.camera_mm[0] - (origin_mm[0] + t * dir[0]), self.camera_mm[1] + (origin_mm[1] + t * dir[1])];
        Some([
            f64::from(m.info.left) + f64::from((desk[0] - m.origin_mm[0]) / m.mm_per_px[0]),
            f64::from(m.info.top) + f64::from((desk[1] - m.origin_mm[1]) / m.mm_per_px[1]),
        ])
    }

    /// Desk millimetres -> (monitor, pixel), with `slack_px` tolerance around each monitor.
    fn desk_to_px(&self, desk: [f32; 2], slack_px: i32) -> Option<(MonitorId, DesktopPoint)> {
        let mut best: Option<(usize, f32, DesktopPoint)> = None;
        for (i, m) in self.monitors.iter().enumerate() {
            let px = (desk[0] - m.origin_mm[0]) / m.mm_per_px[0];
            let py = (desk[1] - m.origin_mm[1]) / m.mm_per_px[1];
            let (w, h) = (m.info.width as f32, m.info.height as f32);
            // Distance outside the rectangle, in px (0 when inside).
            let out = (-px).max(px - w).max(0.0).max((-py).max(py - h).max(0.0));
            if out > slack_px as f32 {
                continue;
            }
            let p = DesktopPoint {
                x: m.info.left + px.clamp(0.0, w - 1.0) as i32,
                y: m.info.top + py.clamp(0.0, h - 1.0) as i32,
            };
            if best.as_ref().is_none_or(|b| out < b.1) {
                best = Some((i, out, p));
            }
        }
        best.map(|(i, _, p)| (Self::id(i), p))
    }

    /// Inverse of `intersect` for calibration targets: desktop pixel -> camera-frame mm.
    pub fn to_mm(&self, p: DesktopPoint) -> Option<(MonitorId, [f32; 3])> {
        let id = self.monitor_of(p)?;
        let m = &self.monitors[id.0 as usize];
        let desk = [
            m.origin_mm[0] + (p.x - m.info.left) as f32 * m.mm_per_px[0],
            m.origin_mm[1] + (p.y - m.info.top) as f32 * m.mm_per_px[1],
        ];
        Some((id, [self.camera_mm[0] - desk[0], desk[1] - self.camera_mm[1], 0.0]))
    }

    pub fn monitor_of(&self, p: DesktopPoint) -> Option<MonitorId> {
        self.monitors
            .iter()
            .position(|m| {
                p.x >= m.info.left && p.x < m.info.left + m.info.width && p.y >= m.info.top && p.y < m.info.top + m.info.height
            })
            .map(Self::id)
    }

    /// 3x3 grid per monitor at 10/50/90 % of each axis, monitor by monitor,
    /// snake order within a monitor so consecutive targets are adjacent.
    pub fn calibration_targets(&self) -> Vec<CalibrationTarget> {
        let mut out = Vec::new();
        for (i, m) in self.monitors.iter().enumerate() {
            let at = |fx: f32, fy: f32| DesktopPoint { x: m.info.left + (fx * m.info.width as f32) as i32, y: m.info.top + (fy * m.info.height as f32) as i32 };
            for (row, fy) in [0.1f32, 0.5, 0.9].into_iter().enumerate() {
                let cols = [0.1f32, 0.37, 0.63, 0.9];
                let order: Vec<f32> = if row % 2 == 0 { cols.to_vec() } else { cols.iter().rev().copied().collect() };
                for fx in order {
                    out.push(CalibrationTarget { monitor: Self::id(i), at: at(fx, fy), validation: false });
                }
            }
            // Between the grid points, never on them, so they test interpolation.
            for (fx, fy) in [(0.24f32, 0.7f32), (0.5, 0.3), (0.76, 0.7)] {
                out.push(CalibrationTarget { monitor: Self::id(i), at: at(fx, fy), validation: true });
            }
        }
        out
    }

    /// Pixels per degree of visual angle at the user's distance on `monitor`.
    pub fn px_per_degree(&self, monitor: MonitorId, eye_distance_mm: f32) -> f32 {
        let pitch = self.monitors.get(monitor.0 as usize).map_or(FALLBACK_MM_PER_PX, |m| m.mm_per_px[0]);
        eye_distance_mm.max(200.0) * 1f32.to_radians().tan() / pitch
    }

    /// Physical pixel pitch of `monitor`, mm.
    pub fn mm_per_px(&self, monitor: MonitorId) -> f32 {
        self.monitors.get(monitor.0 as usize).map_or(FALLBACK_MM_PER_PX, |m| m.mm_per_px[0])
    }

    /// Desktop rectangles (left, top, width, height), in monitor-id order.
    pub fn rects(&self) -> Vec<(MonitorId, [i32; 4])> {
        self.monitors
            .iter()
            .enumerate()
            .map(|(i, m)| (Self::id(i), [m.info.left, m.info.top, m.info.width, m.info.height]))
            .collect()
    }

    /// Stable text identity of this layout + mount, for `CalibrationFingerprint`.
    pub fn fingerprint(&self) -> String {
        let mut s = String::new();
        for m in &self.monitors {
            let i = &m.info;
            s.push_str(&format!(
                "{}@{},{},{}x{},{:.0}x{:.0}|",
                i.device_path, i.left, i.top, i.width, i.height, i.width_mm, i.height_mm
            ));
        }
        s.push_str(&format!("cam:{}{:+.0}{:+.0}", self.mount.above_display, self.mount.offset_x_mm, self.mount.offset_y_mm));
        s
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn two_monitors() -> ScreenLayout {
        let d = |n: u32, left: i32| DisplayInfo {
            device_name: format!("\\\\.\\DISPLAY{n}"),
            device_path: format!("mon{n}"),
            left,
            top: 0,
            width: 1920,
            height: 1080,
            width_mm: 530.0,
            height_mm: 300.0,
        };
        ScreenLayout::new(
            vec![d(1, 0), d(2, 1920)],
            CameraMount { above_display: "\\\\.\\DISPLAY1".into(), offset_x_mm: 0.0, offset_y_mm: 10.0 },
        )
    }

    #[test]
    fn to_mm_and_intersect_round_trip() {
        let l = two_monitors();
        let eye = [30.0, 250.0, 600.0];
        for p in [DesktopPoint { x: 100, y: 900 }, DesktopPoint { x: 3700, y: 50 }, DesktopPoint { x: 960, y: 540 }] {
            let (m, t) = l.to_mm(p).unwrap();
            let dir = [t[0] - eye[0], t[1] - eye[1], t[2] - eye[2]];
            let (m2, q) = l.intersect(eye, dir, 0).unwrap();
            assert_eq!(m, m2);
            assert!((q.x - p.x).abs() <= 1 && (q.y - p.y).abs() <= 1, "{p:?} -> {q:?}");
        }
    }

    #[test]
    fn camera_frame_is_mirrored() {
        let l = two_monitors();
        // DISPLAY2 is to the user's right, which is the camera's -x.
        let (_, t) = l.to_mm(DesktopPoint { x: 2500, y: 0 }).unwrap();
        assert!(t[0] < 0.0);
        let (_, t) = l.to_mm(DesktopPoint { x: 960, y: 0 }).unwrap();
        assert!(t[0].abs() < 1.0 && (t[1] - 10.0).abs() < 1.0);
    }

    #[test]
    fn misses_below_the_screens() {
        let l = two_monitors();
        assert!(l.intersect([0.0, 0.0, 600.0], [0.0, 1.0, -0.2], 80).is_none());
    }
}
