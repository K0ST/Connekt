#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_DIR="$ROOT_DIR/examples/samples"
mkdir -p "$OUT_DIR"

# Default: full 9m 56s Blender Foundation Big Buck Bunny (CC-BY 3.0, ~41 MB, H.264/AAC MP4).
URL="https://archive.org/download/BigBuckBunny_328/BigBuckBunny_512kb.mp4"
OUT_FILE="$OUT_DIR/big_buck_bunny_10min.mp4"

if [[ "${1:-}" == "--1080p" ]]; then
  URL="https://raw.githubusercontent.com/bower-media-samples/big-buck-bunny-1080p-30s/master/video.mp4"
  OUT_FILE="$OUT_DIR/big_buck_bunny_1080p_30s.mp4"
fi

if [[ -f "$OUT_FILE" ]]; then
  echo "Sample video already exists: $OUT_FILE"
  ls -lh "$OUT_FILE"
  exit 0
fi

echo "==> Downloading Creative Commons sample video to $OUT_FILE ..."
curl -fL --progress-bar "$URL" -o "${OUT_FILE}.part"
mv "${OUT_FILE}.part" "$OUT_FILE"
echo "==> Ready: $OUT_FILE"
ls -lh "$OUT_FILE"
