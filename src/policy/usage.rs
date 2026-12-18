//! Span coalescing: a stream of timestamped activity samples in, a small
//! number of idempotent `UpsertSpan` rows out.
//!
//! Invariants:
//! - Exactly one span is open after the first sample. Spans tile time with
//!   no gaps and no overlaps within a session: each new span starts exactly
//!   where the previous one ends.
//! - Every row ever emitted for a span carries the same (session, seq) key,
//!   so open / checkpoint / close are the same upsert with a later `end`.
//!   Re-applying any of them is a no-op; a crash leaves the last checkpoint,
//!   which is a valid (merely shorter) span. Startup needs no repair pass.
//! - A switch commits only after the candidate has held for its dwell; the
//!   committed span is backdated to when the candidate *began*, so dwell
//!   adds no error to durations, only latency to the commit. `began` is
//!   clamped to the open span's `last_confirmed`: a re-probe that finds a new
//!   title must not retroactively claim time already confirmed for the old one.
//! - `end >= start` by construction: a span's wall start is read once when it
//!   opens (clamped to the previous span's end) and its end is that start plus
//!   a monotonic duration. Wall-clock jumps (NTP, DST) never produce a negative span.
//! - Samples more than `MAX_GAP` apart (suspend, stalled loop) close the open
//!   span at its last confirmed time instead of bridging the gap.

use std::sync::Arc;
use std::time::Duration;

use super::{Effect, Mono, Now, SessionId, StoreOp, WallMs};

/// What the user was doing. Stored as `activity` + nullable window columns.
#[derive(Clone, Debug, PartialEq)]
pub enum Activity {
    /// Gaze fixated on a top-level window.
    Attending(WindowIdentity),
    /// Face present, gaze unknown (uncalibrated, or face out of frame while typing).
    Present,
    /// Face present, looking away from every monitor or eyes closed > 400 ms.
    OffScreen,
    /// No face for `away_after` and no recent input.
    Away,
    /// Not measuring by choice or by system state: user pause, lock, suspend, display off, calibration.
    Paused,
    /// Wanted to measure but could not: camera missing, failing, or held by another app.
    Unavailable,
}

/// The activity names, in one list. The schema's CHECK constraint and the
/// report's per-activity totals are tested/derived against `ALL`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Attending,
    Present,
    OffScreen,
    Away,
    Paused,
    Unavailable,
}

impl ActivityKind {
    /// The only list of activities. `store` derives its lookup table from it.
    pub const ALL: [ActivityKind; 6] =
        [Self::Attending, Self::Present, Self::OffScreen, Self::Away, Self::Paused, Self::Unavailable];

    /// The stored name. `store` writes exactly this; nothing else spells it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attending => "attending",
            Self::Present => "present",
            Self::OffScreen => "off_screen",
            Self::Away => "away",
            Self::Paused => "paused",
            Self::Unavailable => "unavailable",
        }
    }
}

impl Activity {
    pub fn kind(&self) -> ActivityKind {
        match self {
            Activity::Attending(_) => ActivityKind::Attending,
            Activity::Present => ActivityKind::Present,
            Activity::OffScreen => ActivityKind::OffScreen,
            Activity::Away => ActivityKind::Away,
            Activity::Paused => ActivityKind::Paused,
            Activity::Unavailable => ActivityKind::Unavailable,
        }
    }
}

/// A top-level window as seen by the probe. Equality (span continuity) is on
/// (hwnd, pid, title): a title change splits the span (browser tab, document
/// switch) because that is the "window" granularity the log promises.
#[derive(Clone, Debug)]
pub struct WindowIdentity {
    /// Opaque root HWND value; only used for equality, never stored.
    pub hwnd: u64,
    pub pid: u32,
    /// Full image path (shared: the probe caches it per pid). "?" if inaccessible.
    pub exe: Arc<str>,
    pub title: String,
}

impl PartialEq for WindowIdentity {
    fn eq(&self, o: &Self) -> bool {
        self.hwnd == o.hwnd && self.pid == o.pid && self.title == o.title
    }
}

impl Activity {
    /// Same span continues.
    fn continues(&self, other: &Activity) -> bool {
        match (self, other) {
            (Activity::Attending(a), Activity::Attending(b)) => a == b,
            (a, b) => a.kind() == b.kind(),
        }
    }

    /// How long a candidate must hold before it replaces the open span.
    /// Away and Present are already debounced upstream; Paused and Unavailable are facts.
    fn dwell(&self, switch: Duration, off_screen: Duration) -> Duration {
        match self {
            Activity::Attending(_) => switch,
            Activity::OffScreen => off_screen,
            Activity::Present | Activity::Away | Activity::Paused | Activity::Unavailable => Duration::ZERO,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SpanRow {
    pub session: SessionId,
    pub seq: u32,
    pub start: WallMs,
    pub end: WallMs,
    pub activity: Activity,
}

struct Open {
    seq: u32,
    activity: Activity,
    start: Mono,
    /// Read once at open; `end = start_wall + (t - start)`.
    start_wall: WallMs,
    last_confirmed: Mono,
}

struct Candidate {
    activity: Activity,
    began: Mono,
    last_seen: Mono,
}

const MAX_GAP: Duration = Duration::from_secs(5);

pub(super) struct SpanLog {
    session: SessionId,
    /// End of the last closed span; the next span's wall start is clamped to it.
    last_end_wall: WallMs,
    /// Monotonic end of the last closed span: no later span may start before it.
    floor: Mono,
    next_seq: u32,
    open: Option<Open>,
    candidate: Option<Candidate>,
    last_checkpoint: Mono,
    switch_dwell: Duration,
    off_screen_dwell: Duration,
}

impl SpanLog {
    pub fn new(session: SessionId, switch_dwell: Duration, off_screen_dwell: Duration) -> Self {
        SpanLog {
            session,
            last_end_wall: WallMs(i64::MIN),
            floor: Mono(0),
            next_seq: 0,
            open: None,
            candidate: None,
            last_checkpoint: Mono(0),
            switch_dwell,
            off_screen_dwell,
        }
    }

    /// Feed one sample. `began` is when this activity actually started
    /// (fixation start, first face-less frame), `now` is when we learned it.
    pub fn observe(&mut self, now: Now, activity: Activity, began: Mono, out: &mut Vec<Effect>) {
        if let Some(o) = &self.open {
            if now.mono.since(o.last_confirmed) > MAX_GAP {
                let at = o.last_confirmed;
                self.close_open_at(at, out);
                self.candidate = None;
            }
        }
        let began = began.max(self.floor).min(now.mono);

        let Some(open) = &mut self.open else {
            self.open_at(now, activity, began, out);
            return;
        };
        if open.activity.continues(&activity) {
            open.last_confirmed = now.mono;
            self.candidate = None;
            return;
        }
        let began = began.max(open.last_confirmed);
        match &mut self.candidate {
            Some(c) if c.activity.continues(&activity) => c.last_seen = now.mono,
            _ => self.candidate = Some(Candidate { activity, began, last_seen: now.mono }),
        }
        let c = self.candidate.as_ref().expect("set above");
        if now.mono.since(c.began) >= c.activity.dwell(self.switch_dwell, self.off_screen_dwell) {
            let c = self.candidate.take().expect("set above");
            self.close_open_at(c.began, out);
            self.open_at(now, c.activity, c.began, out);
            if let Some(o) = &mut self.open {
                o.last_confirmed = c.last_seen;
            }
        }
    }

    /// Re-emit the open span with `end = now` if `every` has elapsed. This is
    /// the crash-safety bound: at most `every` of usage is lost on a hard kill.
    pub fn checkpoint_if_due(&mut self, now: Now, every: Duration, out: &mut Vec<Effect>) {
        if self.open.is_some() && now.mono >= self.next_checkpoint(every) {
            self.emit(now.mono, out);
            self.last_checkpoint = now.mono;
        }
    }

    /// Activity of the open span.
    pub fn current(&self) -> Option<&Activity> {
        self.open.as_ref().map(|o| &o.activity)
    }

    pub fn next_checkpoint(&self, every: Duration) -> Mono {
        self.last_checkpoint.plus(every)
    }

    /// Final upsert with `end = now`. Idempotent: a second close re-emits the same row.
    /// The span stays open so a later Shutdown after Quit is harmless.
    pub fn close(&mut self, now: Now, out: &mut Vec<Effect>) {
        self.emit(now.mono, out);
    }

    fn open_at(&mut self, now: Now, activity: Activity, at: Mono, out: &mut Vec<Effect>) {
        let backdate = now.mono.since(at).as_millis() as i64;
        let start_wall = WallMs((now.wall.0 - backdate).max(self.last_end_wall.0));
        self.open = Some(Open { seq: self.next_seq, activity, start: at, start_wall, last_confirmed: now.mono });
        self.next_seq += 1;
        self.last_checkpoint = now.mono;
        self.emit(at, out);
    }

    fn close_open_at(&mut self, at: Mono, out: &mut Vec<Effect>) {
        if let Some(o) = &self.open {
            let at = at.max(o.start);
            self.emit(at, out);
            self.last_end_wall = Self::wall(o, at);
            self.floor = at;
            self.open = None;
        }
    }

    fn emit(&self, end: Mono, out: &mut Vec<Effect>) {
        if let Some(o) = &self.open {
            out.push(Effect::Persist(StoreOp::UpsertSpan(SpanRow {
                session: self.session,
                seq: o.seq,
                start: o.start_wall,
                end: Self::wall(o, end.max(o.start)),
                activity: o.activity.clone(),
            })));
        }
    }

    fn wall(o: &Open, t: Mono) -> WallMs {
        WallMs(o.start_wall.0 + t.since(o.start).as_millis() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWITCH: Duration = Duration::from_millis(600);
    const OFF: Duration = Duration::from_millis(1500);

    fn now(ms: u64) -> Now {
        Now { mono: Mono(ms), wall: WallMs(1_000_000 + ms as i64), input_idle: Duration::ZERO }
    }

    fn win(title: &str) -> Activity {
        Activity::Attending(WindowIdentity { hwnd: 1, pid: 2, exe: Arc::from("C:\\app.exe"), title: title.into() })
    }

    fn rows(out: &[Effect]) -> Vec<SpanRow> {
        out.iter()
            .filter_map(|e| match e {
                Effect::Persist(StoreOp::UpsertSpan(r)) => Some(r.clone()),
                _ => None,
            })
            .collect()
    }

    /// Last row per seq, i.e. what the database holds after applying every upsert.
    fn table(out: &[Effect]) -> Vec<SpanRow> {
        let mut t: Vec<SpanRow> = Vec::new();
        for r in rows(out) {
            match t.iter_mut().find(|x| x.seq == r.seq) {
                Some(x) => *x = r,
                None => t.push(r),
            }
        }
        t
    }

    #[test]
    fn glance_shorter_than_dwell_never_exists() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        log.observe(now(0), win("a"), Mono(0), &mut out);
        log.observe(now(1000), win("a"), Mono(1000), &mut out);
        log.observe(now(1100), win("b"), Mono(1100), &mut out);
        log.observe(now(1400), win("a"), Mono(1400), &mut out);
        log.observe(now(3000), win("a"), Mono(3000), &mut out);
        log.close(now(3000), &mut out);
        let t = table(&out);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].end.0 - t[0].start.0, 3000);
    }

    #[test]
    fn switch_is_backdated_and_spans_tile() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        log.observe(now(0), win("a"), Mono(0), &mut out);
        log.observe(now(1000), win("a"), Mono(1000), &mut out);
        log.observe(now(1200), win("b"), Mono(1200), &mut out);
        log.observe(now(1900), win("b"), Mono(1900), &mut out);
        log.close(now(2500), &mut out);
        let t = table(&out);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].end, t[1].start);
        assert_eq!(t[1].start.0, 1_001_200);
        assert_eq!(t[1].end.0, 1_002_500);
    }

    #[test]
    fn began_cannot_reclaim_confirmed_time() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        log.observe(now(0), win("a"), Mono(0), &mut out);
        log.observe(now(2000), win("a"), Mono(0), &mut out);
        // A re-probe of the same fixation finds a new title; its fixation began at 0.
        log.observe(now(2700), win("a2"), Mono(0), &mut out);
        let t = table(&out);
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].start.0, 1_002_000);
    }

    #[test]
    fn end_never_precedes_start_when_wall_clock_jumps_back() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        log.observe(now(0), win("a"), Mono(0), &mut out);
        let mut jumped = now(5000);
        jumped.wall = WallMs(0);
        log.observe(jumped, Activity::Away, Mono(4000), &mut out);
        let mut later = now(6000);
        later.wall = WallMs(1000);
        log.close(later, &mut out);
        for r in rows(&out) {
            assert!(r.end >= r.start, "{r:?}");
        }
        let t = table(&out);
        assert!(t[1].start >= t[0].end);
    }

    #[test]
    fn gap_closes_span_at_last_confirmed() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        log.observe(now(0), win("a"), Mono(0), &mut out);
        log.observe(now(1000), win("a"), Mono(1000), &mut out);
        log.observe(now(60_000), win("a"), Mono(60_000), &mut out);
        let t = table(&out);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].end.0, 1_001_000);
        assert_eq!(t[1].start.0, 1_060_000);
    }

    #[test]
    fn checkpoint_and_close_reemit_same_key() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        let every = Duration::from_secs(30);
        log.observe(now(0), Activity::Present, Mono(0), &mut out);
        log.checkpoint_if_due(now(10_000), every, &mut out);
        assert_eq!(rows(&out).len(), 1);
        for ms in (2_000..=30_000).step_by(2000) {
            log.observe(now(ms), Activity::Present, Mono(ms), &mut out);
        }
        log.checkpoint_if_due(now(30_000), every, &mut out);
        log.close(now(31_000), &mut out);
        log.close(now(31_000), &mut out);
        let r = rows(&out);
        assert_eq!(r.len(), 4);
        assert!(r.iter().all(|x| x.seq == 0));
        assert_eq!(r[3].end.0, 1_031_000);
    }

    #[test]
    fn non_window_activities_switch_without_dwell() {
        let mut log = SpanLog::new(SessionId(1), SWITCH, OFF);
        let mut out = Vec::new();
        log.observe(now(0), win("a"), Mono(0), &mut out);
        log.observe(now(4000), Activity::Away, Mono(1000), &mut out);
        let t = table(&out);
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].start.0, 1_001_000);
        assert_eq!(t[1].activity.kind(), ActivityKind::Away);
    }
}
