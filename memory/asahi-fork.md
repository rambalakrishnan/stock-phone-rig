# Asahi M1 (Fedora 45, Sway) fork notes

Verified on 2026-12-30 from user-provided machine output (`ram@asahi`):

- OS: Fedora Asahi Remix 45 (Forty Five)
- Kernel: `7.3.9-400.asahi.fc45.aarch64+16k` (16K pages)
- Hardware: MacBook Air M1, 8 GB RAM; ANE not available; Mesa/Vulkan/OpenCL are available.
- Workspace for this fork: `/home/whipsthellamasass/downloads/redroid` (public repo `rambalakrishnan/stock-phone-rig`).

## Camera / capture

Confirmed direct V4L2 works on this kernel; **do not add libcamera as a dependency**:

- `/dev/video0` is `apple-isp` / `FaceTime HD Camera` (`platform:22a000000.isp`).
- V4L2 capabilities: `Video Capture`, `Streaming` (single-planar capture node).
- Formats: `NV12`; discrete sizes 1280x720, 960x720, 960x540, 640x480, 640x360, 320x180; 30.000 fps (`0.033 s`).
- `/dev/media0` exists as the associated media device, but direct V4L2 capture works without media-ctl setup.
- Apple ISP firmware blobs are in `/lib/firmware/vendor/apple/isp_*.dat`; `apple_isp` module is loaded.
- 10-frame raw NV12 capture produced exactly 13,824,000 bytes (`1280*720*1.5*10`).
- `v4l2-ctl` was missing only because `v4l-utils` was not installed.
- `libcamera` lacks an `apple-isp` pipeline handler (AsahiLinux/linux issue #616); libcamera's `cam` may not enumerate the camera without a downstream patch. Use direct V4L2 first; optional libcamera fallback only if it enumerates.

### Camera implications for the fork

- Built-in camera is **720p**, not the M5 Air's 1080p. Phone screen must fill enough pixels or use external 1080p UVC camera fallback; test OCR first.
- NV12 single-plane: use the Y plane for geometry/template work; convert ROI to RGB only for OCR/debug.
- Camera reports only 30 fps formats; throttle in userspace (1-2 fps idle, bursts for verification) or stop/start the stream between long idle periods.
- Potential memory-bandwidth/power win: only copy/convert needed ROIs; keep 2-4 MMAP buffers.

## Battery / power

- Asahi battery node is `/sys/class/power_supply/macsmc-battery` (not `BAT0`); AC is `macsmc-ac`.
- Observed while plugged in and full: `status=Full`, `capacity=100`, `current_now=0`, `power_now=0`, AC `online=1`.
- **Measure power on battery/unplugged**; `power_now` is in microwatts (driver converts SMC value * 1000).
- Other supplies: `tps6598x-source-psy-0-0038`, `tps6598x-source-psy-0-003f` (USB).
- Power plan: CPU NEON first (no ANE, avoid GPU wake), turn laptop display off while running, minimal Sway, no browser/Python/local VLM, API healer only on exceptions, measure battery drain for idle/camera/loop/API.

## Toolchain state

Minimal install lacks `rustc`, `cargo`, `gcc`; `v4l2-ctl` also missing. On M1:

```bash
sudo dnf install -y v4l-utils git gcc make rust cargo
```

(`kodecs-v4l` uses checked-in bindings, no libclang; `v4l` crate's bindgen would need clang/kernel headers.)

## rig-asahi crate (added to repo)

- `rig-asahi/` is a Linux/Asahi capture probe + NV12 raw-frame dumper.
- Uses `kodecs-v4l` 0.14-line fork with checked-in V4L2 bindings, no libcamera/PipeWire/GStreamer.
- CLI:
  - `rig-asahi probe [--device /dev/video0]`
  - `rig-asahi dump --out clip.nv12 [--frames 10] [--width 1280 --height 720] [--ppm-first frame.ppm]`
- Current scope: shadow-mode capture only; no taps, no OCR/FSM yet.

### First run on Asahi

```bash
git clone https://github.com/rambalakrishnan/stock-phone-rig.git
cd stock-phone-rig/rig-asahi
cargo run --release -- probe
cargo run --release -- dump --out /tmp/clip.nv12 --frames 10 --ppm-first /tmp/frame.ppm
```

Send `/tmp/frame.ppm` (or converted PNG) and `probe` output; confirm camera view/OCR resolution before building the shadow perception pipeline.

## Screen-quad + shadow OCR milestone (2026-12-30)

- Added `perception/` crate: classical screen-quad detector (display-color mask → 8px active blocks → largest 8-connected component → convex hull → 4-corner simplification), quad padding, homography rectification through `vision/`, bilinear sampling, and overlay drawing.
- Added `rig-asahi rectify` and `rig-asahi shadow`:
  - `shadow --input frame.png --out-dir DIR` writes `overlay.png`, `rectified.png` (default 960x444), `shadow.txt`, and OCR output (`ocr.txt`, `ocr_numeric.txt`).
  - `--quad x1,y1,x2,y2,x3,y3,x4,y4` overrides automatic detection; `--pad 0.015` default; `--no-ocr` skips OCR.
- OCR backend: prefer `ocrs` crate (pure Rust `rten`, 12MB ONNX models in `~/.cache/ocrs`); falls back to Tesseract if installed. Run `rig-asahi/fetch-models.sh` once to download models.
- Sample result on `frame.png` (1280x720 Asahi camera, Hay Day farm): raw quad `(311,260) (966,256) (983,607) (251,591)`; rectified 960x444 produced clear HUD/game view. `ocrs` full-frame text included `A2123`, `434`, `909`, `1050/2000`; Tesseract full-frame/ROI baseline is much noisier on the stylized game font.
- Known limitation: game font/outlines reduce OCR accuracy; `ocr_numeric.txt` still contains noise; next step is HUD ROI extraction + tiny digit CRNN/template model trained from labeled frames (Apple Vision on M5 can bootstrap labels).
- Models/samples privacy: `frame.png`/`frame.ppm` are local only (ignored in git); do not commit frames showing the user/room.

## Next fork work

1. Validate camera placement/frame quality at 720p; test phone screen fill and OCR feasibility.
2. Implement classical quad tracker + NEON homography warp + ROI extraction (reuse `vision/`).
3. Add small int8 ONNX model runtime (`tract` first; benchmark ONNX Runtime CPU if needed) and OCR (custom digit CRNN for numbers + Tesseract/ONNX text on ROIs).
4. Add API healer (exception-only, strict JSON, cached, budgeted) and measure power/RSS.
5. Keep phone-facing firmware/protocol unchanged; transport USB-UART/OTG first, BLE later.
