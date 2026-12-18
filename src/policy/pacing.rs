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
        todo!()
    }
    pub fn toggle(&mut self, r: PauseReason) {
        todo!()
    }
    pub fn any(&self) -> bool {
        self.0 != 0
    }
}

pub(super) struct Inputs<'a> {
    pub paused: PauseSet,
    pub calibrating: bool,
    pub dot_visible: bool,
    pub phase: Phase,
    /// How long the face has been gone, when `phase` is `Away`.
    pub away_for: Duration,
    pub input_idle: Duration,
    pub camera_failed_at: Option<Mono>,
    pub now: Mono,
    pub cfg: &'a CoreConfig,
}

pub(super) fn camera_demand(i: &Inputs<'_>) -> CameraDemand {
    // TODO: table above. Asleep = phase == Away && away_for >= sleep_after && input_idle >= sleep_after;
    //   the next input drops input_idle to ~0 and the camera reopens on the following Tick.
    todo!()
}

/// True while the camera is off only because nobody has been here for a long
/// time; `Core` then schedules a 1 s Tick to notice the next input.
pub(super) fn asleep(i: &Inputs<'_>) -> bool {
    todo!()
}

pub(super) const CAMERA_RETRY: Duration = Duration::from_secs(10);
