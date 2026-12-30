#!/usr/bin/env bash
set -euo pipefail

DIR="${OCRS_MODELS_DIR:-$HOME/.cache/ocrs}"
mkdir -p "$DIR"

for model in text-detection.onnx text-recognition.onnx; do
  out="$DIR/$model"
  if [ ! -s "$out" ]; then
    echo "downloading $model -> $out"
    curl -fL "https://ocrs-models.s3-accelerate.amazonaws.com/$model" -o "$out"
  else
    echo "already present: $out"
  fi
done
