//! gazedot: webcam gaze dot + gaze-attributed window usage log.
//!
//! Shape (see RATIONALE.md): a pure policy core (`policy`) fed by one owner
//! thread (`shell`), which also runs vision inference inline. The dashboard
//! app owns the main thread and talks to that engine thread through
//! `shell::EngineHandle`.
//!
//! Module ownership (each module owns one body of knowledge, not a pipeline stage):
//! - `policy` : all policy. Pure: no I/O, no clocks, no Win32 types.
//! - `gaze`   : gaze math. Observation types, features, the calibrated model, screen geometry. Pure.
//! - `vision` : turning one camera frame into one `gaze::Observation` (models + ROI tracking).
//! - `store`  : the SQLite file: schema, span upserts, calibration persistence, report queries.
//! - `shell`  : every Win32 / Media Foundation call and the loop that drives `policy`.

pub mod config;
pub mod gaze;
pub mod policy;
pub mod report;
pub mod shell;
pub mod store;
pub mod vision;
