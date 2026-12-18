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

/// A longer gap resets the filter: the dot jumps instead of sliding across
/// the screen after a blink or a pause.
const RESET_GAP_MS: u64 = 500;

impl OneEuro2 {
    pub fn new(min_cutoff_hz: f32, beta: f32, d_cutoff_hz: f32) -> Self {
        Self { min_cutoff_hz, beta, d_cutoff_hz, state: None }
    }

    /// Tuned for webcam gaze at 10-30 Hz. Speed is in px/s, and per-frame
    /// landmark noise alone moves the raw point 30-80 px, i.e. over 1000 px/s
    /// at 30 fps: beta must stay small enough that noise does not open the
    /// cutoff, while a saccade (tens of thousands of px/s) still does.
    pub fn for_gaze() -> Self {
        Self::new(0.2, 0.0003, 1.0)
    }

    pub fn filter(&mut self, p: DesktopPoint, t_ms: u64) -> DesktopPoint {
        let x = [p.x as f32, p.y as f32];
        let next = match &self.state {
            Some(s) if t_ms > s.t_ms && t_ms - s.t_ms <= RESET_GAP_MS => {
                let dt = (t_ms - s.t_ms) as f32 / 1000.0;
                let a_d = alpha(self.d_cutoff_hz, dt);
                let mut out = State { x: [0.0; 2], dx: [0.0; 2], t_ms };
                for i in 0..2 {
                    let dx = (x[i] - s.x[i]) / dt;
                    out.dx[i] = s.dx[i] + a_d * (dx - s.dx[i]);
                    let cutoff = self.min_cutoff_hz + self.beta * out.dx[i].abs();
                    out.x[i] = s.x[i] + alpha(cutoff, dt) * (x[i] - s.x[i]);
                }
                out
            }
            _ => State { x, dx: [0.0; 2], t_ms },
        };
        let p = DesktopPoint { x: next.x[0].round() as i32, y: next.x[1].round() as i32 };
        self.state = Some(next);
        p
    }

    pub fn reset(&mut self) {
        self.state = None;
    }
}

fn alpha(cutoff_hz: f32, dt: f32) -> f32 {
    let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff_hz);
    1.0 / (1.0 + tau / dt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooths_jitter_and_resets_after_gap() {
        let mut f = OneEuro2::for_gaze();
        f.filter(DesktopPoint { x: 100, y: 100 }, 0);
        let p = f.filter(DesktopPoint { x: 140, y: 100 }, 33);
        assert!(p.x > 100 && p.x < 140);
        let p = f.filter(DesktopPoint { x: 900, y: 500 }, 2000);
        assert_eq!(p, DesktopPoint { x: 900, y: 500 });
    }

    /// Roughly gaussian noise with the given sd, deterministic.
    fn noise(seed: &mut u32, sd: f32) -> f32 {
        let mut acc = 0.0;
        for _ in 0..12 {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            acc += (*seed >> 8) as f32 / (1u32 << 24) as f32;
        }
        (acc - 6.0) * sd
    }

    #[test]
    fn steady_gaze_with_landmark_noise_holds_still_and_saccades_land_fast() {
        let mut f = OneEuro2::for_gaze();
        let mut seed = 7;
        let mut xs = Vec::new();
        for k in 0..300u64 {
            let p = f.filter(DesktopPoint { x: (1000.0 + noise(&mut seed, 40.0)) as i32, y: (500.0 + noise(&mut seed, 40.0)) as i32 }, k * 33);
            if k >= 60 {
                xs.push(p.x as f32);
            }
        }
        let m = xs.iter().sum::<f32>() / xs.len() as f32;
        let sd = (xs.iter().map(|x| (x - m).powi(2)).sum::<f32>() / xs.len() as f32).sqrt();
        assert!(sd < 8.0, "dot sd {sd:.1} px");

        let mut landed = None;
        for k in 300..330u64 {
            let p = f.filter(DesktopPoint { x: (2000.0 + noise(&mut seed, 40.0)) as i32, y: 500 }, k * 33);
            if landed.is_none() && p.x > 1900 {
                landed = Some(k - 300);
            }
        }
        assert!(landed.is_some_and(|n| n <= 6), "saccade landed after {landed:?} frames");
    }
}
