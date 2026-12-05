#!/usr/bin/env python3
"""Linux loopback A/B for the opt-in single-process startup. No user devices or credentials.

Usage: python3 scripts/check-encoder-startup.py target/debug/mi-stream-host
Requires FFmpeg with libx265 and ffprobe. The shim replays the same synthetic NUT clip in both
arms, simulating startup delay before exec. It does not model a GPU or Wi-Fi.
"""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time

spec = importlib.util.spec_from_file_location("smoke_stream", Path(__file__).with_name("smoke-stream.py"))
wire = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = wire
spec.loader.exec_module(wire)
TOKEN = "synthetic-loopback-test-only"
WIDTH, HEIGHT, FPS = 1280, 720, 60
FRAMES = 12

SHIM = r"""
import json, os, sys, time
args = sys.argv[1:]
probe = "-frames:v" in args
nvenc = "hevc_nvenc" in args
mode = os.environ["SHIM_MODE"]
with open(os.environ["SHIM_LOG"], "a") as log:
    log.write(f'{os.getpid()} {"probe" if probe else "live"} {"nvenc" if nvenc else "amf"}\n')
if (mode in ("fallback", "cancel", "timeout")) and nvenc:
    if mode == "fallback":
        # Exercise malformed first NUT data while the child remains alive.
        os.write(1, b"this is not a valid NUT stream identifier")
    time.sleep(10)
    sys.exit(1)
time.sleep(float(os.environ["SHIM_DELAY"]))
path = os.environ["SHIM_NUT"]
with open(path + ".packets") as file:
    ends = json.load(file)
with open(path, "rb") as file:
    previous = 0
    for index, end in enumerate(ends[:3] if probe else ends):
        sys.stdout.buffer.write(file.read(end - previous))
        sys.stdout.buffer.flush()
        previous = end
        if not probe or index < 2:
            # Real-time replay without FFmpeg CLI -re's demux startup burst.
            time.sleep(1 / 60)
if not probe:
    time.sleep(3)  # allow the client to stop without triggering unexpected EOF
"""


def generate(ffmpeg, ffprobe, path, large):
    source = f"testsrc2=size={WIDTH}x{HEIGHT}:rate={FPS}"
    if large:
        source += ",noise=alls=95:allf=t+u:all_seed=123:enable='eq(n,0)'"
    subprocess.run([
        ffmpeg, "-v", "error", "-f", "lavfi", "-i", source,
        "-frames:v", "65", "-an", "-c:v", "libx265", "-preset", "ultrafast",
        "-tune", "zerolatency", "-x265-params",
        "pools=none:frame-threads=1:aud=1:repeat-headers=1:keyint=30:scenecut=0:log-level=error",
        "-crf", "31" if large else "25", "-flush_packets", "1", "-write_index", "0",
        "-f", "nut", str(path),
    ], check=True, timeout=30)
    packets = json.loads(subprocess.check_output([
        ffprobe, "-v", "quiet", "-show_entries", "packet=pos,size", "-of", "json", str(path),
    ], timeout=5))["packets"]
    ends = [int(p["pos"]) + int(p["size"]) for p in packets]
    assert len(ends) == 65 and sorted(set(ends)) == ends
    path.with_suffix(".nut.packets").write_text(json.dumps(ends))



def wait_until(predicate, timeout=3):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := predicate():
            return value
        time.sleep(0.005)
    raise AssertionError("Timed out waiting for fixture")


def dial(port, host):
    assert host.poll() is None, "Host quit before listening"
    try:
        return socket.create_connection(("127.0.0.1", port), timeout=0.25)
    except ConnectionRefusedError:
        return None


def run(host_path, ffmpeg, shim, clip, tmp, *, reuse, delay=0, mode="normal", pace=80, strict=True):
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    launches = tmp / "launches.log"
    launches.write_text("")
    log = tmp / "host.log"
    cmd = [str(host_path), "--ffmpeg", str(shim), "--bind", "127.0.0.1",
           "--port", str(port), "--token", TOKEN, "--test-pattern",
           "--pace-mbps", str(pace), "serve"]
    if reuse:
        cmd.append("--reuse-encoder-on-start")
    env = dict(os.environ, MI_STREAM_STATE_DIR=str(tmp / "state"),
               SHIM_LOG=str(launches), SHIM_NUT=str(clip),
               SHIM_MODE=mode, SHIM_DELAY=str(delay))
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp, log.open("w") as out:
        udp.bind(("127.0.0.1", 0))
        udp.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 512 * 1024)
        host = subprocess.Popen(cmd, env=env, stdout=out, stderr=out)
        try:
            with wait_until(lambda: dial(port, host)) as control, control.makefile("rb") as reader:
                control.settimeout(6)
                udp.settimeout(2)
                request = dict(type="start", token=TOKEN if mode != "unauth" else "incorrect",
                               udp_port=udp.getsockname()[1], width=WIDTH, height=HEIGHT,
                               fps=FPS, bitrate_mbps=30, audio=mode == "audio")
                before = time.monotonic()
                control.sendall(json.dumps(request).encode() + b"\n")
                if mode == "cancel":
                    wait_until(lambda: launches.read_text().strip())
                    before = time.monotonic()
                    host.send_signal(signal.SIGINT)
                reply = reader.readline()
                if mode == "cancel":
                    # Both normal startup and reuse end cleanly on an intentional Stop/SIGINT.
                    assert not reply, f"Startup cancellation unexpectedly replied: {reply!r}"
                    response = None
                else:
                    response = json.loads(reply)
                if mode in {"cancel", "unauth", "audio"}:
                    if mode != "cancel":
                        assert response["type"] == "error", response
                    stats = {"error_ms": (time.monotonic() - before) * 1000}
                    udp.settimeout(0.1)
                    try:
                        raise AssertionError(f"Unexpected UDP data: {len(udp.recv(1200))} bytes")
                    except TimeoutError:
                        pass
                else:
                    assert response["type"] == "started" and response["audio"] is False, response
                    started_ms = (time.monotonic() - before) * 1000
                    reassembler = wire.Reassembler(int(response["session_id"], 16))
                    frames = []
                    deadline = time.monotonic() + 3
                    first_gap = None
                    while len(frames) < FRAMES and time.monotonic() < deadline:
                        packet = wire.parse_packet(udp.recv(1200))
                        now = time.monotonic()
                        frame = reassembler.push(packet, now)
                        if not frame:
                            continue
                        assert frame.kind == 1
                        if frame.frame_id != len(frames):
                            first_gap = int(frame.frame_id)
                            break
                        if not frames:
                            assert frame.keyframe and {32, 33, 34, 35} <= wire.nal_types(frame.data)
                            first_ms = (now - before) * 1000
                        frames.append(frame)
                    assert frames, "Startup lost the initial keyframe"
                    if strict:
                        assert len(frames) == FRAMES and not reassembler.expired, first_gap
                    control.sendall(b'{"type":"stop"}\n')
                    assert not reader.readline(), "Host did not close after Stop"
                    # Verify exact decoded-frame checksums, separately from wire timing.
                    decoded = subprocess.run(
                        [ffmpeg, "-v", "error", "-xerror", "-threads", "1", "-f", "hevc", "-i", "pipe:0",
                         "-f", "framemd5", "pipe:1"],
                        input=b"".join(f.data for f in frames), capture_output=True, check=True, timeout=10,
                    )
                    hashes = tuple(line.rsplit(b",", 1)[-1] for line in decoded.stdout.splitlines()
                                   if line and not line.startswith(b"#"))
                    assert len(hashes) == len(frames) and (len(hashes) == 1 or len(set(hashes)) > 1), decoded.stderr
                    stats = dict(started_ms=started_ms, first_ms=first_ms, first_bytes=len(frames[0].data),
                                 wire_ms=reassembler.max_keyframe_assembly_seconds * 1000,
                                 hashes=hashes, first_gap=first_gap)
        except Exception:
            print(log.read_text()[-3000:], file=sys.stderr)
            raise
        finally:
            if host.poll() is None and mode != "cancel":
                host.send_signal(signal.SIGINT)
            try:
                host.wait(timeout=5)
            except subprocess.TimeoutExpired:
                host.kill()
                host.wait()
                raise
    entries = [line.split() for line in launches.read_text().splitlines()]
    assert all(not Path(f"/proc/{pid}").exists() for pid, *_ in entries), entries
    stats["launches"] = tuple((shape, vendor) for _, shape, vendor in entries)
    return stats


def describe(rows):
    keys = ("started_ms", "first_ms", "wire_ms")
    medians = ", ".join(f"{key}={statistics.median(r[key] for r in rows):.1f}" for key in keys)
    gaps = [r["first_gap"] for r in rows if r["first_gap"] is not None]
    return f"{medians}, first_bytes={rows[0]['first_bytes']}, gaps={gaps}, launches={rows[0]['launches']}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    assert args.repeats > 0
    assert sys.platform.startswith("linux")
    ffmpeg = shutil.which("ffmpeg")
    ffprobe = shutil.which("ffprobe")
    assert ffmpeg and ffprobe
    host = args.host.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="mi-start-check-") as scratch:
        tmp = Path(scratch)
        shim = tmp / "ffmpeg"
        shim.write_text(f"#!{sys.executable}\n" + SHIM)
        shim.chmod(0o700)
        for large, delay, pace, strict in [
            (False, 0, 80, True), (False, .18, 80, True),
            (True, .18, 100, True), (True, .18, 80, False),
        ]:
            clip = tmp / "input.nut"
            clip.unlink(missing_ok=True)
            generate(ffmpeg, ffprobe, clip, large)
            normal, fast = [], []
            for repeat in range(args.repeats):
                for reuse in [False, True][::(-1 if repeat % 2 else 1)]:
                    (fast if reuse else normal).append(
                        run(host, ffmpeg, shim, clip, tmp, reuse=reuse, delay=delay, pace=pace, strict=strict)
                    )
            for base, candidate in zip(normal, fast):
                assert base["launches"] == (("probe", "nvenc"), ("live", "nvenc"))
                assert candidate["launches"] == (("live", "nvenc"),)
                count = min(len(base["hashes"]), len(candidate["hashes"]))
                assert base["hashes"][:count] == candidate["hashes"][:count]
                if large:
                    assert 460_000 <= candidate["first_bytes"] <= 560_000, candidate["first_bytes"]
            print(f"large={large}, per-child delay={delay * 1000:.0f}ms, pace={pace}Mbps, n={args.repeats}")
            print("  ordinary: ", describe(normal))
            print("  reuse:    ", describe(fast))
        for mode in ("fallback", "timeout", "cancel", "unauth", "audio"):
            stats = run(host, ffmpeg, shim, clip, tmp, reuse=True, mode=mode, pace=100)
            expected = {
                "fallback": (("live", "nvenc"), ("live", "amf")),
                "timeout": (("live", "nvenc"), ("live", "amf")),
                "cancel": (("live", "nvenc"),),
                "unauth": (),
                "audio": (("probe", "nvenc"), ("live", "nvenc")),
            }[mode]
            if mode == "audio":
                # Linux WASAPI returns immediately; the second child can be
                # killed before the shim writes its own process-entry record.
                assert stats["launches"] in (expected[:1], expected), stats["launches"]
            else:
                assert stats["launches"] == expected, stats["launches"]
            if mode == "cancel":
                assert stats["error_ms"] < 250, stats
            if mode == "timeout":
                assert 1900 < stats["started_ms"] < 3500, stats
            print(f"{mode}: {stats['launches']}, outcome={stats.get('error_ms', stats.get('first_ms')):.1f}ms")


if __name__ == "__main__":
    main()
