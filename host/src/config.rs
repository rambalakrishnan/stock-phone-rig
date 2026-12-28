//! Serde JSON configuration for the host runtime.
//!
//! All sections use `#[serde(default)]` so partial configs are accepted; unknown
//! fields are rejected to catch typos. Validation is pure Rust and unit-tested
//! on Linux.

use crate::geometry::CoordinateMode;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub capture: CaptureConfig,
    pub ml: MlConfig,
    pub ocr: OcrConfig,
    pub transport: TransportConfig,
    pub app: AppConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            capture: CaptureConfig::default(),
            ml: MlConfig::default(),
            ocr: OcrConfig::default(),
            transport: TransportConfig::default(),
            app: AppConfig::default(),
        }
    }
}

/// AVFoundation capture settings (1080p BGRA by default).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureConfig {
    /// Optional `AVCaptureDevice.uniqueID`; when absent, the default video
    /// device (built-in camera) is used.
    pub device_unique_id: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Disable Center Stage via `AVCaptureDevice.centerStageControlMode = App`
    /// and `centerStageEnabled = false`.
    pub disable_center_stage: bool,
    /// Refuse to start if `isPortraitEffectActive` is true after start (the
    /// binding exposes no programmatic Portrait Effect setter).
    pub reject_active_portrait_effect: bool,
    /// Refuse to start if `isStudioLightActive` is true after start (no
    /// programmatic setter in `objc2-av-foundation` 0.3.2).
    pub reject_active_studio_light: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            device_unique_id: None,
            width: 1920,
            height: 1080,
            fps: 30,
            disable_center_stage: true,
            reject_active_portrait_effect: true,
            reject_active_studio_light: true,
        }
    }
}

/// Direct Core ML warp model configuration. Compute units are fixed to
/// `.cpuAndNeuralEngine` in the runtime; model feature names and coordinate
/// convention must match the converted `.mlmodelc`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MlConfig {
    /// Path to a compiled `.mlmodelc` directory. `None` disables warping.
    pub warp_model_path: Option<PathBuf>,
    pub image_input_name: String,
    pub coords_input_name: String,
    pub output_name: String,
    /// Output canvas dimensions for the `[1,H,W,2]` grid and warp model.
    pub canvas_width: u32,
    pub canvas_height: u32,
    /// MIL `resample` `coordinates_mode` equivalent.
    pub coordinate_mode: CoordinateMode,
    /// MIL `resample` `align_corners` attribute equivalent.
    pub align_corners: bool,
}

impl Default for MlConfig {
    fn default() -> Self {
        Self {
            warp_model_path: None,
            image_input_name: "image".to_string(),
            coords_input_name: "coords".to_string(),
            output_name: "output".to_string(),
            // 16:9 placeholder; set to the phone/game active area aspect and
            // resolution after measuring the captured screen region.
            canvas_width: 960,
            canvas_height: 540,
            coordinate_mode: CoordinateMode::Pixel,
            align_corners: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrLevel {
    Accurate,
    Fast,
}

/// Vision OCR settings. Revision is fixed to 3 (`VNRecognizeTextRequestRevision3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OcrConfig {
    /// Must be 3; kept in the config so mismatch is caught at validation.
    pub revision: u32,
    pub recognition_level: OcrLevel,
    pub uses_language_correction: bool,
    pub recognition_languages: Vec<String>,
    pub custom_words: Vec<String>,
    pub minimum_text_height: f32,
    /// Minimum interval between OCR runs (worker/throttle gate).
    pub min_interval_ms: u64,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            revision: 3,
            recognition_level: OcrLevel::Accurate,
            uses_language_correction: false,
            recognition_languages: vec!["en-US".to_string()],
            custom_words: Vec::new(),
            minimum_text_height: 0.0,
            min_interval_ms: 100,
        }
    }
}

/// Mac <-> ESP32 control link settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransportConfig {
    /// Serial device path, e.g. `/dev/cu.usbmodem*` on macOS. `None` leaves the
    /// serial link closed.
    pub serial_path: Option<String>,
    pub baud: u32,
    /// Reserved for the BLE GATT control link (currently a stub).
    pub ble_service_uuid: Option<String>,
    pub ble_tx_uuid: Option<String>,
    pub ble_rx_uuid: Option<String>,
    /// Host retry interval for an unacknowledged reliable command.
    pub ack_retry_ms: u64,
    /// Host-side deadline before surfacing a stalled reliable command.
    pub command_timeout_ms: u64,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            serial_path: None,
            baud: 115200,
            ble_service_uuid: None,
            ble_tx_uuid: None,
            ble_rx_uuid: None,
            ack_retry_ms: 100,
            command_timeout_ms: 5000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub frame_timeout_ms: u64,
    /// Stop after this many frames (`None` runs until interrupted).
    pub max_frames: Option<u64>,
    pub print_ocr: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            frame_timeout_ms: 500,
            max_frames: None,
            print_ocr: true,
        }
    }
}

/// Configuration load/validation failure.
#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    Invalid {
        field: &'static str,
        message: String,
    },
}

impl ConfigError {
    fn invalid(field: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "failed to read config {}: {source}", path.display())
            }
            Self::Parse { path, source } => {
                write!(f, "failed to parse config {}: {source}", path.display())
            }
            Self::Invalid { field, message } => write!(f, "invalid config field `{field}`: {message}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            Self::Invalid { .. } => None,
        }
    }
}

impl Config {
    /// Load and validate a JSON configuration file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let config: Self = serde_json::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        config.validate()?;
        Ok(config)
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Validate cross-field constraints and obvious bad values.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.capture.width == 0 || self.capture.height == 0 {
            return Err(ConfigError::invalid(
                "capture.width/height",
                "dimensions must be non-zero",
            ));
        }
        if self.capture.fps == 0 || self.capture.fps > 240 {
            return Err(ConfigError::invalid(
                "capture.fps",
                "fps must be in 1..=240",
            ));
        }
        if let Some(id) = &self.capture.device_unique_id {
            if id.is_empty() {
                return Err(ConfigError::invalid(
                    "capture.device_unique_id",
                    "must not be empty when present",
                ));
            }
        }

        if let Some(path) = &self.ml.warp_model_path {
            if path.as_os_str().is_empty() {
                return Err(ConfigError::invalid(
                    "ml.warp_model_path",
                    "must not be empty when present",
                ));
            }
        }
        for (field, value) in [
            ("ml.image_input_name", &self.ml.image_input_name),
            ("ml.coords_input_name", &self.ml.coords_input_name),
            ("ml.output_name", &self.ml.output_name),
        ] {
            if value.is_empty() {
                return Err(ConfigError::invalid(field, "must not be empty"));
            }
        }
        if self.ml.canvas_width == 0 || self.ml.canvas_height == 0 {
            return Err(ConfigError::invalid(
                "ml.canvas_width/height",
                "dimensions must be non-zero",
            ));
        }
        if (self.ml.canvas_width as u64)
            .checked_mul(self.ml.canvas_height as u64)
            .and_then(|n| n.checked_mul(2))
            .is_none()
        {
            return Err(ConfigError::invalid(
                "ml.canvas_width/height",
                "coordinate grid size overflows",
            ));
        }
        if self.ml.image_input_name == self.ml.coords_input_name {
            return Err(ConfigError::invalid(
                "ml.coords_input_name",
                "must differ from image_input_name",
            ));
        }

        if self.ocr.revision != 3 {
            return Err(ConfigError::invalid(
                "ocr.revision",
                "only VNRecognizeTextRequest revision 3 is supported",
            ));
        }
        if !self.ocr.minimum_text_height.is_finite()
            || self.ocr.minimum_text_height < 0.0
            || self.ocr.minimum_text_height > 1.0
        {
            return Err(ConfigError::invalid(
                "ocr.minimum_text_height",
                "must be finite and within 0.0..=1.0",
            ));
        }
        if self.ocr.min_interval_ms == 0 || self.ocr.min_interval_ms > 60_000 {
            return Err(ConfigError::invalid(
                "ocr.min_interval_ms",
                "must be in 1..=60000",
            ));
        }
        if self.ocr.recognition_languages.iter().any(|s| s.is_empty()) {
            return Err(ConfigError::invalid(
                "ocr.recognition_languages",
                "language identifiers must not be empty",
            ));
        }
        if self.ocr.custom_words.iter().any(|s| s.is_empty()) {
            return Err(ConfigError::invalid(
                "ocr.custom_words",
                "custom words must not be empty",
            ));
        }

        if self.transport.baud == 0 {
            return Err(ConfigError::invalid("transport.baud", "must be non-zero"));
        }
        if self.transport.ack_retry_ms == 0 {
            return Err(ConfigError::invalid(
                "transport.ack_retry_ms",
                "must be non-zero",
            ));
        }
        if self.transport.command_timeout_ms < self.transport.ack_retry_ms {
            return Err(ConfigError::invalid(
                "transport.command_timeout_ms",
                "must be >= ack_retry_ms",
            ));
        }
        if let Some(path) = &self.transport.serial_path {
            if path.is_empty() {
                return Err(ConfigError::invalid(
                    "transport.serial_path",
                    "must not be empty when present",
                ));
            }
        }
        for (field, value) in [
            ("transport.ble_service_uuid", &self.transport.ble_service_uuid),
            ("transport.ble_tx_uuid", &self.transport.ble_tx_uuid),
            ("transport.ble_rx_uuid", &self.transport.ble_rx_uuid),
        ] {
            if matches!(value, Some(s) if s.is_empty()) {
                return Err(ConfigError::invalid(field, "must not be empty when present"));
            }
        }

        if self.app.frame_timeout_ms == 0 {
            return Err(ConfigError::invalid(
                "app.frame_timeout_ms",
                "must be non-zero",
            ));
        }
        if self.app.max_frames == Some(0) {
            return Err(ConfigError::invalid(
                "app.max_frames",
                "must be >= 1 when present",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_serializable() {
        let cfg = Config::default();
        cfg.validate().unwrap();
        let json = cfg.to_json_pretty().unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, back);
        assert_eq!(back.capture.width, 1920);
        assert_eq!(back.capture.height, 1080);
        assert_eq!(back.ocr.revision, 3);
        assert!(!back.ocr.uses_language_correction);
    }

    #[test]
    fn partial_json_fills_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"capture":{"fps":60}}"#).unwrap();
        assert_eq!(cfg.capture.fps, 60);
        assert_eq!(cfg.capture.width, 1920);
        assert_eq!(cfg.ocr.revision, 3);
        assert_eq!(cfg.ml.coordinate_mode, CoordinateMode::Pixel);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let err = serde_json::from_str::<Config>(r#"{"capture":{"bogus":1}}"#).unwrap_err();
        assert!(err.to_string().contains("bogus"));
    }

    #[test]
    fn invalid_values_are_rejected_with_field() {
        let cases: Vec<(fn(&mut Config), &str)> = vec![
            (|c| c.capture.width = 0, "capture.width/height"),
            (|c| c.capture.fps = 0, "capture.fps"),
            (|c| c.capture.fps = 1000, "capture.fps"),
            (|c| c.capture.device_unique_id = Some(String::new()), "capture.device_unique_id"),
            (|c| c.ml.image_input_name = String::new(), "ml.image_input_name"),
            (|c| c.ml.coords_input_name = c.ml.image_input_name.clone(), "ml.coords_input_name"),
            (|c| c.ml.canvas_width = 0, "ml.canvas_width/height"),
            (|c| c.ocr.revision = 2, "ocr.revision"),
            (|c| c.ocr.minimum_text_height = f32::NAN, "ocr.minimum_text_height"),
            (|c| c.ocr.minimum_text_height = 1.5, "ocr.minimum_text_height"),
            (|c| c.ocr.min_interval_ms = 0, "ocr.min_interval_ms"),
            (|c| c.ocr.recognition_languages = vec![String::new()], "ocr.recognition_languages"),
            (|c| c.ocr.custom_words = vec![String::new()], "ocr.custom_words"),
            (|c| c.transport.baud = 0, "transport.baud"),
            (|c| c.transport.ack_retry_ms = 0, "transport.ack_retry_ms"),
            (|c| c.transport.command_timeout_ms = 10, "transport.command_timeout_ms"),
            (|c| c.transport.serial_path = Some(String::new()), "transport.serial_path"),
            (|c| c.transport.ble_tx_uuid = Some(String::new()), "transport.ble_tx_uuid"),
            (|c| c.ocr.min_interval_ms = 0, "ocr.min_interval_ms"),
            (|c| c.app.frame_timeout_ms = 0, "app.frame_timeout_ms"),
            (|c| c.app.max_frames = Some(0), "app.max_frames"),
        ];
        for (mutate, field) in cases {
            let mut cfg = Config::default();
            mutate(&mut cfg);
            match cfg.validate() {
                Err(ConfigError::Invalid { field: got, .. }) => assert_eq!(got, field),
                other => panic!("expected invalid {field}, got {other:?}"),
            }
        }
    }

    #[test]
    fn valid_custom_config_passes() {
        let json = r#"{
            "capture": {"device_unique_id": "abc", "fps": 30, "width": 1920, "height": 1080},
            "ml": {"warp_model_path": "/tmp/warp.mlmodelc", "canvas_width": 1920, "canvas_height": 886,
                   "coordinate_mode": "normalized_minus_one_to_one", "align_corners": true},
            "ocr": {"recognition_level": "fast", "recognition_languages": ["en-US", "en-GB"],
                    "custom_words": ["Hay Day"], "min_interval_ms": 250},
            "transport": {"serial_path": "/dev/cu.usbmodem1234", "baud": 921600,
                          "ack_retry_ms": 50, "command_timeout_ms": 2000},
            "app": {"max_frames": 10}
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.ocr.recognition_level, OcrLevel::Fast);
        assert_eq!(cfg.ml.coordinate_mode, CoordinateMode::NormalizedMinusOneToOne);
        assert_eq!(cfg.app.max_frames, Some(10));
    }
}
