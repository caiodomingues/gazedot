use serde::{Deserialize, Serialize};

/// A point in virtual-desktop *physical* pixels (the process is per-monitor
/// DPI aware v2, so these equal what `WindowFromPoint`/`SetWindowPos` take).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DesktopPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MonitorId(pub(crate) u8);

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CalibrationTarget {
    pub monitor: MonitorId,
    pub at: DesktopPoint,
    pub validation: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    /// `\\.\DISPLAY1` etc.; not stable enough to fingerprint.
    pub device_name: String,
    /// Monitor device interface path (`EnumDisplayDevicesW` with
    /// `EDD_GET_DEVICE_INTERFACE_NAME`); identifies the physical monitor.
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraMount {
    pub above_display: String,
    pub offset_x_mm: f32,
    pub offset_y_mm: f32,
}

#[derive(Debug)]
struct Monitor {
    info: DisplayInfo,
    origin_mm: [f32; 2],
    mm_per_px: [f32; 2],
}

/// Camera frame: +x image right (the user's left), +y down, +z toward the user;
/// the screens lie in z = 0.
#[derive(Debug)]
pub struct ScreenLayout {
    monitors: Vec<Monitor>,
    mount: CameraMount,
    camera_mm: [f32; 2],
}

const FALLBACK_MM_PER_PX: f32 = 0.2767;

impl ScreenLayout {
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

    /// Keeps only the displays `keep` accepts, after the camera anchor is placed;
    /// unchanged when it accepts none.
    pub fn restricted_to(mut self, keep: impl Fn(&DisplayInfo) -> bool) -> Self {
        if self.monitors.iter().any(|m| keep(&m.info)) {
            self.monitors.retain(|m| keep(&m.info));
        }
        self
    }

    pub fn displays(&self) -> impl Iterator<Item = (MonitorId, &DisplayInfo)> {
        self.monitors.iter().enumerate().map(|(i, m)| (Self::id(i), &m.info))
    }

    fn id(i: usize) -> MonitorId {
        MonitorId(i as u8)
    }

    pub fn monitor_ids(&self) -> impl Iterator<Item = MonitorId> + '_ {
        (0..self.monitors.len()).map(Self::id)
    }

    /// `None` when the ray misses every monitor. Up to `slack_px` outside a monitor counts as on it, clamped.
    pub fn intersect(&self, origin_mm: [f32; 3], dir: [f32; 3], slack_px: i32) -> Option<(MonitorId, DesktopPoint)> {
        if dir[2] >= -1e-6 || origin_mm[2] <= 0.0 {
            return None;
        }
        let t = -origin_mm[2] / dir[2];
        let hit = [origin_mm[0] + t * dir[0], origin_mm[1] + t * dir[1]];
        self.desk_to_px([self.camera_mm[0] - hit[0], self.camera_mm[1] + hit[1]], slack_px)
    }

    /// In `monitor`'s desktop pixels, extrapolated past its edges without clamping.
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

    fn desk_to_px(&self, desk: [f32; 2], slack_px: i32) -> Option<(MonitorId, DesktopPoint)> {
        let mut best: Option<(usize, f32, DesktopPoint)> = None;
        for (i, m) in self.monitors.iter().enumerate() {
            let px = (desk[0] - m.origin_mm[0]) / m.mm_per_px[0];
            let py = (desk[1] - m.origin_mm[1]) / m.mm_per_px[1];
            let (w, h) = (m.info.width as f32, m.info.height as f32);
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

    /// Desktop pixel -> camera-frame mm.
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
            for (fx, fy) in [(0.24f32, 0.7f32), (0.5, 0.3), (0.76, 0.7)] {
                out.push(CalibrationTarget { monitor: Self::id(i), at: at(fx, fy), validation: true });
            }
        }
        out
    }

    pub fn px_per_degree(&self, monitor: MonitorId, eye_distance_mm: f32) -> f32 {
        let pitch = self.monitors.get(monitor.0 as usize).map_or(FALLBACK_MM_PER_PX, |m| m.mm_per_px[0]);
        eye_distance_mm.max(200.0) * 1f32.to_radians().tan() / pitch
    }

    pub fn mm_per_px(&self, monitor: MonitorId) -> f32 {
        self.monitors.get(monitor.0 as usize).map_or(FALLBACK_MM_PER_PX, |m| m.mm_per_px[0])
    }

    pub fn rects(&self) -> Vec<(MonitorId, [i32; 4])> {
        self.monitors
            .iter()
            .enumerate()
            .map(|(i, m)| (Self::id(i), [m.info.left, m.info.top, m.info.width, m.info.height]))
            .collect()
    }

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
    fn restricting_keeps_the_camera_anchor() {
        let p = DesktopPoint { x: 2500, y: 400 };
        let full = two_monitors().to_mm(p).unwrap().1;
        let only2 = two_monitors().restricted_to(|d| d.device_path == "mon2");
        assert_eq!(only2.monitor_ids().count(), 1);
        assert_eq!(only2.to_mm(p).unwrap().1, full);
        assert!(only2.to_mm(DesktopPoint { x: 100, y: 100 }).is_none());
        assert_eq!(two_monitors().restricted_to(|_| false).monitor_ids().count(), 2);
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
