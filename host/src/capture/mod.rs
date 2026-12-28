//! Camera capture abstraction.
//!
//! On macOS this is implemented by the private `macos` module using direct
//! AVFoundation (`AVCaptureSession` + `AVCaptureVideoDataOutput`) and delivers
//! retained `CVPixelBuffer`s from the sample-buffer delegate; no legacy
//! copy-to-Vec camera path and no GPU image-warp framework.
//!
//! On non-macOS targets [`Camera::start`] returns
//! [`CaptureError::UnsupportedPlatform`]; only the pure-Rust pieces
//! ([`LatestSlot`], [`select_format_candidate`]) are exercised there.
//!
//! ## Uncertainties (see crate docs)
//! - macOS code is source-inspected against `objc2-av-foundation` 0.3.2 buffers
//!   but has not been compiled on macOS.
//! - Center Stage is disabled programmatically; Portrait/Studio Light have
//!   read-only bindings and are rejected if active.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(not(target_os = "macos"))]
use crate::config::CaptureConfig;
use std::fmt;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// Errors from camera capture setup/operation.
#[derive(Debug)]
pub enum CaptureError {
    UnsupportedPlatform(&'static str),
    PermissionDenied,
    PermissionRestricted,
    PermissionRequestTimeout,
    DeviceNotFound,
    DeviceConfiguration(String),
    FormatNotFound {
        width: u32,
        height: u32,
        fps: u32,
    },
    PixelFormatUnsupported(u32),
    SessionConfiguration(String),
    EffectActive(&'static str),
    ObjcError(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform(msg) => f.write_str(msg),
            Self::PermissionDenied => f.write_str(
                "camera access denied; grant permission in System Settings/Privacy or bundle Info.plist NSCameraUsageDescription",
            ),
            Self::PermissionRestricted => f.write_str("camera access is restricted by system policy"),
            Self::PermissionRequestTimeout => {
                f.write_str("timed out waiting for the camera permission prompt")
            }
            Self::DeviceNotFound => f.write_str("no video capture device found"),
            Self::DeviceConfiguration(msg) => write!(f, "camera device configuration failed: {msg}"),
            Self::FormatNotFound {
                width,
                height,
                fps,
            } => write!(
                f,
                "no camera format matching {width}x{height} at {fps} fps (or a same-aspect fallback <= requested size) was found"
            ),
            Self::PixelFormatUnsupported(fmt) => {
                write!(f, "BGRA pixel format 0x{fmt:08x} is not offered by the capture output")
            }
            Self::SessionConfiguration(msg) => {
                write!(f, "capture session configuration failed: {msg}")
            }
            Self::EffectActive(name) => write!(
                f,
                "{name} is active and distorts screen geometry; disable it in Control Center and retry"
            ),
            Self::ObjcError(msg) => write!(f, "Objective-C/AVFoundation error: {msg}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// A captured frame.
///
/// macOS keeps the original `CVPixelBuffer` retained (zero-copy handoff to
/// Vision and Core ML). `Send` is implemented manually because the retained
/// CoreVideo buffer is immutable after delivery and CF retain/release is
/// thread-safe; the buffer is never mutated by this crate.
#[cfg(target_os = "macos")]
pub struct Frame {
    pixel_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
    width: usize,
    height: usize,
    pixel_format: u32,
    timestamp: Duration,
}

#[cfg(target_os = "macos")]
impl Frame {
    pub(crate) fn from_pixel_buffer(
        pixel_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
        timestamp: Duration,
    ) -> Self {
        use objc2_core_video::{
            CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
        };
        let width = CVPixelBufferGetWidth(&pixel_buffer);
        let height = CVPixelBufferGetHeight(&pixel_buffer);
        let pixel_format = CVPixelBufferGetPixelFormatType(&pixel_buffer);
        Self {
            pixel_buffer,
            width,
            height,
            pixel_format,
            timestamp,
        }
    }

    /// Borrow the retained pixel buffer for Vision/Core ML feature values.
    pub fn pixel_buffer(&self) -> &objc2_core_video::CVPixelBuffer {
        &self.pixel_buffer
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// CoreVideo pixel format (`kCVPixelFormatType_32BGRA` expected).
    pub fn pixel_format(&self) -> u32 {
        self.pixel_format
    }

    pub fn timestamp(&self) -> Duration {
        self.timestamp
    }
}

#[cfg(target_os = "macos")]
unsafe impl Send for Frame {}

#[cfg(target_os = "macos")]
impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixel_format", &format_args!("0x{:08x}", self.pixel_format))
            .field("timestamp", &self.timestamp)
            .finish_non_exhaustive()
    }
}

/// Non-macOS placeholder: no pixel data can be produced without AVFoundation.
#[cfg(not(target_os = "macos"))]
#[derive(Debug)]
pub struct Frame {
    _private: (),
}

/// One supported frame-rate range reported by an `AVFrameRateRange`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameRateRange {
    pub min_fps: f64,
    pub max_fps: f64,
}

impl FrameRateRange {
    pub fn supports(&self, fps: f64) -> bool {
        const EPS: f64 = 1e-6;
        fps + EPS >= self.min_fps && fps <= self.max_fps + EPS
    }
}

/// Pure-Rust view of an `AVCaptureDeviceFormat` used to pick the active format.
#[derive(Debug, Clone, PartialEq)]
pub struct FormatCandidate {
    pub width: u32,
    pub height: u32,
    pub ranges: Vec<FrameRateRange>,
}

impl FormatCandidate {
    pub fn supports_fps(&self, fps: f64) -> bool {
        self.ranges.iter().any(|r| r.supports(fps))
    }
}

/// Select the index of the best format for the requested `preferred_w x
/// preferred_h` at `fps`.
///
/// Preference order:
/// 1. Exact dimensions at the requested fps.
/// 2. Largest same-aspect-ratio format with dimensions `<=` preferred that
///    supports `fps` (used as a fallback when a 12MP sensor does not expose
///    an exact 1080p video format).
///
/// Formats that do not support `fps`, or have zero dimensions, are ignored.
pub fn select_format_candidate(
    candidates: &[FormatCandidate],
    preferred_w: u32,
    preferred_h: u32,
    fps: f64,
) -> Option<usize> {
    if preferred_w == 0 || preferred_h == 0 || !fps.is_finite() || fps <= 0.0 {
        return None;
    }
    let usable = |c: &FormatCandidate| {
        c.width > 0 && c.height > 0 && c.supports_fps(fps)
    };

    if let Some((idx, _)) = candidates
        .iter()
        .enumerate()
        .find(|(_, c)| usable(c) && c.width == preferred_w && c.height == preferred_h)
    {
        return Some(idx);
    }

    let preferred_aspect = preferred_w as f64 / preferred_h as f64;
    const ASPECT_EPS: f64 = 0.01;
    let mut best: Option<(usize, u64)> = None;
    for (idx, c) in candidates.iter().enumerate() {
        if !usable(c) || c.width > preferred_w || c.height > preferred_h {
            continue;
        }
        let aspect = c.width as f64 / c.height as f64;
        if (aspect - preferred_aspect).abs() > ASPECT_EPS {
            continue;
        }
        let area = c.width as u64 * c.height as u64;
        if best.map_or(true, |(_, best_area)| area > best_area) {
            best = Some((idx, area));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Latest-wins single-slot handoff between the capture callback and consumer.
///
/// Publishing replaces an unconsumed frame (dropping the old pixel buffer
/// promptly) and increments the overwritten counter. This avoids unbounded
/// queues while still letting the consumer wait with a timeout.
pub struct LatestSlot<T> {
    state: Mutex<SlotState<T>>,
    cv: Condvar,
}

struct SlotState<T> {
    value: Option<T>,
    overwritten: u64,
}

impl<T> LatestSlot<T> {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SlotState {
                value: None,
                overwritten: 0,
            }),
            cv: Condvar::new(),
        }
    }

    /// Store `value`, replacing any unconsumed value. Returns `true` if an
    /// older value was overwritten.
    pub fn publish(&self, value: T) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let replaced = state.value.replace(value).is_some();
        if replaced {
            state.overwritten += 1;
        }
        drop(state);
        self.cv.notify_one();
        replaced
    }

    /// Wait up to `timeout` for a value and take the latest one.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<T> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.value.is_some() {
            return state.value.take();
        }
        let (mut state, _wait) = self
            .cv
            .wait_timeout_while(state, timeout, |s| s.value.is_none())
            .unwrap_or_else(|e| e.into_inner());
        state.value.take()
    }

    pub fn overwritten(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .overwritten
    }
}

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
pub use macos::{Camera, EffectStatus};

/// Non-macOS camera stub.
#[cfg(not(target_os = "macos"))]
pub struct Camera {
    _private: (),
}

#[cfg(not(target_os = "macos"))]
impl Camera {
    pub fn start(config: &CaptureConfig) -> Result<Self, CaptureError> {
        let _ = config;
        Err(CaptureError::UnsupportedPlatform(
            "camera capture requires macOS AVFoundation; this build only provides a stub",
        ))
    }

    pub fn recv_frame(&self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        let _ = timeout;
        Err(CaptureError::UnsupportedPlatform(
            "camera capture requires macOS AVFoundation; this build only provides a stub",
        ))
    }

    pub fn dropped_frames(&self) -> u64 {
        0
    }

    pub fn stop(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn range(min: f64, max: f64) -> FrameRateRange {
        FrameRateRange {
            min_fps: min,
            max_fps: max,
        }
    }

    #[test]
    fn exact_requested_format_wins_over_higher_fps_or_lower_res() {
        let candidates = vec![
            FormatCandidate {
                width: 1280,
                height: 720,
                ranges: vec![range(30.0, 60.0)],
            },
            FormatCandidate {
                width: 1920,
                height: 1080,
                ranges: vec![range(60.0, 60.0)],
            },
            FormatCandidate {
                width: 1920,
                height: 1080,
                ranges: vec![range(15.0, 60.0)],
            },
        ];
        assert_eq!(
            select_format_candidate(&candidates, 1920, 1080, 30.0),
            Some(2)
        );
        assert_eq!(
            select_format_candidate(&candidates, 1920, 1080, 60.0),
            Some(1)
        );
    }

    #[test]
    fn falls_back_to_largest_same_aspect_format_not_above_requested() {
        let candidates = vec![
            FormatCandidate {
                width: 1280,
                height: 720,
                ranges: vec![range(30.0, 30.0)],
            },
            FormatCandidate {
                width: 1920,
                height: 1080,
                ranges: vec![range(24.0, 24.0)],
            },
            FormatCandidate {
                width: 960,
                height: 540,
                ranges: vec![range(30.0, 60.0)],
            },
            FormatCandidate {
                width: 3840,
                height: 2160,
                ranges: vec![range(30.0, 30.0)],
            },
            FormatCandidate {
                width: 1440,
                height: 1080,
                ranges: vec![range(30.0, 60.0)],
            },
        ];
        // 1280x720 is the largest 16:9 format <= 1920x1080; 4K is ignored and
        // 4:3 is excluded.
        assert_eq!(
            select_format_candidate(&candidates, 1920, 1080, 30.0),
            Some(0)
        );
        assert_eq!(
            select_format_candidate(&candidates, 960, 540, 60.0),
            Some(2)
        );
    }

    #[test]
    fn format_without_requested_fps_is_not_selected() {
        let candidates = vec![FormatCandidate {
            width: 1920,
            height: 1080,
            ranges: vec![range(60.0, 120.0)],
        }];
        assert_eq!(select_format_candidate(&candidates, 1920, 1080, 30.0), None);
        assert_eq!(
            select_format_candidate(&candidates, 1920, 1080, 60.0),
            Some(0)
        );
    }

    #[test]
    fn invalid_requests_and_empty_candidates_return_none() {
        assert_eq!(select_format_candidate(&[], 1920, 1080, 30.0), None);
        let candidates = vec![FormatCandidate {
            width: 1920,
            height: 1080,
            ranges: vec![range(30.0, 30.0)],
        }];
        assert_eq!(select_format_candidate(&candidates, 0, 1080, 30.0), None);
        assert_eq!(select_format_candidate(&candidates, 1920, 0, 30.0), None);
        assert_eq!(select_format_candidate(&candidates, 1920, 1080, 0.0), None);
        assert_eq!(
            select_format_candidate(&candidates, 1920, 1080, f64::NAN),
            None
        );
    }

    #[test]
    fn latest_slot_keeps_newest_and_counts_overwrites() {
        let slot = LatestSlot::new();
        assert!(!slot.publish(1u32));
        assert!(slot.publish(2u32));
        assert!(slot.publish(3u32));
        assert_eq!(slot.overwritten(), 2);
        assert_eq!(slot.recv_timeout(Duration::from_millis(50)), Some(3));
        assert_eq!(slot.overwritten(), 2);
        assert_eq!(slot.recv_timeout(Duration::from_millis(1)), None);
    }

    #[test]
    fn latest_slot_wakes_waiter() {
        use std::sync::Arc;
        let slot = Arc::new(LatestSlot::new());
        let producer = {
            let slot = Arc::clone(&slot);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(10));
                slot.publish(42u32)
            })
        };
        let started = Instant::now();
        let got = slot.recv_timeout(Duration::from_secs(2));
        assert_eq!(got, Some(42));
        assert!(started.elapsed() < Duration::from_secs(2));
        producer.join().unwrap();
    }

    #[test]
    fn format_rate_range_edges_are_inclusive() {
        let r = range(29.97, 30.0);
        assert!(r.supports(29.97));
        assert!(r.supports(30.0));
        assert!(!r.supports(30.1));
        assert!(!r.supports(29.0));
    }
}
