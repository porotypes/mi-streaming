#!/usr/bin/env bash
set -euo pipefail
source_dir="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$source_dir/../.." && pwd)"
if [[ ${1:-} ]]; then
  mkdir -p "$1"
  dir="$(cd "$1" && pwd)"
else
  dir="$(mktemp -d)"
fi
if [[ "$dir" == "$source_dir" ]]; then
  echo "Choose an output directory different from the simulation script directory." >&2
  exit 2
fi
echo "Simulation output: $dir"
cp "$source_dir"/{sim.py,replay_traces.py,Replay.java} "$dir/"
for g in 15 30; do
  ffmpeg -y -hide_banner -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=60 -frames:v 240 -an -c:v libx265 -preset ultrafast -tune zerolatency -x265-params "log-level=error:pools=2:frame-threads=1:repeat-headers=1:aud=1:keyint=$g:min-keyint=$g:scenecut=0:bframes=0" -f hevc "$dir/g$g.hevc"
done
python3 "$dir/sim.py" "$repo"
python3 "$dir/replay_traces.py" "$repo"
j=$(mktemp -d)
trap 'rm -rf "$j"' EXIT
src="$repo/android/app/src/main/java/dev/mistream/tv"
java -m jdk.compiler/com.sun.tools.javac.Main -encoding UTF-8 -d "$j" "$src"/{Wire,VideoAssembler,VideoPacketStats,WifiLabWindow,AudioJitter,Provisioning,ConnectionHistory,StartupBanner,VideoProgress}.java "$repo/android/app/src/test/java/dev/mistream/tv/"{ProtocolTest,ConnectionHistoryTest}.java "$dir/Replay.java"
java -cp "$j" dev.mistream.tv.ProtocolTest | tee "$dir/android-replay.txt"
for g in 30 15; do
  for m in clean single burst; do
    lost=-1; if [ "$m" = burst ]; then lost=33; fi
    printf 'GOP %s %s: ' "$g" "$m" | tee -a "$dir/android-replay.txt"
    java -cp "$j" dev.mistream.tv.Replay "$dir/replay-$g-$m.bin" "$g" "$lost" | tee -a "$dir/android-replay.txt"
  done
done
