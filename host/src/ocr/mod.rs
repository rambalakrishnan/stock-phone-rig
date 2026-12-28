//! Apple Vision OCR on retained `CVPixelBuffer` frames.
//!
//! macOS implementation lives in the private `macos` module:
//! `VNImageRequestHandler` with a
//! `CVPixelBuffer`, `VNRecognizeTextRequest` pinned to revision 3
//! (`VNRecognizeTextRequestRevision3`), language correction disabled by
//! config default, optional normalized `regionOfInterest`, and a per-call
//! `autoreleasepool`.
//!
//! Non-macOS targets return [`OcrError::UnsupportedPlatform`]. The ROI and
//! throttle helpers in this module are pure Rust and tested on Linux.
//!
//! ## Uncertainty / risk
//! Apple Developer Forums report permanent RSS growth with repeated
//! `VNRecognizeTextRequest` calls on macOS 26.2. Per-call autorelease pools
//! are used, but running OCR in a recyclable worker process/XPC helper is
//! **not** implemented in this scaffold; monitor RSS on the M5.
//!
//! Vision bounding boxes are normalized with the origin at the image's
//! **lower-left**; [`Roi`] and [`OcrText::bbox_px`] use top-left pixel
//! coordinates. The helpers below perform the conversion and are tested.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(not(target_os = "macos"))]
use crate::capture::Frame;
#[cfg(not(target_os = "macos"))]
use crate::config::OcrConfig;
use std::fmt;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    UnsupportedPlatform(&'static str),
    InvalidConfig(&'static str),
    InvalidRoi(String),
    Vision(String),
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform(msg) => f.write_str(msg),
            Self::InvalidConfig(msg) => write!(f, "invalid OCR config: {msg}"),
            Self::InvalidRoi(msg) => write!(f, "invalid OCR ROI: {msg}"),
            Self::Vision(msg) => write!(f, "Vision request failed: {msg}"),
        }
    }
}

impl std::error::Error for OcrError {}

/// Pixel-space region of interest, top-left origin, in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roi {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Roi {
    pub const fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// Convert to a Vision normalized rect `[x, y, width, height]` with
    /// bottom-left origin. Validates that the ROI is non-empty and inside the
    /// `frame_w x frame_h` frame.
    pub fn to_vision_rect(&self, frame_w: usize, frame_h: usize) -> Result<[f32; 4], OcrError> {
        roi_to_vision_rect(*self, frame_w, frame_h)
    }
}

/// Convert a top-left pixel ROI into Vision's normalized bottom-left rect.
pub fn roi_to_vision_rect(
    roi: Roi,
    frame_w: usize,
    frame_h: usize,
) -> Result<[f32; 4], OcrError> {
    if frame_w == 0 || frame_h == 0 {
        return Err(OcrError::InvalidRoi("frame dimensions are zero".into()));
    }
    if roi.width == 0 || roi.height == 0 {
        return Err(OcrError::InvalidRoi(
            "ROI width and height must be non-zero".into(),
        ));
    }
    let x_end = (roi.x as u64)
        .checked_add(roi.width as u64)
        .ok_or_else(|| OcrError::InvalidRoi("ROI x overflow".into()))?;
    let y_end = (roi.y as u64)
        .checked_add(roi.height as u64)
        .ok_or_else(|| OcrError::InvalidRoi("ROI y overflow".into()))?;
    if x_end > frame_w as u64 || y_end > frame_h as u64 {
        return Err(OcrError::InvalidRoi(format!(
            "ROI ({},{},{},{}) exceeds frame {frame_w}x{frame_h}",
            roi.x, roi.y, roi.width, roi.height
        )));
    }
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    let x = roi.x as f32 / fw;
    let w = roi.width as f32 / fw;
    let h = roi.height as f32 / fh;
    let top = roi.y as f32 / fh;
    let y_bottom = (1.0 - top - h).clamp(0.0, 1.0);
    Ok([x, y_bottom, w, h])
}

/// Convert a Vision normalized bottom-left bbox `[x, y, w, h]` into
/// top-left pixel coordinates `[x, y, w, h]`.
pub fn vision_bbox_to_pixels(
    bbox_norm: [f32; 4],
    frame_w: usize,
    frame_h: usize,
) -> [f32; 4] {
    let [x, y, w, h] = bbox_norm;
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    let top = 1.0 - y - h;
    [x * fw, top * fh, w * fw, h * fh]
}

/// One recognized text observation.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrText {
    pub text: String,
    pub confidence: f32,
    /// `[x, y, width, height]` normalized, Vision convention (bottom-left origin).
    pub bbox_norm: [f32; 4],
    /// `[x, y, width, height]` in frame pixels, top-left origin.
    pub bbox_px: [f32; 4],
}

/// Throttle/in-flight gate for a single OCR worker.
#[derive(Debug, Clone)]
pub struct Throttle {
    min_interval: Duration,
    last_run: Option<Instant>,
    in_flight: bool,
}

impl Throttle {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_run: None,
            in_flight: false,
        }
    }

    /// Try to start an OCR run at `now`. Returns `false` if a previous run is
    /// still in flight or the minimum interval has not elapsed.
    pub fn begin(&mut self, now: Instant) -> bool {
        if self.in_flight {
            return false;
        }
        if let Some(last) = self.last_run {
            if now.saturating_duration_since(last) < self.min_interval {
                return false;
            }
        }
        self.in_flight = true;
        self.last_run = Some(now);
        true
    }

    /// Mark the in-flight OCR run complete.
    pub fn finish(&mut self) {
        self.in_flight = false;
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    pub fn last_run(&self) -> Option<Instant> {
        self.last_run
    }

    pub fn min_interval(&self) -> Duration {
        self.min_interval
    }
}

#[cfg(target_os = "macos")]
pub use macos::OcrEngine;

/// Non-macOS OCR stub.
#[cfg(not(target_os = "macos"))]
pub struct OcrEngine {
    config: OcrConfig,
}

#[cfg(not(target_os = "macos"))]
impl OcrEngine {
    pub fn new(config: &OcrConfig) -> Result<Self, OcrError> {
        if config.revision != 3 {
            return Err(OcrError::InvalidConfig(
                "only VNRecognizeTextRequest revision 3 is supported",
            ));
        }
        Ok(Self {
            config: config.clone(),
        })
    }

    pub fn config(&self) -> &OcrConfig {
        &self.config
    }

    pub fn recognize(
        &self,
        _frame: &Frame,
        _roi: Option<Roi>,
    ) -> Result<Vec<OcrText>, OcrError> {
        Err(OcrError::UnsupportedPlatform(
            "Vision OCR requires macOS; this build only provides a stub",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_frame_roi_is_identity_rect() {
        assert_eq!(
            Roi::full(1920, 1080).to_vision_rect(1920, 1080).unwrap(),
            [0.0, 0.0, 1.0, 1.0]
        );
    }

    #[test]
    fn roi_converts_top_left_pixels_to_bottom_left_normalized() {
        // Top-left quarter of a 100x200 frame stays at the top -> Vision y=0.5.
        let top_left = Roi {
            x: 0,
            y: 0,
            width: 50,
            height: 100,
        };
        assert_eq!(
            top_left.to_vision_rect(100, 200).unwrap(),
            [0.0, 0.5, 0.5, 0.5]
        );

        // Bottom-right quarter sits at bottom -> Vision y=0.
        let bottom_right = Roi {
            x: 50,
            y: 100,
            width: 50,
            height: 100,
        };
        assert_eq!(
            bottom_right.to_vision_rect(100, 200).unwrap(),
            [0.5, 0.0, 0.5, 0.5]
        );
    }

    #[test]
    fn invalid_rois_are_rejected() {
        let cases = [
            Roi { x: 0, y: 0, width: 0, height: 10 },
            Roi { x: 0, y: 0, width: 10, height: 0 },
            Roi { x: 95, y: 0, width: 10, height: 10 },
            Roi { x: 0, y: 95, width: 10, height: 10 },
            Roi { x: u32::MAX, y: 0, width: 2, height: 1 },
        ];
        for roi in cases {
            assert!(
                matches!(roi.to_vision_rect(100, 100), Err(OcrError::InvalidRoi(_))),
                "expected invalid ROI for {roi:?}"
            );
        }
        assert!(Roi::full(1, 1).to_vision_rect(0, 1).is_err());
    }

    #[test]
    fn vision_bbox_converts_to_top_left_pixels() {
        let px = vision_bbox_to_pixels([0.1, 0.2, 0.3, 0.4], 100, 200);
        assert!((px[0] - 10.0).abs() < 1e-4);
        // Top-left y = (1 - y_bottom - height) * frame_h = 0.4 * 200 = 80.
        assert!((px[1] - 80.0).abs() < 1e-4);
        assert!((px[2] - 30.0).abs() < 1e-4);
        assert!((px[3] - 80.0).abs() < 1e-4);
    }

    #[test]
    fn throttle_enforces_interval_and_in_flight_gate() {
        let t0 = Instant::now();
        let mut throttle = Throttle::new(Duration::from_millis(100));
        assert!(throttle.begin(t0));
        assert!(throttle.is_in_flight());
        // Still in flight even after interval.
        assert!(!throttle.begin(t0 + Duration::from_secs(1)));
        throttle.finish();
        assert!(!throttle.is_in_flight());
        // Interval not elapsed since first begin.
        assert!(!throttle.begin(t0 + Duration::from_millis(99)));
        assert!(throttle.begin(t0 + Duration::from_millis(100)));
        throttle.finish();
        assert!(throttle.begin(t0 + Duration::from_millis(250)));
        assert_eq!(throttle.last_run(), Some(t0 + Duration::from_millis(250)));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn stub_engine_validates_revision_and_exposes_config() {
        let mut cfg = OcrConfig::default();
        cfg.revision = 2;
        assert!(matches!(
            OcrEngine::new(&cfg),
            Err(OcrError::InvalidConfig(_))
        ));
        cfg.revision = 3;
        let engine = OcrEngine::new(&cfg).unwrap();
        assert_eq!(engine.config().revision, 3);
        assert_eq!(engine.config().min_interval_ms, 100);
    }
}
