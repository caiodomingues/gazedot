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
pub struct MonitorId(u8);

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
    id: MonitorId,
    info: DisplayInfo,
    /// Top-left corner of the active area in the camera frame, mm.
    origin_mm: [f32; 3],
    /// mm per physical pixel along x and y (from width_mm / width).
    mm_per_px: [f32; 2],
}

/// Immutable once built. Rebuilt (never mutated) on WM_DISPLAYCHANGE.
#[derive(Debug)]
pub struct ScreenLayout {
    monitors: Vec<Monitor>,
    mount: CameraMount,
}

impl ScreenLayout {
    /// Lays the monitors out on the z = 0 plane using their pixel rectangles
    /// and mm-per-px, anchored so that the camera (origin) is at
    /// `mount.offset` above the top-centre of `mount.above_display`.
    ///
    /// Monitors with unknown physical size get 0.2767 mm/px (24" 1080p) and a
    /// warning in the log; the residual affine covers the error.
    pub fn new(displays: Vec<DisplayInfo>, mount: CameraMount) -> Self {
        // TODO:
        //   anchor = display named mount.above_display (fallback: primary at (0,0))
        //   for each display d:
        //     mm_per_px = (d.width_mm / d.width, d.height_mm / d.height)   (fallback constant)
        //     // pixel-space offset from anchor's top-centre, converted with the anchor's mm/px
        //     // for the horizontal gap and each monitor's own mm/px for its extent:
        //     origin_x = (d.left - (anchor.left + anchor.width/2)) * anchor_mm_per_px.x - mount.offset_x_mm
        //     origin_y = (d.top - anchor.top) * anchor_mm_per_px.y + mount.offset_y_mm
        //     origin_mm = [origin_x, origin_y, 0.0]
        todo!()
    }

    /// Intersects a gaze ray with the monitor planes. Returns the monitor hit
    /// and the desktop pixel, or `None` when the ray misses every monitor
    /// (keyboard, phone, window behind the desk): that is `OffScreen`, not an error.
    /// A margin of `slack_px` outside the bezel still counts as on that
    /// monitor (clamped), because 2-4 degrees of error near an edge is normal.
    pub fn intersect(&self, origin_mm: [f32; 3], dir: [f32; 3], slack_px: i32) -> Option<(MonitorId, DesktopPoint)> {
        // TODO: plane z = 0: t = -origin.z / dir.z (reject dir.z >= 0: looking away from screens);
        //   hit = origin + t*dir; for each monitor convert to px, accept if inside rect expanded by slack, clamp.
        todo!()
    }

    /// Inverse of `intersect` for calibration targets: desktop pixel -> camera-frame mm.
    pub fn to_mm(&self, p: DesktopPoint) -> Option<(MonitorId, [f32; 3])> {
        todo!()
    }

    pub fn monitor_of(&self, p: DesktopPoint) -> Option<MonitorId> {
        todo!()
    }

    /// Calibration target positions: a 3x3 grid per monitor at 10/50/90 % of
    /// each axis, ordered monitor by monitor, snake order within a monitor so
    /// consecutive targets are adjacent (shorter saccades, steadier samples).
    pub fn calibration_targets(&self) -> Vec<DesktopPoint> {
        todo!()
    }

    /// Approximate pixels per degree of visual angle at the user's distance;
    /// converts the fixation detector's dispersion threshold from degrees to pixels.
    pub fn px_per_degree(&self, eye_distance_mm: f32) -> f32 {
        todo!()
    }

    /// Stable text identity of this layout + mount, for `CalibrationFingerprint`.
    /// Built from `device_path`, rects and mm sizes, plus the mount.
    pub fn fingerprint(&self) -> String {
        todo!()
    }
}
