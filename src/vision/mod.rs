//! One camera frame in, one `gaze::Observation` out.
//!
//! Owns: the two ONNX models, the ROI tracker (detector only when tracking is
//! lost), preprocessing straight from YUY2, and head pose / eye depth
//! estimation. Callers see one method, `observe`; which model ran, crop
//! geometry and tensor layout never leave this module.
//!
//! Runs on the owner (loop) thread. Budget per call: ~2-4 ms when tracking
//! (landmarker only), ~4-7 ms when reacquiring (detector + landmarker), to be
//! measured by `--stats` (see RATIONALE.md, "CPU budget validation").

mod frame;
mod head_pose;
mod nets;
mod preprocess;
mod roi;

use std::time::Duration;

pub use frame::{Frame, PixelFormat};

use crate::gaze::{EyeObservation, FaceObservation, Observation, Px2};

/// Capture format the shell must negotiate. Derived here because only vision
/// knows what it can preprocess; the shell asks instead of choosing.
pub const CAPTURE: CaptureSpec = CaptureSpec { width: 640, height: 480, format: PixelFormat::Yuy2 };

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CaptureSpec {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

pub struct Vision {
    nets: nets::Nets,
    roi: roi::RoiTracker,
    intrinsics: head_pose::Intrinsics,
    /// Reused input tensors; `observe` does not allocate after the first call.
    scratch: preprocess::Scratch,
    /// SHA-256 (hex) of the landmark model; part of `CalibrationFingerprint`.
    landmark_model_sha256: String,
    /// All 478 landmarks of the last frame that had a face, in frame px; for the preview.
    last: Option<Box<[[f32; 3]; nets::N_LANDMARKS]>>,
}

/// Below this presence probability the landmarks are not a face.
const MIN_PRESENCE: f32 = 0.5;

/// C920 horizontal field of view in its 4:3 modes, degrees. Only scales depth
/// (see `head_pose::Intrinsics`).
const CAMERA_HFOV_DEG: f32 = 64.0;

impl Vision {
    /// Builds both ONNX Runtime sessions from the embedded models.
    pub fn load() -> anyhow::Result<Self> {
        let (nets, landmark_model_sha256) = nets::Nets::load()?;
        Ok(Vision {
            nets,
            roi: roi::RoiTracker::new(),
            intrinsics: head_pose::Intrinsics::nominal(CAPTURE.width, CAPTURE.height, CAMERA_HFOV_DEG),
            scratch: preprocess::Scratch::new(),
            landmark_model_sha256,
            last: None,
        })
    }

    pub fn landmark_model_sha256(&self) -> &str {
        &self.landmark_model_sha256
    }

    /// `since_last` is the gap since the previous processed frame; beyond
    /// 400 ms the previous ROI is not trusted and the detector runs.
    /// Landmarks of the last observed face, `None` if the last frame had none.
    pub fn last_landmarks(&self) -> Option<&[[f32; 3]]> {
        self.last.as_deref().map(|p| &p[..])
    }

    pub fn observe(&mut self, frame: &Frame<'_>, since_last: Duration) -> Observation {
        let out = self.try_observe(frame, since_last);
        if !matches!(out, Ok(Observation::Face(_))) {
            self.last = None;
        }
        match out {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(%e, "vision failed on a frame");
                self.roi.lose();
                Observation::NoFace
            }
        }
    }

    fn try_observe(&mut self, frame: &Frame<'_>, since_last: Duration) -> anyhow::Result<Observation> {
        let roi = match self.roi.current(since_last) {
            Some(r) => r,
            None => match self.nets.detect(&mut self.scratch, frame)? {
                Some(det) => roi::Roi::from_detection(&det),
                None => {
                    self.roi.lose();
                    return Ok(Observation::NoFace);
                }
            },
        };
        let lm = self.nets.landmarks(&mut self.scratch, frame, &roi)?;
        if lm.score < MIN_PRESENCE {
            self.roi.lose();
            return Ok(Observation::NoFace);
        }
        self.roi.update_from(&lm);
        let head = head_pose::estimate(&lm, &self.intrinsics);
        let p = &lm.points[..];
        let face = FaceObservation {
            eyes: [
                eye(p, nets::lm::RIGHT_EYE_OUTER, nets::lm::RIGHT_EYE_INNER, nets::lm::RIGHT_EYE_UPPER, nets::lm::RIGHT_EYE_LOWER, nets::lm::RIGHT_IRIS),
                eye(p, nets::lm::LEFT_EYE_OUTER, nets::lm::LEFT_EYE_INNER, nets::lm::LEFT_EYE_UPPER, nets::lm::LEFT_EYE_LOWER, nets::lm::LEFT_IRIS),
            ],
            head,
            score: lm.score,
        };
        self.last = Some(lm.points);
        Ok(Observation::Face(face))
    }
}

fn eye(p: &[[f32; 3]], outer: usize, inner: usize, upper: usize, lower: usize, iris: [usize; 5]) -> EyeObservation {
    let px = |i: usize| Px2 { x: p[i][0], y: p[i][1] };
    let dist = |a: usize, b: usize| ((p[a][0] - p[b][0]).powi(2) + (p[a][1] - p[b][1]).powi(2)).sqrt();
    EyeObservation {
        iris_center: px(iris[0]),
        iris_diameter_px: head_pose::iris_diameter_px(p, iris),
        inner_corner: px(inner),
        outer_corner: px(outer),
        upper_lid: px(upper),
        lower_lid: px(lower),
        openness: dist(upper, lower) / dist(outer, inner).max(1.0),
    }
}

/// `gazedot vision-check`: one still frame through the full pipeline, with
/// checks that hold for any adult face regardless of camera intrinsics.
pub fn check_file(input: &std::path::Path, out: Option<&std::path::Path>) -> anyhow::Result<()> {
    let bytes = std::fs::read(input)?;
    let (w, h) = (CAPTURE.width, CAPTURE.height);
    let frame = Frame::new(&bytes, w, h, w as usize * 2, frame::PixelFormat::Yuy2).ok_or_else(|| anyhow::anyhow!("not a {w}x{h} YUY2 frame"))?;
    let mut vision = Vision::load()?;
    // Second pass runs from the tracked ROI instead of the detector.
    for pass in ["detector", "tracked ROI"] {
        match vision.observe(&frame, Duration::from_millis(33)) {
            Observation::NoFace => println!("{pass}: no face"),
            Observation::Face(f) => {
                let [r, l] = &f.eyes;
                let between = |e: &EyeObservation| {
                    let (a, b) = (e.inner_corner.x.min(e.outer_corner.x), e.inner_corner.x.max(e.outer_corner.x));
                    e.iris_center.x > a && e.iris_center.x < b
                };
                let ipd_px = ((r.iris_center.x - l.iris_center.x).powi(2) + (r.iris_center.y - l.iris_center.y).powi(2)).sqrt();
                let iris_px = (r.iris_diameter_px + l.iris_diameter_px) / 2.0;
                println!(
                    "{pass}: presence {:.2}; right eye x {:.0} (image left: {}), irises inside corners: {} {}; openness {:.2} {:.2}; \
                     iris {:.1} px, IPD {:.0} px -> {:.0} mm (expect 58-68); depth {:.0} mm; roll {:.1} deg",
                    f.score,
                    r.iris_center.x,
                    r.iris_center.x < l.iris_center.x,
                    between(r),
                    between(l),
                    r.openness,
                    l.openness,
                    iris_px,
                    ipd_px,
                    ipd_px / iris_px * head_pose::IRIS_DIAMETER_MM,
                    f.head.eye_mid_mm[2],
                    f.head.roll.to_degrees()
                );
                let z = f.head.to_camera([0.0, 0.0, 1.0]);
                println!("{pass}: head z axis in camera frame {:.2} {:.2} {:.2} (frontal face: z close to +1)", z[0], z[1], z[2]);
            }
        }
    }
    if let Some(out) = out {
        let mut img = vec![0u8; (w * h * 3) as usize];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let v = frame.luma(x, y);
                let i = ((y as u32 * w + x as u32) * 3) as usize;
                img[i..i + 3].copy_from_slice(&[v, v, v]);
            }
        }
        if let Some(pts) = vision.last_landmarks() {
            let mut dot = |x: f32, y: f32, c: [u8; 3]| {
                let (x, y) = (x.round() as i32, y.round() as i32);
                if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                    let i = ((y as u32 * w + x as u32) * 3) as usize;
                    img[i..i + 3].copy_from_slice(&c);
                }
            };
            for p in pts {
                dot(p[0], p[1], [0, 255, 0]);
            }
            for &i in nets::lm::RIGHT_IRIS.iter().chain(&nets::lm::LEFT_IRIS) {
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        dot(pts[i][0] + dx as f32, pts[i][1] + dy as f32, [255, 0, 0]);
                    }
                }
            }
            for &i in &[nets::lm::RIGHT_EYE_OUTER, nets::lm::RIGHT_EYE_INNER] {
                for dx in -1..=1 {
                    dot(pts[i][0] + dx as f32, pts[i][1], [255, 255, 0]);
                }
            }
        }
        let mut file = format!("P6\n{w} {h}\n255\n").into_bytes();
        file.extend_from_slice(&img);
        std::fs::write(out, file)?;
    }
    Ok(())
}
