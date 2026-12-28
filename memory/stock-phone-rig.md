# Memory — stock-phone optical/HID rig (MacBook Air M5 + ESP32-S3)

_Updated 2026-12-28. Companion to `memory/promon-shield.md`; deliberately separate from the Promon/redroid investigation. Scope: stock phone (no Redroid) viewed by the MacBook's built-in camera, controlled by an ESP32-S3 BLE HID device; Mac-side vision/control stack written Python-free (Rust + Apple frameworks)._

## 0. Verdict / TL;DR

**Technically feasible, but five parts of the plan need correction before building:**

1. **Camera is 12MP sensor, 1080p video.** Apple specs for the M5 MacBook Air: "12MP Center Stage camera with support for Desk View" and "1080p HD video recording." Plan for a 1080p `CVPixelBuffer` live stream unless format enumeration proves a higher video format; 12MP is primarily still-photo resolution. Disable Center Stage (auto-framing/cropping) for the rig.
2. **`nokhwa` does not give zero-copy `CVPixelBuffer`s.** Its AVFoundation backend receives `AVCaptureVideoDataOutput` frames, locks the pixel buffer, copies bytes into a `Vec<u8>`, sends them over a channel; current source hardcodes `FrameFormat::GRAY` in the callback. Docs also say FPS adjustment does not work and `nokhwa_initialize` must be called. Use AVFoundation directly via `objc2-av-foundation`/`objc2-core-video` (or a small Swift/ObjC bridge) to keep `CVPixelBuffer` → Vision/Core ML; Rust can own the rest.
3. **Core ML MIL `einsum` is not general einsum.** It supports only two constrained matrix-layout equations (`nchw,nwhu->nchu` and `chw,whr->chr`, ranks 3/4). Do the 3×3 homography math in Rust/Swift (f32/f64, DLT + inverse) and build the coordinate grid; use Core ML MIL `resample` for the warp (it is grid-sample-like, [B,C,H,W] + `[B,H2,W2,2]` coordinates, bilinear/nearest, normalized/unnormalized modes, iOS 15+/macOS 12+), or Core Image/vImage for comparison. Verify actual ANE placement on the M5 with `MLComputePlan`.
4. **ESP32-S3 can do HOGP, but `esp-idf-svc` has no HID profile wrapper.** ESP-IDF's `esp_hid` component **does** include NimBLE device/host backends (`nimble_hidd.c`/`nimble_hidh.c` when `CONFIG_BT_NIMBLE_ENABLED`), and `esp_hid_device` supports ESP32-S3 with NimBLE. `esp-idf-svc` 0.54.2 (2026-11-26) has NimBLE GAP/GATT server/GATT client/L2CAP wrappers; 0.53.0 added ESP-IDF V6.0 compatibility (some pre-release 6.0.x); 0.54.0 adds IDF 6.1+ chip support. It does **not** expose a HID profile. Either bind the C `esp_hid` component from Rust, or implement the HOGP GATT service on top of the NimBLE GATT server wrappers.
5. **Mac→ESP32 command transport is unspecified.** The ESP32 is BLE-connected to the phone; the Mac needs a separate link to send coordinates/taps. Use USB CDC/UART serial (recommended for v1: power + deterministic latency), Wi-Fi TCP, or a second BLE GATT control service. Keep the control link off the phone; no Android app needed.

Other real risks: Android vendor HOGP/digitizer support (must test on the target Samsung), no fixed phone mount (corner detector + tracking + occlusion), built-in webcam FOV/focus/low pixel count on the phone screen region, Vision OCR latency/memory growth, and the remaining Supercell ToS/server-side behavior risk (stock phone + hardware HID hides client-side remote-control tells, not automation behavior).

## 0.1 Current design decisions (2026-12-28)

- **Capture:** direct `AVCaptureSession` + `AVCaptureVideoDataOutput` in Rust via `objc2-av-foundation` and `objc2-core-video`; skip `nokhwa`'s copy-to-Vec path. Keep the `CVPixelBuffer`/`CMSampleBuffer` alive through the vision request.
- **Warp strategy:** **Option B preferred** — generate the `[1,H,W,2]` sampling grid on the M5 CPU (Rust + NEON f32) and use a single MIL `resample` op. Use **fp32 coordinates**, not f16: MIL `resample` defines coordinates as `fp32`/`int32` (`U`); f16 coordinates are not a valid input type. Grid generation is tiny (~518k pixels × 3×3; a few ms or less) and avoids ANE fp16 coordinate error.
- **Option A (`matmul`) is valid in MIL but has a shape/orientation trap:** MIL `matmul` is NumPy-style batched matmul (last two dims are the matrix). `matmul(x=inv_h [1,3,3], y=dst_coords [1,H,W,3])` treats `dst_coords` as batch `[1,H]` of `[W,3]` matrices, so it fails unless `W == 3`. Use row-vector form `matmul(x=dst_coords [1,H,W,3], y=inv_h_T [3,3])` (or column layout `[1,H,3,W]` with `inv_h`) then perspective divide and slice to `[1,H,W,2]`. `matmul` supports fp16/fp32/i32; ANE fp16 costs precision (~1–2 px at 1080p); verify batch-rank support on ANE with `MLComputePlan`.
- **16,384 limit:** verified ANE validator limit is W≤16384, H≤16384, C≤65536 per axis; keeping H/W unflattened (e.g. 540×960) is required, since flattening 540×960 = 518,400 rejects. `resample` output canvas `[1,540,960,2]` is 16:9; phone/game active area is likely ~19.5:9 (2340×1080 sibling) — confirm whether to crop to game viewport or match active screen aspect; 540p may be too low for small OCR text; choose output resolution from measured screen pixel height in the 1080p camera frame.
- **ESP32-S3 HOGP:** user wants pure-Rust HOGP over `esp-idf-svc` NimBLE wrappers. **Blocker found:** safe GATT server wrappers (`BleGattService`/`BleGattCharacteristic` and `gatt_services!`) model only service UUID + characteristic UUID/flags; `BleGattServices::new` emits `ble_gatt_chr_def` with default/null descriptors and no API to attach custom descriptors. HOGP/Android needs Report Reference descriptors (0x2908) on HID Report characteristics (plus Report Map, HID Information, HID Control Point, Protocol Mode, Device Info, Battery). The wrappers do expose encrypted/authenticated GATT flags (IDF ≥5.5 for CCCD security) and subscription events. Options: build raw NimBLE `ble_gatt_svc_def`/`ble_gatt_chr_def`/`ble_gatt_dsc_def` tables in Rust (`esp_idf_svc::sys`) and pass to `BleDriver::new_with_services`, extend `esp-idf-svc` with descriptor support, or bind ESP-IDF C `esp_hid` (`nimble_hidd.c`) via `esp-idf-sys` for v1. Validate whether `BleDriver`'s single access trampoline services custom descriptor reads.
- **Mac↔ESP32 transport:** USB CDC serial for the first iteration; BLE GATT control service eventually (Mac central via CoreBluetooth), or Wi-Fi as intermediate. Phone remains app-free.
- **Transport plan (2026-12-28):** native USB OTG on ESP32-S3 (GPIO19/20, TinyUSB) to the phone as an OTG HID backup to BLE; USB-UART bridge to the Mac for command/control (backup: BLE GATT control service). Implications: configure UART console (not USB Serial/JTAG) since TinyUSB owns the native USB port; TinyUSB HID reports include the Report ID byte on the wire (8 bytes total for our 7-byte touch report) unlike HOGP GATT notifications (7 bytes); use one active input backend (prefer USB when enumerated, otherwise BLE) and never send the same touch on both. **Power warning:** if the Mac USB-UART and phone OTG both supply VBUS, they can backfeed; choose one 5V source and use a data-only/cut-VBUS OTG connection or isolator, common GND. Verify phone supports USB OTG host; Android USB HID digitizer classification must be tested too.
- **Topology is not baked into code:** user confirmed power/VBUS wiring is a hardware concern; firmware must not assume or require a specific power source. Treat transports as independent run-time backends with status reporting: phone input = BLE HOGP and/or TinyUSB OTG (one active at a time, prefer USB when enumerated else BLE), Mac control = USB-UART primary and/or BLE GATT control service fallback. Ideally both BLE links work; dual BLE requires ESP32 peripheral to accept two centrals concurrently (phone HOGP + Mac control), `CONFIG_BT_NIMBLE_MAX_CONNECTIONS>=2/3`, advertising restarted while slots remain, per-conn-handle routing, and independent security/bonding per peer. No duplicate touch across active input backends.
- **Decision (2026-12-28): both BLE links concurrently.** Phone connects as central for HOGP 0x1812; Mac connects as a second central for the custom control service on the same peripheral. Connection manager: advertise HOGP + control service UUIDs, restart connectable advertising after the first connection while a slot remains; track per-conn handles/roles; HOGP notifications only to the phone's Report CCCD subscriber; control events only to the Mac's control TX subscriber; per-peer SMP bonding/encryption (Just Works), NVS persistence; `CONFIG_BT_NIMBLE_MAX_CONNECTIONS` >= 2 (allow 3 for reconnection overlap if RAM allows); disconnect/reconnect should re-advertise unless bonded peer auto-reconnects. Phone HOGP is primary input; Mac BLE control is a backup to USB-UART, not a substitute for USB OTG phone input. Avoid a single global "current connection" variable—NimBLE callbacks carry conn_handle.
- **ACK semantics decided 2026-12-28:** two-phase for atomic gestures. Immediate transport ACK `ACCEPTED_STARTED` after validation/start; separate terminal event (`DONE`/`ABORTED`/`FAILED`) carrying the same seq when the physical gesture finishes. Retrying same seq returns current in-progress/terminal state without re-execution; status re-query covers lost notifications; `Abort` gets ACK + terminal `ABORTED`. Decouples transport retry loop from gesture duration.
- **Concurrency semantics decided 2026-12-28:** single-owner input engine, no hidden queue; overlapping reliable commands rejected with `BUSY` + active seq in response; host must serialize/resolve state. Explicit `Abort`/`Release` always accepted (even while busy). Low-level sessions carry a session ID so stale moves/ups cannot affect a newer gesture; backend switch only when idle; duplicate reliable seqs return existing/in-progress status without re-execution. Rationale: silent queueing desynchronizes host screen state and input stream; fail-fast BUSY surfaces concurrency bugs.
- **Gesture ownership decided 2026-12-28:** atomic timed gestures (`tap`, `hold`, parameterized `swipe`/`drag`) execute on the ESP32-S3 firmware; Mac sends one reliable command and firmware owns down → interpolated moves → up timing. Low-level `down`/`move`/`up` primitive sessions remain available for closed-loop visual dragging (down/up reliable-plane; moves latest-wins streaming). Rationale: avoids Mac OS scheduler jitter, USB/UART batching, and round-trip latency polluting Android gesture timing (e.g. tap down 40 ms then up from Mac). Note: firmware timing removes round-trip jitter but not BLE connection-interval/RTOS scheduling jitter; atomic gestures should use firmware-local delays/timers and still handle link loss by releasing/clearing touch state. Single input engine shared by both layers; need explicit exclusivity/queue semantics.
- **Delivery model decided 2026-12-28: hybrid split-plane protocol.** Reliable plane: sequence-numbered, explicitly ACKed, firmware-deduped state transitions (tap/drag boundaries/backend changes, etc.) to prevent double taps on retry. Streaming plane: unacknowledged latest-wins move updates, coalesced/dropped-oldest to avoid head-of-line blocking during swipes. Firmware watchdog auto-releases any active touch on link loss/timeout. ACK carries command seq + status; retries reuse seq; firmware remembers recent executed seqs per control peer/session (bounded window; clear on new session/boot).
- **Control protocol decision (2026-12-28): one shared framed binary protocol over USB-UART and BLE GATT control service.** Shared parser/opcodes/status/capabilities; avoids duplicate implementations and test matrices. Robustness caveats: BLE ATT MTU is 23 (20-byte payload) until negotiated; notifications and write-without-response can be dropped on link loss; use explicit ACK/status and MTU/capability negotiation; UART needs framing/CRC/resync (COBS or length+CRC). Do not assume identical reliability—model transport capabilities/link state in shared status (`hello`/capabilities: MTU, max frame, active backend). Streamed move updates are latest-wins and need not be ACKed; state-changing gestures need sequence IDs + firmware dedupe/ACK to avoid double taps on retry. USB OTG HID is an input backend, outside the control protocol.
- **Raw NimBLE GATT table is feasible while keeping `BleDriver` GAP/SMP:** `BleDriver::new_with_services` accepts any `S: AsRef<[ble_gatt_svc_def]>`, including a `'static` raw table (the crate itself documents static tables for `gatt_services!`), and still installs the registration trampoline and runs `ble_gatts_count_cfg`/`ble_gatts_add_svcs`. Raw characteristics can point `.descriptors` at null-terminated `ble_gatt_dsc_def` arrays (e.g. Report Reference 0x2908). **Caveats:** each raw char/descriptor needs our own `unsafe extern "C"` access callback (`BleSingleton::gatts_access_cb` is private); it must handle `READ_CHR`, `READ_DSC`, `WRITE_CHR`, `WRITE_DSC` via `os_mbuf_append`/`ble_hs_mbuf_to_flat`; `gatts_subscribe` still delivers Register/SubscriptionChanged/NotifyComplete, but not Read/Write events; `esp-idf-svc` exposes `indicate` but **not** `notify`—call `ble_gatts_notify_custom` via FFI (or add wrapper); table must be `'static` and `Sync` (use a `GattServices`-style wrapper / `unsafe impl Sync`); verify SMP/NVS persistence config (`CONFIG_BT_NIMBLE_NVS_PERSIST` and store init).
- **Power target:** user wants minimum MacBook Air power, so ANE is preferred. Recommended split: 3B CPU NEON f32 grid generation (tiny, ~1–3 ms; likely less total energy than an ANE 3×3 matmul + perspective-divide chain, and avoids fp16 coordinate loss), then a single MIL `resample` model on ANE; use direct `MLModel` + `MLDictionaryFeatureProvider` (`.cpuAndNeuralEngine`, no Core Image/GPU) and output `CVPixelBuffer` to Vision if possible. Geometry at low canvas; re-warp only OCR ROIs at native source resolution (no upsampling to 2340×1080), throttled/event-driven. Measure per-stage energy with `powermetrics` and verify ANE placement with `MLComputePlan`; don't assume ANE is lower power than CPU for a tiny grid. Direct AVFoundation also allows frame-rate control (`nokhwa` cannot adjust FPS).

## 1. Verified platform facts

### 1.1 MacBook Air M5 built-in camera
- Apple specs (13-inch 126320 / 15-inch 126321): **12MP Center Stage camera with support for Desk View; 1080p HD video recording**; Wi-Fi 7/Bluetooth 6/Thread via N1 chip.
- Center Stage is on by default in video apps and can be turned off from the menu bar (macOS Sonoma 14+: Video > Center Stage) or via AVFoundation API. `AVCaptureDevice.isCenterStageActive` exists (macOS 12.3+); system video effects APIs can configure Center Stage. **For geometry, disable Center Stage and Portrait/Studio Light.**
- Camera permission/TCC: a bundled `.app` needs `NSCameraUsageDescription` in Info.plist; CLI binaries inherit the supervising terminal's camera permission. Build/sign the app bundle early; test TCC prompts.
- Practical camera risks (not fully spec'd by Apple): fixed-focus/close-focus distance unknown; wide field of view makes the phone small in frame; built-in camera is mounted on the laptop lid facing the user, so phone placement/angle is awkward without a stand; exposure/white-balance reacts to the bright phone screen; screen PWM/flicker can beat against rolling shutter; reflections/moiré. Apple supports Desk View on this camera, but do not assume it exposes a usable top-down AVFoundation stream; test only if needed.
- Apple's OCR/Vision APIs accept `CVPixelBuffer` through `VNImageRequestHandler(cvPixelBuffer:orientation:options:)`; that is the path to keep for zero-copy-ish handoff. Core ML image inputs also accept `CVPixelBuffer` via `MLFeatureValue(pixelBuffer:)`, but check actual copies with Instruments.

### 1.2 Apple Vision / Core ML on M5
- `VNRecognizeTextRequest` (macOS 10.15+) with `VNRecognizeTextRequestRevision3` (macOS 13+) is available; newer Swift-only `RecognizeTextRequest` exists macOS 15+. `VNCoreMLRequest` runs Core ML image models; `VNImageRequestHandler` initializers accept CGImage, CIImage, `CVPixelBuffer`, URL, and Data.
- OCR benchmark on macOS (10 scanned pages, 1,955 words): `VNRecognizeTextRequest .fast` ≈ **0.23 s/page** (1,628 words); accurate ≈ **0.87–0.95 s/page** (1,932 words); newer `RecognizeDocumentsRequest` ≈ 0.77–0.97 s/page; Tesseract 5.5.4 ≈ 2.27 s/page. This is full-page benchmark; game ROIs will differ. Expect tens-to-hundreds of ms; do not OCR every frame.
- Memory: Apple Developer Forums reports **permanent memory growth with repeated `VNRecognizeTextRequest` on macOS 26.2** (M4, sandboxed app). Other reports show Vision/Core ML model state retained in-process. Run OCR in a recyclable worker process (or XPC helper) and watch RSS; use `autoreleasepool` in Rust/ObjC loops; avoid unbounded observation retention.
- **Core ML MIL `resample`** (from `coremltools` iOS15 image_resizing op):
  - `x: tensor<[B,C,H1,W1], fp16|fp32>`, `coordinates: tensor<[B,H2,W2,2], fp32|int32>` (order `(x,y)`), `sampling_mode` bilinear/nearest, `padding_mode` constant/border/reflection/symmetric, `coordinates_mode` unnormalized / normalized_minus_one_to_one / normalized_zero_to_one, `align_corners` bool.
  - Output `[B,C,H2,W2]`; suitable for inverse-homography sampling if you generate the output coordinate grid.
  - Apple Silicon ANE: `ane-probe` (M3 Max, macOS 26.2, coremltools 9.0) confirms `matmul`, `linear`, `mul`, `pow`, `gather`, `reshape`, `transpose`, `resize_bilinear`, `upsample_*` support CPU/GPU/ANE. `resample` was skipped by the probe because its test harness didn't supply required string attributes; an arXiv ANE analysis (2606.22283) says texture-engine **resample/affine/crop-resize/resize** unlock on **A14 generation and later** (M2 and later; M5 should have it). Treat as "verify on M5 with MLComputePlan"; do not assume it lands on ANE for a large model.
  - **`einsum` limitations** (`coremltools` linear op): only rank-3/4 inputs and equations `"nchw,nwhu->nchu"` / `"chw,whr->chr"` (and equivalents). Not a general `einsum('ij,jk->ik', ...)` for a homography matrix. Use `matmul`/`linear` or compute on CPU; do not trust fp16 ANE for homography precision.
- `MLComputeUnits.cpuAndNeuralEngine` (macOS 13+) lets you forbid GPU fallback; `MLComputePlan` / Xcode Core ML performance report shows per-op device placement. Test conversion + plan on the actual M5/macOS build.
- Full-res tradeoff: 1080p frame `1×3×1080×1920` fp16 ≈ 12.4 MB; coordinates `1080×1920×2` fp32 ≈ 16.6 MB. A 12MP still (`4032×3024`) would be ~73 MB per frame and ~97 MB of fp32 coordinates. Prefer 1080p capture and a rectified output around 1080p/phone aspect (e.g. 2340×1080 landscape ≈ 2.5M pixels, ~15 MB fp16); test ANE memory/latency. Do not warp to 12MP.
- Direct `MLModel` with image + coordinate tensor inputs vs `VNCoreMLRequest`: Vision requests pass an image to the model; extra per-frame tensor inputs (coordinate grid) are easier with direct `MLModel`/`MLDictionaryFeatureProvider` (or Core Image warp). Design model boundaries accordingly.

### 1.3 Rust macOS stack
- `nokhwa` 0.10.11 (fork `l1npengtul/nokhwa`, default branch `senpai`) AVFoundation backend:
  - Must call `nokhwa_initialize()` before AVFoundation; permission not granted → init errors; 64-bit macOS only; iOS not officially supported; **FPS adjustment does not work**.
  - Current source (`src/backends/capture/avfoundation.rs`, `nokhwa-bindings-macos/src/lib.rs`) creates `AVCaptureVideoDataOutput`, delegate `capture_out_callback` locks `CVPixelBuffer`, copies `CVPixelBufferGetDataSize` bytes into `Vec<u8>`, unlocks, sends over `std::sync::mpsc` channel; tags `FrameFormat::GRAY` in callback (FIXME in source). This is a copy + format conversion path, not zero-copy, and not a `CVPixelBuffer` API. `frame()` drains queued frames and wraps the latest `Vec`.
  - Therefore: do not route the ANE/Vision pipeline through `nokhwa` frames if zero-copy/latency matters. Use `objc2-av-foundation`/`objc2-core-video` (or Swift/ObjC helper) and implement `AVCaptureVideoDataOutputSampleBufferDelegate`, or fork nokhwa's callback to hand out retained `CVPixelBuffer`/`CMSampleBuffer`. Keep a small pool / autoreleasepool.
- `objc2-core-ml` 0.3.2 (2025-10-04), `objc2-vision` 0.3.2 (2025-10-04) exist; these are raw Objective-C framework bindings (unsafe FFI), not high-level safe APIs. Expect to add `objc2-foundation`, `objc2-av-foundation`, `objc2-core-video`, `objc2-core-media`, `objc2-core-image`/`objc2-metal`/`objc2-dispatch` as needed; verify newest macOS 26 APIs are present or add a Swift helper.
- "Python-free": if this means **runtime** Rust-only, feasible. Offline training/export of custom keypoint heatmaps and game detectors still typically uses Python (PyTorch + `coremltools`); if no Python anywhere is required, clarify early (Create ML can do image classifiers/object detectors, but custom corner-heatmap models are easier in PyTorch). `objc2-vision` does not wrap Swift-only new Vision request types (`RecognizeDocumentsRequest`, etc.).

### 1.3.1 Confirmed target phone and board (2026-12-28)

- **Phone (user-provided):** Samsung **SM-A166U** (Galaxy A16 5G), serial `R5GL36CMXRH`, **Android 16**, build `BP4A.251205.006.A166USQSADZI2`, kernel `5.15.189-android13-3-33503169`. Public firmware listings identify `A166USQSADZI2` as Android 16 / September 2026 patch (bootloader bit raised accordingly); display 1080×2340, Exynos 1330 (`s5e8535`, 2×A78 + 6×A55, 32-bit ABIs present). Earlier assumption of Android 15 is superseded by actual Android 16. Android 16 screenshot/recording callbacks and protections are active; external camera path remains unaffected, HOGP direct-touch classification still needs empirical verification (`dumpsys input`/`getevent` then disable USB debugging).
- **Board image supplied:** generic dual-USB ESP32-S3 devkit pinout (not a vendor photo): labels **USB** (native USB-OTG) and **UART** (USB-UART bridge), 16 MB flash + 8 MB PSRAM, native USB D+ **GPIO20**, D− **GPIO19**, UART0 TX **GPIO43** / RX **GPIO44**, 5V/3V3/GND headers, RGB LED GPIO48. Exact board vendor/USB-UART bridge chip and VBUS wiring are not shown by the diagram; firmware should remain topology-agnostic and configure UART0 console + TinyUSB on GPIO19/20. User will connect native USB to phone for OTG HID backup, USB-UART to Mac for command/control (both links also have BLE backups).
- **Build environment inspected:** ESP-IDF **6.1** C toolchain installed under `/home/whipsthellamasass/workspace/esp` (with Xtensa GCC at `~/.espressif/tools/xtensa-esp-elf/esp-15.2.0_20251204`); only `stable-x86_64-unknown-linux-gnu` Rust toolchain/targets installed—**no `xtensa-esp32s3-espidf` Rust target/toolchain yet**. Before compiling Rust firmware, install the ESP Rust toolchain compatible with ESP-IDF 6.1/`esp-idf-svc` 0.54.x (e.g. via `espup` or equivalent) and set the correct `ESP_IDF_VERSION`/toolchain path. Workspace currently contains only `memory/` files.

### 1.4 ESP32-S3 N16R8 + BLE HID (HOGP)
- ESP32-S3 is **BLE only** (no Bluetooth Classic); HID over GATT Service UUID `0x1812` (HOGP) is the right profile. N16R8 = 16 MB flash / 8 MB PSRAM, more than enough for a NimBLE HOGP device.
- ESP-IDF `esp_hid` component **supports NimBLE**: `components/esp_hid/CMakeLists.txt` adds `src/nimble_hidd.c` and `src/nimble_hidh.c` when `CONFIG_BT_NIMBLE_ENABLED`; `examples/bluetooth/esp_hid_device` supports ESP32-S3 and shows NimBLE logs (device info, battery, HID services, pairing, CCCD subscribe). `examples/bluetooth/bluedroid/ble/ble_hid_device_demo` is Bluedroid-based; prefer `esp_hid` + NimBLE on S3. HOGP profile dependencies include GATT, Battery Service, Device Information Service, Scan Parameters Profile (per HOGP spec); `esp_hid` handles the standard service setup.
- `esp-idf-svc` current version **0.54.2 (2026-11-26)**:
  - 0.53.0 (2026-09-25) added **compatibility with ESP-IDF V6.0 (and some pre-release 6.0.x)**, plus type-safe NimBLE wrappers for **GAP, GATT Server, GATT Client, L2CAP** (`examples/ble_*.rs`); fixed S3 BLE advertising with ESP-IDF 5.5+ and other BT fixes.
  - 0.54.0 (2026-11-23) added support for ESP-IDF 6.1+ chips (esp32h4/esp32h21/esp32s31) and BLE `GapEvent::EncChange`/`RepeatPairing`; 0.54.2 follows.
  - **No HID profile wrapper** in `esp-idf-svc`: it wraps GATT server/client and NimBLE GAP. To send HID:
    - Option A (least code, C reuse): build Rust project with `esp-idf-sys` and bind `esp_hidd`/`esp_hid` APIs; configure NimBLE in sdkconfig; port the `esp_hid_device` example's HID report map/callback logic. Verify `esp-idf-svc` 0.54.x + ESP-IDF 6.0/6.1 build for `esp32s3`.
    - Option B (pure Rust wrappers): implement HOGP GATT service manually on `esp_idf_svc::ble` GATT server: HID Information (`0x2A4A`), Report Map (`0x2A4B`), Report (`0x2A4D`) with Report Reference descriptors, HID Control Point (`0x2A4C`), Protocol Mode (`0x2A4E`), plus Device Info / Battery / CCCD handling, advertising `0x1812`, security/bonding, notifications. More work; copy known-good descriptors.
  - Keep an eye on `esp-idf-sys`/`esp-idf-svc` version matrix: IDF 6.0 compatibility is explicitly "some pre-release 6.0.x"; verify end-to-end compile/flash rather than trusting semver alone. MSRV raised to 1.82; toolchain targets `xtensa-esp32s3-espidf`/`riscv`? (ESP32-S3 is Xtensa LX7; use ESP Rust toolchain for Xtensa).
- Pairing/security: HOGP input reports require an **encrypted, bonded** LE link; use Just Works or passkey; handle CCCD subscription before notifying; persist bond in NVS; auto-reconnect; device name generic (avoid unique/emulator-style name); set VID/PID/Device Info; test with phone's Bluetooth settings pairing flow. `HID_READY` must include encrypted + subscribed; don't assume connected means usable. Android caches HID report map per paired device: after descriptor changes, **Forget device** and re-pair.
- Latency: BLE connection interval (7.5–15 ms typical) + GATT write/notification; HOGP touch reports are notifications; measure tap→screen response; send at 60–125 Hz only if needed; taps need ~50–100 ms down duration; drags should be interpolated into multiple move reports; avoid flooding (Android may coalesce).
- N16R8 board: use native USB or USB-UART to Mac for control commands/power (recommend USB CDC); keep BLE antenna clear of MacBook/hand/phone. ESP32-S3 has native USB OTG; USB CDC serial is straightforward.

### 1.5 Android HOGP touchscreen compatibility
- Android has a HOGP client since Android 4.4+; Android's input stack recognizes external touch screens/touch pads with defaults (AOSP `Touch devices` docs: general-purpose external USB/Bluetooth HID touch screens/pads get defaults; `.idc` normally for built-in devices). A correctly formed **Digitizer / Touch Screen** HID report map can register as a touchscreen.
- **Muse gadget SDK (Meta, `protocols/UI.md`) documents a working HOGP report map**:
  - Report ID 1: Digitizer / Touch Screen, one finger, "hid-multitouch layout: tip switch, in range, contact id, X, Y 0..32767, contact count; feature: contact count maximum 1", **7 bytes**; "Android: a touchscreen, taps and drags land where they point."
  - Report ID 2: Generic Desktop / Mouse, absolute X/Y 0..32767, buttons 1–3, 5 bytes — "hosts that take absolute pointers".
  - Report ID 3: Generic Desktop / Mouse, relative X/Y −127..127, buttons, wheel, 4 bytes — used for iOS AssistiveTouch; for relative mode they park pointer top-left with −127 bursts, then move in ≤8-count steps near-linear pointer acceleration, calibrate counts-per-screen, click, drag.
  - Reports require encrypted bonded link. The same doc notes iOS has no app-level input path; HID is needed there.
- **IzukiJS_HID (ESP32-C3, NimBLE + `esp_hid`, Dec 2026)** implements a BLE HID virtual touchscreen + 6KRO keyboard:
  - Report ID 1 (7 bytes): `tip(1) | X(2) | Y(2) | contact_id(1) | contact_count(1)` with X/Y 0..32767; descriptor uses Touch Screen + Contact Identifier so Android recognizes **touchscreen** not touchpad. Report ID 2: keyboard 8 bytes. Single-touch only; custom GATT control characteristic for gestures/taps/swipes; Android caches HID report map per paired device (forget/re-pair after changes).
- Counterpoint: older Qiita HOGP article says Android supports only **relative** mouse in its example setup; the 2026 Muse/Izuki evidence says absolute digitizer works when the descriptor is correct. Treat vendor/Android-version behavior as empirical: **test on the target Galaxy A16 (One UI) first**. During development only, use `adb shell dumpsys input` (and `getevent`/`dumpsys bluetooth_manager`) to see whether the ESP32 registers as a touchscreen vs pointer, axis ranges, and input source; then disable USB debugging for gameplay.
- If Android rejects the digitizer: fall back to relative mouse HOGP with the Muse/Izuki calibration trick (park at corner, small steps, counts-per-screen) or USB OTG HID gadget (ESP32-S3 native USB) wired to the phone; avoid installing any Android app for injection (accessibility/VPN/remote apps are the exact surfaces the stock-phone strategy wants to avoid).
- Extra HOGP notes: Android may show a pairing/confirmation dialog; device identity generic; hide random MAC? Use stable identity so bond works; LE Secure Connections + bonding; report map descriptor length; Feature report "contact count maximum" important for hid-multitouch classification; include `HID Information` bcdHID, country code, flags; `Report Reference` descriptors; `Protocol Mode`; `HID Control Point`; device info PnP ID. Inspect Muse/Izuki descriptors rather than writing from scratch.

## 2. Pipeline sketch (Rust runtime, Apple frameworks, no Redroid)

```
MacBook Air M5 built-in camera (AVFoundation, 1080p CVPixelBuffer, Center Stage off)
        │
        ├─► corner keypoint model (Core ML, MobileNetV3/ShuffleNet keypoint heatmaps; ANE)
        │        └─► 4 corner coords + confidence ─► temporal filter (EMA + deadband + jump reset)
        │
        ├─► homography fit (Rust f32/f64; 4-point DLT; invert; validate convex/quad)
        │        └─► inverse coordinate grid for output canvas (e.g. 2340×1080 landscape)
        │
        ├─► warp/rectify: Core ML MIL `resample` (ANE texture engine if verified) OR Core Image
        │        `CIPerspectiveCorrection`/Metal/vImage → rectified CVPixelBuffer
        │
        ├─► game-state vision (small Core ML models: roadside shop slots, field tiles, UI icons)
        ├─► Vision OCR (`VNRecognizeTextRequest` revision 3; ROIs; throttled; separate worker)
        │
        ├─► deterministic state machine / planner
        │        └─► low-confidence/unknown → LLM "healing loop" (offline/async; structured output; logged)
        │
        └─► HID command → USB serial/Wi-Fi/BLE control link → ESP32-S3 → BLE HOGP touch report → phone
```

- **Latency budget (targets, not measured):** capture 30 fps (33 ms); corner model ~5–15 ms; homography <1 ms; warp ~5–15 ms; OCR ~50–200 ms on ROI/occasional; BLE HID ~15–50 ms; control loop does not need every frame. Run geometry at 10–30 fps; OCR/game-state at 2–5 fps or on screen change; wait for stable corner confidence/homography before clicking.
- **Mac↔ESP32** transport: v1 USB CDC serial (ESP32-S3 native USB or USB-UART) carrying compact commands (`tap x y dur`, `drag x1 y1 x2 y2 dur steps`, `key ...`, heartbeat, ACK/status). If wireless needed, Wi-Fi TCP or ESP32-S3 BLE custom GATT control service from Mac via CoreBluetooth; test coexistence with HOGP + latency. Do not run an app on the phone.

## 3. Homography / corner tracking details

- **No fixed phone mount:** camera sees arbitrary translation/rotation/perspective/scale; phone can be hand-held or propped. Detect all four **active display content corners** each frame; canonical order (TL, TR, BR, BL) and orientation; reject self-intersecting/invalid quads; use phone aspect ratio (A16 5G 1080×2340 portrait; Hay Day normally landscape 2340×1080; portrait-mode quirks/bugs exist; handle rotation) as a geometric sanity check.
- **Training data for corner detector:** synthetic composites are cheap and valuable: warp real Hay Day screenshots (various UI states, fullscreen/landscape) onto random phone-bezel masks/backgrounds with random homography, scale, rotation, perspective, lighting/exposure, glare, reflection, blur, moiré, noise, JPEG, occlusion (hands/fingers), partial frame edges. Fine-tune on real webcam captures from the target rig. Label screen active-area corners (decide active area vs physical glass; if labels include bezel, inset output 1–2%). Include frames where phone is bumped/moving, partially occluded, and tilted. Split by session/lighting to avoid leakage.
- **Model:** MobileNetV3-Small / ShuffleNetV2 backbone + 4-channel heatmap head (e.g. 64×64 or 96×96) with soft-argmax/DSNT; or 8-channel x/y heatmaps; output corner coordinates + confidence. Core ML model can run on ANE/GPU; test ops/precision (fp16) and actual corner pixel error after upscaling heatmap coordinates. Consider a second lightweight model or `VNDetectRectanglesRequest`/edge-line baseline as fallback/initializer; use the learned model for glare/hand clutter.
- **Temporal filtering:** per-corner EMA with deadband (e.g., alpha tuned; ignore <~1–2 px jitter); confidence-weighted gating; **do not smear through bumps** — if innovation exceeds threshold or confidence drops, reset EMA and reacquire; optionally Kalman/velocity model or optical flow between detections; require valid homography (convex, reasonable edge lengths/aspect, corners inside frame) for several frames before trusting clicks. Smoothing in image space or screen space? Image space is direct; verify click mapping error. Hold last good warp only briefly; reject OCR/click if stale.
- **Homography:** solve 4-point DLT (8 equations, 8 unknowns, h33=1) in Rust; invert matrix for inverse mapping; normalize; validate orientation. For output pixel (u,v) in rectified canvas, compute source coordinate `(H⁻¹·[u,v,1])` and normalize to input pixel grid; feed `resample` with bilinear interpolation and appropriate `align_corners`/half-pixel convention. Validate with synthetic checkerboard + known corner points; measure reprojection/click error. Do **not** rely on fp16 Core ML for the matrix solve; CPU f64/f32 is trivial. Optionally model webcam lens distortion (wide-angle built-in camera) if corners near FOV edges; simple homography is likely enough with 1–2% padding; calibrate with a checkerboard at working distance.
- **Bezel padding:** 1–2% inset from predicted active display bounds to avoid bezel/rounded-corner contamination; map inset rect to game/HID coordinates consistently. Define one coordinate convention (e.g., rectified landscape pixels `[0..2339]×[0..1079]`; HID `[0..32767]`).
- **Phone placement/optics:** keep phone fully in frame, fill as much of the 1080p sensor as possible; built-in camera wide FOV may leave phone small; test distance/focus; dark non-reflective background; phone brightness high enough; avoid direct specular reflections/glare; stable lighting; disable Center Stage; lock exposure/white balance if AVFoundation supports it on built-in camera (check `AVCaptureDevice` manual controls; many built-in cameras are limited). If phone is bumped, corner detector reacquires; if hand occludes a corner, need fallback or wait.

## 4. Game-specific vision models & OCR

- Separate concerns: **screen geometry model** (four corners; generic), **game UI models** (small MobileNet/ShuffleNet/YOLO/UNet trained on rectified frames for roadside shop slots, field tiles, buttons, overlays), **OCR** for text/numbers (Vision), and a deterministic state machine.
- Train game models on **rectified frames from the actual camera pipeline**, not clean screenshots only; augment with realistic blur/glare/perspective/chroma/compression; label roadside shop slots and field tiles across UI states/zoom levels; use Core ML image classifiers/object detectors or segmentation; test precision/recall and failure modes; keep model small enough for real-time ANE/GPU.
- OCR settings for game UI: `recognitionLevel` `.fast` vs `.accurate` (benchmark both), `usesLanguageCorrection = false` for numbers/player names, `customWords`, `minimumTextHeight`, per-region `regionOfInterest`; map Vision's normalized bottom-left coordinates to rectified pixels; dedupe/cache OCR per region between UI changes; OCR only stable frames. Remember Vision memory-growth reports: isolate/recycle worker process, monitor RSS; call `autoreleasepool`.
- Big LLM healing loop: use only when deterministic vision/OCR confidence is low or state is unknown; send rectified crop + OCR tokens + state summary; require strict JSON schema; validate against deterministic checks; never let LLM directly emit unchecked HID clicks; rate-limit and log; it adds latency/cost/privacy exposure and is not a substitute for calibration. Could also be used offline to review failures and propose labels/state definitions.
- Data/training pipeline can use Python offline if allowed; runtime remains Rust (nokhwa alternative capture + objc2). Model conversion to `.mlpackage` via coremltools; check `MLComputePlan`/performance; fp16; no weird unsupported ops.

## 5. Open engineering checks / experiment order

1. **BLE HOGP touchscreen proof on target phone (highest risk/de-risk first):**
   - Build ESP32-S3 NimBLE `esp_hid` HOGP device (or Rust GATT HOGP) with Report ID 1 touchscreen descriptor copied from Muse/Izuki; include Device Info/Battery/Scan Parameters; encrypted bonded link; generic name.
   - Pair with Galaxy A16; while USB debugging is on (dev only), check `adb shell dumpsys input` for input device classification/source, axis ranges, and `getevent`; test coordinate grid taps, drag, long-press, reconnect after reboot, latency; then disable USB debugging and confirm stock-paired operation. Remember Android caches report map: forget/re-pair after descriptor edits.
   - If digitizer fails, test relative mouse HOGP + calibration trick, or USB OTG HID fallback. Decide before building the vision stack.
2. **Capture/zero-copy proof on M5:**
   - Write a small AVFoundation capture harness (Rust objc2 or Swift) that enumerates formats, disables Center Stage, outputs `CVPixelBuffer` 1080p; confirm phone screen size/focus/glare in frame; feed `CVPixelBuffer` to `VNRecognizeTextRequest`; measure OCR latency/RSS; verify TCC permission with app bundle.
   - Confirm whether nokhwa frame copies are acceptable for prototyping (maybe yes for initial OCR tests) but plan direct AVFoundation for production zero-copy.
3. **Homography/warp proof:**
   - Baseline corner detection (Vision rectangle/edge) + DLT + Core Image `CIPerspectiveCorrection` or Core ML `resample`; validate with synthetic checkerboard, measure pixel/click accuracy; test `MLComputePlan` ANE placement on M5; compare Core ML `resample` vs Core Image/Metal latency and quality; verify coordinate conventions (`align_corners`, half-pixel).
4. **Corner model + temporal tracking:**
   - Collect 100–300 real frames with varied placement/bumps; train synthetic + real keypoint model; measure corner error; add EMA/deadband/jump reset/confidence gating; test hand occlusion, glare, motion.
5. **Game-state models + OCR:**
   - Capture rectified frames; label roadside shop slots/field tiles; train small models; benchmark per-frame latency; build deterministic state machine; then add LLM healing loop offline/telemetry only.
6. **End-to-end with throwaway account:**
   - Calibrate click mapping; measure tap accuracy/latency; use human-in-the-loop first; record failures; never test on main account. Remember Supercell ToS prohibits automation/emulators/third-party software; stock phone + hardware HID avoids client-side remote-control detection, not server-side behavioral enforcement.

## 6. Open questions to resolve

- **Mac ↔ ESP32 transport:** USB CDC serial vs Wi-Fi vs BLE control service? (Recommend USB serial for v1; specify command framing/ACK and power.)
- **"Python-free" scope:** runtime only, or offline training/export too? (Rust + objc2 runtime is feasible; custom training/export normally uses Python/PyTorch/coremltools; Swift Create ML only covers standard image tasks.)
- **Human-in-the-loop vs closed loop:** manual remote play or OCR→controller automation? (Recommend manual/human-approved first; closed-loop raises ToS/behavioral risk.)
- **Target phone display/orientation:** exact A16 5G active resolution/density/orientation while Hay Day runs; confirm landscape vs portrait and rounded corners/cutout.
- **Output canvas resolution:** 1080p source phone region may be downsampled; choose rectified canvas matching source detail (not blindly 12MP/2340×1080) for OCR/click fidelity.
- **HOGP scope:** single-finger taps/drags sufficient for Hay Day, or need multi-touch pinch? (Single-touch descriptor first; multi-touch adds complexity.)

## 6.1 First HOGP milestone — single-touch digitizer (Report ID 1), Device Info, Battery

Scope chosen 2026-12-28: **single-touch digitizer only (Report ID 1)**; no keyboard report/service yet. Services on the ESP32-S3 raw NimBLE GATT table:

- **HID Service 0x1812**
  - HID Information 0x2A4A — Read; 4 bytes (bcdHID, country code, flags; use standard HOGP/esp_hid values).
  - Report Map 0x2A4B — Read; the touchscreen-only report map below (omit the keyboard collection).
  - HID Control Point 0x2A4C — Write; 0 = Suspend, 1 = Exit Suspend (ignore/no-op for this proof).
  - Protocol Mode 0x2A4E — Read/Write; report mode = 1 (Android HOGP uses Report Protocol); accept boot-mode value only if needed.
  - Report 0x2A4D (Input, Report ID 1) — Read + Notify, encrypted; **Report Reference descriptor 0x2908** = `[0x01, 0x01]`; NimBLE auto-adds CCCD for Notify.
  - Report 0x2A4D (Feature, Report ID 1) — Read, encrypted; **Report Reference descriptor 0x2908** = `[0x01, 0x03]`; value `0x01` for Contact Count Maximum = 1 (the report map declares this Feature item). Include it; HOGP/Android's hid-multitouch may read it.
- **Device Information Service 0x180A**: Manufacturer Name 0x2A29, Model Number 0x2A24, Serial Number 0x2A25, Firmware Revision 0x2A26, Hardware Revision 0x2A27, Software Revision 0x2A28, PnP ID 0x2A50 (all Read). Use generic HID/ESP32 text; don't reuse a distinctive name.
- **Battery Service 0x180F**: Battery Level 0x2A19 — Read (+ optionally Notify), value 100 (`0x64`) since USB-powered; no battery measurement for v1.
- **Scan Parameters service 0x1813**: optional/check whether Android/HOGP requires it; ESP-IDF `esp_hid` examples typically expose Device Info + Battery + HID; add later if the HID host complains.

**Touchscreen report map** (exact bytes from IzukiJS_HID `main/main.c`, which documents Android `INPUT_PROP_DIRECT`/hid-multitouch behavior; keyboard collection omitted):

```c
static const uint8_t touch_report_map[] = {
    0x05, 0x0D,             /* Usage Page (Digitizers) */
    0x09, 0x04,             /* Usage (Touch Screen) -> INPUT_PROP_DIRECT */
    0xA1, 0x01,             /* Collection (Application) */
    0x85, 0x01,             /*   Report ID (1) */
    0x09, 0x22,             /*   Usage (Finger) */
    0xA1, 0x02,             /*   Collection (Logical) */
    0x09, 0x42,             /*     Tip Switch */
    0x15, 0x00, 0x25, 0x01, /*     Logical Min 0, Max 1 */
    0x75, 0x01, 0x95, 0x01, /*     Size 1, Count 1 */
    0x81, 0x02,             /*     Input (Data,Var,Abs) -> byte 0 bit 0 */
    0x75, 0x07, 0x95, 0x01, /*     pad 7 bits */
    0x81, 0x03,             /*     Input (Const) */
    0x05, 0x01,             /*     Usage Page (Generic Desktop) */
    0x09, 0x30, 0x09, 0x31, /*     Usage X, Y */
    0x15, 0x00,             /*     Logical Min 0 */
    0x26, 0xFF, 0x7F,       /*     Logical Max 32767 */
    0x75, 0x10, 0x95, 0x02, /*     Size 16, Count 2 */
    0x81, 0x02,             /*     Input -> bytes 1-2 X, 3-4 Y (LE) */
    0x05, 0x0D,             /*     Usage Page (Digitizers) */
    0x09, 0x51,             /*     Contact Identifier (0x51) -> hid-multitouch */
    0x15, 0x00, 0x25, 0x01, /*     Logical Min 0, Max 1 */
    0x75, 0x08, 0x95, 0x01, /*     Size 8, Count 1 */
    0x81, 0x02,             /*     Input -> byte 5 (contact id) */
    0x09, 0x54,             /*     Contact Count */
    0x15, 0x00, 0x25, 0x01, /*     Logical Min 0, Max 1 */
    0x75, 0x08, 0x95, 0x01, /*     Size 8, Count 1 */
    0x81, 0x02,             /*     Input -> byte 6 (contact count) */
    0xC0,                   /*   End Collection (Logical) */
    0x09, 0x55,             /*   Contact Count Maximum */
    0x15, 0x00, 0x25, 0x01, /*   Logical Min 0, Max 1 */
    0x75, 0x08, 0x95, 0x01, /*   Size 8, Count 1 */
    0xB1, 0x02,             /*   Feature -> max contacts = 1 */
    0xC0,                   /* End Collection (Application) */
};
```

**Touch report layout (7 bytes, Report ID 1):**
- `byte 0`: Tip Switch (bit 0); pad bits zero.
- `bytes 1-2`: X little-endian, 0..32767.
- `bytes 3-4`: Y little-endian, 0..32767.
- `byte 5`: Contact Identifier (0).
- `byte 6`: Contact Count (1 while down, 0 on lift).

**Notification payload:** ESP-IDF's NimBLE HID path (`nimble_hidd.c`) passes the supplied report data straight to `ble_gatts_notify_custom` without prepending the Report ID; the Report Reference descriptor carries ID/type. Send the 7-byte payload, not 8 bytes; verify on the target phone with `dumpsys input`/`getevent`.

**Android/input details to preserve:**
- Report map is cached per bonded Android device; after changing descriptors, forget/unpair the phone and re-pair.
- Linux input core suppresses duplicate absolute coordinates; a new contact with no position can land at (0,0). While tip is down, if X/Y equals the last sent value, nudge that axis by ±1 raw unit (1/32768 of panel, sub-pixel); do not update the sent-coordinate tracker on release. Tap burst should hold down ~20 ms minimum; drags interpolate moves. Release at last position with contact count 0.
- Android treats it as a direct touchscreen only with Touch Screen usage (0x04) + Contact Identifier (0x51) so hid-multitouch sets `INPUT_PROP_DIRECT`; don't replace it with a generic/single-touch pen map.
- Encrypted bonded link required before HID reports are accepted; pairing/bonding via `BleSecurity`/SMP, persistence via `CONFIG_BT_NIMBLE_NVS_PERSIST` + store init, `CONFIG_BT_NIMBLE_SM_LVL=2`. Track CCCD subscription via `gatts_subscribe` SubscriptionChanged; only notify when connected + encrypted + subscribed.
- **Pairing mode chosen 2026-12-28: Just Works** (LE Secure Connections, bonding, no MITM/passkey; NoInputNoOutput IO capability). Android may show a pairing confirmation; accept once and persist the bond. Passkey/display can be added later if needed.
- Raw access callback must serve characteristic and descriptor reads/writes; `Report Map` can exceed one ATT MTU (long reads) — always append the full value per read; NimBLE slices by offset. `ble_gatts_notify_custom` FFI needed because safe wrapper only exposes `indicate`.

## 7. Sources (fetched/verified 2026-12-28 unless noted)

Primary/Apple:
- MacBook Air 13-inch M5 tech specs: https://support.apple.com/en-us/126320 ; 15-inch: https://support.apple.com/en-us/126321 (12MP Center Stage camera with Desk View; 1080p HD video recording).
- Apple newsroom MacBook Air M5 (2026-03): https://www.apple.com/newsroom/2026/03/apple-introduces-the-new-macbook-air-with-m5
- Use Center Stage: https://support.apple.com/en-us/111102 ; System video effects/mic modes: https://developer.apple.com/documentation/avfoundation/system-video-effects-and-microphone-modes ; AVCaptureDevice.isCenterStageActive: https://developer.apple.com/documentation/avfoundation/avcapturedevice/iscenterstageactive
- Vision: VNRecognizeTextRequest https://developer.apple.com/documentation/vision/vnrecognizetextrequest ; revision 3 https://developer.apple.com/documentation/vision/vnrecognizetextrequestrevision3 (macOS 13+); VNCoreMLRequest https://developer.apple.com/documentation/vision/vncoremlrequest ; VNImageRequestHandler https://developer.apple.com/documentation/vision/vnimagerequesthandler ; newer RecognizeTextRequest https://developer.apple.com/documentation/vision/recognizetextrequest (macOS 15+).
- Swift OCR benchmark (4 Apple APIs): https://brasspage.com/swift-ocr ; Vision memory growth forum report: https://developer.apple.com/forums/thread/815812
- Core ML MIL op source: resample https://github.com/apple/coremltools/blob/main/coremltools/converters/mil/mil/ops/defs/iOS15/image_resizing.py ; einsum https://github.com/apple/coremltools/blob/main/coremltools/converters/mil/mil/ops/defs/iOS15/linear.py ; ops reference https://apple.github.io/coremltools/source/coremltools.converters.mil.mil.ops.defs.html
- Core ML compute units/MLComputePlan: https://developer.apple.com/documentation/coreml/mlcomputeunits/cpuandneuralengine ; https://developer.apple.com/documentation/coreml/mlcomputeplan
- Apple Neural Engine analysis (texture-engine ops A14+ incl. resample/affine/crop-resize): https://arxiv.org/html/2606.22283v1
- ane-probe (MIL op CPU/GPU/ANE support table): https://github.com/xrl1/ane-probe

Rust/macOS crates:
- nokhwa AVFoundation docs: https://docs.rs/nokhwa/latest/nokhwa/backends/capture/struct.AVFoundationCaptureDevice.html ; source: https://github.com/l1npengtul/nokhwa/tree/senpai (default branch `senpai`; inspect `src/backends/capture/avfoundation.rs` and `nokhwa-bindings-macos/src/lib.rs`) — callback copies CVPixelBuffer to Vec, tags GRAY; FPS adjustment unsupported; must call nokhwa_initialize.
- objc2-core-ml (0.3.2): https://crates.io/crates/objc2-core-ml ; objc2-vision (0.3.2): https://crates.io/crates/objc2-vision

ESP32 / HOGP / Android:
- ESP-IDF esp_hid_device example: https://github.com/espressif/esp-idf/blob/master/examples/bluetooth/esp_hid_device/README.md ; esp_hid component CMake (NimBLE backends): https://github.com/espressif/esp-idf/blob/master/components/esp_hid/CMakeLists.txt ; NimBLE examples list: https://github.com/espressif/esp-idf/tree/master/examples/bluetooth/nimble
- esp-idf-svc changelog (0.53.0/0.54.0/0.54.2; NimBLE wrappers; IDF 6.0/6.1 notes): https://github.com/esp-rs/esp-idf/blob/master/esp-idf-svc/CHANGELOG.md ; crates.io: https://crates.io/crates/esp-idf-svc ; NimBLE wrapper docs: https://esp-rs.github.io/esp-idf-svc/esp_idf_svc/ble/index.html
- HOGP spec (Bluetooth SIG v1.2): https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/hogp_v1-2_1777405843/HOGP_v1.2/out/en/index-en.html
- Muse gadget SDK UI/HOGP report map & Android touchscreen note: https://github.com/facebookincubator/muse-gadget-sdk/blob/main/protocols/UI.md
- IzukiJS_HID ESP32-C3 NimBLE + esp_hid touchscreen/keyboard firmware: https://github.com/jokezc/IzukiJS_HID (single-touch report ID 1 7 bytes; report map caching caveat)
- Android touch devices (external HID touch screens/pads defaults): https://source.android.com/docs/core/interaction/input/touch-devices
- Older counterpoint (relative-only in one setup): https://qiita.com/dcm_yamazoe/items/840dadeafbfb2151ca5a

Workspace-related:
- Promon/redroid investigation and cleanup record: `memory/promon-shield.md` (do not merge; separate artifact).
