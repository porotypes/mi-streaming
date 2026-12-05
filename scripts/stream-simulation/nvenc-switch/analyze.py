#!/usr/bin/env python3
"""Validate probe AUs, decode against the same NV12 input, and report switch costs."""
import argparse
import csv
import hashlib
import json
import math
from pathlib import Path
import re
import statistics
import subprocess
import tempfile

COUNT, STEP, FPS = 240, 107, 60
WIDTH, HEIGHT = 2560, 1440
HIGH, LOW = 30_000_000, 15_000_000
ARMS = ("steady", "rate-only", "forced")
# Regions in probe.cpp's deterministic fixture. For a custom fixture they are
# just these coordinates, not a claim that the image contains a HUD.
CROPS = {"top_bars": "2560:170:0:0", "moving_texture": "1400:820:440:300"}
SWITCH_WINDOW = slice(STEP, STEP + FPS // 2)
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


def parse_psnr(path, field):
    samples = []
    for line in path.read_text().splitlines():
        match = re.search(rf"^n:(\d+) .*?\b{field}:(\S+)", line)
        if not match or int(match[1]) != len(samples) + 1:
            raise ValueError(f"{path.name}: unexpected PSNR frame number or missing {field}")
        value = float(match[2])
        if math.isnan(value) or value < 0:
            raise ValueError(f"{path.name}: invalid {field} for frame {len(samples)}")
        samples.append(value)
    if len(samples) != COUNT:
        raise ValueError(f"{path.name}: decoder compared {len(samples)} frames, not {COUNT}")
    return samples


def psnr(input_path, encoded):
    names = ("full", *CROPS)
    graph = []
    for input_index, side in enumerate(("d", "r")):
        labels = "".join(f"[{side}{i}]" for i in range(len(names)))
        graph.append(f"[{input_index}:v]format=yuv420p,setpts=N/({FPS}*TB),split={len(names)}{labels}")
    graph.append("[d0][r0]psnr=stats_file=full.log:shortest=1[full]")
    for i, (name, crop) in enumerate(CROPS.items(), start=1):
        graph += [f"[d{i}]crop={crop}[dc{i}]", f"[r{i}]crop={crop}[rc{i}]",
                  f"[dc{i}][rc{i}]psnr=stats_file={name}.log:shortest=1[{name}]"]
    maps = [word for name in names for word in ("-map", f"[{name}]")]
    # Only fixed, relative stats names go into the filter graph; even paths
    # with quotes, spaces, non-ASCII or drive letters stay in separate argv.
    with tempfile.TemporaryDirectory(prefix="mi-psnr-") as work:
        subprocess.run(
            ["ffmpeg", "-v", "error", "-xerror", "-err_detect", "explode", "-r", str(FPS),
             "-i", str(encoded.resolve()), "-f", "rawvideo", "-framerate", str(FPS), "-pixel_format", "nv12",
             "-video_size", f"{WIDTH}x{HEIGHT}", "-i", str(input_path.resolve()), "-filter_complex", ";".join(graph),
             *maps, "-f", "null", "-"],
            cwd=work, check=True)
        return {name: parse_psnr(Path(work) / (name + ".log"), "psnr_y" if name in CROPS else "psnr_avg")
                for name in names}


def validate_fixture(source, folder):
    claim = folder / "fixture-sha256.txt"
    if not claim.exists():
        if (folder / "build.txt").exists():
            raise ValueError("Portable result is missing fixture-sha256.txt")
        # Older/manual fixtures do not provide independent identity metadata.
        return None
    expected = claim.read_text(encoding="ascii").strip().lower()
    if not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise ValueError("Invalid fixture-sha256.txt")
    sha = hashlib.sha256()
    with source.open("rb") as fd:
        for chunk in iter(lambda: fd.read(1 << 20), b""):
            sha.update(chunk)
    if sha.hexdigest() != expected:
        raise ValueError("Reference fixture SHA-256 differs from the recorded fixture; refusing PSNR")
    return expected


def pooled_psnr(window):
    # Invert frame PSNR (rounded by FFmpeg) to relative MSE, then average
    # error before converting back to dB. Not an average of the frame dBs.
    relative_mse = statistics.mean(10 ** (-value / 10) for value in window)
    return score_value(-10 * math.log10(relative_mse) if relative_mse else math.inf)


def region_metrics(scores):
    window = scores[SWITCH_WINDOW]
    worst_frame = min(range(STEP, STEP + len(window)), key=scores.__getitem__)
    return {
        "switch_psnr_y_db": score_value(scores[STEP]),
        "worst_first_30_psnr_y_db": score_value(scores[worst_frame]),
        "worst_first_30_frame": worst_frame,
        "pooled_first_30_psnr_y_db_approx": pooled_psnr(window),
    }


def paired_region_metrics(rate, forced):
    # If both are lossless at this point, a zero delta is more useful than NaN.
    changes = [0.0 if r == f else r - f for r, f in zip(rate[SWITCH_WINDOW], forced[SWITCH_WINDOW])]
    worst = min(range(len(changes)), key=changes.__getitem__)
    return {
        "switch_delta_psnr_y_db": score_value(changes[0]),
        "min_delta_first_30_psnr_y_db": score_value(changes[worst]),
        "min_delta_first_30_frame": STEP + worst,
    }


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
        "first_30_after_switch_pooled_psnr_db_approx": pooled_psnr(scores[SWITCH_WINDOW]),
    }


def score_value(value):
    return round(value, 3) if math.isfinite(value) else ("inf" if value > 0 else "-inf")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path, help="same NV12 fixture supplied to probe")
    p.add_argument("output", type=Path, help="probe's output directory")
    args = p.parse_args()
    if args.source.stat().st_size != COUNT * WIDTH * HEIGHT * 3 // 2:
        p.error("source must contain exactly 240 raw 1440p NV12 frames")
    try:
        digest = validate_fixture(args.source, args.output)
        traces = {arm: read_trace(args.output, arm) for arm in ARMS}
        measurements = {arm: psnr(args.source, args.output / (arm + ".hevc")) for arm in ARMS}
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        p.error(str(error))
    report = {}
    for arm, scores in measurements.items():
        rows = traces[arm]
        summary = metric(rows, scores["full"])
        summary["luma_regions"] = {name: region_metrics(scores[name]) for name in CROPS}
        report[arm] = {"summary": summary, "frames": [
            {**row, "psnr_db": score_value(scores["full"][i]),
             "luma_psnr_db": {name: score_value(scores[name][i]) for name in CROPS}}
            for i, row in enumerate(rows)
        ]}
    report["analysis"] = {
        "verified_fixture_sha256": digest,
        "region_crops_w_h_x_y": CROPS,
        "rate_only_minus_forced": {name: paired_region_metrics(measurements["rate-only"][name],
                                                               measurements["forced"][name]) for name in CROPS},
    }
    print(json.dumps(report, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
