"""Measure source-paint QPC -> complete local HEVC/NUT packet arrival.

This diagnostic owns a temporary fullscreen source and FFmpeg subprocesses. It
does not start a streaming host/TV or change the desktop refresh rate. It is not
an end-to-end/panel latency measurement. The stdout observation includes capture,
conversion, encoder and pipe/reader scheduling, not just GPU encoding time.
"""
import argparse
import bisect
import csv
import ctypes
import importlib.util
import json
import os
import pathlib
import subprocess
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
NO_WINDOW = 0x08000000
BELOW_NORMAL = 0x00004000
BOUNDARY_SOURCE = r'''
use std::{env, fs::File, io::{BufReader, Read}};
use stream_protocol::NutAccessUnitParser;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut parser = NutAccessUnitParser::new();
    let mut input = BufReader::new(File::open(env::args().nth(1).ok_or("input missing")?)?);
    let mut buffer = [0u8; 65536];
    let mut offset = 0u64;
    let mut index = 0u64;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 { break; }
        for byte in &buffer[..n] {
            offset += 1;
            for frame in parser.push(std::slice::from_ref(byte))? {
                println!("{},{},{},{}", index, offset, frame.data.len(), frame.keyframe);
                index += 1;
            }
        }
    }
    parser.finish()?;
    Ok(())
}
'''


def check_qpc():
    frequency = ctypes.c_longlong()
    value = ctypes.c_longlong()
    ctypes.windll.kernel32.QueryPerformanceFrequency(ctypes.byref(frequency))
    ctypes.windll.kernel32.QueryPerformanceCounter(ctypes.byref(value))
    before = value.value * 1_000_000 // frequency.value
    observed = time.perf_counter_ns() // 1000
    ctypes.windll.kernel32.QueryPerformanceCounter(ctypes.byref(value))
    after = value.value * 1_000_000 // frequency.value
    if not before <= observed <= after:
        raise RuntimeError("Python perf_counter clock does not match the source's raw QPC epoch")
    return {"frequency": frequency.value, "before_us": before,
            "python_us": observed, "after_us": after}


def build_boundary_helper(output):
    folder = output / "boundary-helper"
    folder.mkdir()
    source = folder / "boundaries.rs"
    source.write_text(BOUNDARY_SOURCE, encoding="utf-8")
    library = folder / "libstream_protocol.rlib"
    exe = folder / "boundaries.exe"
    # Reuse the production parser without changing or duplicating its logic.
    # Only this tiny dependency-free library is compiled; no Cargo registry access.
    subprocess.run(["rustc", "--edition=2024", "--crate-type=rlib", "--crate-name",
                    "stream_protocol", "-O", str(ROOT / "crates/stream-protocol/src/lib.rs"),
                    "-o", str(library)], check=True, creationflags=NO_WINDOW)
    subprocess.run(["rustc", "--edition=2024", "-O", str(source), "--extern",
                    "stream_protocol=" + str(library), "-o", str(exe)],
                   check=True, creationflags=NO_WINDOW)
    return exe


def nvenc_args(group, frames, monitor, adapter, nvenc_gpu, ffmpeg):
    # Keep settings identical for both runs. This GPU candidate is not used by
    # the shipping host: FFmpeg 9 does not set explicit matrix/range in the blit.
    source = (f"ddagrab=output_idx={monitor}:framerate=60:draw_mouse=1:"
              "output_fmt=bgra:dup_frames=1,")
    if group == "nvenc-d3d11":
        source += "scale_d3d11=w=2560:h=1440:format=nv12"
    else:
        source += ("hwdownload,format=bgra,scale=2560:1440:flags=bilinear:"
                   "in_range=full:out_range=tv:out_color_matrix=bt709,format=nv12")
    args = [str(ffmpeg), "-hide_banner", "-loglevel", "warning", "-nostdin",
            "-filter_threads", "2", "-filter_complex_threads", "2", "-threads", "2",
            "-init_hw_device", f"d3d11va=cap:{adapter}", "-filter_hw_device", "cap",
            "-filter_complex", source, "-an", "-c:v", "hevc_nvenc"]
    # FFmpeg encodes D3D11 input on the device owning the texture. -gpu is a
    # selector for the CPU input path, not a cross-adapter copy request.
    if group != "nvenc-d3d11":
        args += ["-gpu", str(nvenc_gpu)]
    vbv_frames = 1 if group == "nvenc-cpu-vbv1" else 2
    return args + ["-preset", "p4", "-tune", "ull", "-rc-lookahead", "0",
            "-zerolatency", "1", "-delay", "0", "-multipass", "disabled",
            "-forced-idr", "1", "-strict_gop", "1", "-flags:v", "-global_header",
            "-profile:v", "main", "-rc", "cbr", "-b:v", "30000000",
            "-maxrate", "30000000", "-bufsize", str(30_000_000 // 60 * vbv_frames), "-g", "30", "-bf", "0",
            "-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709",
            "-color_trc", "bt709", "-aud", "1", "-flush_packets", "1",
            "-write_index", "0", "-frames:v", str(frames), "-f", "nut", "pipe:1"]


def encoder_args(group, frames, monitor, adapter, nvenc_gpu, ffmpeg):
    if group.startswith("nvenc-"):
        return nvenc_args(group, frames, monitor, adapter, nvenc_gpu, ffmpeg)
    source = (f"vsrc_amf=monitor_index={monitor}:framerate=60:capture_mode=keep_framerate,"
              "vpp_amf=w=2560:h=1440:format=nv12:color_profile=bt709:in_color_range=full:"
              "out_color_range=studio:in_primaries=bt709:out_primaries=bt709:"
              "in_trc=iec61966-2-1:out_trc=bt709")
    flags = "-global_header" if group == "baseline" else "-global_header+low_delay"
    args = [str(ffmpeg), "-hide_banner", "-loglevel", "warning",
            "-nostdin", "-filter_threads", "2", "-filter_complex_threads", "2", "-threads", "2",
            "-init_hw_device", f"d3d11va=cap:{adapter}", "-init_hw_device", "amf=amf@cap",
            "-filter_hw_device", "amf", "-f", "lavfi", "-i", source,
            "-an", "-c:v", "hevc_amf", "-usage", "ultralowlatency", "-quality", "balanced",
            "-max_au_size", "2000000", "-enforce_hrd", "1", "-async_depth", "1",
            "-preanalysis", "0", "-preencode", "0", "-header_insertion_mode", "gop",
            "-gops_per_idr", "1", "-bufsize", "3000000", "-flags:v", flags,
            "-profile:v", "main", "-rc", "cbr", "-b:v", "30000000", "-maxrate", "30000000",
            "-g", "30", "-bf", "0", "-color_range", "tv", "-colorspace", "bt709",
            "-color_primaries", "bt709", "-color_trc", "bt709", "-aud", "1",
            "-flush_packets", "1", "-write_index", "0", "-frames:v", str(frames)]
    if group == "low-delay-latency":
        args += ["-latency", "1"]
    return args + ["-f", "nut", "pipe:1"]


def capture(group, output, seconds, monitor, adapter, nvenc_gpu, ffmpeg):
    args = encoder_args(group, round(seconds * 60), monitor, adapter, nvenc_gpu, ffmpeg)
    (output / (group + "-command.json")).write_text(json.dumps(args, indent=2), encoding="utf-8")
    chunks, payload = [], []
    total = 0
    with (output / (group + ".stderr.log")).open("wb") as stderr:
        started = time.perf_counter_ns() // 1000
        proc = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=stderr, stdin=subprocess.DEVNULL,
                                bufsize=0, creationflags=NO_WINDOW | BELOW_NORMAL)
        watchdog = threading.Timer(max(30, seconds * 3), proc.kill)
        watchdog.start()
        try:
            while True:
                read_start = time.perf_counter_ns() // 1000
                data = proc.stdout.read(65536)
                read_end = time.perf_counter_ns() // 1000
                if not data:
                    break
                total += len(data)
                # Time is captured before allocation/file writing for the chunk.
                chunks.append({"end_offset": total, "read_start_qpc_us": read_start,
                               "read_end_qpc_us": read_end})
                payload.append(data)
            returncode = proc.wait(timeout=5)
        finally:
            watchdog.cancel()
            if proc.poll() is None:
                proc.kill()
            proc.wait()
        if returncode:
            raise RuntimeError(f"{group}: FFmpeg exit {returncode}; see stderr log")
    nut = output / (group + ".nut")
    with nut.open("wb") as stream:
        for data in payload:
            stream.write(data)
    if not chunks:
        raise RuntimeError(f"{group}: FFmpeg produced no encoded data; see stderr log")
    metadata = {"group": group, "process_start_qpc_us": started,
                "last_read_qpc_us": chunks[-1]["read_end_qpc_us"], "bytes": total, "chunks": chunks}
    (output / (group + "-chunks.json")).write_text(json.dumps(metadata), encoding="utf-8")
    return metadata


def distribution(values):
    import numpy as np

    if not values:
        return None
    return {"count": len(values), "min_ms": float(min(values)),
            "p50_ms": float(np.percentile(values, 50)), "p90_ms": float(np.percentile(values, 90)),
            "p95_ms": float(np.percentile(values, 95)), "p99_ms": float(np.percentile(values, 99)),
            "max_ms": float(max(values)), "mean_ms": float(np.mean(values))}


def fresh_cadence(rows, start_us, end_us):
    """Conservative observed cadence: unverifiable AUs never count as fresh."""
    if end_us <= start_us:
        return None
    previous = None
    fresh = []
    verified = total = duplicates = 0
    for row in rows:
        received = row["receive_qpc_us"]
        if received > end_us:
            break
        in_window = received >= start_us
        total += in_window
        source = row.get("source_frame")
        if source is None:
            continue
        if in_window:
            verified += 1
            if source != previous:
                fresh.append(received)
            else:
                duplicates += 1
        previous = source
    interval_us = end_us - start_us
    boundaries = [start_us, *fresh, end_us]
    gaps_ms = [(b - a) / 1000 for a, b in zip(boundaries, boundaries[1:])]
    return {"seconds": interval_us / 1e6, "access_units_per_second": total * 1e6 / interval_us,
            "verified_access_units": verified, "access_units": total,
            "distinct_source_ids": len(fresh), "duplicate_source_access_units": duplicates,
            "verified_fresh_ids_per_second": len(fresh) * 1e6 / interval_us,
            "longest_without_verified_fresh_id_ms": max(gaps_ms)}


def au_sizes(rows, start_us):
    def stats(sizes):
        values = sorted(sizes)
        if not values:
            return None
        return {"count": len(values), "p95_bytes": values[(95 * len(values) + 99) // 100 - 1],
                "p99_bytes": values[(99 * len(values) + 99) // 100 - 1], "max_bytes": values[-1]}

    return {"startup_idr_bytes": rows[0]["packet_bytes"] if rows[0]["keyframe"] else None,
            "steady_idr": stats(r["packet_bytes"] for r in rows
                                if r["keyframe"] and r["receive_qpc_us"] >= start_us),
            "steady_non_idr": stats(r["packet_bytes"] for r in rows
                                    if not r["keyframe"] and r["receive_qpc_us"] >= start_us)}


def write_sender_trace(rows, output):
    epoch = rows[0]["receive_qpc_us"]
    with output.open("w", encoding="utf-8", newline="\n") as stream:
        for row in rows:
            print(row["receive_qpc_us"] - epoch, row["packet_bytes"], int(row["keyframe"]),
                  sep=",", file=stream)


def sender_replay(trace):
    env = dict(os.environ, MI_STREAM_SENDER_TRACE=str(trace))
    result = subprocess.run(["cargo", "test", "--locked", "-p", "mi-stream-host",
                             "video_queue::tests::replay_recorded_sender_trace",
                             "--", "--ignored", "--exact", "--nocapture"],
                            cwd=ROOT, env=env, check=True, capture_output=True, text=True,
                            timeout=180, creationflags=platform_flags())
    prefix = "SENDER_REPLAY_JSON="
    records = [line[len(prefix):] for line in result.stdout.splitlines() if line.startswith(prefix)]
    if len(records) != 1:
        raise RuntimeError("sender replay did not produce one result")
    return json.loads(records[0])


def analyze(group, output, helper, known, decoder):
    import cv2

    cv2.setNumThreads(2)
    metadata = json.loads((output / (group + "-chunks.json")).read_text())
    chunks = metadata["chunks"]
    chunk_ends = [chunk["end_offset"] for chunk in chunks]
    nut = output / (group + ".nut")
    result = subprocess.run([str(helper), str(nut)], check=True, capture_output=True, text=True,
                            creationflags=NO_WINDOW)
    (output / (group + "-boundaries.csv")).write_text("index,end_offset,bytes,key\n" + result.stdout,
                                                        encoding="utf-8")
    boundaries = [line.split(",") for line in result.stdout.splitlines()]
    if not boundaries:
        raise RuntimeError(f"{group}: no complete NUT access units")
    cap = cv2.VideoCapture(str(nut))
    if not cap.isOpened():
        raise RuntimeError("OpenCV cannot decode captured NUT")
    rows = []
    try:
        for index, end_offset, size, key in boundaries:
            ok, frame = cap.read()
            if not ok:
                raise RuntimeError("decoded HEVC frame count is shorter than NUT access-unit count")
            chunk_index = bisect.bisect_left(chunk_ends, int(end_offset))
            received = chunks[chunk_index]["read_end_qpc_us"]
            row = {"frame": int(index), "packet_end_offset": int(end_offset), "packet_bytes": int(size),
                   "keyframe": key == "true", "receive_qpc_us": received, "chunk_index": chunk_index}
            try:
                found = decoder.decode(frame, known)
                codes = found["accepted_codes"]
                if len(codes) != 1:
                    raise ValueError("no unique CRC/source-verified timestamp")
                code = codes[0]
                if not any(y < .56 for y in code["scan_rows"]) or not any(y > .56 for y in code["scan_rows"]):
                    raise ValueError("both complementary barcode rows must verify")
                stamp = code["source_qpc_us"]
                age_ms = (received - stamp) / 1000
                if age_ms < 0:
                    raise ValueError("negative paint-to-read age")
                row.update(source_qpc_us=stamp, source_frame=code["source_frame"], age_ms=age_ms)
            except ValueError as error:
                row["rejected"] = str(error)
            rows.append(row)
        if cap.read()[0]:
            raise RuntimeError("decoded HEVC frame count exceeds NUT access-unit count")
    finally:
        cap.release()
    valid = [row for row in rows if "age_ms" in row]
    source_order = [row["source_qpc_us"] for row in valid]
    regressions = sum(b < a for a, b in zip(source_order, source_order[1:]))
    if regressions:
        raise RuntimeError("decoded source timestamps regressed; frame-order mapping is unsafe")
    # Discard the first second after first packet, not the time spent launching FFmpeg.
    steady_start_us = rows[0]["receive_qpc_us"] + 1_000_000
    steady = [row for row in valid if row["receive_qpc_us"] >= steady_start_us]
    elapsed_us = rows[-1]["receive_qpc_us"] - rows[0]["receive_qpc_us"]
    arrival_fps = (len(rows) - 1) * 1_000_000 / elapsed_us if elapsed_us > 0 else None
    report = {"group": group, "complete_access_units": len(rows), "verified_frames": len(valid),
              "observed_access_units_per_second": arrival_fps,
              "rejected_frames": len(rows) - len(valid), "source_timestamp_regressions": regressions,
              "consecutive_repeated_source_frames": sum(b == a for a, b in zip(source_order, source_order[1:])),
              "access_unit_sizes": au_sizes(rows, steady_start_us),
              "steady_fresh_cadence": fresh_cadence(rows, steady_start_us, rows[-1]["receive_qpc_us"]),
              "all_frames": distribution([r["age_ms"] for r in valid]),
              "steady_after_first_second": distribution([r["age_ms"] for r in steady]), "frames": rows}
    write_sender_trace(rows, output / (group + "-sender.csv"))
    (output / (group + "-ages.json")).write_text(json.dumps(report, indent=2), encoding="utf-8")
    return {key: value for key, value in report.items() if key != "frames"}


SWATCHES = {
    "black": (0, 0, 0), "white": (255, 255, 255), "red": (255, 0, 0),
    "green": (0, 255, 0), "blue": (0, 0, 255), "cyan": (0, 255, 255),
    "magenta": (255, 0, 255), "yellow": (255, 255, 0),
}


def limited_709(rgb):
    r, g, b = (v / 255 for v in rgb)
    y = .2126 * r + .7152 * g + .0722 * b
    return [round(16 + 219 * y), round(128 + 112 * (b - y) / (1 - .0722)),
            round(128 + 112 * (r - y) / (1 - .2126))]


def assess_swatches(raw, width, height, tolerance=5):
    """Check actual decoded YUV bytes, not the encoder's color metadata tags."""
    pixels = width * height
    if min(width, height) < 32 or width % 2 or height % 2 or len(raw) != pixels * 3 // 2:
        raise ValueError("expected one even-sized planar 8-bit YUV420 frame")
    rows = {}
    for i, (name, rgb) in enumerate(SWATCHES.items()):
        cx, cy = round(width * (.15 + .1 * i)), round(height * .20)
        values = []
        for stride, x, y, offset in [(width, cx, cy, 0), (width // 2, cx // 2, cy // 2, pixels),
                                     (width // 2, cx // 2, cy // 2, pixels * 5 // 4)]:
            block = sorted(raw[offset + (y + dy) * stride + x + dx]
                           for dy in range(-2, 3) for dx in range(-2, 3))
            values.append(block[len(block) // 2])
        target = limited_709(rgb)
        rows[name] = {"observed_yuv": values, "expected_yuv": target,
                      "max_abs_error": max(abs(a - b) for a, b in zip(values, target))}
    peak = max(row["max_abs_error"] for row in rows.values())
    return {"passed": peak <= tolerance, "max_abs_error": peak, "tolerance_codes": tolerance,
            "samples": rows}


def platform_flags():
    return NO_WINDOW if os.name == "nt" else 0


def swatch_report(ffmpeg, nut, width=2560, height=1440):
    result = subprocess.run([str(ffmpeg), "-hide_banner", "-loglevel", "error", "-nostdin",
                             "-threads", "2", "-i", str(nut), "-frames:v", "1", "-pix_fmt", "+",
                             "-f", "rawvideo", "pipe:1"],
                            check=True, capture_output=True, timeout=30, creationflags=platform_flags())
    return assess_swatches(result.stdout, width, height)


def vui_report(ffmpeg, ffprobe, nut, width=2560, height=1440):
    # Stream-copy the first random access point out of NUT. Probe Annex B so
    # container tags cannot override a wrong or missing HEVC SPS VUI.
    raw = subprocess.run([str(ffmpeg), "-hide_banner", "-loglevel", "error", "-nostdin",
                          "-i", str(nut), "-map", "0:v:0", "-c:v", "copy",
                          "-frames:v", "1", "-f", "hevc", "pipe:1"],
                         check=True, capture_output=True, timeout=30, creationflags=platform_flags())
    if not raw.stdout:
        raise RuntimeError("no HEVC access unit available for VUI check")
    expected = {"codec_name": "hevc", "profile": "Main", "width": width, "height": height,
                "pix_fmt": "yuv420p", "color_space": "bt709", "color_range": "tv",
                "color_primaries": "bt709", "color_transfer": "bt709"}
    observed = subprocess.run([str(ffprobe), "-v", "error", "-f", "hevc",
                               "-select_streams", "v:0", "-show_entries",
                               "stream=" + ",".join(expected), "-of", "json", "pipe:0"],
                              input=raw.stdout, check=True, capture_output=True, timeout=30,
                              creationflags=platform_flags())
    streams = json.loads(observed.stdout).get("streams", [])
    actual = streams[0] if len(streams) == 1 else {}
    mismatches = {key: {"expected": value, "observed": actual.get(key)}
                  for key, value in expected.items() if actual.get(key) != value}
    return {"passed": not mismatches, "observed": actual, "mismatches": mismatches}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=pathlib.Path)
    parser.add_argument("--seconds", type=float, default=10)
    parser.add_argument("--monitor", type=int, default=0, help="FFmpeg capture output index")
    parser.add_argument("--pattern-monitor", type=int,
                        help="WinForms screen index for the pattern; defaults to --monitor")
    parser.add_argument("--adapter", type=int, default=0, help="DXGI capture adapter index")
    parser.add_argument("--nvenc-gpu", type=int, default=0,
                        help="NVIDIA GPU index for CPU input; must identify the same GPU as --adapter")
    parser.add_argument("--ffmpeg", type=pathlib.Path, default=ROOT / "tools/ffmpeg/bin/ffmpeg.exe")
    parser.add_argument("--ffprobe", type=pathlib.Path, help="Defaults to ffprobe beside the FFmpeg binary")
    parser.add_argument("--series", choices=["amf", "nvenc", "nvenc-vbv"], default="amf")
    parser.add_argument("--replay-sender", action="store_true",
                        help="Model zero-loss backpressure with production host queue and datagram sizing")
    parser.add_argument("--groups", nargs="+",
                        help="Override group order within selected series")
    defaults = {"amf": ["baseline", "low-delay", "low-delay-latency"],
                "nvenc": ["nvenc-cpu", "nvenc-d3d11"],
                "nvenc-vbv": ["nvenc-cpu", "nvenc-cpu-vbv1"]}
    args = parser.parse_args()
    if args.groups is None:
        args.groups = defaults[args.series]
    if set(args.groups) - set(defaults[args.series]):
        parser.error("groups for this series: " + ", ".join(defaults[args.series]))
    pattern_monitor = args.monitor if args.pattern_monitor is None else args.pattern_monitor
    if min(args.monitor, args.adapter, args.nvenc_gpu, pattern_monitor) < 0:
        parser.error("monitor and GPU indices must be nonnegative")
    if not args.ffmpeg.is_file():
        parser.error("FFmpeg binary not found: " + str(args.ffmpeg))
    ffprobe = args.ffprobe or args.ffmpeg.with_name("ffprobe" + args.ffmpeg.suffix)
    if args.series.startswith("nvenc") and not ffprobe.is_file():
        parser.error("FFprobe binary not found: " + str(ffprobe))
    if os.name != "nt" or not 2 <= args.seconds <= 60:
        parser.error("requires Windows and 2..60 seconds per group")
    if len(args.groups) != len(set(args.groups)):
        parser.error("groups must be unique so per-group artifacts are never overwritten")
    processes = subprocess.run(["tasklist.exe", "/FO", "CSV", "/NH"], capture_output=True,
                               text=True, check=True, timeout=10, creationflags=NO_WINDOW)
    conflicts = [row[0] for row in csv.reader(processes.stdout.splitlines())
                 if row and row[0].lower() in ("mi-stream-host.exe", "ffmpeg.exe")]
    if conflicts:
        parser.error("stop existing host/FFmpeg before exclusive capture: " + ", ".join(conflicts))
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    qpc = check_qpc()
    helper = build_boundary_helper(output)
    source_csv = output / "source.csv"
    stop = output / "source.stop"
    failures = {}
    with (output / "source.stdout.log").open("wb") as stdout, (output / "source.stderr.log").open("wb") as stderr:
        source = subprocess.Popen(["powershell.exe", "-NoProfile", "-STA", "-File",
            str(ROOT / "scripts/latency-pattern.ps1"), "-Monitor", str(pattern_monitor), "-Seconds", "240",
            "-LogPath", str(source_csv), "-StopFile", str(stop)], stdout=stdout, stderr=stderr,
            creationflags=NO_WINDOW)
        try:
            deadline = time.monotonic() + 15
            while not source_csv.exists() or source_csv.stat().st_size < 300:
                if source.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("source stimulus did not become ready")
                time.sleep(.05)
            time.sleep(1)
            for group in args.groups:
                print("Capturing " + group, flush=True)
                try:
                    capture(group, output, args.seconds, args.monitor, args.adapter,
                            args.nvenc_gpu, args.ffmpeg.resolve())
                except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                    failures[group] = f"capture: {error}"
                time.sleep(.5)
        finally:
            stop.touch()
            try:
                source.wait(timeout=10)
            except subprocess.TimeoutExpired:
                source.kill()
                source.wait()
    spec = importlib.util.spec_from_file_location("latency_video", ROOT / "scripts/analyze-latency-video.py")
    decoder = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(decoder)
    known = decoder.source_log(source_csv)
    groups = []
    for group in args.groups:
        if group in failures:
            continue
        print("Analyzing " + group, flush=True)
        try:
            result = analyze(group, output, helper, known, decoder)
            groups.append(result)
            if not result["steady_after_first_second"]:
                failures[group] = "no verified steady-state timestamps; check the captured monitor"
            if args.series.startswith("nvenc"):
                swatches = swatch_report(args.ffmpeg, output / (group + ".nut"))
                result["limited_bt709_swatches"] = swatches
                vui = vui_report(args.ffmpeg, ffprobe, output / (group + ".nut"))
                result["hevc_vui"] = vui
                bad = []
                if not swatches["passed"]:
                    bad.append("decoded values failed the limited BT.709 color check")
                if not vui["passed"]:
                    bad.append("Annex B HEVC profile, geometry or SPS VUI did not match")
                if bad:
                    failures[group] = "; ".join(bad)
            if args.replay_sender:
                trace = output / (group + "-sender.csv")
                try:
                    result["sender_model"] = sender_replay(trace)
                except subprocess.CalledProcessError as error:
                    (output / (group + "-replay-errors.log")).write_text(
                        (error.stdout or "") + "\n" + (error.stderr or ""), encoding="utf-8")
                    raise RuntimeError(f"sender replay exit {error.returncode}; see replay log") from error
            print(json.dumps(result), flush=True)
        except (RuntimeError, ValueError, OSError, subprocess.SubprocessError) as error:
            failures[group] = f"analysis: {error}"
    notes = []
    if args.series.startswith("nvenc"):
        notes = ["Explicit BT.709 limited luma conversion is only guaranteed for the CPU reference. "
                 "Candidate stream tags are not proof of actual GPU matrix/range. The eight-patch check "
                 "detects common SDR mismatches on the first decoded frame; it is not a driver-wide guarantee.",
                 "Compare only if both paths used the same physical NVIDIA GPU and matching output/desktop mode.",
                 "HEVC VUI is checked after stream-copying the first AU out of NUT. This is separate from the raw decoded pixel check."]
    quality = "AMF balanced" if args.series == "amf" else "NVENC P4 ULL"
    report = {"scope": "source paint start -> complete NUT AU observed in FFmpeg stdout; no network, TV, panel or physical input",
              "configuration": f"2560x1440 60fps HEVC {quality} 30Mbps; desktop refresh unchanged",
              "capture_adapter": args.adapter, "monitor": args.monitor, "pattern_monitor": pattern_monitor,
              "nvenc_gpu_cpu_input": args.nvenc_gpu if args.series.startswith("nvenc") else None,
              "qpc_epoch_check": qpc,
              "measurement_notes": ["NUT frame ends identified offline by the production Rust parser, one input byte at a time",
                  "End offsets map to realtime chunk read-completion QPC; includes OS pipe/reader scheduling",
                  "No online frame decode, disk writes, or NUT parsing in capture reader",
                  "Every accepted source timestamp passes CRC, exact source CSV membership and both complementary stripes",
                  "No B frames: verified decoded frame order matches complete NUT packet order",
                  "Fresh-ID rate and max gap use the same steady arrival window, including leading/trailing time. Rejected barcode reads are not assumed to be fresh.",
                  "Sequential comparison, changing barcode time bits; not a controlled high-load game benchmark",
                  "Optional sender replay uses host AU byte counts and availability times with modeled drain. No real socket or radio."] + notes,
              "groups": groups, "failed_groups": failures}
    (output / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print("Report: " + str(output / "report.json"), flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
