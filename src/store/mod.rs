//! The SQLite file. Owns the schema, the mapping between domain types and
//! rows, and every SQL string. Nothing outside this module sees `rusqlite`.
//!
//! Write volume is tiny by design: one upsert when a span opens, one per
//! checkpoint (30 s), one on close.
//! WAL + synchronous=NORMAL: a process crash loses no commit; a power cut may
//! lose commits since the last WAL checkpoint. Each upsert is its own implicit
//! transaction, so `gazedot report` can read concurrently.

use std::path::Path;

use anyhow::Context;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::gaze::{CalibrationFingerprint, CalibrationSample, CalibrationSet};
use crate::policy::{Activity, ActivityKind, SessionId, StoreOp, WallMs};

pub struct Store {
    conn: Connection,
}

/// One line of `gazedot report`.
#[derive(Debug, PartialEq)]
pub struct UsageLine {
    /// Executable file name (not path), or `exe  "title"` for windows.
    pub label: String,
    pub total_ms: i64,
    pub spans: u32,
}

#[derive(Debug)]
pub struct DaySummary {
    /// One entry per `ActivityKind::ALL`, in that order (zero when absent).
    pub by_activity: Vec<(ActivityKind, i64)>,
    pub top_apps: Vec<UsageLine>,
    pub top_windows: Vec<UsageLine>,
}

const SCHEMA_VERSION: i64 = 1;
const KEEP_PER_FINGERPRINT: i64 = 5;

impl Store {
    /// Opens or creates; applies pragmas and the schema.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=200; PRAGMA foreign_keys=ON;",
        )?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            conn.execute_batch(include_str!("schema.sql"))?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        } else if version > SCHEMA_VERSION {
            anyhow::bail!("database schema v{version} is newer than this build (v{SCHEMA_VERSION})");
        }
        {
            let mut insert = conn.prepare("INSERT OR IGNORE INTO activities(name) VALUES (?1)")?;
            for k in ActivityKind::ALL {
                insert.execute([k.as_str()])?;
            }
        }
        Ok(Store { conn })
    }

    pub fn open_read_only(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_millis(200))?;
        Ok(Store { conn })
    }

    pub fn begin_session(&mut self, started: WallMs, app_version: &str) -> anyhow::Result<SessionId> {
        self.conn
            .execute("INSERT INTO sessions(started_ms, app_version) VALUES (?1, ?2)", params![started.0, app_version])?;
        Ok(SessionId(self.conn.last_insert_rowid()))
    }

    /// Best-effort; a missing `ended_ms` only means "did not exit cleanly".
    pub fn end_session(&mut self, id: SessionId, ended: WallMs) -> anyhow::Result<()> {
        self.conn.execute("UPDATE sessions SET ended_ms = ?2 WHERE id = ?1", params![id.0, ended.0])?;
        Ok(())
    }

    /// The single write path for policy output. Every op is idempotent.
    pub fn apply(&mut self, op: &StoreOp) -> anyhow::Result<()> {
        match op {
            StoreOp::UpsertSpan(row) => {
                let (activity, exe, title) = activity_columns(&row.activity);
                self.conn
                    .prepare_cached(
                        "INSERT INTO spans(session_id, seq, start_ms, end_ms, activity, exe, title)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT(session_id, seq) DO UPDATE SET end_ms = excluded.end_ms",
                    )?
                    .execute(params![row.session.0, row.seq, row.start.0, row.end.0, activity, exe, title])?;
            }
            StoreOp::SaveCalibration(set) => {
                let fp = serde_json::to_string(&set.fingerprint)?;
                let samples = serde_json::to_string(&set.samples)?;
                let created = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let tx = self.conn.transaction()?;
                tx.execute(
                    "INSERT INTO calibrations(fingerprint, created_ms, samples) VALUES (?1, ?2, ?3)",
                    params![fp, created, samples],
                )?;
                tx.execute(
                    "DELETE FROM calibrations WHERE fingerprint = ?1 AND id NOT IN
                       (SELECT id FROM calibrations WHERE fingerprint = ?1 ORDER BY created_ms DESC, id DESC LIMIT ?2)",
                    params![fp, KEEP_PER_FINGERPRINT],
                )?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    /// The newest calibration for exactly this fingerprint. A row that no
    /// longer deserializes is treated as absent: it must never block startup.
    pub fn calibration_for(&self, fp: &CalibrationFingerprint) -> anyhow::Result<Option<CalibrationSet>> {
        let key = serde_json::to_string(fp)?;
        let samples: Option<String> = self
            .conn
            .query_row(
                "SELECT samples FROM calibrations WHERE fingerprint = ?1 ORDER BY created_ms DESC, id DESC LIMIT 1",
                [&key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(samples.and_then(|s| match serde_json::from_str::<Vec<CalibrationSample>>(&s) {
            Ok(samples) => Some(CalibrationSet { fingerprint: fp.clone(), samples }),
            Err(e) => {
                tracing::warn!(%e, "stored calibration no longer parses; ignoring it");
                None
            }
        }))
    }

    /// Spans crossing the day bounds are clipped to them in SQL.
    pub fn day_summary(&self, day_start: WallMs, day_end: WallMs, top: usize) -> anyhow::Result<DaySummary> {
        const CLIPPED: &str = "MAX(0, MIN(end_ms, ?2) - MAX(start_ms, ?1))";
        let mut by_activity: Vec<(ActivityKind, i64)> = ActivityKind::ALL.iter().map(|k| (*k, 0)).collect();
        {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT activity, SUM({CLIPPED}) FROM spans WHERE end_ms > ?1 AND start_ms < ?2 GROUP BY activity"
            ))?;
            let rows = stmt.query_map(params![day_start.0, day_end.0], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (name, ms) = row?;
                if let Some(slot) = by_activity.iter_mut().find(|(k, _)| k.as_str() == name) {
                    slot.1 = ms;
                }
            }
        }
        let lines = |sql: String| -> anyhow::Result<Vec<UsageLine>> {
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![day_start.0, day_end.0, top as i64], |r| {
                Ok(UsageLine { label: r.get(0)?, total_ms: r.get(1)?, spans: r.get(2)? })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        };
        // File name from a Windows path: everything after the last backslash.
        const EXE_NAME: &str = "replace(exe, rtrim(exe, replace(exe, '\\', '')), '')";
        let top_apps = lines(format!(
            "SELECT {EXE_NAME} AS app, SUM({CLIPPED}) AS ms, COUNT(*) FROM spans
             WHERE activity = 'attending' AND end_ms > ?1 AND start_ms < ?2
             GROUP BY lower(app) ORDER BY ms DESC LIMIT ?3"
        ))?;
        let top_windows = lines(format!(
            "SELECT {EXE_NAME} || '  \"' || title || '\"' AS win, SUM({CLIPPED}) AS ms, COUNT(*) FROM spans
             WHERE activity = 'attending' AND end_ms > ?1 AND start_ms < ?2
             GROUP BY win ORDER BY ms DESC LIMIT ?3"
        ))?;
        Ok(DaySummary { by_activity, top_apps, top_windows })
    }
}

/// Domain -> columns, in one place: (activity, exe, title).
fn activity_columns(a: &Activity) -> (&'static str, Option<&str>, Option<&str>) {
    match a {
        Activity::Attending(w) => (a.kind().as_str(), Some(&w.exe), Some(&w.title)),
        _ => (a.kind().as_str(), None, None),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::policy::{SpanRow, WindowIdentity};

    fn span(seq: u32, start: i64, end: i64, activity: Activity) -> StoreOp {
        StoreOp::UpsertSpan(SpanRow { session: SessionId(1), seq, start: WallMs(start), end: WallMs(end), activity })
    }

    fn code(title: &str) -> Activity {
        Activity::Attending(WindowIdentity {
            hwnd: 1,
            pid: 1,
            exe: Arc::from("C:\\Program Files\\Code\\Code.exe"),
            title: title.into(),
        })
    }

    #[test]
    fn every_activity_kind_is_storable() {
        let mut s = Store::open_in_memory().unwrap();
        let id = s.begin_session(WallMs(0), "test").unwrap();
        assert_eq!(id, SessionId(1));
        let all = [code("x"), Activity::Present, Activity::OffScreen, Activity::Away, Activity::Paused, Activity::Unavailable];
        assert_eq!(all.len(), ActivityKind::ALL.len());
        for (i, a) in all.into_iter().enumerate() {
            s.apply(&span(i as u32, 0, 10, a)).unwrap();
        }
    }

    #[test]
    fn upsert_moves_only_the_end() {
        let mut s = Store::open_in_memory().unwrap();
        s.begin_session(WallMs(0), "test").unwrap();
        s.apply(&span(0, 1000, 1000, code("a"))).unwrap();
        s.apply(&span(0, 1000, 5000, code("a"))).unwrap();
        s.apply(&span(0, 1000, 5000, code("a"))).unwrap();
        let sum = s.day_summary(WallMs(0), WallMs(10_000), 10).unwrap();
        assert_eq!(sum.top_apps, vec![UsageLine { label: "Code.exe".into(), total_ms: 4000, spans: 1 }]);
    }

    #[test]
    fn day_summary_clips_spans_to_the_day() {
        let mut s = Store::open_in_memory().unwrap();
        s.begin_session(WallMs(0), "test").unwrap();
        s.apply(&span(0, 500, 1500, Activity::Away)).unwrap();
        s.apply(&span(1, 1500, 2500, code("a"))).unwrap();
        let sum = s.day_summary(WallMs(1000), WallMs(2000), 10).unwrap();
        assert_eq!(sum.by_activity.iter().find(|(k, _)| *k == ActivityKind::Away).unwrap().1, 500);
        assert_eq!(sum.top_apps[0].total_ms, 500);
        assert_eq!(sum.top_windows[0].label, "Code.exe  \"a\"");
    }

    #[test]
    fn negative_span_is_rejected_by_schema() {
        let mut s = Store::open_in_memory().unwrap();
        s.begin_session(WallMs(0), "test").unwrap();
        assert!(s.apply(&span(0, 10, 5, Activity::Away)).is_err());
    }
}
