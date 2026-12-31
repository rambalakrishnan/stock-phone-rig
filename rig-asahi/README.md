# rig-asahi

Asahi M1/Linux capture, screen-quad rectification, and shadow OCR binary for the stock-phone optical/HID rig.

## Download and run

Releases include a stable-name tarball (`rig-asahi-aarch64-linux.tar.gz`) with a constant top-level directory `rig-asahi/`. Install it once into a fixed location; future releases overwrite the same directory. No local cargo build is needed.

```bash
TARBALL=rig-asahi-aarch64-linux.tar.gz
curl -fLO "https://github.com/rambalakrishnan/stock-phone-rig/releases/latest/download/$TARBALL"
mkdir -p ~/.local/rig-asahi ~/.local/bin
tar -xzf "$TARBALL" --strip-components=1 --overwrite -C ~/.local/rig-asahi
ln -sf ~/.local/rig-asahi/rig-asahi ~/.local/bin/rig-asahi
~/.local/bin/rig-asahi --help
```

For the latest main build before the next version tag, use the rolling prerelease:

```bash
curl -fLO "https://github.com/rambalakrishnan/stock-phone-rig/releases/download/main-latest/$TARBALL"
```

Version-pinned tarballs (`rig-asahi-v0.1.0-aarch64-linux.tar.gz`) also extract with `--strip-components=1 -C ~/.local/rig-asahi`; older tarballs including v0.1.0 use the same command. OCR models are bundled in `models/`.

### Shadow OCR from an image

```bash
~/.local/bin/rig-asahi shadow --input frame.ppm --out-dir /tmp/shadow
```

Outputs: `overlay.png` (detected quad), `rectified.png` (960x444 by default), `shadow.txt`, `ocr.txt`, `ocr_numeric.txt`, and `hud.json` (structured HUD fields when the bundled OCR models are available).

`hud.json` extracts HUD values using fixed normalized ROIs on the rectified frame: `coins`, `diamonds`, `tokens`, `level`, and `capacity.used` / `capacity.total`, plus the raw OCR strings under `raw`. Each ROI is cropped and upscaled 2x before OCR so nearby icons are not mistaken for digits.

Options:
- `--quad x1,y1,x2,y2,x3,y3,x4,y4` override automatic screen detection.
- `--pad 0.015` expand the detected quad outward to retain HUD edges.
- `--width`, `--height` change the rectified canvas (default 960x444).
- `--no-ocr` stop after rectification.

### Capture from the built-in M1 camera

```bash
# Probe the V4L2 capture node
~/.local/bin/rig-asahi probe

# Capture 10 frames after warmup, writing frame 9 as PPM
~/.local/bin/rig-asahi dump --out /tmp/clip.nv12 --frames 10 --warmup 60 \
  --ppm-first /tmp/frame.ppm --ppm-index 9

# Rectify and OCR the frame
~/.local/bin/rig-asahi shadow --input /tmp/frame.ppm --out-dir /tmp/shadow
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
