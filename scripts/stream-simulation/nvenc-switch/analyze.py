#!/usr/bin/env python3
"""Validate probe AUs, decode against the same NV12 input, and report switch costs."""
import argparse
import csv
import json
from pathlib import Path
import re
import statistics
import subprocess

COUNT, STEP, FPS = 240, 107, 60
WIDTH, HEIGHT = 2560, 1440
HIGH, LOW = 30_000_000, 15_000_000
ARMS = ("steady", "rate-only", "forced")
START = re.compile(rb"\x00\x00(?:\x00)?\x01")


def nal_types(au):
    starts = [m.end() for m in START.finditer(au)]
    if not starts or any(i + 1 >= len(au) or au[i] & 0x80 or not au[i + 1] & 7 for i in starts):
        raise ValueError("Malformed HEVC start code or NAL header")
    types = [(au[i] >> 1) & 63 for i in starts]
    if types.count(35) != 1 or not any(t < 32 for t in types):
        raise ValueError("Expected exactly one AUD and a coded picture in each reported AU")
    return types


def read_trace(folder, arm):
    with (folder / (arm + ".csv")).open(newline="") as source:
        rows = [{k: int(v) for k, v in line.items()} for line in csv.DictReader(source)]
    if len(rows) != COUNT:
        raise ValueError(f"{arm}: expected {COUNT} CSV rows")
    with (folder / (arm + ".hevc")).open("rb") as bitstream:
        for i, row in enumerate(rows):
            switch = arm != "steady" and i == STEP
            target = LOW if arm != "steady" and i >= STEP else HIGH
            size = row["au_bytes"]
            if (row["frame"] != i or row["pts_us"] != i * 1_000_000 // FPS or row["target_bps"] != target
                    or not 0 < size <= WIDTH * HEIGHT * 3 or row["encode_us"] < 0
                    or (row["switch_us"] < 0 if switch else row["switch_us"] != -1)):
                raise ValueError(f"{arm} frame {i}: invalid CSV row")
            au = bitstream.read(size)
            if len(au) != size:
                raise ValueError(f"{arm} frame {i}: short AU")
            row["nal_types"] = nal_types(au)
        if bitstream.read(1):
            raise ValueError(f"{arm}: unaccounted bitstream bytes")
    if not {19, 20}.intersection(rows[0]["nal_types"]):
        raise ValueError(f"{arm}: stream does not start from IDR")
    if arm == "forced" and not {19, 20}.intersection(rows[STEP]["nal_types"]):
        raise ValueError(f"{arm}: forceIDR positive control failed at frame {STEP}")
    return rows


def psnr(input_path, encoded):
    cp = subprocess.run(
        ["ffmpeg", "-v", "error", "-xerror", "-err_detect", "explode", "-r", str(FPS),
         "-i", str(encoded), "-f", "rawvideo", "-framerate", str(FPS), "-pixel_format", "nv12",
         "-video_size", f"{WIDTH}x{HEIGHT}", "-i", str(input_path), "-filter_complex",
         f"[0:v]format=yuv420p,setpts=N/({FPS}*TB)[d];[1:v]format=yuv420p,setpts=N/({FPS}*TB)[r];"
         "[d][r]psnr=stats_file=-:shortest=1", "-f", "null", "-"],
        stdout=subprocess.PIPE, check=True, text=True)
    samples = []
    for line in cp.stdout.splitlines():
        match = re.search(r"^n:(\d+) .*?psnr_avg:(\S+)", line)
        if not match or int(match[1]) != len(samples) + 1:
            raise ValueError("Unexpected PSNR frame number")
        samples.append(float(match[2]))
    if len(samples) != COUNT:
        raise ValueError(f"Decoder compared {len(samples)} frames, not {COUNT}")
    return samples


def mean_mbps(rows):
    return round(sum(r["au_bytes"] for r in rows) * FPS * 8 / len(rows) / 1e6, 3)


def metric(rows, scores):
    peak = max(rows[STEP - 6:STEP + 30], key=lambda row: row["au_bytes"])
    # Fixed windows expose transient rate, not a declaration that the driver
    # reached its target: the source may compress below either rate.
    windows = [mean_mbps(rows[i:i+30]) for i in (STEP - 30, STEP, STEP + 30, STEP + 60, STEP + 90)]
    return {
        "idr_frames": [r["frame"] for r in rows if {19, 20}.intersection(r["nal_types"])],
        "irap_frames": [r["frame"] for r in rows if any(16 <= t <= 23 for t in r["nal_types"])],
        "switch_au_bytes": rows[STEP]["au_bytes"],
        "switch_nal_types": rows[STEP]["nal_types"],
        "switch_us": rows[STEP]["switch_us"],
        "near_switch_peak_au": {"frame": peak["frame"], "bytes": peak["au_bytes"]},
        "half_second_mbps": windows,
        "switch_psnr_db": score_value(scores[STEP]),
        "first_30_after_switch_mean_psnr_db": score_value(statistics.mean(scores[STEP:STEP+30])),
    }


def score_value(value):
    return round(value, 3) if value != float("inf") else "inf"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path, help="same NV12 fixture supplied to probe")
    p.add_argument("output", type=Path, help="probe's output directory")
    args = p.parse_args()
    if args.source.stat().st_size != COUNT * WIDTH * HEIGHT * 3 // 2:
        p.error("source must contain exactly 240 raw 1440p NV12 frames")
    arms = {}
    for arm in ARMS:
        rows = read_trace(args.output, arm)
        scores = psnr(args.source, args.output / (arm + ".hevc"))
        arms[arm] = {"summary": metric(rows, scores), "frames": [
            {**r, "psnr_db": score_value(s)} for r, s in zip(rows, scores)
        ]}
    print(json.dumps(arms, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
