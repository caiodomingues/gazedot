use std::sync::Arc;
use std::time::Duration;

use super::{Effect, Mono, Now, SessionId, StoreOp, WallMs};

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
    pub const ALL: [ActivityKind; 6] =
        [Self::Attending, Self::Present, Self::OffScreen, Self::Away, Self::Paused, Self::Unavailable];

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

#[derive(Clone, Debug)]
pub struct WindowIdentity {
    pub hwnd: u64,
    pub pid: u32,
    pub exe: Arc<str>,
    pub title: String,
}

impl PartialEq for WindowIdentity {
    fn eq(&self, o: &Self) -> bool {
        self.hwnd == o.hwnd && self.pid == o.pid && self.title == o.title
    }
}

impl Activity {
    fn continues(&self, other: &Activity) -> bool {
        match (self, other) {
            (Activity::Attending(a), Activity::Attending(b)) => a == b,
            (a, b) => a.kind() == b.kind(),
        }
    }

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
    start_wall: WallMs,
    last_confirmed: Mono,
}

struct Candidate {
    activity: Activity,
    began: Mono,
    last_seen: Mono,
}

pub(super) const MAX_GAP: Duration = Duration::from_secs(5);

pub(super) struct SpanLog {
    session: SessionId,
    last_end_wall: WallMs,
    last_closed_end: Mono,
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
            last_closed_end: Mono(0),
            next_seq: 0,
            open: None,
            candidate: None,
            last_checkpoint: Mono(0),
            switch_dwell,
            off_screen_dwell,
        }
    }

    pub fn observe(&mut self, now: Now, activity: Activity, began: Mono, out: &mut Vec<Effect>) {
        if let Some(o) = &self.open {
            if now.mono.since(o.last_confirmed) > MAX_GAP {
                let at = o.last_confirmed;
                self.close_open_at(at, out);
                self.candidate = None;
            }
        }
        let began = began.max(self.last_closed_end).min(now.mono);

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

    pub fn checkpoint_if_due(&mut self, now: Now, every: Duration, out: &mut Vec<Effect>) {
        if self.open.is_some() && now.mono >= self.next_checkpoint(every) {
            self.emit(now.mono, out);
            self.last_checkpoint = now.mono;
        }
    }

    pub fn current(&self) -> Option<&Activity> {
        self.open.as_ref().map(|o| &o.activity)
    }

    pub fn next_checkpoint(&self, every: Duration) -> Mono {
        self.last_checkpoint.plus(every)
    }

    pub fn flush_open_span(&mut self, now: Now, out: &mut Vec<Effect>) {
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
            self.last_closed_end = at;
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
        log.flush_open_span(now(3000), &mut out);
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
        log.flush_open_span(now(2500), &mut out);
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
        log.flush_open_span(later, &mut out);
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
        log.flush_open_span(now(31_000), &mut out);
        log.flush_open_span(now(31_000), &mut out);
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
