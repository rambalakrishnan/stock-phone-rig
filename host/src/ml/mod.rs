//! Direct Core ML model execution for the MIL `resample` warp.
//!
//! macOS implementation lives in the private `macos` module: loads a compiled
//! `.mlmodelc` via
//! `MLModel` with `MLModelConfiguration.computeUnits =
//! MLComputeUnits::CPUAndNeuralEngine`, feeds an image (`CVPixelBuffer`) plus
//! an fp32 `[1, H, W, 2]` coordinate tensor through
//! `MLDictionaryFeatureProvider`, and returns either an image/`CVPixelBuffer`
//! output or a Float32 multi-array tensor.
//!
//! Non-macOS targets return [`MlError::UnsupportedPlatform`]. Shape/input
//! validation helpers are pure Rust and tested on Linux.
//!
//! ## Uncertainties / blockers
//! - No compiled `.mlmodelc` warp model exists in this workspace; model input
//!   names (`image`, `coords`), output name (`output`), coordinate mode, and
//!   output kind must match the converted model.
//! - `MLComputePlan` per-op device placement on the M5 is not verified here.
//! - `MLMultiArray::dataPointer` is deprecated in the 0.3.2 bindings but is
//!   the verified copy path used under `#[allow(deprecated)]`; check on macOS.

#[cfg(target_os = "macos")]
mod macos;

use crate::capture::Frame;
#[cfg(not(target_os = "macos"))]
use crate::config::MlConfig;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MlError {
    UnsupportedPlatform(&'static str),
    InvalidInput(String),
    ModelLoad(String),
    Prediction(String),
    MissingFeature(String),
    WrongOutputType(String),
}

impl fmt::Display for MlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform(msg) => f.write_str(msg),
            Self::InvalidInput(msg) => write!(f, "invalid ML input: {msg}"),
            Self::ModelLoad(msg) => write!(f, "failed to load Core ML model: {msg}"),
            Self::Prediction(msg) => write!(f, "Core ML prediction failed: {msg}"),
            Self::MissingFeature(name) => write!(f, "model feature `{name}` is missing"),
            Self::WrongOutputType(msg) => write!(f, "unexpected model output type: {msg}"),
        }
    }
}

impl std::error::Error for MlError {}

/// Output of the warp prediction.
pub enum WarpOutput {
    /// Preferred path: image output as a retained pixel buffer.
    PixelBuffer(Frame),
    /// Fallback if the model returns a Float32 multi-array.
    Tensor { shape: Vec<usize>, data: Vec<f32> },
}

impl fmt::Debug for WarpOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PixelBuffer(frame) => f.debug_tuple("PixelBuffer").field(frame).finish(),
            Self::Tensor { shape, data } => f
                .debug_struct("Tensor")
                .field("shape", shape)
                .field("len", &data.len())
                .finish(),
        }
    }
}

/// Number of f32 values in a `[1, height, width, 2]` coordinate grid.
pub fn expected_coords_len(width: usize, height: usize) -> Option<usize> {
    width
        .checked_mul(height)?
        .checked_mul(2)
}

/// Validate dimensions and fp32 coordinate grid contents before sending to
/// Core ML.
pub fn validate_warp_inputs(width: usize, height: usize, coords: &[f32]) -> Result<(), MlError> {
    if width == 0 || height == 0 {
        return Err(MlError::InvalidInput(
            "coordinate grid dimensions must be non-zero".into(),
        ));
    }
    let expected = expected_coords_len(width, height)
        .ok_or_else(|| MlError::InvalidInput("coordinate grid size overflows".into()))?;
    if coords.len() != expected {
        return Err(MlError::InvalidInput(format!(
            "coordinate grid has {} values, expected {expected} for [1,{height},{width},2]",
            coords.len()
        )));
    }
    if let Some((idx, _)) = coords.iter().enumerate().find(|(_, v)| !v.is_finite()) {
        return Err(MlError::InvalidInput(format!(
            "coordinate at flat index {idx} is not finite"
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub use macos::CoreMlModel;

/// Non-macOS Core ML stub.
#[cfg(not(target_os = "macos"))]
pub struct CoreMlModel {
    config: MlConfig,
}

#[cfg(not(target_os = "macos"))]
impl CoreMlModel {
    pub fn load(config: &MlConfig) -> Result<Self, MlError> {
        if config.warp_model_path.is_none() {
            return Err(MlError::ModelLoad(
                "ml.warp_model_path is not configured".into(),
            ));
        }
        Ok(Self {
            config: config.clone(),
        })
    }

    pub fn config(&self) -> &MlConfig {
        &self.config
    }

    pub fn predict_warp(
        &self,
        _frame: &Frame,
        _coords: &[f32],
        _out_width: usize,
        _out_height: usize,
    ) -> Result<WarpOutput, MlError> {
        Err(MlError::UnsupportedPlatform(
            "Core ML model execution requires macOS; this build only provides a stub",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coord_len_checks_overflow_and_zero() {
        assert_eq!(expected_coords_len(0, 10), Some(0));
        assert_eq!(expected_coords_len(960, 540), Some(960 * 540 * 2));
        assert_eq!(expected_coords_len(usize::MAX, 2), None);
    }

    #[test]
    fn validate_warp_inputs_accepts_finite_matching_grid() {
        let coords = vec![0.0f32; expected_coords_len(2, 2).unwrap()];
        assert_eq!(validate_warp_inputs(2, 2, &coords), Ok(()));
    }

    #[test]
    fn validate_warp_inputs_rejects_bad_shape_or_nonfinite() {
        assert!(matches!(
            validate_warp_inputs(0, 2, &[]),
            Err(MlError::InvalidInput(_))
        ));
        assert!(matches!(
            validate_warp_inputs(2, 2, &[0.0; 7]),
            Err(MlError::InvalidInput(msg)) if msg.contains("expected 8")
        ));
        let mut coords = vec![0.0f32; 8];
        coords[3] = f32::NAN;
        assert!(matches!(
            validate_warp_inputs(2, 2, &coords),
            Err(MlError::InvalidInput(msg)) if msg.contains("index 3")
        ));
        coords[3] = f32::INFINITY;
        assert!(validate_warp_inputs(2, 2, &coords).is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn stub_model_load_matches_missing_path_error_and_accepts_configured_path() {
        use std::path::PathBuf;

        let config = MlConfig::default();
        assert!(matches!(
            CoreMlModel::load(&config),
            Err(MlError::ModelLoad(_))
        ));

        let mut with_path = MlConfig::default();
        with_path.warp_model_path = Some(PathBuf::from("/tmp/warp.mlmodelc"));
        let model = CoreMlModel::load(&with_path).unwrap();
        assert_eq!(
            model.config().warp_model_path,
            Some(PathBuf::from("/tmp/warp.mlmodelc"))
        );
    }
}
