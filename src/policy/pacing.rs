//! Adaptive frame rate as a pure function of state.
//!
//! The camera streams at a native rate and the shell keeps exactly one read
//! pending, so every frame is fresh. Cost is lowered by renegotiating the
//! native rate and by processing one frame in N, never by delaying reads:
//! a read issued late can return a frame the source buffered long ago.
//!
//! Tiers (first match wins):
//!
//! | state                                          | demand                  |
//! |------------------------------------------------|-------------------------|
//! | any pause reason                               | Off                     |
//! | camera failed < 10 s ago                       | Off (retry afterwards)  |
//! | Away for >= `sleep_after`, no input since      | Off until the next input |
//! | calibrating                                    | 30 fps, all             |
//! | Tracking, dot visible                          | `dot_fps`, all          |
//! | Tracking, dot hidden                           | `log_fps`, all          |
//! | Reacquiring                                    | `reacquire_fps`, all    |
//! | Away                                           | 5 fps, 1 in 5           |
//!
//! Dot hidden is the all-day state, so `log_fps` is the main lever: spans
//! need a 600 ms dwell anyway, so 5-10 Hz loses nothing.

use std::time::Duration;

use super::presence::Phase;
use super::{CameraDemand, CoreConfig, Mono, PauseReason};

/// Bitset of active pause reasons. Paused iff non-empty.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PauseSet(u8);

impl PauseSet {
    pub fn set(&mut self, r: PauseReason, on: bool) {
        if on {
            self.0 |= Self::bit(r)
        } else {
            self.0 &= !Self::bit(r)
        }
    }
    pub fn toggle(&mut self, r: PauseReason) {
        self.0 ^= Self::bit(r)
    }
    pub fn has(&self, r: PauseReason) -> bool {
        self.0 & Self::bit(r) != 0
    }
    fn bit(r: PauseReason) -> u8 {
        match r {
            PauseReason::User => 1,
            PauseReason::SessionLocked => 2,
            PauseReason::Suspended => 4,
            PauseReason::DisplayOff => 8,
        }
    }
    pub fn any(&self) -> bool {
        self.0 != 0
    }
}

pub(super) struct Inputs<'a> {
    pub paused: PauseSet,
    pub calibrating: bool,
    pub dot_visible: bool,
    /// The dashboard shows the live camera preview.
    pub preview: bool,
    pub phase: Phase,
    /// How long the face has been gone, when `phase` is `Away`.
    pub away_for: Duration,
    pub input_idle: Duration,
    pub camera_failed_at: Option<Mono>,
    pub now: Mono,
    pub cfg: &'a CoreConfig,
}

pub(super) fn camera_demand(i: &Inputs<'_>) -> CameraDemand {
    let stream = |fps: u32, process_every: u8| CameraDemand::Stream { fps, process_every };
    if i.paused.any() || asleep(i) {
        return CameraDemand::Off;
    }
    if i.camera_failed_at.is_some_and(|t| i.now.since(t) < CAMERA_RETRY) {
        return CameraDemand::Off;
    }
    if i.calibrating {
        return stream(CALIBRATION_FPS, 1);
    }
    let demand = match i.phase {
        Phase::Tracking if i.dot_visible => stream(i.cfg.dot_fps, 1),
        Phase::Tracking => stream(i.cfg.log_fps, 1),
        Phase::Reacquiring => stream(i.cfg.reacquire_fps, 1),
        Phase::Away => stream(AWAY_FPS, AWAY_PROCESS_EVERY),
    };
    match demand {
        CameraDemand::Stream { fps, process_every } if i.preview && (fps < PREVIEW_FPS || process_every > 1) => stream(PREVIEW_FPS, 1),
        d => d,
    }
}

/// True while the camera is off only because nobody has been here for a long
/// time; `Core` then schedules a 1 s Tick to notice the next input.
pub(super) fn asleep(i: &Inputs<'_>) -> bool {
    !i.calibrating && !i.preview && i.phase == Phase::Away && i.away_for >= i.cfg.sleep_after && i.input_idle >= i.cfg.sleep_after
}

pub(super) const CAMERA_RETRY: Duration = Duration::from_secs(10);
const CALIBRATION_FPS: u32 = 30;
const AWAY_FPS: u32 = 5;
const PREVIEW_FPS: u32 = 15;
const AWAY_PROCESS_EVERY: u8 = 5;

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> CoreConfig {
        CoreConfig {
            switch_dwell: Duration::from_millis(600),
            off_screen_dwell: Duration::from_millis(1500),
            away_after: Duration::from_secs(4),
            input_grace: Duration::from_secs(10),
            checkpoint_every: Duration::from_secs(30),
            dot_fps: 30,
            log_fps: 10,
            reacquire_fps: 10,
            sleep_after: Duration::from_secs(20 * 60),
            dot_visible_on_start: false,
        }
    }

    fn inputs(cfg: &CoreConfig) -> Inputs<'_> {
        Inputs {
            paused: PauseSet::default(),
            calibrating: false,
            dot_visible: false,
            preview: false,
            phase: Phase::Tracking,
            away_for: Duration::ZERO,
            input_idle: Duration::ZERO,
            camera_failed_at: None,
            now: Mono(100_000),
            cfg,
        }
    }

    #[test]
    fn pause_reasons_unwind_in_any_order() {
        let mut p = PauseSet::default();
        p.set(PauseReason::User, true);
        p.set(PauseReason::SessionLocked, true);
        p.set(PauseReason::User, false);
        assert!(p.any());
        p.set(PauseReason::SessionLocked, false);
        assert!(!p.any());
    }

    #[test]
    fn tiers() {
        let c = cfg();
        let mut i = inputs(&c);
        assert_eq!(camera_demand(&i), CameraDemand::Stream { fps: 10, process_every: 1 });
        i.dot_visible = true;
        assert_eq!(camera_demand(&i), CameraDemand::Stream { fps: 30, process_every: 1 });
        i.phase = Phase::Away;
        i.away_for = Duration::from_secs(60);
        assert_eq!(camera_demand(&i), CameraDemand::Stream { fps: 5, process_every: 5 });
        i.paused.set(PauseReason::DisplayOff, true);
        assert_eq!(camera_demand(&i), CameraDemand::Off);
    }

    #[test]
    fn asleep_needs_both_absence_and_no_input() {
        let c = cfg();
        let mut i = inputs(&c);
        i.phase = Phase::Away;
        i.away_for = Duration::from_secs(21 * 60);
        i.input_idle = Duration::from_secs(5);
        assert_ne!(camera_demand(&i), CameraDemand::Off);
        i.input_idle = Duration::from_secs(21 * 60);
        assert_eq!(camera_demand(&i), CameraDemand::Off);
    }

    #[test]
    fn failed_camera_retries_after_cooldown() {
        let c = cfg();
        let mut i = inputs(&c);
        i.camera_failed_at = Some(Mono(95_000));
        assert_eq!(camera_demand(&i), CameraDemand::Off);
        i.camera_failed_at = Some(Mono(80_000));
        assert_ne!(camera_demand(&i), CameraDemand::Off);
    }
}
