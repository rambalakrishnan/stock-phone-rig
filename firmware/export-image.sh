#!/usr/bin/env bash
# Build a single flashable image (bootloader + partition table + app) without
# requiring an attached board. Intended for CI and for local non-cargo use of
# prebuilt firmware ELFs.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <firmware-elf> <output.bin>" >&2
  exit 2
fi

ELF="$1"
OUT="$2"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PARTITIONS="$ROOT/firmware/partitions.csv"
ESPFLASH_VERSION="${ESPFLASH_VERSION:-v4.7.0}"
TOOLS_DIR="${RUNNER_TEMP:-/tmp}/espflash-${ESPFLASH_VERSION}"
ESPFLASH="$TOOLS_DIR/espflash"

if [[ ! -x "$ESPFLASH" ]]; then
  mkdir -p "$TOOLS_DIR"
  ZIP="$TOOLS_DIR/espflash.zip"
  URL="https://github.com/esp-rs/espflash/releases/download/${ESPFLASH_VERSION}/espflash-x86_64-unknown-linux-gnu.zip"
  echo "Downloading espflash ${ESPFLASH_VERSION} from ${URL}"
  curl -fsSL "$URL" -o "$ZIP"
  unzip -q -o "$ZIP" -d "$TOOLS_DIR"
  chmod +x "$ESPFLASH"
fi

BOOTLOADER="${ELF%/hayday-rig-firmware}/bootloader.bin"
ARGS=(
  save-image
  --chip esp32s3
  --flash-size 16mb
  --flash-mode qio
  --flash-freq 80mhz
  --merge
  --skip-padding
  --partition-table "$PARTITIONS"
)

if [[ -f "$BOOTLOADER" ]]; then
  echo "Using ESP-IDF bootloader: $BOOTLOADER"
  ARGS+=(--bootloader "$BOOTLOADER")
else
  echo "ESP-IDF bootloader not found at $BOOTLOADER; using espflash bundled bootloader"
fi

mkdir -p "$(dirname "$OUT")"
"$ESPFLASH" "${ARGS[@]}" "$ELF" "$OUT"
ls -lh "$OUT"
