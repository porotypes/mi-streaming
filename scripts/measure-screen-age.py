"""Bound source-paint -> Android compositor frame age; NOT panel/input latency.

Run latency-pattern.ps1 on the captured display first. The first 16 raw screencap
bytes are emitted after Android captures/locks the image and before pixel transfer.
Bracket that capture with the PC QPC just before adb starts and on header arrival.
The remaining pixels are gzip-compressed on the TV to reduce measurement traffic.
Requires Pillow, Windows, the bundled ADB and an already running TV stream.
"""
import argparse
import binascii
import ctypes
import json
import math
import pathlib
import re
import statistics
import struct
import subprocess
import time

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
MASK = (1 << 48) - 1


def qpc_us():
    ticks, freq = ctypes.c_longlong(), ctypes.c_longlong()
    if not ctypes.windll.kernel32.QueryPerformanceCounter(ctypes.byref(ticks)):
        raise OSError("QueryPerformanceCounter failed")
    if not ctypes.windll.kernel32.QueryPerformanceFrequency(ctypes.byref(freq)):
        raise OSError("QueryPerformanceFrequency failed")
    return ticks.value * 1_000_000 // freq.value


def decode_stamp(image):
    gray = image.convert("L")
    width, height = gray.size
    rows = []
    for y_fraction in (0.50, 0.63):
        bits = []
        for col in range(64):
            x = int(width * (0.10 + 0.80 * (col + 0.5) / 64))
            y = int(height * y_fraction)
            value = statistics.median(gray.crop((x - 2, y - 2, x + 3, y + 3)).getdata())
            if 70 < value < 185:
                raise ValueError("barcode cell has ambiguous luminance")
            bits.append(int(value >= 185))
        rows.append(bits)
    if any(a == b for a, b in zip(*rows)):
        raise ValueError("normal/inverse barcodes disagree (occlusion, tearing or wrong screen)")
    word = 0
    for bit in rows[0]:
        word = (word << 1) | bit
    stamp, checksum = word >> 16, word & 65535
    if binascii.crc_hqx(stamp.to_bytes(6, "big"), 65535) != checksum:
        raise ValueError("barcode CRC mismatch")
    return stamp


def expand_stamp(stamp, now):
    # Select the nearest 48-bit microsecond epoch (wrap period is about 8.9 years).
    base = now & ~MASK
    return min((base + stamp, base + stamp - MASK - 1, base + stamp + MASK + 1),
               key=lambda value: abs(now - value))


def capture(adb, serial):
    # dd copies only the raw header, before gzip starts processing pixel data.
    # Suppress dd diagnostics so exec-out remains a clean binary stream.
    command = "screencap | { dd bs=1 count=16 2>/dev/null; gzip -1; }"
    start = qpc_us()
    process = subprocess.Popen([str(adb), "-s", serial, "exec-out", command],
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
    try:
        # A watchdog also covers blocking header reads, unlike communicate(timeout).
        import threading
        timed_out = threading.Event()
        def expire():
            timed_out.set()
            process.kill()
        watchdog = threading.Timer(20, expire)
        watchdog.start()
        try:
            header = b""
            while len(header) < 16:
                part = process.stdout.read(16 - len(header))
                if not part:
                    break
                header += part
            header_received = qpc_us()
            compressed, error = process.communicate(timeout=20)
        finally:
            watchdog.cancel()
        if timed_out.is_set() or process.returncode or len(header) != 16:
            raise RuntimeError("ADB screencap failed: " + error.decode(errors="replace")[:200])
        width, height, pixel_format, dataspace = struct.unpack("<IIII", header)
        if not (1 <= width <= 8192 and 1 <= height <= 8192 and pixel_format in (1, 2)):
            raise ValueError(f"unsupported Android raw screenshot header: {(width, height, pixel_format, dataspace)}")
        # Bound decompression too; raw RGBA/RGBX has precisely four bytes per pixel.
        import zlib
        inflater = zlib.decompressobj(16 + zlib.MAX_WBITS)
        expected = width * height * 4
        pixels = inflater.decompress(compressed, expected + 1024)
        header_size = 16
        vendor_trailer = ""
        if len(pixels) > expected:
            trailer = pixels[expected:]
            # This TV's vendor graphics library writes these two diagnostics to
            # stdout after the raw pixels. Accept only the observed exact shape;
            # never silently truncate arbitrary extra image bytes.
            if re.fullmatch(rb"Init wrapper sys mutex successful\. Pid:\d+\r?\nopen mma dev failed\r?\n", trailer):
                vendor_trailer = trailer.decode("ascii").strip()
                pixels = pixels[:expected]
        # Some vendor Android 10 builds retain the older 12-byte raw header.
        # Then bytes 12..16 above are already the first pixel. The total length
        # disambiguates these two formats; the time bracket remains valid.
        if len(pixels) == expected - 4:
            pixels = header[12:16] + pixels
            header_size = 12
        if len(pixels) != expected or not inflater.eof or inflater.unused_data:
            raise ValueError(f"truncated/oversized screenshot payload: {len(pixels)} vs {expected}, eof={inflater.eof}")
        image = Image.frombytes("RGBA", (width, height), pixels)
        if pixel_format == 2:
            image.putalpha(255)
        stamp = expand_stamp(decode_stamp(image), header_received)
        if stamp > header_received or header_received - stamp > 10_000_000:
            raise ValueError("timestamp is future/stale or the test card is not being streamed")
        return image, {
            "source_paint_qpc_us": stamp,
            "request_start_qpc_us": start,
            "raw_header_received_qpc_us": header_received,
            "capture_bracket_ms": (header_received - start) / 1000,
            "age_lower_ms": max(0, start - stamp - 1) / 1000,
            "age_upper_ms": (header_received - stamp + 1) / 1000,
            "compressed_pixel_bytes": len(compressed),
            "screenshot_size": [width, height],
            "raw_header_size": header_size,
            "vendor_stdout_trailer": vendor_trailer,
        }
    finally:
        if process.poll() is None:
            process.kill()
        process.wait()
        process.stdout.close()
        process.stderr.close()


def percentile(values, fraction):
    values = sorted(values)
    return values[max(0, math.ceil(len(values) * fraction) - 1)]


def self_test():
    stamp = 0x123456789ABC
    word = (stamp << 16) | binascii.crc_hqx(stamp.to_bytes(6, "big"), 65535)
    from PIL import ImageDraw
    image = Image.new("RGB", (1920, 1080), "gray")
    draw = ImageDraw.Draw(image)
    for inverse, (lo, hi) in enumerate(((.45, .55), (.58, .68))):
        for col in range(64):
            bit = ((word >> (63 - col)) & 1) ^ inverse
            draw.rectangle((int(1920 * (.1 + .8 * col / 64)), int(1080 * lo),
                            int(1920 * (.1 + .8 * (col + 1) / 64)) - 1, int(1080 * hi)),
                           fill="white" if bit else "black")
    assert decode_stamp(image) == stamp
    assert expand_stamp(100, MASK + 200) == MASK + 101
    draw.rectangle((192, 486, 215, 594), fill="white")
    try:
        decode_stamp(image)
        raise AssertionError("corrupt complement accepted")
    except ValueError:
        pass
    print("Measurement barcode and wrap checks passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", default="192.168.31.183:5555")
    parser.add_argument("--adb", type=pathlib.Path, default=ROOT / "tools/adb/adb.exe")
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--pause", type=float, default=1.5)
    parser.add_argument("--output-dir", type=pathlib.Path, default=ROOT / "artifacts/screen-age")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    if not 1 <= args.samples <= 200 or args.pause < 0.5:
        parser.error("samples must be 1..200 and pause must be at least 0.5 seconds")
    args.output_dir.mkdir(parents=True, exist_ok=True)
    rows, failures = [], []
    for index in range(args.samples):
        try:
            image, row = capture(args.adb, args.serial)
            row["sample"] = index + 1
            image.save(args.output_dir / f"sample-{index + 1:03}.png")
            rows.append(row)
            print(f"{index + 1}: compositor frame age {row['age_lower_ms']:.1f}..{row['age_upper_ms']:.1f} ms "
                  f"(capture uncertainty {row['capture_bracket_ms']:.1f} ms)", flush=True)
        except Exception as error:
            failures.append({"sample": index + 1, "error": str(error)})
            print(f"{index + 1}: rejected: {error}", flush=True)
        if index + 1 < args.samples:
            time.sleep(args.pause)
    report = {
        "scope": "Source OnPaint timestamp to sampled Android compositor frame age, NOT first-presentation, physical panel or input-to-photon latency",
        "method": "PC QPC bracket: before adb launch through first 16 raw screenshot bytes; inverted 48-bit source QPC-us barcode with CRC16; pixel transfer excluded from bracket",
        "limitations": ["Includes sampled frame residence time and test-card drawing/DWM scheduling.",
                        "ADB screenshot capture can perturb the streaming workload.",
                        "Does not measure physical panel scanout/response, controller input, or audio.",
                        "Test-card workload is not a high-load game."],
        "valid_samples": len(rows), "rejected_samples": failures, "samples": rows,
    }
    if rows:
        for label, fraction in (("median", .5), ("p95", .95)):
            report[label + "_age_bounds_ms"] = [percentile([r[k] for r in rows], fraction)
                                                for k in ("age_lower_ms", "age_upper_ms")]
        report["median_capture_bracket_ms"] = statistics.median(r["capture_bracket_ms"] for r in rows)
    (args.output_dir / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k != "samples"}, indent=2))
    if len(rows) < args.samples * .8:
        raise SystemExit("fewer than 80% of samples were valid")


if __name__ == "__main__":
    main()
