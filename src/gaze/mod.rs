//! Gaze math. Pure: no I/O, no clocks, no Win32 types.
//!
//! Owns: what one camera frame *says* about the face (`Observation`), how that
//! maps to a point on the physical screens (`GazeModel` over `ScreenLayout`),
//! and the identity under which a calibration stays valid
//! (`CalibrationFingerprint`).
//!
//! Method (see RATIONALE.md, "Gaze method"): eye-only landmark features
//! regressed to *eye-in-head gaze angles*, not pixels. The measured head
//! rotation turns that into a camera-frame ray, cast from the measured 3D eye
//! position onto the physical monitor planes; a small per-monitor affine then
//! absorbs geometry error. Head rotation and translation are therefore
//! handled by geometry instead of being learned from 18 still-head points.

mod features;
mod filter;
mod geometry;
mod model;
mod observation;

pub use filter::OneEuro2;
pub use model::diagnose::report as diagnose_calibration;
pub use model::LOW_ACCURACY_DEG;
pub use geometry::{CalibrationTarget, CameraMount, DesktopPoint, DisplayInfo, MonitorId, ScreenLayout};
pub use model::{CalibrationFingerprint, CalibrationSample, CalibrationSet, FitError, FitQuality, GazeEstimate, GazeModel};
pub use observation::{EyeObservation, FaceObservation, HeadPose, Observation, Px2};

#[cfg(test)]
pub(crate) mod test_support {
    pub(crate) use super::geometry::tests::two_monitors;
    pub(crate) use super::model::tests::{calibration, synthetic_face};
}
