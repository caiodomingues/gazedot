//! `gazedot-cli`: measurement and reporting tools around the tracker library.
//! The tracker itself runs inside the dashboard app (app/src-tauri).

use gazedot::{config, report, shell, store, vision};
use std::path::PathBuf;

enum Command {
    /// Print a usage summary from the database (read-only, safe while the app runs: WAL).
    Report { day: Option<String>, top: usize },
    /// Measure capture cost per camera rate (and, once vision runs, per tier).
    Bench { seconds: u64 },
    /// Run vision on one raw 640x480 YUY2 file and print what it found;
    /// `--out` writes a PPM with the landmarks drawn.
    VisionCheck { input: PathBuf, out: Option<PathBuf> },
    /// Re-evaluate the last calibration run (or FILE) against model variants.
    CalibEval { input: Option<PathBuf> },
}

fn parse_args() -> anyhow::Result<Command> {
    parse(std::env::args().skip(1))
}

/// Hand-rolled: three verbs do not justify an argument-parsing dependency.
fn parse(args: impl Iterator<Item = String>) -> anyhow::Result<Command> {
    let args: Vec<String> = args.collect();
    let value = |flag: &str| -> anyhow::Result<Option<&str>> {
        match args.iter().position(|a| a == flag) {
            Some(i) => args.get(i + 1).map(|v| Some(v.as_str())).ok_or_else(|| anyhow::anyhow!("{flag} needs a value")),
            None => Ok(None),
        }
    };
    let known = |allowed: &[&str]| -> anyhow::Result<()> {
        let mut i = 1;
        while i < args.len() {
            anyhow::ensure!(allowed.contains(&args[i].as_str()), "unknown argument {}", args[i]);
            i += if args[i].starts_with("--") && matches!(args[i].as_str(), "--day" | "--top" | "--seconds") { 2 } else { 1 };
        }
        Ok(())
    };
    match args.first().map(String::as_str) {
        Some("report") => {
            known(&["--day", "--top"])?;
            Ok(Command::Report {
                day: value("--day")?.map(str::to_owned),
                top: value("--top")?.map(str::parse).transpose()?.unwrap_or(15),
            })
        }
        Some("bench") => {
            known(&["--seconds"])?;
            Ok(Command::Bench { seconds: value("--seconds")?.map(str::parse).transpose()?.unwrap_or(10) })
        }
        Some("vision-check") => {
            let input = args.get(1).filter(|a| !a.starts_with("--")).ok_or_else(|| anyhow::anyhow!("vision-check needs a .yuy2 file"))?;
            Ok(Command::VisionCheck { input: input.into(), out: value("--out")?.map(PathBuf::from) })
        }
        Some("calib-eval") => Ok(Command::CalibEval { input: args.get(1).map(PathBuf::from) }),
        _ => anyhow::bail!("usage: gazedot-cli report [--day YYYY-MM-DD] [--top N] | bench [--seconds N] | vision-check FILE.yuy2 [--out FILE.ppm] | calib-eval [FILE.json]"),
    }
}

fn main() -> anyhow::Result<()> {
    let paths = config::Paths::resolve()?; // %APPDATA%\gazedot\config.toml, %LOCALAPPDATA%\gazedot\usage.sqlite3
    let cfg = config::Config::load_or_default(&paths.config_file)?;

    match parse_args()? {
        Command::Report { day, top } => {
            let store = store::Store::open_read_only(&paths.database)?;
            report::print(&store, day.as_deref(), top)
        }
        Command::Bench { seconds } => {
            shell::bench(&cfg, seconds)
        }
        Command::CalibEval { input } => {
            let path = input.unwrap_or_else(|| paths.calibration_dump.clone());
            let set: gazedot::gaze::CalibrationSet = serde_json::from_slice(&std::fs::read(&path)?)?;
            let layout = shell::screen_layout(cfg.camera_mount.clone());
            print!("{}", gazedot::gaze::diagnose_calibration(&set, &layout));
            Ok(())
        }
        Command::VisionCheck { input, out } => {
            vision::check_file(&input, out.as_deref())
        }
    }
}

