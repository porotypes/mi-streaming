#!/usr/bin/env python3
"""Offline 1440p60 x265 study: prioritize selected text, not extra total bytes."""
import argparse
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess

WIDTH, HEIGHT, FPS = 2560, 1440, 60
ROI = (128, 128, 960, 512)
TEXT = (
    "SESSION STATUS 0123456789",
    "Build complete with no warnings",
    "Render queue frame 4938 ready",
    "width 2560 height 1440 refresh 60",
    "Low contrast text edge sample",
    "Input state follows display output",
)


def ffmpeg(*args, level="error"):
    p = subprocess.run(["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", level,
                        "-filter_threads", "2", "-filter_complex_threads", "2",
                        *map(str, args)], text=True, capture_output=True)
    if p.returncode:
        raise RuntimeError(p.stderr)
    return p.stderr


def fixture(folder, frames):
    for index, line in enumerate(TEXT):
        (folder / f"line{index}.txt").write_text(line, encoding="utf-8")
    # Moving, low-contrast fine print over a moving background. Relative paths
    # keep Windows drive letters and user-provided font paths out of filter syntax.
    filters = ["drawbox=x=128:y=128:w=960:h=512:color=0x151a22@0.70:t=fill"]
    for i in range(18):
        filters.append(f"drawtext=fontfile=font.ttf:textfile=line{i % len(TEXT)}.txt:"
                       f"fontcolor=white@{0.24 + (i % 4) * 0.11:.2f}:fontsize={15 + i % 4 * 2}:"
                       f"x={148 + (i % 3) * 40}:y={158 + i * 24}+mod(n\\,25)")
    ffmpeg("-f", "lavfi", "-i", f"testsrc2=size={WIDTH}x{HEIGHT}:rate={FPS}",
           "-vf", ",".join(filters), "-frames:v", frames, "-pix_fmt", "yuv420p",
           "-strict", "-1", "-f", "yuv4mpegpipe", "reference.y4m")


def encode(path, crf, roi):
    x, y, w, h = ROI
    filt = ["-vf", f"addroi=x={x}:y={y}:w={w}:h={h}:qoffset=-1/5"] if roi else []
    ffmpeg("-y", "-i", "reference.y4m", *filt, "-an", "-c:v", "libx265", "-preset", "ultrafast",
           "-tune", "zerolatency", "-crf", f"{crf:.3f}", "-x265-params",
           "log-level=error:pools=2:frame-threads=1:repeat-headers=1:aud=1:"
           "keyint=30:min-keyint=30:scenecut=0:bframes=0:aq-mode=2:aq-strength=1", "-f", "hevc", path)
    return Path(path).stat().st_size


def match_budget(target, crf):
    best = None
    lo, hi = crf - 4, min(51, crf + 8)
    for i in range(9):
        trial = crf if i == 0 else (lo + hi) / 2
        size = encode("trial.hevc", trial, True)
        if i == 0 and size == target and Path("trial.hevc").read_bytes() == Path("uniform.hevc").read_bytes():
            raise RuntimeError("ROI was a no-op at the same CRF; check x265 support and AQ strength")
        error = abs(size - target) / target
        if best is None or error < best[0]:
            Path("trial.hevc").replace("priority.hevc")
            best = (error, trial, size)
        if error <= 0.015:
            break
        if size > target:
            lo = trial
        else:
            hi = trial
    if best[0] > 0.03:
        raise RuntimeError(f"could not match encoded byte budget within 3%: {best}")
    Path("trial.hevc").unlink(missing_ok=True)
    return best


def nearest(values, quantile):
    return sorted(values)[math.ceil(len(values) * quantile) - 1]


def packet_stats(path, frames):
    data = subprocess.check_output(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_packets",
         "-show_entries", "packet=size,flags", "-of", "json", path], text=True)
    rows = json.loads(data)["packets"]
    assert len(rows) == frames, (path, len(rows), frames)
    sizes = [int(p["size"]) for p in rows]
    keys = [int(p["size"]) for p in rows if "K" in p["flags"]]
    assert len(keys) == (frames + 29) // 30, (path, len(keys))
    assert sum(sizes) == Path(path).stat().st_size
    return {"bytes": sum(sizes), "au_p95_bytes": nearest(sizes, .95), "au_max_bytes": max(sizes),
            "key_max_bytes": max(keys), "key_first_bytes": keys[0]}


def measure(path, frames):
    # Exact ROI and exact four non-overlapping rectangles outside it. A flat
    # baseline can otherwise hide the cost if the rest of the frame is ignored.
    x, y, w, h = ROI
    regions = [(x, y, w, h), (0, 0, WIDTH, y), (0, y, x, h),
               (x + w, y, WIDTH - x - w, h), (0, y + h, WIDTH, HEIGHT - y - h)]
    f = []
    for stream in range(2):
        f.append(f"[{stream}:v]settb=1/60,setpts=N,split=5" +
                 "".join(f"[s{stream}_{i}]" for i in range(5)))
    for i, (rx, ry, rw, rh) in enumerate(regions):
        for stream in range(2):
            f.append(f"[s{stream}_{i}]crop={rw}:{rh}:{rx}:{ry}[c{stream}_{i}]")
        f.append(f"[c0_{i}][c1_{i}]ssim=stats_file={path}-{i}.txt[o{i}]")
    ffmpeg("-threads", 2, "-i", path, "-i", "reference.y4m", "-filter_complex", ";".join(f),
           *(item for i in range(5) for item in ("-map", f"[o{i}]")),
           "-an", "-f", "null", "-")
    ys = []
    for i in range(5):
        report = Path(f"{path}-{i}.txt").read_text(encoding="ascii")
        scores = [float(v) for v in re.findall(r" Y:([0-9.]+)", report)]
        assert len(scores) == frames, (path, i, len(scores))
        ys.append(scores)
    areas = [rw * rh for _, _, rw, rh in regions]
    outside = [sum(ys[i][n] * areas[i] for i in range(1, 5)) / sum(areas[1:])
               for n in range(frames)]
    return {"inside_luma_ssim": sum(ys[0]) / frames,
            "inside_luma_ssim_p05": nearest(ys[0], .05),
            "outside_luma_ssim_area_weighted": sum(outside) / frames}


def edit_distance(a, b):
    row = list(range(len(b) + 1))
    for i, char in enumerate(a, 1):
        next_row = [i]
        for j, other in enumerate(b, 1):
            next_row.append(min(next_row[-1] + 1, row[j] + 1, row[j - 1] + (char != other)))
        row = next_row
    return row[-1]


def ocr(path, frames):
    x, y, w, h = ROI
    # Take five equally spaced frames, upscale both arms using the same filter.
    step = frames // 5
    ffmpeg("-threads", 2, "-i", path, "-vf",
           f"select=not(mod(n\\,{step})),crop={w}:{h}:{x}:{y},scale=2*iw:2*ih:flags=lanczos",
           "-frames:v", 5, "-fps_mode", "passthrough", f"{path}-ocr-%02d.png")
    expected = "".join(TEXT[i % len(TEXT)] for i in range(18))
    normalize = lambda text: re.sub(r"[^A-Z0-9]", "", text.upper())
    expected = normalize(expected)
    errors = []
    for i in range(1, 6):
        file = f"{path}-ocr-{i:02d}.png"
        read = subprocess.check_output(["tesseract", file, "stdout", "-l", "eng", "--psm", "6"],
                                       text=True, stderr=subprocess.DEVNULL)
        errors.append(edit_distance(expected, normalize(read)) / len(expected))
    return {"ocr_samples": len(errors), "ocr_character_error_rate": sum(errors) / len(errors)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--font", required=True, type=Path, help="path to a monospace TTF")
    parser.add_argument("--output", required=True, type=Path, help="new output directory")
    parser.add_argument("--frames", type=int, default=90)
    parser.add_argument("--crf", type=int, default=38)
    parser.add_argument("--ocr", action="store_true", help="also run Tesseract eng on five text crops")
    args = parser.parse_args()
    if not args.font.is_file() or not 30 <= args.frames <= 180 or not 25 <= args.crf <= 46:
        parser.error("use an existing font, 30–180 frames and CRF 25–46")
    if args.ocr and not shutil.which("tesseract"):
        parser.error("--ocr requires Tesseract with English language data")
    font = args.font.resolve()
    args.output.mkdir(parents=True)
    os.chdir(args.output)
    shutil.copyfile(font, "font.ttf")
    fixture(Path("."), args.frames)
    target = encode("uniform.hevc", args.crf, False)
    _, crf, size = match_budget(target, args.crf)
    report = {"frames": args.frames, "fps": FPS, "pixel_dimensions": [WIDTH, HEIGHT],
              "roi_xywh": ROI, "priority_byte_delta_pct": (size / target - 1) * 100,
              "uniform_crf": args.crf, "priority_matched_crf": crf}
    for arm in ("uniform", "priority"):
        path = f"{arm}.hevc"
        report[arm] = packet_stats(path, args.frames) | measure(path, args.frames)
        if args.ocr:
            report[arm].update(ocr(path, args.frames))
    if args.ocr:
        report["reference_ocr"] = ocr("reference.y4m", args.frames)
    result = json.dumps(report, indent=2)
    Path("report.json").write_text(result + "\n", encoding="utf-8")
    print(result)


if __name__ == "__main__":
    main()
