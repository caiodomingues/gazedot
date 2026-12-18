-- Applied when PRAGMA user_version = 0; migrations bump user_version.
-- Connection pragmas (set on every open, not here): journal_mode=WAL,
-- synchronous=NORMAL, busy_timeout=200, foreign_keys=ON.

-- Rows are inserted from `ActivityKind::ALL` on every open, so a new
-- activity is valid in an existing file without a migration.
CREATE TABLE activities (
    name          TEXT PRIMARY KEY
) WITHOUT ROWID;

CREATE TABLE sessions (
    id            INTEGER PRIMARY KEY,
    started_ms    INTEGER NOT NULL,          -- unix ms
    ended_ms      INTEGER,                   -- NULL = crashed or still running; spans are valid either way
    app_version   TEXT NOT NULL
);

-- One row per coalesced span. Spans of a session tile time with no gaps.
CREATE TABLE spans (
    session_id    INTEGER NOT NULL REFERENCES sessions(id),
    seq           INTEGER NOT NULL,
    start_ms      INTEGER NOT NULL,
    end_ms        INTEGER NOT NULL,          -- advanced by checkpoints; final on close
    activity      TEXT NOT NULL REFERENCES activities(name),
    exe           TEXT,                      -- full image path; non-NULL iff activity = 'attending'
    title         TEXT,                      -- window title at span start; non-NULL iff activity = 'attending'
    PRIMARY KEY (session_id, seq),
    CHECK ((activity = 'attending') = (exe IS NOT NULL AND title IS NOT NULL)),
    CHECK (end_ms >= start_ms)
) WITHOUT ROWID;

CREATE INDEX spans_by_time ON spans(start_ms);

-- Raw calibration observations, keyed by the environment they are valid in.
-- Several fingerprints coexist (docked / undocked); the newest KEEP_PER_FINGERPRINT
-- of each are kept. The model is refit from `samples` at load.
CREATE TABLE calibrations (
    id            INTEGER PRIMARY KEY,
    fingerprint   TEXT NOT NULL,             -- serde_json of CalibrationFingerprint (canonical field order)
    created_ms    INTEGER NOT NULL,
    samples       TEXT NOT NULL              -- serde_json of Vec<CalibrationSample>
);

CREATE INDEX calibrations_by_fingerprint ON calibrations(fingerprint, created_ms);
