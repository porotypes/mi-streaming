"""Measure source-paint QPC -> complete local AMF/NUT packet arrival.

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

import cv2
import numpy as np

cv2.setNumThreads(2)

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


def encoder_args(group, frames, monitor):
    source = (f"vsrc_amf=monitor_index={monitor}:framerate=60:capture_mode=keep_framerate,"
              "vpp_amf=w=2560:h=1440:format=nv12:color_profile=bt709:in_color_range=full:"
              "out_color_range=studio:in_primaries=bt709:out_primaries=bt709:"
              "in_trc=iec61966-2-1:out_trc=bt709")
    flags = "-global_header" if group == "baseline" else "-global_header+low_delay"
    args = [str(ROOT / "tools/ffmpeg/bin/ffmpeg.exe"), "-hide_banner", "-loglevel", "warning",
            "-nostdin", "-filter_threads", "2", "-filter_complex_threads", "2", "-threads", "2",
            "-init_hw_device", "d3d11va=cap:0", "-init_hw_device", "amf=amf@cap",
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


def capture(group, output, seconds, monitor):
    args = encoder_args(group, round(seconds * 60), monitor)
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
    metadata = {"group": group, "process_start_qpc_us": started,
                "last_read_qpc_us": chunks[-1]["read_end_qpc_us"], "bytes": total, "chunks": chunks}
    (output / (group + "-chunks.json")).write_text(json.dumps(metadata), encoding="utf-8")
    return metadata


def distribution(values):
    if not values:
        return None
    return {"count": len(values), "min_ms": float(min(values)),
            "p50_ms": float(np.percentile(values, 50)), "p90_ms": float(np.percentile(values, 90)),
            "p95_ms": float(np.percentile(values, 95)), "p99_ms": float(np.percentile(values, 99)),
            "max_ms": float(max(values)), "mean_ms": float(np.mean(values))}


def analyze(group, output, helper, known, decoder):
    metadata = json.loads((output / (group + "-chunks.json")).read_text())
    chunks = metadata["chunks"]
    chunk_ends = [chunk["end_offset"] for chunk in chunks]
    nut = output / (group + ".nut")
    result = subprocess.run([str(helper), str(nut)], check=True, capture_output=True, text=True,
                            creationflags=NO_WINDOW)
    (output / (group + "-boundaries.csv")).write_text("index,end_offset,bytes,key\n" + result.stdout,
                                                        encoding="utf-8")
    boundaries = [line.split(",") for line in result.stdout.splitlines()]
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
    steady = [row for row in valid if row["receive_qpc_us"] - rows[0]["receive_qpc_us"] >= 1_000_000]
    report = {"group": group, "complete_access_units": len(rows), "verified_frames": len(valid),
              "rejected_frames": len(rows) - len(valid), "source_timestamp_regressions": regressions,
              "consecutive_repeated_source_frames": sum(b == a for a, b in zip(source_order, source_order[1:])),
              "all_frames": distribution([r["age_ms"] for r in valid]),
              "steady_after_first_second": distribution([r["age_ms"] for r in steady]), "frames": rows}
    (output / (group + "-ages.json")).write_text(json.dumps(report, indent=2), encoding="utf-8")
    return {key: value for key, value in report.items() if key != "frames"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=pathlib.Path)
    parser.add_argument("--seconds", type=float, default=10)
    parser.add_argument("--monitor", type=int, default=0)
    parser.add_argument("--groups", nargs="+", choices=["baseline", "low-delay", "low-delay-latency"],
                        default=["baseline", "low-delay", "low-delay-latency"])
    args = parser.parse_args()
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
    with (output / "source.stdout.log").open("wb") as stdout, (output / "source.stderr.log").open("wb") as stderr:
        source = subprocess.Popen(["powershell.exe", "-NoProfile", "-STA", "-File",
            str(ROOT / "scripts/latency-pattern.ps1"), "-Monitor", str(args.monitor), "-Seconds", "240",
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
                capture(group, output, args.seconds, args.monitor)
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
        print("Analyzing " + group, flush=True)
        result = analyze(group, output, helper, known, decoder)
        print(json.dumps(result), flush=True)
        groups.append(result)
    report = {"scope": "source paint start -> complete NUT AU observed in FFmpeg stdout; no network, TV, panel or physical input",
              "configuration": "2560x1440 60fps HEVC AMF balanced 30Mbps; desktop refresh unchanged",
              "qpc_epoch_check": qpc,
              "measurement_notes": ["NUT frame ends identified offline by the production Rust parser, one input byte at a time",
                  "End offsets map to realtime chunk read-completion QPC; includes OS pipe/reader scheduling",
                  "No online frame decode, disk writes, or NUT parsing in capture reader",
                  "Every accepted source timestamp passes CRC, exact source CSV membership and both complementary stripes",
                  "No B frames: verified decoded frame order matches complete NUT packet order",
                  "Sequential comparison, changing barcode time bits; not a controlled high-load game benchmark"],
              "groups": groups}
    (output / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print("Report: " + str(output / "report.json"), flush=True)


if __name__ == "__main__":
    main()
