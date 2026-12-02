#!/usr/bin/env python3
"""Compare exact-repeat idle suppression and wall-clock keyframes at 1440p60."""
import argparse
import json
from pathlib import Path
import subprocess

# Thirty seconds still, then a 6x6 cursor marker on one source frame, then
# two seconds of continuous motion. The tiny cursor change must not be skipped.
SOURCE = (
    "testsrc2=s=2560x1440:r=60:d=0.017,trim=end_frame=1,loop=loop=1919:size=1:start=0,"
    "setpts=N/(60*TB),drawbox=x=82:y=90:w=6:h=6:c=white:t=fill:enable='gte(n,1801)'[still];"
    "testsrc2=s=2560x1440:r=60:d=2[m];[still][m]concat=n=2:v=1:a=0,settb=1/60,setpts=N"
)
# Only for this known trace. Validate it against the reference frame hashes below.
FILTER = "select='not(mod(n,30))+gte(n-prev_selected_n,15)+eq(n,1801)+gte(n,1920)'"


def command(*args):
    return subprocess.check_output(args, text=True)


def ffmpeg(*args):
    return command("ffmpeg", "-y", "-hide_banner", "-loglevel", "error",
                   "-filter_threads", "2", "-filter_complex_threads", "2",
                   "-f", "lavfi", "-i", SOURCE, *args)


def eligible(hashes):
    result = []
    last_idr = -30
    for frame, digest in enumerate(hashes):
        if (not result or frame - last_idr >= 30 or frame - result[-1] >= 15
                or digest != hashes[result[-1]]):
            result.append(frame)
            if frame - last_idr >= 30:
                last_idr = frame
    return result


def measure(arm, folder, expected):
    file = folder / (arm + ".nut")
    selection = [] if arm == "constant" else ["-vf", FILTER]
    keys = [] if arm == "idle-gop-only" else ["-force_key_frames", "expr:gte(t,n_forced*0.5)"]
    ffmpeg(*selection, "-fps_mode", "passthrough", "-c:v", "libx265", "-preset", "ultrafast",
           "-tune", "zerolatency", "-crf", "28", "-x265-params",
           "log-level=error:pools=2:frame-threads=1:repeat-headers=1:"
           "keyint=30:min-keyint=1:scenecut=0:bframes=0", *keys, "-f", "nut", file)
    packets = json.loads(command("ffprobe", "-v", "error", "-show_packets",
                                 "-show_entries", "packet=pts_time,size,flags",
                                 "-select_streams", "v:0", "-of", "json", file))["packets"]
    rows = [(round(float(p["pts_time"]) * 60), int(p["size"]), "K" in p["flags"]) for p in packets]
    assert [n for n, _, _ in rows] == expected, arm
    still = [r for r in rows if r[0] < 1800]
    ids = [n for n, _, key in rows if key]
    return {
        "idle_encoded": len(still),
        "idle_hevc_bytes": sum(b for _, b, _ in still),
        # MST1: 1160 B data payload, 40 B header and one 1200 B baseline parity.
        "idle_modeled_udp_bytes": sum(b + 40 * ((b + 1159) // 1160) + 1200 for _, b, _ in still),
        "idle_key_peak": max(b for _, b, key in still if key),
        "longest_key_gap_ms": max(b - a for a, b in zip(ids, ids[1:])) * 1000 / 60,
        "full_motion_encodes": sum(n >= 1920 for n, _, _ in rows),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new directory for three HEVC/NUT fixtures")
    output = parser.parse_args().output.resolve()
    output.mkdir(parents=True)
    hashes = [line.split(",")[-1].strip() for line in ffmpeg("-f", "framemd5", "-").splitlines()
              if not line.startswith("#")]
    assert len(hashes) == 2040, len(hashes)
    changes = [i for i, digest in enumerate(hashes) if not i or digest != hashes[i - 1]]
    assert changes == [0, 1801] + list(range(1920, 2040))
    chosen = eligible(hashes)
    assert set(changes).issubset(chosen)
    assert max(b - a for a, b in zip(chosen, chosen[1:])) == 15
    summary = {arm: measure(arm, output, list(range(len(hashes))) if arm == "constant" else chosen)
               for arm in ("constant", "idle", "idle-gop-only")}
    assert summary["constant"]["idle_encoded"] == 1800
    assert summary["idle"]["idle_encoded"] == 120
    assert summary["constant"]["longest_key_gap_ms"] == summary["idle"]["longest_key_gap_ms"] == 500
    assert summary["idle-gop-only"]["longest_key_gap_ms"] == 7500
    assert all(result["full_motion_encodes"] == 120 for result in summary.values())
    report = json.dumps(summary, indent=2)
    (output / "report.json").write_text(report + "\n", encoding="utf-8")
    print(report)


if __name__ == "__main__":
    main()
