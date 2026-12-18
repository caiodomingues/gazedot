//! User configuration: `%APPDATA%\gazedot\config.toml`, every key optional.
//!
//! The file is parsed into `RawConfig` (serde, all `Option`) and validated
//! once into `Config` (domain types, no options left). Nothing past this
//! module ever sees TOML or a missing value, per boundary-discipline.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::policy::CoreConfig;
use crate::gaze::CameraMount;
use crate::shell::{HotkeyBindings, OverlayStyle};

pub struct Paths {
    pub config_file: PathBuf,
    pub database: PathBuf,
    pub log_file: PathBuf,
    /// `%LOCALAPPDATA%\gazedot\models`; filled by `scripts/fetch-models.ps1`.
    pub models_dir: PathBuf,
}

impl Paths {
    /// Config is roaming (`%APPDATA%`), data is machine-local (`%LOCALAPPDATA%`):
    /// the database and calibration are tied to this camera and these monitors.
    pub fn resolve() -> anyhow::Result<Self> {
        todo!()
    }
}

/// Fully validated configuration. Each field is owned by exactly one consumer.
pub struct Config {
    /// Policy knobs; handed to `policy::Core::new` and never read by the shell.
    pub core: CoreConfig,
    /// Where the camera sits relative to the monitors; feeds `gaze::ScreenLayout`.
    pub camera_mount: CameraMount,
    /// Camera choice by friendly-name substring; `None` = first UVC device.
    pub camera_name: Option<String>,
    pub hotkeys: HotkeyBindings,
    pub overlay: OverlayStyle,
}

impl Config {
    /// Missing file => defaults. Malformed file => error naming the key; the
    /// app refuses to start rather than silently ignoring a typo'd hotkey.
    pub fn load_or_default(path: &Path) -> anyhow::Result<Self> {
        todo!()
    }
}

/// Mirror of the TOML. Private: only `Config::load_or_default` reads it.
#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    camera: Option<RawCamera>,
    hotkeys: Option<RawHotkeys>,
    dot: Option<RawDot>,
    tracking: Option<RawTracking>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCamera {
    name: Option<String>,
    /// Which monitor the camera sits on, 1-based Windows display number. Default 1.
    above_display: Option<u32>,
    /// Horizontal offset of the lens from that monitor's top-centre, mm (+ right). Default 0.
    offset_x_mm: Option<f32>,
    /// Lens height above the monitor's top edge, mm. Default 10.
    offset_y_mm: Option<f32>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHotkeys {
    toggle_dot: Option<String>, // default "Ctrl+Alt+G"
    calibrate: Option<String>,  // default "Ctrl+Alt+C"
    pause: Option<String>,      // default "Ctrl+Alt+P"
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDot {
    diameter_px: Option<u32>, // default 18 (at 100% scale; multiplied by monitor DPI scale)
    color: Option<String>,    // default "#ff3b30"
    opacity: Option<f32>,     // default 0.55
    visible_on_start: Option<bool>, // default false
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTracking {
    /// Minimum dwell before a span switches window, ms. Default 600.
    switch_dwell_ms: Option<u64>,
    /// No face for this long => `away`. Default 4000.
    away_after_ms: Option<u64>,
    /// Open-span checkpoint interval, s. Bounds data lost on crash. Default 30.
    checkpoint_s: Option<u64>,
    /// Frame rate while the dot is visible. Default 30.
    dot_fps: Option<u32>,
    /// Frame rate while only logging (dot hidden). Default 10.
    log_fps: Option<u32>,
    /// Away this long with no input closes the camera until the next input, min. Default 20.
    sleep_after_min: Option<u64>,
}
