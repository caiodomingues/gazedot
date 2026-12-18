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
#[derive(Clone, Debug)]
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
    /// Same span continues. Defined here once; `SpanLog` is the only caller.
    fn continues(&self, other: &Activity) -> bool {
        todo!()
    }

    /// How long a candidate must hold before it replaces the open span.
    fn dwell(&self, cfg_switch: Duration, cfg_off_screen: Duration) -> Duration {
        // TODO: Attending -> switch_dwell (600 ms); OffScreen -> off_screen_dwell (1500 ms);
        //   Away / Present -> 0 (already debounced upstream by away_after);
        //   Paused / Unavailable -> 0 (explicit user/system fact).
        todo!()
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
    next_seq: u32,
    open: Option<Open>,
    candidate: Option<Candidate>,
    last_checkpoint: Mono,
    switch_dwell: Duration,
    off_screen_dwell: Duration,
}

impl SpanLog {
    pub fn new(session: SessionId, switch_dwell: Duration, off_screen_dwell: Duration) -> Self {
        todo!()
    }

    /// Feed one sample. `began` is when this activity actually started
    /// (fixation start, first face-less frame), `now` is when we learned it.
    pub fn observe(&mut self, now: Now, activity: Activity, began: Mono, out: &mut Vec<Effect>) {
        // TODO:
        //   if open and now.mono - open.last_confirmed > MAX_GAP { close open at last_confirmed; open = None }
        //   let began = max(began, self.open.last_confirmed)   // never rewrite confirmed time
        //   match &mut self.open {
        //     None => open(activity, began)           // first sample of the session
        //     Some(o) if o.activity.continues(&activity) => { o.last_confirmed = now.mono; self.candidate = None }
        //                                              // excursion abandoned: a 300 ms glance at Slack never existed
        //     Some(_) => {
        //        match &mut self.candidate {
        //          Some(c) if c.activity.continues(&activity) => c.last_seen = now.mono,
        //          _ => self.candidate = Some(Candidate { activity, began, last_seen: now.mono }),
        //        }
        //        let c = self.candidate.as_ref().unwrap();
        //        if now.mono - c.began >= c.activity.dwell(..) {
        //            close open at c.began  (emit UpsertSpan with end = wall(c.began))
        //            open c.activity at c.began (emit UpsertSpan with end = start)
        //            self.candidate = None
        //        }
        //     }
        //   }
        //   opening at `m`: start_wall = max(self.last_end_wall, now.wall - (now.mono - m))
        //   any end at `t`: open.start_wall + (t - open.start)
        todo!()
    }

    /// Re-emit the open span with `end = now` if `every` has elapsed. This is
    /// the crash-safety bound: at most `every` of usage is lost on a hard kill.
    pub fn checkpoint_if_due(&mut self, now: Now, every: Duration, out: &mut Vec<Effect>) {
        todo!()
    }

    pub fn next_checkpoint(&self, every: Duration) -> Mono {
        todo!()
    }

    /// Final upsert with `end = now`. Idempotent: a second close re-emits the same row.
    pub fn close(&mut self, now: Now, out: &mut Vec<Effect>) {
        // TODO: if let Some(o) = &self.open { out.push(Effect::Persist(StoreOp::UpsertSpan(row(o, end = now.wall)))) }
        //   keep `open` so a later Shutdown after Quit is harmless.
        todo!()
    }
}
