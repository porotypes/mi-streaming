#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
out="$(mktemp -d)"
if [[ ${1:-} ]]; then
  rmdir "$out"
  mkdir -p "$1"
  out="$(cd "$1" && pwd)"
fi
echo "Simulation output: $out"
mkdir -p "$out/java"
rustc --edition 2024 -O --crate-type lib --crate-name stream_protocol \
  "$repo/crates/stream-protocol/src/lib.rs" -o "$out/libstream_protocol.rlib"
rustc --edition 2024 -O --extern "stream_protocol=$out/libstream_protocol.rlib" \
  "$here/Packetize.rs" -o "$out/packetize"
java -m jdk.compiler/com.sun.tools.javac.Main -encoding UTF-8 -d "$out/java" \
  "$repo/android/app/src/main/java/dev/mistream/tv/"{Wire,VideoAssembler}.java "$here/BurstReplay.java"
ffmpeg -y -hide_banner -loglevel error -f lavfi -i testsrc2=size=2560x1440:rate=60 \
  -frames:v 120 -an -c:v libx265 -preset ultrafast -tune zerolatency \
  -x265-params 'log-level=error:pools=2:frame-threads=1:repeat-headers=1:aud=1:keyint=30:min-keyint=30:scenecut=0:bframes=0' \
  -f hevc "$out/fixed-1440p60.hevc"
python3 "$here/burst_fec.py" "$out" "$repo"

python3 "$here/repair_compare.py" "$out"
