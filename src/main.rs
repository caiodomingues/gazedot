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
}

fn parse_args() -> anyhow::Result<Command> {
    // TODO: hand-rolled parse; no clap (binary size, startup time).
    //   gazedot                      -> Run { calibrate_now: false, stats: false }
    //   gazedot --calibrate          -> Run { calibrate_now: true, .. }
    //   gazedot --stats              -> Run { stats: true, .. }  (per-minute CPU/RSS/fps lines in the log)
    //   gazedot report [--day D] [--top N]
    todo!()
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
