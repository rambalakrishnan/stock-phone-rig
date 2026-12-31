# rig-asahi

Asahi M1/Linux capture, screen-quad rectification, and shadow OCR binary for the stock-phone optical/HID rig.

## Download and run

Download the latest `rig-asahi-*-aarch64-linux.tar.gz` from GitHub Releases, unpack it, and run from that directory. OCR models are bundled in `models/`.

```bash
TARBALL=rig-asahi-v0.1.0-aarch64-linux.tar.gz
curl -fLO "https://github.com/rambalakrishnan/stock-phone-rig/releases/latest/download/$TARBALL"
tar -xzf "$TARBALL"
cd "${TARBALL%.tar.gz}"
./rig-asahi --help
```

### Shadow OCR from an image

```bash
./rig-asahi shadow --input frame.ppm --out-dir /tmp/shadow
```

Outputs: `overlay.png` (detected quad), `rectified.png` (960x444 by default), `shadow.txt`, `ocr.txt`, `ocr_numeric.txt`.

Options:
- `--quad x1,y1,x2,y2,x3,y3,x4,y4` override automatic screen detection.
- `--pad 0.015` expand the detected quad outward to retain HUD edges.
- `--width`, `--height` change the rectified canvas (default 960x444).
- `--no-ocr` stop after rectification.

### Capture from the built-in M1 camera

```bash
# Probe the V4L2 capture node
./rig-asahi probe

# Capture 10 frames after warmup, writing frame 9 as PPM
./rig-asahi dump --out /tmp/clip.nv12 --frames 10 --warmup 60 \
  --ppm-first /tmp/frame.ppm --ppm-index 9

# Rectify and OCR the frame
./rig-asahi shadow --input /tmp/frame.ppm --out-dir /tmp/shadow
```

`--warmup` defaults to 15 frames. The first frames after stream start can be dark while ISP auto-exposure settles; use 60 for a reliable first capture.

### OCR models

The release tarball bundles `models/text-detection.onnx` and `models/text-recognition.onnx` (ocrs/rten). For a source checkout:

```bash
./fetch-models.sh   # downloads to ~/.cache/ocrs
```

`OCRS_MODELS_DIR` overrides the model directory. If ocrs models are unavailable, `shadow` falls back to Tesseract when installed.

## Build

```bash
sudo dnf install -y gcc make rust cargo
cargo build --release
```

GitHub Actions builds aarch64 release tarballs automatically; see `.github/workflows/release.yml`.
