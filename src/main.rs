//! gazedot: webcam gaze dot + gaze-attributed window usage log.
//!
//! Shape (see RATIONALE.md): a pure policy core (`policy`) fed by one owner
//! thread (`shell`), which also runs vision inference inline. The only other
//! thread is Media Foundation's callback thread, which does nothing but hand
//! one sample over and wake the loop.
//!
//! Module ownership (each module owns one body of knowledge, not a pipeline stage):
//! - `policy` : all policy. Pure: no I/O, no clocks, no Win32 types.
//! - `gaze`   : gaze math. Observation types, features, the calibrated model, screen geometry. Pure.
//! - `vision` : turning one camera frame into one `gaze::Observation` (models + ROI tracking).
//! - `store`  : the SQLite file: schema, span upserts, calibration persistence, report queries.
//! - `shell`  : every Win32 / Media Foundation call and the loop that drives `policy`.

#![windows_subsystem = "windows"]

mod config;
mod policy;
mod gaze;
mod report;
mod shell;
mod store;
mod vision;

use std::path::PathBuf;

/// Parsed command line. Kept to three verbs on purpose: the app is a
/// background utility; everything else is a hotkey or a tray menu item.
enum Command {
    /// Default. Start tracking; `calibrate_now` opens calibration first.
    Run { calibrate_now: bool, stats: bool },
    /// Print a usage summary from the database (read-only, safe while `Run` is live: WAL).
    Report { day: Option<String>, top: usize },
    /// Measure capture cost per camera rate (and, once vision runs, per tier).
    Bench { seconds: u64 },
    /// Run vision on one raw 640x480 YUY2 file and print what it found;
    /// `--out` writes a PPM with the landmarks drawn.
    VisionCheck { input: PathBuf, out: Option<PathBuf> },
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
        _ => {
            for a in &args {
                anyhow::ensure!(matches!(a.as_str(), "--calibrate" | "--stats"), "unknown argument {a}");
            }
            Ok(Command::Run {
                calibrate_now: args.iter().any(|a| a == "--calibrate"),
                stats: args.iter().any(|a| a == "--stats"),
            })
        }
    }
}

fn main() -> anyhow::Result<()> {
    let paths = config::Paths::resolve()?; // %APPDATA%\gazedot\config.toml, %LOCALAPPDATA%\gazedot\usage.sqlite3
    let cfg = config::Config::load_or_default(&paths.config_file)?;

    match parse_args()? {
        Command::Report { day, top } => {
            shell::attach_parent_console(); // windows subsystem: borrow the caller's console for stdout
            let store = store::Store::open_read_only(&paths.database)?;
            report::print(&store, day.as_deref(), top)
        }
        Command::Bench { seconds } => {
            shell::attach_parent_console();
            shell::bench(&cfg, seconds)
        }
        Command::VisionCheck { input, out } => {
            shell::attach_parent_console();
            vision::check_file(&input, out.as_deref())
        }
        Command::Run { calibrate_now, stats } => {
            init_logging(&paths.log_file, stats);
            // Second instance exits quietly: two loops would fight over the camera and the DB.
            let _instance = shell::SingleInstance::acquire("Local\\gazedot")?;
            shell::run(cfg, &paths, shell::RunOptions { calibrate_now, stats })
        }
    }
}

fn init_logging(_log_file: &PathBuf, _stats: bool) {
    // TODO: tracing_subscriber fmt writer to a single file truncated at 1 MB on startup.
    // No rolling appender: the log is for diagnosing the current run, not history.
    todo!()
}
