//! The SQLite file. Owns the schema, the mapping between domain types and
//! rows, and every SQL string. Nothing outside this module sees `rusqlite`.
//!
//! Write volume is tiny by design: one upsert when a span opens, one per
//! checkpoint (30 s), one on close. A typical day is a few thousand rows.
//! WAL + synchronous=NORMAL: commits do not fsync, the WAL is fsynced at
//! checkpoint; a power cut may lose the last few commits, a process crash loses none.
//! Each upsert is its own implicit transaction; no long-lived transaction
//! means `gazedot report` can read concurrently.

use std::path::Path;

use crate::policy::{Activity, ActivityKind, SessionId, StoreOp, WallMs};
use crate::gaze::{CalibrationFingerprint, CalibrationSet};

pub struct Store {
    conn: rusqlite::Connection,
}

/// One line of `gazedot report`.
pub struct UsageLine {
    /// Executable file name (not path), or the activity name for non-attending rows.
    pub label: String,
    pub total_ms: i64,
    pub spans: u32,
}

pub struct DaySummary {
    /// One entry per `ActivityKind::ALL`, in that order (zero when absent).
    pub by_activity: Vec<(ActivityKind, i64)>,
    pub top_apps: Vec<UsageLine>,
    pub top_windows: Vec<UsageLine>,
}

impl Store {
    /// Opens or creates; applies pragmas and migrations (by `user_version`).
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        // TODO: create parent dir; Connection::open; pragmas; if user_version == 0 { execute_batch(include_str!("schema.sql")); user_version = 1 }
        //   then INSERT OR IGNORE INTO activities(name) for every ActivityKind::ALL.
        todo!()
    }

    pub fn open_read_only(path: &Path) -> anyhow::Result<Self> {
        todo!()
    }

    pub fn begin_session(&mut self, started: WallMs, app_version: &str) -> anyhow::Result<SessionId> {
        todo!()
    }

    /// Best-effort; a missing `ended_ms` only means "did not exit cleanly".
    pub fn end_session(&mut self, id: SessionId, ended: WallMs) -> anyhow::Result<()> {
        todo!()
    }

    /// The single write path for policy output. Idempotent per `StoreOp` docs.
    pub fn apply(&mut self, op: &StoreOp) -> anyhow::Result<()> {
        // TODO:
        //   UpsertSpan(row) => INSERT INTO spans(...) VALUES (...)
        //                      ON CONFLICT(session_id, seq) DO UPDATE SET end_ms = excluded.end_ms
        //                      (only end moves; start/activity/title are fixed at open)
        //   SaveCalibration(set) => one transaction: INSERT INTO calibrations(fingerprint, created_ms, samples);
        //                           DELETE rows of that fingerprint beyond the newest KEEP_PER_FINGERPRINT
        //   Prepared statements cached via conn.prepare_cached.
        todo!()
    }

    pub fn calibration_for(&self, fp: &CalibrationFingerprint) -> anyhow::Result<Option<CalibrationSet>> {
        // TODO: newest row WHERE fingerprint = json(fp); a row that fails to deserialize
        //   (older serde shape) is treated as absent and logged, never as an error that blocks startup.
        todo!()
    }

    /// Local-day summary. Spans crossing midnight are clipped to the day in SQL
    /// (max(start, day_start), min(end, day_end)).
    pub fn day_summary(&self, day_start: WallMs, day_end: WallMs, top: usize) -> anyhow::Result<DaySummary> {
        todo!()
    }
}

/// Domain -> columns, in one place: (activity, exe, title).
fn activity_columns(a: &Activity) -> (&'static str, Option<&str>, Option<&str>) {
    match a {
        Activity::Attending(w) => (a.kind().as_str(), Some(&w.exe), Some(&w.title)),
        _ => (a.kind().as_str(), None, None),
    }
}

const KEEP_PER_FINGERPRINT: u32 = 5;
