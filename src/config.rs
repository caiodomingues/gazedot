//! User configuration: `%APPDATA%\gazedot\config.toml`, every key optional.
//!
//! The file is parsed into `RawConfig` (serde, all `Option`) and validated
//! once into `Config` (domain types, no options left). Nothing past this
//! module ever sees TOML or a missing value, per boundary-discipline.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

use crate::policy::CoreConfig;
use crate::gaze::CameraMount;
use crate::policy::UserAction;
use crate::shell::{Chord, HotkeyAction, HotkeyBindings, OverlayStyle};

pub struct Paths {
    pub config_file: PathBuf,
    pub database: PathBuf,
    pub log_file: PathBuf,
    /// Raw samples of every calibration run, accepted or not, one file per run.
    pub calibration_dump: PathBuf,
}

impl Paths {
    /// Config is roaming (`%APPDATA%`), data is machine-local (`%LOCALAPPDATA%`):
    /// the database and calibration are tied to this camera and these monitors.
    pub fn resolve() -> anyhow::Result<Self> {
        let roaming = dirs::config_dir().ok_or_else(|| anyhow::anyhow!("%APPDATA% is not set"))?.join("gazedot");
        let local = dirs::data_local_dir().ok_or_else(|| anyhow::anyhow!("%LOCALAPPDATA% is not set"))?.join("gazedot");
        Ok(Paths {
            config_file: roaming.join("config.toml"),
            database: local.join("usage.sqlite3"),
            log_file: local.join("gazedot.log"),
            calibration_dump: local.join("calibrations"),
        })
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
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str::<RawConfig>(&text).with_context(|| format!("in {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RawConfig::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Self::validate(raw).with_context(|| format!("in {}", path.display()))
    }

    fn validate(raw: RawConfig) -> anyhow::Result<Self> {
        let cam = raw.camera.unwrap_or_default();
        let keys = raw.hotkeys.unwrap_or_default();
        let dot = raw.dot.unwrap_or_default();
        let t = raw.tracking.unwrap_or_default();

        let chord = |v: Option<String>, default: &str| Chord::parse(v.as_deref().unwrap_or(default)).map_err(anyhow::Error::msg);
        let hotkeys = HotkeyBindings {
            chords: [
                (HotkeyAction::User(UserAction::ToggleDot), chord(keys.toggle_dot, "Ctrl+Alt+G")?),
                (HotkeyAction::User(UserAction::Calibrate), chord(keys.calibrate, "Ctrl+Alt+C")?),
                (HotkeyAction::User(UserAction::TogglePause), chord(keys.pause, "Ctrl+Alt+P")?),
                (HotkeyAction::OpenDashboard, chord(keys.dashboard, "Ctrl+Alt+D")?),
            ],
        };
        anyhow::ensure!(
            hotkeys.chords.iter().enumerate().all(|(i, a)| hotkeys.chords[..i].iter().all(|b| a.1 != b.1)),
            "two hotkeys use the same chord"
        );

        let opacity = dot.opacity.unwrap_or(0.55);
        anyhow::ensure!((0.05..=1.0).contains(&opacity), "dot.opacity must be within 0.05..=1.0");
        let diameter = dot.diameter_px.unwrap_or(18);
        anyhow::ensure!((4..=128).contains(&diameter), "dot.diameter_px must be within 4..=128");
        let overlay = OverlayStyle { dot_diameter_px: diameter, dot_rgb: parse_color(dot.color.as_deref().unwrap_or("#ff3b30"))?, dot_opacity: opacity };

        let fps = |v: Option<u32>, default: u32, key: &str| -> anyhow::Result<u32> {
            let f = v.unwrap_or(default);
            anyhow::ensure!((1..=30).contains(&f), "tracking.{key} must be within 1..=30");
            Ok(f)
        };
        let ms = |v: Option<u64>, default: u64| Duration::from_millis(v.unwrap_or(default));
        let core = CoreConfig {
            switch_dwell: ms(t.switch_dwell_ms, 600),
            off_screen_dwell: Duration::from_millis(1500),
            away_after: ms(t.away_after_ms, 4000),
            input_grace: Duration::from_secs(10),
            checkpoint_every: Duration::from_secs(t.checkpoint_s.unwrap_or(30).clamp(5, 600)),
            dot_fps: fps(t.dot_fps, 30, "dot_fps")?,
            log_fps: fps(t.log_fps, 10, "log_fps")?,
            reacquire_fps: 10,
            sleep_after: Duration::from_secs(60 * t.sleep_after_min.unwrap_or(20).max(1)),
            dot_visible_on_start: dot.visible_on_start.unwrap_or(false),
        };

        let display = cam.above_display.unwrap_or(1);
        anyhow::ensure!(display >= 1, "camera.above_display is 1-based");
        let camera_mount = CameraMount {
            above_display: format!("\\\\.\\DISPLAY{display}"),
            offset_x_mm: cam.offset_x_mm.unwrap_or(0.0),
            offset_y_mm: cam.offset_y_mm.unwrap_or(10.0),
        };
        Ok(Config { core, camera_mount, camera_name: cam.name, hotkeys, overlay })
    }
}

fn parse_color(s: &str) -> anyhow::Result<[u8; 3]> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    anyhow::ensure!(hex.len() == 6, "dot.color must be #rrggbb, got {s:?}");
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| anyhow::anyhow!("dot.color must be #rrggbb, got {s:?}"));
    Ok([byte(0)?, byte(2)?, byte(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let c = Config::validate(toml::from_str("").unwrap()).unwrap();
        assert_eq!(c.core.log_fps, 10);
        assert_eq!(c.camera_mount.above_display, r"\\.\DISPLAY1");
    }

    #[test]
    fn typos_are_errors() {
        assert!(toml::from_str::<RawConfig>("[dot]\ncolour = \"#fff\"").is_err());
        let raw = toml::from_str::<RawConfig>("[hotkeys]\ntoggle_dot = \"Ctrl+Alt+P\"").unwrap();
        assert!(Config::validate(raw).is_err());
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

#[derive(serde::Deserialize, Default)]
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

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawHotkeys {
    toggle_dot: Option<String>, // default "Ctrl+Alt+G"
    calibrate: Option<String>,  // default "Ctrl+Alt+C"
    pause: Option<String>,      // default "Ctrl+Alt+P"
    dashboard: Option<String>,  // default "Ctrl+Alt+D"
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDot {
    diameter_px: Option<u32>, // default 18 (at 100% scale; multiplied by monitor DPI scale)
    color: Option<String>,    // default "#ff3b30"
    opacity: Option<f32>,     // default 0.55
    visible_on_start: Option<bool>, // default false
}

#[derive(serde::Deserialize, Default)]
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
