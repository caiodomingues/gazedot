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
    pub calibration_dump: PathBuf,
}

impl Paths {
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

pub struct Config {
    pub core: CoreConfig,
    pub camera_mount: CameraMount,
    /// Camera choice by friendly-name substring; `None` = first UVC device.
    pub camera_name: Option<String>,
    pub hotkeys: HotkeyBindings,
    pub overlay: OverlayStyle,
    /// 1-based `\\.\DISPLAYn` to track alone; `None` tracks every display.
    pub tracked_display: Option<u32>,
}

/// The part of the config the dashboard edits and the engine applies live.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub show_in_capture: bool,
    pub opacity: f32,
    pub visible_on_start: bool,
    pub away_after_s: u32,
    pub tracked_display: Option<u32>,
}

impl Config {
    /// Missing file => defaults. Malformed file => error naming the key.
    pub fn load_or_default(path: &Path) -> anyhow::Result<Self> {
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str::<RawConfig>(&text).with_context(|| format!("in {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RawConfig::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Self::validate(raw).with_context(|| format!("in {}", path.display()))
    }

    pub fn settings(&self) -> Settings {
        Settings {
            show_in_capture: self.overlay.show_in_capture,
            opacity: self.overlay.dot_opacity,
            visible_on_start: self.core.dot_visible_on_start,
            away_after_s: self.core.away_after.as_secs() as u32,
            tracked_display: self.tracked_display,
        }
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

        let opacity = dot.opacity.unwrap_or(0.25);
        anyhow::ensure!((0.05..=1.0).contains(&opacity), "dot.opacity must be within 0.05..=1.0");
        let overlay = OverlayStyle {
            target_rgb: parse_color(dot.color.as_deref().unwrap_or("#ff3b30"))?,
            dot_opacity: opacity,
            show_in_capture: dot.show_in_capture.unwrap_or(false),
        };
        let away_after_ms = t.away_after_ms.unwrap_or(4000);
        anyhow::ensure!((1000..=600_000).contains(&away_after_ms), "tracking.away_after_ms must be within 1000..=600000");
        anyhow::ensure!(t.monitor.is_none_or(|n| n >= 1), "tracking.monitor is 1-based");

        let fps = |v: Option<u32>, default: u32, key: &str| -> anyhow::Result<u32> {
            let f = v.unwrap_or(default);
            anyhow::ensure!((1..=30).contains(&f), "tracking.{key} must be within 1..=30");
            Ok(f)
        };
        let ms = |v: Option<u64>, default: u64| Duration::from_millis(v.unwrap_or(default));
        let core = CoreConfig {
            switch_dwell: ms(t.switch_dwell_ms, 600),
            off_screen_dwell: Duration::from_millis(1500),
            away_after: Duration::from_millis(away_after_ms),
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
        Ok(Config { core, camera_mount, camera_name: cam.name, hotkeys, overlay, tracked_display: t.monitor })
    }
}

/// Writes `settings` into the config file, keeping every other key and comment.
/// Nothing is written unless the result still loads.
pub fn save_settings(path: &Path, settings: &Settings) -> anyhow::Result<()> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("in {}", path.display()))?;
    let table = |doc: &mut toml_edit::DocumentMut, name: &str| -> anyhow::Result<()> {
        if !doc.contains_key(name) {
            doc[name] = toml_edit::table();
        }
        anyhow::ensure!(doc[name].is_table(), "[{name}] is not a table in {}", path.display());
        Ok(())
    };
    table(&mut doc, "dot")?;
    table(&mut doc, "tracking")?;
    let opacity = (f64::from(settings.opacity) * 100.0).round() / 100.0;
    doc["dot"]["opacity"] = toml_edit::value(opacity);
    doc["dot"]["visible_on_start"] = toml_edit::value(settings.visible_on_start);
    doc["dot"]["show_in_capture"] = toml_edit::value(settings.show_in_capture);
    doc["tracking"]["away_after_ms"] = toml_edit::value(i64::from(settings.away_after_s) * 1000);
    match settings.tracked_display {
        Some(n) => doc["tracking"]["monitor"] = toml_edit::value(i64::from(n)),
        None => {
            if let Some(t) = doc["tracking"].as_table_mut() {
                t.remove("monitor");
            }
        }
    }
    let out = doc.to_string();
    toml::from_str::<RawConfig>(&out).map_err(anyhow::Error::from).and_then(Config::validate)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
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

    #[test]
    fn saved_settings_load_back_and_keep_other_keys() {
        let dir = std::env::temp_dir().join(format!("gazedot-config-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "# mine\n[dot]\ncolor = \"#00ff00\"\n\n[tracking]\nlog_fps = 5\nmonitor = 2\n").unwrap();
        let want = Settings { show_in_capture: true, opacity: 0.4, visible_on_start: true, away_after_s: 9, tracked_display: Some(1) };
        save_settings(&path, &want).unwrap();
        let c = Config::load_or_default(&path).unwrap();
        assert_eq!(c.settings(), want);
        assert_eq!(c.core.log_fps, 5);
        assert_eq!(c.overlay.target_rgb, [0, 255, 0]);
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("# mine"));

        save_settings(&path, &Settings { tracked_display: None, ..want }).unwrap();
        assert_eq!(Config::load_or_default(&path).unwrap().tracked_display, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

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
    above_display: Option<u32>,
    offset_x_mm: Option<f32>,
    offset_y_mm: Option<f32>,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawHotkeys {
    toggle_dot: Option<String>,
    calibrate: Option<String>,
    pause: Option<String>,
    dashboard: Option<String>,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDot {
    color: Option<String>,
    opacity: Option<f32>,
    visible_on_start: Option<bool>,
    show_in_capture: Option<bool>,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawTracking {
    switch_dwell_ms: Option<u64>,
    away_after_ms: Option<u64>,
    checkpoint_s: Option<u64>,
    dot_fps: Option<u32>,
    log_fps: Option<u32>,
    sleep_after_min: Option<u64>,
    monitor: Option<u32>,
}
