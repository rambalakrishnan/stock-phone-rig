//! # rig-host
//!
//! Host-side (MacBook Air M5) runtime scaffold for the stock-phone optical/HID
//! remote-control rig.
//!
//! Module map:
//! - [`capture`]: direct AVFoundation 1080p BGRA capture delivering retained
//!   `CVPixelBuffer`s (no legacy copy-to-Vec camera path, no GPU image-warp
//!   framework).
//! - [`ocr`]: Apple Vision `VNRecognizeTextRequest` (revision 3) on
//!   `CVPixelBuffer`, ROI and throttling helpers.
//! - [`ml`]: direct Core ML `MLModel` + `MLDictionaryFeatureProvider` with
//!   `.cpuAndNeuralEngine`, image + fp32 coordinate tensor inputs, and an
//!   image/`CVPixelBuffer` or tensor output path for the MIL `resample` warp.
//! - [`geometry`]: pure-Rust homography fitting/inversion and fp32
//!   `[1,H,W,2]` coordinate-grid generation for `resample` (tested on Linux).
//! - [`transport`]: shared framed control protocol for USB-UART and BLE GATT,
//!   stream resync, link trait, loopback + Unix serial links, BLE stub, and
//!   the host reliable/streaming state machine (tested on Linux).
//! - [`config`]: serde JSON configuration with validation.
//! - [`app`]: entry-point orchestration and CLI argument parsing.
//!
//! ## Verified dependency snapshot (2026-12-28)
//!
//! Versions were checked against crates.io and each `.crate` source was
//! downloaded and inspected to confirm the names and signatures used below:
//!
//! - `objc2` 0.6.5, `objc2-foundation` 0.3.2, `objc2-core-foundation` 0.3.2,
//!   `objc2-core-video` 0.3.2, `objc2-core-media` 0.3.2,
//!   `objc2-av-foundation` 0.3.2, `objc2-vision` 0.3.2,
//!   `objc2-core-ml` 0.3.2, `block2` 0.6.2, `dispatch2` 0.3.1.
//! - Verified API highlights: `AVCaptureDevice::authorizationStatusForMediaType`,
//!   `requestAccessForMediaType_completionHandler`, `formats`,
//!   `lockForConfiguration`, `setActiveFormat`,
//!   `setActiveVideoMinFrameDuration`/`setActiveVideoMaxFrameDuration`,
//!   `setCenterStageControlMode`, `setCenterStageEnabled`,
//!   `isCenterStageActive`, `isPortraitEffectActive`, `isStudioLightActive`;
//!   `AVCaptureSession` add/start/stop; `AVCaptureVideoDataOutput`
//!   `setVideoSettings`, `setAlwaysDiscardsLateVideoFrames`,
//!   `setSampleBufferDelegate_queue`, `availableVideoCVPixelFormatTypes`, and
//!   the `AVCaptureVideoDataOutputSampleBufferDelegate` method
//!   `captureOutput:didOutputSampleBuffer:fromConnection:`;
//!   `CMSampleBuffer::image_buffer()` -> `Option<CFRetained<CVImageBuffer>>`
//!   (with `CVPixelBuffer` a type alias of `CVImageBuffer`/`CVBuffer`);
//!   `VNImageRequestHandler::initWithCVPixelBuffer_options`,
//!   `VNRequest::setRevision`, `VNImageBasedRequest::setRegionOfInterest`,
//!   `VNRecognizeTextRequestRevision3 = 3`,
//!   `VNRecognizedTextObservation::topCandidates`,
//!   `VNRecognizedText::string`/`confidence`;
//!   `MLModel::modelWithContentsOfURL_configuration_error`,
//!   `MLModelConfiguration::setComputeUnits`,
//!   `MLComputeUnits::CPUAndNeuralEngine`,
//!   `MLFeatureValue::featureValueWithPixelBuffer`/`featureValueWithMultiArray`,
//!   `MLMultiArray::initWithShape_dataType_error`, `dataPointer`,
//!   `MLDictionaryFeatureProvider::initWithDictionary_error`,
//!   `MLModel::predictionFromFeatures_error`,
//!   `MLModelDescription::inputDescriptionsByName`/`outputDescriptionsByName`.
//!
//! ## API/version uncertainties and exact build blockers
//!
//! 1. **No native macOS build/link/run has happened.** This repository lives
//!    on a Linux x86_64 host without Xcode, the Apple SDKs, or an installed
//!    `aarch64-apple-darwin` rustup target; modifying rustup toolchains is out
//!    of scope. Dependency resolution for the target succeeds (`cargo fetch
//!    --target aarch64-apple-darwin` and `cargo tree --target
//!    aarch64-apple-darwin`). Rust type-checking of the macOS modules is also
//!    reproducible without touching toolchains by building std from the
//!    installed `rust-src`:
//!    `RUSTC_BOOTSTRAP=1 RUSTFLAGS='' cargo check --all-targets --target
//!    aarch64-apple-darwin -Z build-std=std`
//!    (`RUSTFLAGS=''` prevents a host `target-cpu=native` config from leaking
//!    into the cross target.) This only emits metadata; it does **not** link
//!    Apple frameworks or an `.app` bundle, nor execute on macOS. Linux
//!    `cargo check`/`cargo test` only cover the
//!    `cfg(not(target_os = "macos"))` stubs and pure-Rust modules. A native
//!    macOS build (`cargo check`/`cargo test` with Xcode CLT) and runtime test
//!    are still required.
//! 2. **Runtime binding behavior is not verified:** the macOS code type-checks
//!    against the pinned `objc2-*` crates, but whether `define_class!`'s
//!    delegate is invoked with the expected sample buffers, whether the
//!    permission block runs, toll-free `CFString -> &NSString` bridging and
//!    `MLDictionaryFeatureProvider`/`MLFeatureProvider` coercions work at
//!    runtime, and all framework behavior need execution on the MacBook.
//! 3. **TCC camera permission:** a bundled `.app` needs
//!    `NSCameraUsageDescription` in `Info.plist`; a bare CLI inherits the
//!    terminal's camera grant. The permission request block waits on a channel
//!    with a timeout; if the OS never calls back it returns
//!    `PermissionRequestTimeout`.
//! 4. **Center Stage / Portrait / Studio Light:** Center Stage can be disabled
//!    via the verified class-level API (`centerStageControlMode = App`,
//!    `centerStageEnabled = false`). In the 0.3.2 bindings Portrait Effect and
//!    Studio Light expose only read-only class properties
//!    (`isPortraitEffectEnabled`, `isStudioLightEnabled`) and active checks
//!    (`isPortraitEffectActive`, `isStudioLightActive`); capture fails if they
//!    are active, and the user must disable them in Control Center. Whether
//!    they can be active at startup and timing of `isCenterStageActive`
//!    requires hardware testing on the MacBook Air M5.
//! 5. **Core ML model absent:** there is no compiled `.mlmodelc` for the MIL
//!    `resample` warp in the repo. Input names (`image`, `coords`), output name
//!    (`output`), coordinate mode, canvas dimensions, and whether the output is
//!    an image/`CVPixelBuffer` or a multi-array must match the converted model
//!    and are configurable. ANE placement (`MLComputePlan`) is **not**
//!    implemented or verified on M5; `resample` ANE support is an expectation
//!    from the memory notes, not a test result. `resample` coordinates shape
//!    `[1,H,W,2]` with `(x, y)` order follows the coremltools op definition in
//!    `memory/stock-phone-rig.md`; confirm against the generated model spec.
//! 6. **Vision memory growth:** OCR wraps each call in `autoreleasepool`, but
//!    the recyclable worker process / XPC isolation is not implemented. The
//!    reported permanent RSS growth with repeated `VNRecognizeTextRequest` on
//!    macOS 26.2 has not been tested here.
//! 7. **Transport is a scaffold:** the framed protocol, stream resync, and
//!    host state machine are tested on Linux, but the BLE GATT link is a stub
//!    (CoreBluetooth central is not implemented) and the Unix serial link has
//!    not been tested against the ESP32-S3 firmware/hardware.
//! 8. **Upstream default features** are enabled on the `objc2-*` crates to
//!    avoid missing generated feature gates. Their resolved dependency graph
//!    can include optional framework crates pulled in by upstream defaults;
//!    this crate's own source does not call any GPU image-warp framework or
//!    legacy camera crate.

pub mod app;
pub mod capture;
pub mod config;
pub mod geometry;
pub mod ml;
pub mod ocr;
pub mod transport;

pub use config::{Config, ConfigError};
