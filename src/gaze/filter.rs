//! One Euro filter (Casiez et al. 2012) on a 2D point. Used only for the dot:
//! usage attribution reads fixation centroids, which are already averaged,
//! so the filter's lag never reaches the log.

use super::geometry::DesktopPoint;

pub struct OneEuro2 {
    min_cutoff_hz: f32,
    beta: f32,
    d_cutoff_hz: f32,
    state: Option<State>,
}

struct State {
    x: [f32; 2],
    dx: [f32; 2],
    t_ms: u64,
}

impl OneEuro2 {
    /// Defaults tuned for webcam gaze at 15-30 Hz: min_cutoff 0.8 Hz, beta 0.004, d_cutoff 1 Hz.
    pub fn new(min_cutoff_hz: f32, beta: f32, d_cutoff_hz: f32) -> Self {
        Self { min_cutoff_hz, beta, d_cutoff_hz, state: None }
    }

    /// `t_ms` is monotonic. A gap > 500 ms resets the filter (the dot jumps
    /// instead of sliding across the screen after a blink or a pause).
    pub fn filter(&mut self, p: DesktopPoint, t_ms: u64) -> DesktopPoint {
        todo!()
    }

    pub fn reset(&mut self) {
        self.state = None;
    }
}
