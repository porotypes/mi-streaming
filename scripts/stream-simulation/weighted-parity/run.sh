#!/usr/bin/env bash
set -euo pipefail
here="$(cd -- "$(dirname -- "$0")" && pwd)"
repo="$(cd -- "$here/../../.." && pwd)"
out="${1:?Usage: bash run.sh NEW_OUTPUT_DIRECTORY [existing-120-frame-fixture.hevc]}"
mkdir -- "$out"
out="$(cd -- "$out" && pwd)"
mkdir -p "$out"/{java,legacy,overlay}
rustc --edition 2024 -O --crate-type lib --crate-name stream_protocol \
    "$repo/crates/stream-protocol/src/lib.rs" -o "$out/libstream_protocol.rlib"
rustc --edition 2024 -O --extern "stream_protocol=$out/libstream_protocol.rlib" \
    "$here/PacketizeWeighted.rs" -o "$out/packetize-weighted"
src="$repo/android/app/src/main/java/dev/mistream/tv"
python3 "$here/prepare-receiver.py" "$src" "$out/overlay"
javac --release 17 -encoding UTF-8 -d "$out/java" "$out"/overlay/*.java \
    "$here"/{WeightedParity,RepairCheck}.java "$here/../BurstReplay.java"
javac --release 17 -encoding UTF-8 -d "$out/legacy" "$src"/{Wire,VideoAssembler}.java "$here/../BurstReplay.java" "$here/RepairCheck.java"
"$out/packetize-weighted" bench | tee "$out/sender-ns.csv"
for size in 24001 485145 4194304; do
    "$out/packetize-weighted" synthetic "$size" odd > "$out/odd.bin"
    "$out/packetize-weighted" synthetic "$size" weighted > "$out/weighted.bin"
    java -cp "$out/legacy" dev.mistream.tv.LegacyParityCheck "$out/weighted.bin"
    java -Xmx256m -cp "$out/java" dev.mistream.tv.RepairCheck "$out/odd.bin" "$out/weighted.bin"
done | tee "$out/receiver-ns.csv"
rm -- "$out/odd.bin" "$out/weighted.bin"
if [[ $# -eq 2 ]]; then
    cp -- "$2" "$out/fixed.hevc"
else
    ffmpeg -nostdin -hide_banner -loglevel error -f lavfi -i testsrc2=size=2560x1440:rate=60 \
        -frames:v 120 -an -c:v libx265 -preset ultrafast -tune zerolatency -pix_fmt yuv420p \
        -crf 26 -maxrate 24000k -bufsize 4000k \
        -x265-params 'log-level=error:pools=none:frame-threads=1:repeat-headers=1:aud=1:keyint=30:min-keyint=30:scenecut=0:bframes=0:open-gop=0' \
        -f hevc "$out/fixed.hevc"
fi
python3 "$here/replay.py" "$out"
