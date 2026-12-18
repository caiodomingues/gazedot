use super::observation::{EyeObservation, FaceObservation};

pub(super) const N: usize = 7;

pub(super) type Features = [f64; N];

pub(super) fn features(face: &FaceObservation) -> Features {
    let (sin, cos) = face.head.roll.sin_cos();
    let mut acc = [0.0f64; 3];
    let mut weight = 0.0f64;
    for eye in &face.eyes {
        let w = f64::from(eye.openness.max(0.02));
        let (u, v) = eye_local(eye, sin, cos);
        acc[0] += w * u;
        acc[1] += w * v;
        acc[2] += w * f64::from(eye.openness);
        weight += w;
    }
    let (u, v, a) = (acc[0] / weight, acc[1] / weight, acc[2] / weight);
    [1.0, u, v, u * u, v * v, u * v, a]
}

fn eye_local(eye: &EyeObservation, sin: f32, cos: f32) -> (f64, f64) {
    let mx = (eye.inner_corner.x + eye.outer_corner.x) / 2.0;
    let my = (eye.inner_corner.y + eye.outer_corner.y) / 2.0;
    let width = ((eye.inner_corner.x - eye.outer_corner.x).powi(2) + (eye.inner_corner.y - eye.outer_corner.y).powi(2))
        .sqrt()
        .max(1.0);
    let (dx, dy) = (eye.iris_center.x - mx, eye.iris_center.y - my);
    let u = (dx * cos + dy * sin) / width;
    let v = (-dx * sin + dy * cos) / width;
    (f64::from(u), f64::from(v))
}
