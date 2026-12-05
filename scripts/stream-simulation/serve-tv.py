#!/usr/bin/env python3
"""Serve a known HEVC sample to the real TV client without capture or NVENC."""
import argparse
from collections import defaultdict
import hmac
import ipaddress
import json
import os
import math
from pathlib import Path
import secrets
import select
import socket
import struct
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WIDTH, HEIGHT, FPS = 2560, 1440, 60
MAX_LINE = 4096


def packetize(sample, build):
    binary = build / ("packetize.exe" if os.name == "nt" else "packetize")
    lib = build / "libstream_protocol.rlib"
    subprocess.run(["rustc", "--edition=2024", "-O", "--crate-type=lib",
                    "--crate-name=stream_protocol", ROOT / "crates/stream-protocol/src/lib.rs",
                    "-o", lib], check=True)
    subprocess.run(["rustc", "--edition=2024", "-O", "--extern", f"stream_protocol={lib}",
                    HERE / "Packetize.rs", "-o", binary], check=True)
    frames = defaultdict(list)
    with tempfile.TemporaryFile() as dump:
        subprocess.run([binary, sample, "baseline"], stdout=dump, check=True)
        dump.seek(0)
        while header := dump.read(2):
            if len(header) != 2:
                raise ValueError("truncated packet length")
            size, = struct.unpack(">H", header)
            packet = dump.read(size)
            if not 40 < size <= 1200 or len(packet) != size or packet[:6] != b"MST1\x01\x01":
                raise ValueError("invalid packetizer output")
            frame_id, = struct.unpack_from(">I", packet, 16)
            frames[frame_id].append(packet)
    if not frames or list(frames) != list(range(len(frames))) or not frames[0][0][7] & 1:
        raise ValueError("sample must start with a random-access frame")
    return list(frames.values())


class EndSession(Exception):
    pass


class Control:
    def __init__(self, connection):
        self.connection = connection
        self.buffer = bytearray()
        self.deadline = time.monotonic() + 10

    def send(self, **message):
        self.connection.sendall((json.dumps(message) + "\n").encode())

    def poll(self, until):
        messages = []
        now = time.monotonic()
        if now >= self.deadline:
            raise EndSession("control timeout")
        if select.select([self.connection], [], [], max(0, min(until, self.deadline) - now))[0]:
            data = self.connection.recv(MAX_LINE + 1)
            if not data:
                raise EndSession("client disconnected")
            self.buffer.extend(data)
            while (end := self.buffer.find(b"\n")) != -1:
                if end > MAX_LINE:
                    raise ValueError("oversized control message")
                msg = json.loads(self.buffer[:end])
                del self.buffer[:end + 1]
                if not isinstance(msg, dict):
                    raise ValueError("expected JSON object")
                messages.append(msg)
            if len(self.buffer) > MAX_LINE:
                raise ValueError("oversized control message")
        return messages

    def wait(self, until):
        while True:
            for msg in self.poll(until):
                if msg.get("type") == "ping":
                    self.deadline = time.monotonic() + 10
                    self.send(type="pong")
                elif msg.get("type") == "stop":
                    raise EndSession("client stopped")
                else:
                    raise ValueError("expected ping or stop")
            if time.monotonic() >= until:
                return


def serve(connection, peer, frames, token, pace_mbps):
    connection.settimeout(1)
    connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    control = Control(connection)
    try:
        while not (messages := control.poll(control.deadline)):
            pass
        request = messages[0]
        port = request.get("udp_port")
        presented = request.get("token")
        if (len(messages) != 1 or request.get("type") != "start" or not isinstance(presented, str)
                or not hmac.compare_digest(presented.encode(), token.encode())
                or type(port) is not int or not 1 <= port <= 65535):
            raise ValueError("invalid start, token or UDP port")
        if tuple(request.get(k) for k in ("width", "height", "fps")) != (WIDTH, HEIGHT, FPS):
            raise ValueError(f"select {WIDTH}x{HEIGHT} at {FPS} fps on the TV")
        session = secrets.token_bytes(8)
        wire_bytes = sum(len(p) for f in frames for p in f)
        duration = len(frames) / FPS
        media_mbps = wire_bytes * 8 / duration / 1e6
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            udp.settimeout(0.2)
            # Android ignores datagrams from any IP other than the TCP peer.
            udp.bind((connection.getsockname()[0], 0))
            udp.connect((peer[0], port))
            control.send(type="started", session_id=session.hex(), width=WIDTH, height=HEIGHT,
                         fps=FPS, bitrate_mbps=max(1, round(media_mbps)), audio=False,
                         audio_rate=48000, audio_channels=2)
            print(f"Sending {len(frames)} frames to {peer[0]}:{port} "
                  f"({duration:.1f} s, {media_mbps:.2f} Mbps UDP payload, cap {pace_mbps:g} Mbps)",
                  flush=True)
            # Give the already-initialized Android receiver time to start its UDP thread.
            start = time.monotonic() + 0.25
            next_packet = start
            tail = []
            finished = []
            try:
                for index, frame in enumerate(frames):
                    frame_due = start + index / FPS
                    next_packet = max(next_packet, frame_due)
                    for packet in frame:
                        control.wait(next_packet)
                        udp.send(packet[:8] + session + packet[16:])
                        # Keep sub-packet timer overshoot from accumulating, but discard
                        # old pacing credit after a stall; at most one packet is due now.
                        next_packet = max(time.monotonic(),
                                          next_packet + len(packet) * 8 / (pace_mbps * 1e6))
                    sent_at = time.monotonic()
                    finished.append(sent_at)
                    tail.append((sent_at - frame_due) * 1000)
                control.wait(max(start + duration, time.monotonic()) + 1)
            finally:
                if tail:
                    p95 = sorted(tail)[math.ceil(0.95 * len(tail)) - 1]
                    print(f"Sent {len(tail)}/{len(frames)} complete frames; "
                          f"scheduled frame start to last UDP send P95 {p95:.1f} ms, "
                          f"max {max(tail):.1f} ms; "
                          f"{sum(ms > 1000 / FPS for ms in tail)} exceeded one frame period",
                          flush=True)
                if len(finished) > 1:
                    gaps = sorted((b - a) * 1000 for a, b in zip(finished, finished[1:]))
                    p99 = gaps[math.ceil(0.99 * len(gaps)) - 1]
                    print(f"Host last-UDP-send gap P99 {p99:.1f} ms, "
                          f"max {gaps[-1]:.1f} ms; "
                          f"{sum(ms > 2000 / FPS for ms in gaps)} exceeded two periods",
                          flush=True)
    except EndSession as stop:
        print(stop, flush=True)
    except ValueError as error:
        control.send(type="error", message=str(error))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", type=ipaddress.IPv4Address,
                        default=ipaddress.IPv4Address("127.0.0.1"),
                        help="specific IPv4 interface on a trusted LAN (default loopback)")
    parser.add_argument("--port", type=int, default=47990)
    parser.add_argument("--seconds", type=int, default=20)
    parser.add_argument("--pace-mbps", type=float, default=80,
                        help="UDP pacing target; defaults to the production host's 80 Mbps")
    parser.add_argument("--sample", type=Path, help="optional 1440p60 Annex B HEVC with AUDs and no B frames")
    args = parser.parse_args()
    if (args.bind.is_unspecified or args.bind.is_multicast or not 1 <= args.port <= 65535
            or not 2 <= args.seconds <= 60 or not 1 <= args.pace_mbps <= 1000):
        parser.error("specify one IPv4 interface, port 1–65535, 2–60 seconds and pacing 1–1000 Mbps")
    with tempfile.TemporaryDirectory(prefix="mi-tv-") as directory:
        build = Path(directory)
        if args.sample is None:
            sample = build / "fixed.hevc"
            subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                            f"testsrc2=size={WIDTH}x{HEIGHT}:rate={FPS}", "-frames:v",
                            str(FPS * args.seconds), "-an", "-c:v", "libx265", "-preset",
                            "ultrafast", "-tune", "zerolatency", "-x265-params",
                            "log-level=error:pools=2:frame-threads=1:repeat-headers=1:aud=1:"
                            "keyint=30:min-keyint=30:scenecut=0:bframes=0", "-f", "hevc", sample],
                           check=True)
        else:
            sample = args.sample.resolve()
            if sample.stat().st_size > 512 * 1024 * 1024:
                parser.error("saved sample exceeds 512 MiB; trim to a short test clip")
            metadata = json.loads(subprocess.check_output([
                "ffprobe", "-v", "error", "-f", "hevc", "-select_streams", "v:0",
                "-count_frames", "-show_entries", "stream=width,height,has_b_frames,nb_read_frames", "-of", "json", sample],
                text=True))["streams"]
            if len(metadata) != 1 or tuple(metadata[0].get(k) for k in
                                          ("width", "height", "has_b_frames")) != (WIDTH, HEIGHT, 0):
                parser.error("saved sample must be 2560x1440 HEVC with no reordering")
        frames = packetize(sample, build)
        if args.sample is not None and str(len(frames)) != metadata[0].get("nb_read_frames"):
            parser.error("saved sample AU count differs from decoded frames; check AUDs and stream integrity")
        if not FPS * 2 <= len(frames) <= FPS * 60:
            parser.error("sample must contain 120–3600 access units")
        if args.sample is None and len(frames) != args.seconds * FPS:
            raise ValueError("generated sample frame count mismatch")
    token = secrets.token_hex(4)
    with socket.socket() as listener:
        listener.bind((str(args.bind), args.port))
        listener.listen(1)
        print(f"Ready for one TV: {args.bind}:{args.port} token={token}, {WIDTH}x{HEIGHT}, video only",
              flush=True)
        connection, peer = listener.accept()
        with connection:
            serve(connection, peer, frames, token, args.pace_mbps)


if __name__ == "__main__":
    main()
