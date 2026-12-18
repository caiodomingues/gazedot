//! The two ONNX Runtime sessions. Private to `vision`.
//!
//! Session options are budget-critical (each default below costs CPU or RAM
//! all day if left on):
//! - one intra-op and one inter-op thread, sequential execution: the models
//!   are tiny, and a thread pool costs more in wake-ups than it saves.
//! - spinning disabled: ORT's default spin-wait burns a core between calls.
//! - CPU arena and memory pattern off: the arena grows to the high-water mark
//!   and never shrinks; inputs are fixed-size anyway.

use ort::ep::CPU;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;
use sha2::{Digest, Sha256};

use super::frame::Frame;
use super::preprocess::{self, DETECTOR_SIZE, LANDMARKER_SIZE, Scratch, Warp};
use super::roi::Roi;

static DETECTOR_ONNX: &[u8] = include_bytes!("../../models/face_detector.onnx");
static LANDMARKER_ONNX: &[u8] = include_bytes!("../../models/face_landmarks_detector.onnx");

/// MediaPipe face mesh indices the rest of the crate relies on. Image-left is
/// the subject's right.
pub(crate) mod lm {
    pub const RIGHT_EYE_OUTER: usize = 33;
    pub const RIGHT_EYE_INNER: usize = 133;
    pub const RIGHT_EYE_UPPER: usize = 159;
    pub const RIGHT_EYE_LOWER: usize = 145;
    pub const LEFT_EYE_OUTER: usize = 263;
    pub const LEFT_EYE_INNER: usize = 362;
    pub const LEFT_EYE_UPPER: usize = 386;
    pub const LEFT_EYE_LOWER: usize = 374;
    /// Centre then right, top, left, bottom of the contour (image directions).
    pub const RIGHT_IRIS: [usize; 5] = [468, 469, 470, 471, 472];
    pub const LEFT_IRIS: [usize; 5] = [473, 474, 475, 476, 477];
    pub const FOREHEAD: usize = 10;
    pub const CHIN: usize = 152;
    pub const RIGHT_CHEEK: usize = 234;
    pub const LEFT_CHEEK: usize = 454;
}

pub(super) const N_LANDMARKS: usize = 478;

/// BlazeFace short-range output after suppression: the best face only.
pub(super) struct Detection {
    pub score: f32,
    /// Box centre and side in full-frame px.
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    pub right_eye: [f32; 2],
    pub left_eye: [f32; 2],
}

/// Landmarker output mapped back to full-frame px (z in the same px scale).
pub(super) struct Landmarks {
    pub points: Box<[[f32; 3]; N_LANDMARKS]>,
    /// Face presence probability.
    pub score: f32,
}

pub(super) struct Nets {
    detector: Session,
    landmarker: Session,
    anchors: Vec<[f32; 2]>,
    _env: ort::environment::Environment,
}

fn session(env: &ort::environment::Environment, bytes: &[u8]) -> ort::Result<Session> {
    Session::builder(env)?
        .with_optimization_level(GraphOptimizationLevel::Level3)?
        .with_intra_threads(1)?
        .with_inter_threads(1)?
        .with_parallel_execution(false)?
        .with_memory_pattern(false)?
        .with_config_entry("session.intra_op.allow_spinning", "0")?
        .with_config_entry("session.inter_op.allow_spinning", "0")?
        .with_execution_providers([CPU::default().with_arena_allocator(false).build()])?
        .commit_from_memory(bytes)
}

const DETECTION_MIN_SCORE: f32 = 0.5;

impl Nets {
    /// Also returns the landmarker's SHA-256 (hex), which identifies its landmark geometry.
    pub fn load() -> anyhow::Result<(Self, String)> {
        let env = ort::init().with_name("gazedot").build()?;
        let nets = Nets {
            detector: session(&env, DETECTOR_ONNX)?,
            landmarker: session(&env, LANDMARKER_ONNX)?,
            anchors: anchors(),
            _env: env,
        };
        anyhow::ensure!(nets.anchors.len() == 896, "anchor layout does not match the detector");
        let sha = Sha256::digest(LANDMARKER_ONNX).iter().map(|b| format!("{b:02x}")).collect();
        Ok((nets, sha))
    }

    /// Whole frame letterboxed to 128x128; the highest-scoring face, with
    /// overlapping candidates averaged by score (MediaPipe's weighted NMS, best cluster only).
    pub fn detect(&mut self, scratch: &mut Scratch, frame: &Frame<'_>) -> anyhow::Result<Option<Detection>> {
        let warp = Warp::letterbox(frame.width(), frame.height(), DETECTOR_SIZE);
        preprocess::warp_into(frame, &warp, DETECTOR_SIZE, (-1.0, 1.0), &mut scratch.detector_input);
        let s = DETECTOR_SIZE as usize;
        let input = TensorRef::from_array_view(([1usize, s, s, 3], scratch.detector_input.as_slice()))?;
        let out = self.detector.run(ort::inputs!["input" => input])?;
        let (_, reg) = out["regressors"].try_extract_tensor::<f32>()?;
        let (_, cls) = out["classificators"].try_extract_tensor::<f32>()?;

        let size = DETECTOR_SIZE as f32;
        let decode = |i: usize| -> ([f32; 4], [f32; 4]) {
            let r = &reg[i * 16..i * 16 + 16];
            let [ax, ay] = self.anchors[i];
            let (cx, cy) = (r[0] / size + ax, r[1] / size + ay);
            let (w, h) = (r[2] / size, r[3] / size);
            let eyes = [r[4] / size + ax, r[5] / size + ay, r[6] / size + ax, r[7] / size + ay];
            ([cx, cy, w, h], eyes)
        };
        let score = |i: usize| 1.0 / (1.0 + (-cls[i].clamp(-100.0, 100.0)).exp());

        let Some(best) = (0..self.anchors.len()).max_by(|&a, &b| cls[a].total_cmp(&cls[b])) else { return Ok(None) };
        if score(best) < DETECTION_MIN_SCORE {
            return Ok(None);
        }
        let (best_box, _) = decode(best);
        let mut acc = [0.0f32; 8];
        let mut total = 0.0;
        for i in 0..self.anchors.len() {
            let sc = score(i);
            if sc < DETECTION_MIN_SCORE {
                continue;
            }
            let (b, e) = decode(i);
            if iou(&b, &best_box) < 0.3 {
                continue;
            }
            for (k, v) in b.iter().chain(e.iter()).enumerate() {
                acc[k] += v * sc;
            }
            total += sc;
        }
        let v: Vec<f32> = acc.iter().map(|a| a / total).collect();
        // Tensor px -> frame px through the letterbox.
        let to_frame = |x: f32, y: f32| warp.apply(x * size, y * size);
        let (cx, cy) = to_frame(v[0], v[1]);
        let side = v[2].max(v[3]) * size * warp.scale();
        let (rx, ry) = to_frame(v[4], v[5]);
        let (lx, ly) = to_frame(v[6], v[7]);
        Ok(Some(Detection { score: score(best), cx, cy, size: side, right_eye: [rx, ry], left_eye: [lx, ly] }))
    }

    /// Rotated ROI warped to the 256x256 landmarker input; outputs mapped back through the warp.
    pub fn landmarks(&mut self, scratch: &mut Scratch, frame: &Frame<'_>, roi: &Roi) -> anyhow::Result<Landmarks> {
        let warp = Warp::from_roi(roi, LANDMARKER_SIZE);
        preprocess::warp_into(frame, &warp, LANDMARKER_SIZE, (0.0, 1.0), &mut scratch.landmarker_input);
        let s = LANDMARKER_SIZE as usize;
        let input = TensorRef::from_array_view(([1usize, s, s, 3], scratch.landmarker_input.as_slice()))?;
        let out = self.landmarker.run(ort::inputs!["input_12" => input])?;
        let (_, raw) = out["Identity"].try_extract_tensor::<f32>()?;
        let (_, presence) = out["Identity_1"].try_extract_tensor::<f32>()?;
        anyhow::ensure!(raw.len() == N_LANDMARKS * 3, "landmarker returned {} values", raw.len());
        let scale = warp.scale();
        let mut points = Box::new([[0.0f32; 3]; N_LANDMARKS]);
        for (i, p) in points.iter_mut().enumerate() {
            let (x, y) = warp.apply(raw[i * 3], raw[i * 3 + 1]);
            *p = [x, y, raw[i * 3 + 2] * scale];
        }
        Ok(Landmarks { points, score: 1.0 / (1.0 + (-presence[0]).exp()) })
    }
}

/// SSD anchor centres for BlazeFace short-range (128x128 input): 16x16 cells
/// with 2 anchors at stride 8, then 8x8 cells with 6 anchors at stride 16.
/// Fixed anchor size, so only centres matter.
fn anchors() -> Vec<[f32; 2]> {
    let mut a = Vec::with_capacity(896);
    for (grid, per_cell) in [(16usize, 2usize), (8, 6)] {
        for y in 0..grid {
            for x in 0..grid {
                for _ in 0..per_cell {
                    a.push([(x as f32 + 0.5) / grid as f32, (y as f32 + 0.5) / grid as f32]);
                }
            }
        }
    }
    a
}

/// Intersection over union of two centre-size boxes.
fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let (ax0, ax1, ay0, ay1) = (a[0] - a[2] / 2.0, a[0] + a[2] / 2.0, a[1] - a[3] / 2.0, a[1] + a[3] / 2.0);
    let (bx0, bx1, by0, by1) = (b[0] - b[2] / 2.0, b[0] + b[2] / 2.0, b[1] - b[3] / 2.0, b[1] + b[3] / 2.0);
    let iw = (ax1.min(bx1) - ax0.max(bx0)).max(0.0);
    let ih = (ay1.min(by1) - ay0.max(by0)).max(0.0);
    let inter = iw * ih;
    let union = a[2] * a[3] + b[2] * b[3] - inter;
    if union > 0.0 { inter / union } else { 0.0 }
}
