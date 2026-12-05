#!/usr/bin/env bash
# Compiles a separate, network-free app. Never touches the normal APK or its signer.
set -euo pipefail
umask 077
d="$(cd -- "$(dirname -- "$0")" && pwd)"
repo="$(cd -- "$d/../.." && pwd)"
out="${1:?Usage: bash android/tv-replay/build.sh OUTPUT_DIRECTORY FONT_TTF}"
font="${2:?Provide an installed .ttf file for the visual frame numbers}"
mkdir -p "$out"
out="$(cd -- "$out" && pwd)"
sdk="${ANDROID_HOME:?Set ANDROID_HOME to an Android SDK with API 35}"
jar="$sdk/platforms/android-35/android.jar"
tools="$sdk/build-tools/${ANDROID_BUILD_TOOLS_VERSION:-35.0.0}"
for f in "$jar" "$tools/aapt2" "$tools/d8" "$tools/zipalign" "$tools/apksigner" "$font"; do
    [[ -f "$f" ]] || { echo "Missing input: $f" >&2; exit 1; }
done
tmp="$(mktemp -d "$out/.tv-replay.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{assets,classes,dex,test}
cp -- "$font" "$tmp/fixture-font.ttf"
python3 "$d/make-fixture.py" "$tmp/assets" "$tmp/fixture-font.ttf"
mv -- "$tmp/assets/numbered-1440p60.hevc" "$tmp/"
sha="$(sha256sum "$tmp/numbered-1440p60.hevc" | cut -d ' ' -f1)"
java_source="$repo/android/app/src/main/java/dev/mistream/tv"
javac --release 17 -encoding UTF-8 -d "$tmp/test" \
    "$d"/src/dev/mistream/tv/{ReplayClip,ReplayPacer}.java "$d"/test/dev/mistream/tv/ReplayCheck.java
java -cp "$tmp/test" dev.mistream.tv.ReplayCheck "$tmp/assets/numbered.mtr" "$sha"
"$tools/aapt2" compile --dir "$d/res" -o "$tmp/res.zip"
"$tools/aapt2" link -I "$jar" --manifest "$d/AndroidManifest.xml" --min-sdk-version 29 \
    --target-sdk-version 35 -A "$tmp/assets" -o "$tmp/resources.apk" "$tmp/res.zip"
javac --release 17 -encoding UTF-8 -cp "$jar" -d "$tmp/classes" \
    "$d"/src/dev/mistream/tv/*.java "$java_source"/{VideoDecoder,DecoderCounters,VideoAssembler,VideoProgress,Wire}.java
jar cf "$tmp/classes.jar" -C "$tmp/classes" .
"$tools/d8" --min-api 29 --lib "$jar" --output "$tmp/dex" "$tmp/classes.jar"
cp -- "$tmp/resources.apk" "$tmp/unaligned.apk"
zip -q -j "$tmp/unaligned.apk" "$tmp/dex/classes.dex"
"$tools/zipalign" -f 4 "$tmp/unaligned.apk" "$tmp/aligned.apk"
# Ephemeral independent QA signer: future signatures will not match this installation.
export MI_REPLAY_KEY_PASS
MI_REPLAY_KEY_PASS="$(openssl rand -hex 24)"
keytool -genkeypair -noprompt -keystore "$tmp/replay.p12" -storepass:env MI_REPLAY_KEY_PASS \
    -alias local-replay -keyalg RSA -validity 3650 -dname "CN=Mi Streaming local replay test"
"$tools/apksigner" sign --ks "$tmp/replay.p12" --ks-pass env:MI_REPLAY_KEY_PASS \
    --out "$tmp/mi-streaming-tv-replay.apk" "$tmp/aligned.apk"
"$tools/apksigner" verify --min-sdk-version 29 "$tmp/mi-streaming-tv-replay.apk"
"$tools/aapt2" dump badging "$tmp/mi-streaming-tv-replay.apk" | grep -F "package: name='dev.mistream.tv.replay'"
[[ -z "$("$tools/aapt2" dump permissions "$tmp/mi-streaming-tv-replay.apk" | sed '1d')" ]]
mv -- "$tmp/mi-streaming-tv-replay.apk" "$tmp/numbered-1440p60.hevc" "$out/"
echo "APK and exact LAN comparison sample: $out"
