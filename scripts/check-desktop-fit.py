#!/usr/bin/env python3
"""Validate the desktop-fit FFmpeg graph on synthetic BGRA. No GPU required.

Example: python scripts/check-desktop-fit.py /path/to/ffmpeg-9.0.2 --timing
Geometry uses pinned FFmpeg 9.0.2. ffmpeg from PATH with libx265 and ffprobe
add an independent software HEVC encode/decode check. Python stdlib only.
"""

import argparse
import math
import json
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile

COLORS = [b"\x00\x00\xff\xff", b"\x00\xff\x00\xff", b"\xff\x00\x00\xff", b"\xff\x00\xff\xff"]
BG = b"\x64\x64\x64\xff"
WHITE = b"\xff\xff\xff\xff"


def run(binary, args, *, frames=None):
    result = subprocess.run([binary, *args], input=frames, capture_output=True, timeout=60)
    if result.returncode:
        raise RuntimeError(result.stderr.decode(errors="replace")[-4000:])
    return result.stdout, result.stderr.decode(errors="replace")


def graph(w, h, fit):
    scale = f"scale={w}:{h}:flags=bilinear:in_range=full:out_range=tv:out_color_matrix=bt709"
    if not fit:
        return scale + ",format=nv12"
    return (scale + ":force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1"
            + f",format=nv12,pad={w}:{h}:trunc((ow-iw)/4)*2:trunc((oh-ih)/4)*2:black,format=nv12")


def picture(w, h):
    """Circle in the center and colored squares touching all four source corners."""
    output = bytearray()
    r = min(w, h) // 7
    marker = min(w, h) // 12
    for y in range(h):
        row = bytearray(BG * w)
        dy = abs(y - h // 2)
        if dy <= r:
            dx = math.isqrt(r * r - dy * dy)
            row[4 * (w // 2 - dx):4 * (w // 2 + dx + 1)] = WHITE * (2 * dx + 1)
        if y < marker or y >= h - marker:
            i = 0 if y < marker else 2
            row[:marker * 4] = COLORS[i] * marker
            row[-marker * 4:] = COLORS[i + 1] * marker
        output.extend(row)
    return bytes(output)


def convert(binary, source, sw, sh, w, h, fit):
    raw, log = run(binary, [
        "-hide_banner", "-nostats", "-loglevel", "verbose", "-filter_threads", "2",
        "-f", "rawvideo", "-pix_fmt", "bgra", "-video_size", f"{sw}x{sh}", "-framerate", "60", "-i", "pipe:0",
        "-vf", graph(w, h, fit) + ",showinfo", "-pix_fmt", "nv12", "-c:v", "rawvideo",
        "-threads", "1", "-frames:v", "1", "-f", "rawvideo", "pipe:1",
    ], frames=source)
    assert len(raw) == w * h * 3 // 2
    assert "auto_scale" not in log and "color_range:tv color_space:bt709" in log
    if fit:
        assert "sar:1/1" in next(line for line in log.splitlines() if "fmt:nv12" in line and "checksum:" in line)
    return raw


def circle_ratio(data, w, h):
    # Only our central white circle exceeds 220 in limited-range BT.709.
    min_x, min_y, max_x, max_y = w, h, 0, 0
    for y in range(h // 4, h - h // 4):
        line = data[y * w:(y + 1) * w]
        hits = [m.span() for m in re.finditer(rb"[\xdc-\xff]+", line)]
        if hits:
            min_x, min_y = min(min_x, hits[0][0]), min(min_y, y)
            max_x, max_y = max(max_x, hits[-1][1] - 1), max(max_y, y)
    assert min_x < max_x and min_y < max_y
    return (max_x - min_x + 1) / (max_y - min_y + 1)


def check_picture(data, sw, sh, w, h, rect, tolerance=0):
    x, y, iw, ih = rect
    luma = memoryview(data)[:w * h]
    uv = memoryview(data)[w * h:]
    assert x % 2 == y % 2 == iw % 2 == ih % 2 == 0
    # Lossy HEVC can ring around the picture/bar edge; raw graph tests
    # verify every bar sample exactly, including the edge.
    margin = 16 if tolerance else 0
    for plane, height, top, bottom, y_margin, black in [
        (luma, h, y, y + ih, margin, 16),
        (uv, h // 2, y // 2, (y + ih) // 2, margin // 2, 128),
    ]:
        for row in range(height):
            outside = row < top - y_margin or row >= bottom + y_margin
            spans = [(0, w)] if outside else [(0, max(0, x - margin)), (min(w, x + iw + margin), w)]
            for a, b in spans:
                pixels = plane[row * w + a:row * w + b]
                if pixels:
                    assert max(pixels) <= black + tolerance and min(pixels) >= black - tolerance
    # Sample within each scaled marker, not at a chroma interpolation boundary.
    a, b = min(sw, sh) // 30 * iw // sw, min(sw, sh) // 30 * ih // sh
    expected = [63, 173, 32, 78]  # BT.709 limited luma for red/green/blue/magenta
    for (px, py), target in zip([(x+a, y+b), (x+iw-1-a, y+b), (x+a, y+ih-1-b), (x+iw-1-a, y+ih-1-b)], expected):
        assert abs(luma[py * w + px] - target) <= max(2, tolerance), (px, py, luma[py * w + px])
    ratio = circle_ratio(data, w, h)
    assert abs(ratio - 1) < 0.02, ratio
    return ratio


def hevc_roundtrip(raw, w, h, scratch):
    # Encode independently; this function does not simulate NVENC.
    ffmpeg, ffprobe = shutil.which("ffmpeg"), shutil.which("ffprobe")
    assert ffmpeg and ffprobe, "Install FFmpeg/libx265 and ffprobe, or use --no-hevc"
    path = scratch / "fit.hevc"
    _, _ = run(ffmpeg, [
        "-y", "-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pixel_format", "nv12",
        "-video_size", f"{w}x{h}", "-framerate", "60", "-i", "pipe:0",
        "-vf", "setsar=1", "-c:v", "libx265",
        "-preset", "ultrafast", "-tune", "zerolatency", "-profile:v", "main", "-crf", "12",
        "-x265-params", "pools=none:frame-threads=1:log-level=error:aud=1:repeat-headers=1:colorprim=bt709:transfer=bt709:colormatrix=bt709:range=limited",
        "-color_range", "tv", "-colorspace", "bt709", "-color_trc", "bt709", "-color_primaries", "bt709",
        str(path),
    ], frames=raw)
    metadata, _ = run(ffprobe, ["-v", "error", "-show_streams", "-of", "json", str(path)])
    stream = json.loads(metadata)["streams"][0]
    assert (stream["codec_name"], stream["profile"], stream["width"], stream["height"]) == ("hevc", "Main", w, h)
    assert (stream["sample_aspect_ratio"], stream["color_range"], stream["color_space"]) == ("1:1", "tv", "bt709")
    assert (stream["color_transfer"], stream["color_primaries"], stream["r_frame_rate"]) == ("bt709", "bt709", "60/1")
    decoded, _ = run(ffmpeg, ["-v", "error", "-i", str(path), "-pix_fmt", "nv12", "-f", "rawvideo", "pipe:1"])
    assert len(decoded) == len(raw)
    return decoded, path.stat().st_size


def bench(binary, sw, sh, w, h, fit):
    filt = "bench=start," + graph(w, h, fit) + ",bench@stop=stop"
    _, log = run(binary, [
        "-hide_banner", "-nostats", "-v", "info", "-filter_threads", "2",
        "-f", "lavfi", "-i", f"testsrc2=s={sw}x{sh}:r=60,format=bgra",
        "-vf", filt, "-frames:v", "180", "-c:v", "wrapped_avframe", "-f", "null", "-",
    ])
    rows = [float(x) * 1000 for x in re.findall(r"\[bench@stop[^\]]*\] t:([\d.]+)", log)]
    assert len(rows) >= 180, log[-2000:]
    warm = sorted(rows[:180][30:])
    return warm[math.ceil(.95 * len(warm)) - 1]


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("pinned_ffmpeg")
    ap.add_argument("--timing", action="store_true")
    ap.add_argument("--no-hevc", action="store_true")
    args = ap.parse_args()
    binary = args.pinned_ffmpeg
    version, _ = run(binary, ["-version"])
    assert version.startswith(b"ffmpeg version 9.0.2"), version.splitlines()[0]
    with tempfile.TemporaryDirectory(prefix="mi-fit-") as tmp:
        for sw, sh, w, h, rect in [
            (3440, 1440, 2560, 1440, (0, 184, 2560, 1072)),
            (2560, 1600, 2560, 1440, (128, 0, 2304, 1440)),
            (2560, 1440, 2560, 1440, (0, 0, 2560, 1440)),
            # 21:9 to 1080p yields 806 rows, leaving an odd ideal origin (137).
            # Align to the previous even origin; the bars then differ by 2 pixels.
            (3440, 1444, 1920, 1080, (0, 136, 1920, 806)),
        ]:
            source = picture(sw, sh)
            regular = convert(binary, source, sw, sh, w, h, False)
            fitted = convert(binary, source, sw, sh, w, h, True)
            if sw * h == sh * w:
                assert regular == fitted, "native 16:9 changed"
            else:
                assert abs(circle_ratio(regular, w, h) - 1) > .07
            ratio = check_picture(fitted, sw, sh, w, h, rect)
            print(f"{sw}x{sh} -> {w}x{h} visible x,y,w,h={rect}, circle {circle_ratio(regular,w,h):.3f} -> {ratio:.3f}")
            if not args.no_hevc:
                # A default stretch may compensate with SAR metadata, which
                # Android Surface rendering doesn't use. Compare stored pixels.
                decoded, size = hevc_roundtrip(fitted, w, h, Path(tmp))
                check_picture(decoded, sw, sh, w, h, rect, tolerance=5)
                _, base_size = hevc_roundtrip(regular, w, h, Path(tmp))
                print(f"  software HEVC first picture bytes: {base_size} -> {size}")
            if args.timing:
                times = {False: [], True: []}
                for order in [(False, True), (True, False), (False, True)]:
                    for fit in order:
                        times[fit].append(bench(binary, sw, sh, w, h, fit))
                print(f"  scale/format/pad P95 ms (3 runs): {times[False]} -> {times[True]}; "
                      f"medians {statistics.median(times[False]):.2f} -> {statistics.median(times[True]):.2f}")


if __name__ == "__main__":
    main()
