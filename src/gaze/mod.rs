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
