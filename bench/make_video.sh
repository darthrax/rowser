#!/usr/bin/env bash
# Generate a synthetic VP8 + Opus WebM video used by video.html for media smoke tests.
# Requires ffmpeg with libvpx and libopus encoders.
set -euo pipefail
cd "$(dirname "$0")"
ffmpeg -y -loglevel error \
  -f lavfi -i testsrc2=size=640x360:rate=30 \
  -f lavfi -i sine=frequency=440:sample_rate=48000 \
  -t 6 -c:v libvpx -b:v 600k -c:a libopus \
  test.webm
echo "wrote $(pwd)/test.webm"
