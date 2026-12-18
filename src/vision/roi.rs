use std::time::Duration;

use super::nets::{Detection, Landmarks, lm};

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Roi {
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    pub angle: f32,
}

/// MediaPipe's face landmark graph enlarges the face box by this factor.
const SCALE: f32 = 1.5;

impl Roi {
    pub fn from_detection(d: &Detection) -> Self {
        let angle = (d.left_eye[1] - d.right_eye[1]).atan2(d.left_eye[0] - d.right_eye[0]);
        Roi { cx: d.cx, cy: d.cy, size: d.size * SCALE, angle }
    }
}

pub(super) struct RoiTracker {
    last: Option<Roi>,
}

const MAX_REUSE_GAP: Duration = Duration::from_millis(400);

impl RoiTracker {
    pub fn new() -> Self {
        Self { last: None }
    }

    pub fn current(&self, since_last: Duration) -> Option<Roi> {
        if since_last > MAX_REUSE_GAP { None } else { self.last }
    }

    pub fn update_from(&mut self, landmarks: &Landmarks) {
        let p = &landmarks.points;
        let (r, l) = (p[lm::RIGHT_EYE_OUTER], p[lm::LEFT_EYE_OUTER]);
        let angle = (l[1] - r[1]).atan2(l[0] - r[0]);
        let (sin, cos) = angle.sin_cos();
        let (mut min_u, mut max_u, mut min_v, mut max_v) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for q in p.iter() {
            let (u, v) = (q[0] * cos + q[1] * sin, -q[0] * sin + q[1] * cos);
            min_u = min_u.min(u);
            max_u = max_u.max(u);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let (cu, cv) = ((min_u + max_u) / 2.0, (min_v + max_v) / 2.0);
        let size = (max_u - min_u).max(max_v - min_v) * SCALE;
        let next = Roi { cx: cu * cos - cv * sin, cy: cu * sin + cv * cos, size, angle };
        self.last = Some(match self.last {
            Some(prev) => Roi { size: 0.7 * prev.size + 0.3 * next.size, angle: 0.7 * prev.angle + 0.3 * next.angle, ..next },
            None => next,
        });
    }

    pub fn lose(&mut self) {
        self.last = None;
    }
}
