//! macOS AVFoundation capture implementation.
//!
//! APIs were verified against the downloaded `objc2-av-foundation` 0.3.2,
//! `objc2-core-media` 0.3.2, `objc2-core-video` 0.3.2, `objc2-foundation`
//! 0.3.2, `objc2` 0.6.5, `dispatch2` 0.3.1, and `block2` 0.6.2 sources on
//! 2026-12-28. This file has **not** been compiled or run on macOS yet; see the
//! crate-level uncertainty list.
//!
//! Key behaviors:
//! - permission status/request via `AVCaptureDevice`
//! - 1080p format selection from `device.formats()` with frame-rate support
//! - Center Stage disabled via class-level control mode/enabled API; Portrait
//!   Effect / Studio Light rejected if active (no writable bindings)
//! - `AVCaptureVideoDataOutput` with BGRA `videoSettings`,
//!   `alwaysDiscardsLateVideoFrames = true`, and a `define_class!` delegate
//!   that retains the `CVPixelBuffer` from the sample buffer and publishes it
//!   to a latest-wins slot inside an autorelease pool.

use super::{select_format_candidate, CaptureError, FormatCandidate, Frame, FrameRateRange, LatestSlot};
use crate::config::CaptureConfig;
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureCenterStageControlMode, AVCaptureConnection, AVCaptureDevice,
    AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{
    CMTime, CMTimeGetSeconds, CMVideoFormatDescriptionGetDimensions, CMSampleBuffer,
};
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, CVPixelBufferGetPixelFormatType,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// Snapshot of the system video-effect state relevant to geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectStatus {
    pub center_stage_enabled: bool,
    pub center_stage_active: bool,
    pub portrait_effect_enabled: bool,
    pub portrait_effect_active: bool,
    pub studio_light_enabled: bool,
    pub studio_light_active: bool,
}

fn video_media_type() -> &'static AVMediaType {
    // SAFETY: AVMediaTypeVideo is an immutable framework string constant.
    unsafe {
        objc2_av_foundation::AVMediaTypeVideo
            .expect("AVMediaTypeVideo constant should be non-null")
    }
}

/// Ensure camera TCC permission is granted, prompting if undetermined.
///
/// A bare CLI inherits the terminal's permission; a bundled `.app` needs
/// `NSCameraUsageDescription` in `Info.plist`.
pub fn ensure_camera_permission() -> Result<(), CaptureError> {
    let media = video_media_type();
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
    if status == AVAuthorizationStatus::Authorized {
        return Ok(());
    }
    if status == AVAuthorizationStatus::Denied {
        return Err(CaptureError::PermissionDenied);
    }
    if status == AVAuthorizationStatus::Restricted {
        return Err(CaptureError::PermissionRestricted);
    }
    if status != AVAuthorizationStatus::NotDetermined {
        return Err(CaptureError::PermissionDenied);
    }

    let (tx, rx) = mpsc::channel::<bool>();
    let tx = std::sync::Mutex::new(tx);
    // `requestAccessForMediaType:completionHandler:` takes a
    // `DynBlock<dyn Fn(Bool)>`; keep the block alive across the wait below.
    let block: RcBlock<dyn Fn(Bool)> = RcBlock::new(move |granted: Bool| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(granted.as_bool());
        }
    });
    unsafe {
        AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &block);
    }
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(CaptureError::PermissionDenied),
        Err(_) => Err(CaptureError::PermissionRequestTimeout),
    }
}

fn select_device(config: &CaptureConfig) -> Result<Retained<AVCaptureDevice>, CaptureError> {
    match &config.device_unique_id {
        Some(id) if !id.is_empty() => {
            let ns_id = NSString::from_str(id);
            unsafe { AVCaptureDevice::deviceWithUniqueID(&ns_id) }
                .ok_or(CaptureError::DeviceNotFound)
        }
        _ => unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video_media_type()) }
            .ok_or(CaptureError::DeviceNotFound),
    }
}

fn read_format_candidates(device: &AVCaptureDevice) -> Vec<FormatCandidate> {
    let formats = unsafe { device.formats() };
    let count = formats.count();
    let mut candidates = Vec::with_capacity(count);
    for i in 0..count {
        let format = formats.objectAtIndex(i);
        let desc = unsafe { format.formatDescription() };
        let dims = unsafe { CMVideoFormatDescriptionGetDimensions(&desc) };
        let ranges = unsafe { format.videoSupportedFrameRateRanges() };
        let mut ranges_vec = Vec::with_capacity(ranges.count());
        for j in 0..ranges.count() {
            let range = ranges.objectAtIndex(j);
            ranges_vec.push(FrameRateRange {
                min_fps: unsafe { range.minFrameRate() },
                max_fps: unsafe { range.maxFrameRate() },
            });
        }
        candidates.push(FormatCandidate {
            width: dims.width.max(0) as u32,
            height: dims.height.max(0) as u32,
            ranges: ranges_vec,
        });
    }
    candidates
}

fn disable_center_stage() {
    unsafe {
        // Setting the control mode to App is required before
        // setCenterStageEnabled: is allowed; default User mode throws.
        if AVCaptureDevice::centerStageControlMode() != AVCaptureCenterStageControlMode::App {
            AVCaptureDevice::setCenterStageControlMode(AVCaptureCenterStageControlMode::App);
        }
        if AVCaptureDevice::isCenterStageEnabled() {
            AVCaptureDevice::setCenterStageEnabled(false);
        }
    }
}

fn read_effect_status(device: &AVCaptureDevice) -> EffectStatus {
    unsafe {
        EffectStatus {
            center_stage_enabled: AVCaptureDevice::isCenterStageEnabled(),
            center_stage_active: device.isCenterStageActive(),
            portrait_effect_enabled: AVCaptureDevice::isPortraitEffectEnabled(),
            portrait_effect_active: device.isPortraitEffectActive(),
            studio_light_enabled: AVCaptureDevice::isStudioLightEnabled(),
            studio_light_active: device.isStudioLightActive(),
        }
    }
}

fn check_effects(
    device: &AVCaptureDevice,
    config: &CaptureConfig,
) -> Result<EffectStatus, CaptureError> {
    let status = read_effect_status(device);
    if status.center_stage_active {
        return Err(CaptureError::EffectActive("Center Stage"));
    }
    if config.disable_center_stage && status.center_stage_enabled {
        return Err(CaptureError::EffectActive("Center Stage"));
    }
    if config.reject_active_portrait_effect && status.portrait_effect_active {
        return Err(CaptureError::EffectActive("Portrait Effect"));
    }
    if config.reject_active_studio_light && status.studio_light_active {
        return Err(CaptureError::EffectActive("Studio Light"));
    }
    Ok(status)
}

fn configure_output(output: &AVCaptureVideoDataOutput) -> Result<(), CaptureError> {
    let bgra = kCVPixelFormatType_32BGRA;
    unsafe {
        output.setAlwaysDiscardsLateVideoFrames(true);

        let available = output.availableVideoCVPixelFormatTypes();
        let mut found = false;
        for i in 0..available.count() {
            if available.objectAtIndex(i).as_u32() == bgra {
                found = true;
                break;
            }
        }
        if !found {
            return Err(CaptureError::PixelFormatUnsupported(bgra));
        }

        // kCVPixelBufferPixelFormatTypeKey is a CoreFoundation CFString that
        // is toll-free bridged to NSString (objc2-foundation provides
        // `AsRef<NSString> for CFString`).
        let cf_key: &CFString = kCVPixelBufferPixelFormatTypeKey;
        let key: &NSString = cf_key.as_ref();
        let value: Retained<AnyObject> = NSNumber::new_u32(bgra).into();
        let settings = NSDictionary::<NSString, AnyObject>::from_retained_objects(
            &[key],
            std::slice::from_ref(&value),
        );
        output.setVideoSettings(Some(&settings));
    }
    Ok(())
}

struct CaptureDelegateIvars {
    frames: Arc<LatestSlot<Frame>>,
    dropped: Arc<AtomicU64>,
}

define_class!(
    // SAFETY: NSObject is a valid superclass; no Drop impl is defined.
    #[unsafe(super(NSObject))]
    #[name = "RigHostCaptureDelegate"]
    #[ivars = CaptureDelegateIvars]
    struct CaptureDelegate;

    unsafe impl NSObjectProtocol for CaptureDelegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for CaptureDelegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn did_output_sample_buffer(
            &self,
            _output: &AVCaptureOutput,
            sample_buffer: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            let ivars = self.ivars();
            let frames = &ivars.frames;
            let dropped = &ivars.dropped;
            autoreleasepool(|_pool| {
                // image_buffer() retains the CVImageBuffer/CVPixelBuffer for
                // us; the sample buffer itself is not moved across threads.
                let Some(buffer) = (unsafe { sample_buffer.image_buffer() }) else {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let pixel_format = unsafe { CVPixelBufferGetPixelFormatType(&buffer) };
                if pixel_format != kCVPixelFormatType_32BGRA {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                let pts = unsafe { sample_buffer.presentation_time_stamp() };
                let secs = unsafe { CMTimeGetSeconds(pts) };
                let timestamp = if secs.is_finite() && secs >= 0.0 {
                    Duration::from_secs_f64(secs)
                } else {
                    Duration::ZERO
                };
                let frame = Frame::from_pixel_buffer(buffer, timestamp);
                if frames.publish(frame) {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    }
);

impl CaptureDelegate {
    fn new(frames: Arc<LatestSlot<Frame>>, dropped: Arc<AtomicU64>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(CaptureDelegateIvars { frames, dropped });
        // SAFETY: NSObject's init returns the initialized receiver.
        unsafe { msg_send![super(this), init] }
    }
}

/// Running AVFoundation camera session delivering retained `CVPixelBuffer`s.
pub struct Camera {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    _delegate: Retained<CaptureDelegate>,
    _queue: DispatchRetained<DispatchQueue>,
    frames: Arc<LatestSlot<Frame>>,
    dropped: Arc<AtomicU64>,
    device: Retained<AVCaptureDevice>,
    effect_status: EffectStatus,
    running: bool,
}

impl Camera {
    /// Configure and start 1080p BGRA capture according to `config`.
    pub fn start(config: &CaptureConfig) -> Result<Self, CaptureError> {
        ensure_camera_permission()?;
        let device = select_device(config)?;
        if config.disable_center_stage {
            disable_center_stage();
        }

        let candidates = read_format_candidates(&device);
        let format_index =
            select_format_candidate(&candidates, config.width, config.height, config.fps as f64)
                .ok_or(CaptureError::FormatNotFound {
                    width: config.width,
                    height: config.height,
                    fps: config.fps,
                })?;
        let formats = unsafe { device.formats() };
        let format = formats.objectAtIndex(format_index);

        let session = unsafe { AVCaptureSession::new() };
        let input = unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) }
            .map_err(|err| CaptureError::ObjcError(err.to_string()))?;
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        configure_output(&output)?;

        unsafe { session.beginConfiguration() };
        let setup: Result<(), CaptureError> = (|| {
            if !unsafe { session.canAddInput(&input) } {
                return Err(CaptureError::SessionConfiguration(
                    "session rejected the camera input".to_string(),
                ));
            }
            unsafe { session.addInput(&input) };

            // Lock and configure after adding the input: on some OS versions
            // adding an input resets frame durations.
            unsafe { device.lockForConfiguration() }
                .map_err(|err| CaptureError::ObjcError(err.to_string()))?;
            unsafe {
                device.setActiveFormat(&format);
                let duration = CMTime::new(1, config.fps as i32);
                device.setActiveVideoMinFrameDuration(duration);
                device.setActiveVideoMaxFrameDuration(duration);
                device.unlockForConfiguration();
            }

            if !unsafe { session.canAddOutput(&output) } {
                return Err(CaptureError::SessionConfiguration(
                    "session rejected the video data output".to_string(),
                ));
            }
            unsafe { session.addOutput(&output) };
            Ok(())
        })();
        unsafe { session.commitConfiguration() };
        setup?;

        let frames = Arc::new(LatestSlot::new());
        let dropped = Arc::new(AtomicU64::new(0));
        let delegate = CaptureDelegate::new(Arc::clone(&frames), Arc::clone(&dropped));
        let queue = DispatchQueue::new("com.rig.host.capture", None);
        unsafe {
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*delegate)),
                Some(&*queue),
            );
        }

        // Check effects before starting as well as right after startRunning,
        // because the active properties may only reflect the running session.
        let _pre_status = check_effects(&device, config)?;
        unsafe { session.startRunning() };
        let effect_status = match check_effects(&device, config) {
            Ok(status) => status,
            Err(err) => {
                unsafe { session.stopRunning() };
                return Err(err);
            }
        };

        Ok(Self {
            session,
            output,
            _delegate: delegate,
            _queue: queue,
            frames,
            dropped,
            device,
            effect_status,
            running: true,
        })
    }

    /// Wait up to `timeout` for the latest captured frame. Frames overwritten
    /// before the consumer takes them are counted as dropped.
    pub fn recv_frame(&self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        if !self.running {
            return Err(CaptureError::SessionConfiguration(
                "camera session is stopped".to_string(),
            ));
        }
        Ok(self.frames.recv_timeout(timeout))
    }

    /// Frames discarded in the delegate (missing/non-BGRA buffer) or replaced
    /// in the latest-wins slot before consumption.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn overwritten_frames(&self) -> u64 {
        self.frames.overwritten()
    }

    pub fn effect_status(&self) -> EffectStatus {
        self.effect_status
    }

    pub fn device(&self) -> &AVCaptureDevice {
        &self.device
    }

    pub fn stop(&mut self) {
        if self.running {
            self.running = false;
            // SAFETY: clearing the delegate and stopping the session on the
            // owning thread; the queue/delegate fields are retained until drop.
            unsafe {
                self.output.setSampleBufferDelegate_queue(None, None);
                self.session.stopRunning();
            }
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop();
    }
}
