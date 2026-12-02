#!/usr/bin/env python3
"""Exercise the real LAN control/UDP HEVC pipeline without an Android device.

Python 3.10+, no packages. Token is read from MI_STREAM_TOKEN, --token, or a
hidden prompt and is never included in reports. Example (PowerShell):

  python scripts/smoke-stream.py --host 127.0.0.1 --seconds 10 \
      --output artifacts/smoke.hevc --report artifacts/smoke.json --strict

The saved HEVC contains only ordered, decodable AUs. This measures arrival rate
and protocol integrity, not TV decode speed or glass-to-glass latency. Audio
packets may be absent when no application is playing on the captured endpoint.
"""

from __future__ import annotations

import argparse
from collections import OrderedDict, deque
from dataclasses import dataclass
import getpass
import json
import math
import os
from pathlib import Path
import re
import select
import socket
import struct
import sys
import time
import wave


HEADER = struct.Struct("!4sBBHQIHHQIHH")
PAYLOAD = 1160
MAX_FRAME = 4 * 1024 * 1024
MASK = (1 << 32) - 1
FRAME_TIMEOUT = 0.035
FRAME_MAX_AGE = 0.200


@dataclass(frozen=True)
class Packet:
    kind: int
    flags: int
    session: int
    frame_id: int
    index: int
    count: int
    pts: int
    size: int
    payload: bytes

    @property
    def keyframe(self):
        return bool(self.flags & 1)

    @property
    def parity(self):
        return bool(self.flags & 2)


def parse_packet(data: bytes) -> Packet:
    if not HEADER.size <= len(data) <= 1200:
        raise ValueError("datagram length out of bounds")
    magic, version, kind, flags, session, fid, idx, count, pts, size, length, reserved = HEADER.unpack_from(data)
    if magic != b"MST1" or version != 1 or kind not in (1, 2) or reserved:
        raise ValueError("invalid wire header")
    if flags & ~3 or (kind == 2 and flags):
        raise ValueError("invalid flags")
    if not 0 < size <= MAX_FRAME or (kind == 2 and size != 960):
        raise ValueError("invalid frame size")
    if count != math.ceil(size / PAYLOAD) or length != len(data) - HEADER.size:
        raise ValueError("invalid fragment count or length")
    if flags & 2:
        odd = bool(flags & 1) and count >= 2 and idx == count + 1
        if (idx != count and not odd) or length != PAYLOAD:
            raise ValueError("invalid parity fragment")
    elif idx >= count or length != min(PAYLOAD, size - idx * PAYLOAD):
        raise ValueError("invalid data fragment")
    return Packet(kind, flags, session, fid, idx, count, pts, size, data[HEADER.size:])


@dataclass
class Frame:
    kind: int
    frame_id: int
    pts: int
    keyframe: bool
    data: bytes


class Reassembler:
    def __init__(self, session):
        self.session = session
        self.pending = OrderedDict()
        self.delivered = deque(maxlen=128)
        self.recovered = 0
        self.expired = 0
        self.evicted = 0
        self.max_keyframe_assembly_seconds = 0
        self.max_assembly_seconds = 0

    def expire(self, now):
        for key, entry in list(self.pending.items()):
            if now - entry["last"] >= FRAME_TIMEOUT or now - entry["first"] >= FRAME_MAX_AGE:
                del self.pending[key]
                self.delivered.append(key)
                self.expired += 1

    def push(self, packet, now):
        if packet.session != self.session:
            raise ValueError("session ID mismatch")
        self.expire(now)
        key = packet.kind, packet.frame_id
        if key in self.delivered:
            return None
        if key not in self.pending:
            if len(self.pending) >= 8:
                discarded, _ = self.pending.popitem(last=False)
                self.delivered.append(discarded)
                self.evicted += 1
            self.pending[key] = {
                "first": now, "last": now, "packet": packet, "parts": {}, "parities": {}, "repaired": False,
            }
        entry = self.pending[key]
        first = entry["packet"]
        if (first.size, first.count, first.pts, first.keyframe) != (
            packet.size, packet.count, packet.pts, packet.keyframe
        ):
            raise ValueError("conflicting fragment metadata")
        if packet.parity:
            if packet.index not in entry["parities"]:
                entry["parities"][packet.index] = packet.payload
                entry["last"] = now
        elif packet.index not in entry["parts"]:
            entry["parts"][packet.index] = packet.payload
            entry["last"] = now
        parts = entry["parts"]
        if 0 < packet.count - len(parts) <= 2:
            for stripe in (1, 0):
                parity = entry["parities"].get(packet.count + stripe)
                if parity is None or (stripe == 0 and len(parts) + 1 != packet.count):
                    continue
                indices = range(stripe, packet.count, 2 if stripe else 1)
                missing_indices = [i for i in indices if i not in parts]
                if len(missing_indices) != 1:
                    continue
                missing = missing_indices[0]
                recovered = bytearray(parity)
                for i in indices:
                    if i == missing:
                        continue
                    for index, byte in enumerate(parts[i]):
                        recovered[index] ^= byte
                parts[missing] = bytes(recovered[: min(PAYLOAD, packet.size - missing * PAYLOAD)])
                entry["repaired"] = True
        if len(parts) != packet.count:
            return None
        if entry["repaired"]:
            self.recovered += 1
        data = b"".join(parts[i] for i in range(packet.count))
        self.max_assembly_seconds = max(self.max_assembly_seconds, now - entry["first"])
        if packet.keyframe:
            self.max_keyframe_assembly_seconds = max(self.max_keyframe_assembly_seconds, now - entry["first"])
        del self.pending[key]
        self.delivered.append(key)
        return Frame(packet.kind, packet.frame_id, packet.pts, packet.keyframe, data)


def nal_types(data):
    starts = list(re.finditer(b"\x00\x00(?:\x00)?\x01", data))
    types = set()
    for start in starts:
        offset = start.end()
        if offset + 2 > len(data) or data[offset] & 0x80 or not data[offset + 1] & 7:
            raise ValueError("invalid HEVC NAL header")
        types.add((data[offset] >> 1) & 63)
    if not types:
        raise ValueError("HEVC access unit has no Annex B NALs")
    return types


class VideoSink:
    def __init__(self, output):
        self.output = output
        self.ready = {}
        self.expected = 0
        self.needs_keyframe = True
        self.received = 0
        self.written = 0
        self.bytes = 0
        self.gaps = 0
        self.lost = 0
        self.dependent_dropped = 0
        self.late = 0
        self.keyframes = 0
        self.first = None
        self.last = None

    def push(self, frame, now):
        self.received += 1
        self.bytes += len(frame.data)
        if self.first is None:
            self.first = now
        self.last = now
        distance = (frame.frame_id - self.expected) & MASK
        if distance >= 1 << 31:
            self.late += 1
            return
        self.ready.setdefault(frame.frame_id, (frame, now))
        self.flush(now)

    def flush(self, now):
        while self.ready:
            if self.expected not in self.ready:
                nearest = min(self.ready, key=lambda fid: (fid - self.expected) & MASK)
                oldest = min(received for _, received in self.ready.values())
                if len(self.ready) < 8 and now - oldest < FRAME_TIMEOUT:
                    break
                self.gaps += 1
                self.lost += (nearest - self.expected) & MASK
                self.expected = nearest
                self.needs_keyframe = True
            frame, _ = self.ready.pop(self.expected)
            self.expected = (self.expected + 1) & MASK
            types = nal_types(frame.data)
            irap = any(16 <= kind <= 23 for kind in types)
            if frame.keyframe != irap:
                raise ValueError("HEVC random-access flag disagrees with IRAP NAL type")
            if frame.keyframe:
                if not {32, 33, 34}.issubset(types):
                    raise ValueError("HEVC keyframe lacks VPS/SPS/PPS")
                self.keyframes += 1
                self.needs_keyframe = False
            if self.needs_keyframe:
                self.dependent_dropped += 1
                continue
            if self.output:
                self.output.write(frame.data)
            self.written += 1


class JsonChannel:
    def __init__(self, sock):
        self.socket = sock
        self.buffer = bytearray()
        self.closed = False

    def send(self, value):
        self.socket.sendall(json.dumps(value, separators=(",", ":")).encode() + b"\n")

    def receive(self):
        data = self.socket.recv(4096)
        if not data:
            self.closed = True
            return []
        self.buffer.extend(data)
        messages = []
        while b"\n" in self.buffer:
            line, _, remainder = self.buffer.partition(b"\n")
            if len(line) > 4096:
                raise ValueError("control line exceeds protocol limit")
            self.buffer = bytearray(remainder)
            messages.append(json.loads(line))
        if len(self.buffer) > 4096:
            raise ValueError("control line exceeds protocol limit")
        return messages

    def wait(self, timeout=10):
        until = time.monotonic() + timeout
        while time.monotonic() < until:
            readable, _, _ = select.select([self.socket], [], [], max(0, until - time.monotonic()))
            if readable:
                for message in self.receive():
                    return message
                if self.closed:
                    raise RuntimeError("host closed control connection")
        raise TimeoutError("host did not respond to control request")


def connect(args):
    sock = socket.create_connection((args.host, args.port), timeout=5)
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    sock.settimeout(3)
    return JsonChannel(sock)


def expect_rejected(args, request, description):
    channel = connect(args)
    try:
        channel.send(request)
        response = channel.wait()
        if response.get("type") != "error":
            raise RuntimeError(f"{description} unexpectedly accepted")
        return response.get("message", "error")
    finally:
        channel.socket.close()


def run(args):
    token = args.token or os.environ.get("MI_STREAM_TOKEN") or getpass.getpass("PC pairing token: ")
    ip = socket.gethostbyname(args.host)
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    udp.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 * 1024 * 1024)
    udp.bind(("0.0.0.0", 0))
    udp.setblocking(False)
    request = {
        "type": "start", "token": token, "udp_port": udp.getsockname()[1],
        "width": args.width, "height": args.height, "fps": args.fps,
        "bitrate_mbps": args.bitrate, "audio": not args.no_audio,
    }
    report = {"host": args.host, "resolution": f"{args.width}x{args.height}", "requested_fps": args.fps}
    if not args.skip_control_checks:
        bad_request = dict(request, token=token + "x")
        report["invalid_token_rejected"] = bool(expect_rejected(args, bad_request, "invalid token"))
    channel = connect(args)
    output = None
    audio_output = None
    started_at = None
    try:
        channel.send(request)
        response = channel.wait()
        if response.get("type") != "started":
            raise RuntimeError(f"host rejected session: {response.get('message', 'invalid response')}")
        session = response.get("session_id", "")
        if not re.fullmatch("[0-9a-f]{16}", session):
            raise ValueError("invalid session ID in handshake")
        if not args.skip_control_checks:
            report["busy_client_rejected"] = bool(expect_rejected(args, request, "second client"))
        assembler = Reassembler(int(session, 16))
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            output = args.output.open("wb")
        if args.audio_output:
            args.audio_output.parent.mkdir(parents=True, exist_ok=True)
            audio_output = wave.open(str(args.audio_output), "wb")
            audio_output.setnchannels(2)
            audio_output.setsampwidth(2)
            audio_output.setframerate(48000)
        sink = VideoSink(output)
        started_at = time.monotonic()
        next_ping = started_at
        audio_frames = 0
        audio_gaps = 0
        audio_last = None
        udp_packets = 0
        udp_bytes = 0
        malformed = 0
        drop_candidate = 0
        simulated_drops = 0
        pongs = 0
        last_audio_pts = None
        max_video_frame_bytes = 0
        max_keyframe_bytes = 0
        keyframe_header_sizes = OrderedDict()
        while time.monotonic() - started_at < args.seconds:
            now = time.monotonic()
            if now >= next_ping:
                channel.send({"type": "ping"})
                next_ping = now + 2
            readable, _, _ = select.select([channel.socket, udp], [], [], 0.005)
            if channel.socket in readable:
                for message in channel.receive():
                    if message.get("type") == "error":
                        raise RuntimeError(f"host pipeline: {message.get('message', 'error')}")
                    if message.get("type") == "pong":
                        pongs += 1
                if channel.closed:
                    raise RuntimeError("host disconnected before test completed")
            if udp in readable:
                # Bound each drain so UDP cannot starve control heartbeats.
                for _ in range(256):
                    try:
                        data, peer = udp.recvfrom(65535)
                    except BlockingIOError:
                        break
                    if peer[0] != ip:
                        continue
                    udp_packets += 1
                    udp_bytes += len(data)
                    try:
                        packet = parse_packet(data)
                        if packet.kind == 1:
                            max_video_frame_bytes = max(max_video_frame_bytes, packet.size)
                            if packet.keyframe:
                                max_keyframe_bytes = max(max_keyframe_bytes, packet.size)
                                if len(keyframe_header_sizes) < 5:
                                    keyframe_header_sizes.setdefault(packet.frame_id, packet.size)
                        if packet.kind == 1 and not packet.parity and args.drop_every:
                            drop_candidate += 1
                            if drop_candidate % args.drop_every == 0:
                                simulated_drops += 1
                                continue
                        frame = assembler.push(packet, time.monotonic())
                    except ValueError:
                        malformed += 1
                        continue
                    if frame is None:
                        continue
                    if frame.kind == 1:
                        sink.push(frame, time.monotonic())
                    else:
                        audio_frames += 1
                        if audio_last is not None and frame.frame_id != (audio_last + 1) & MASK:
                            audio_gaps += 1
                        if last_audio_pts is not None and frame.pts <= last_audio_pts:
                            raise ValueError("audio PTS did not increase")
                        audio_last = frame.frame_id
                        last_audio_pts = frame.pts
                        if audio_output:
                            audio_output.writeframesraw(frame.data)
            now = time.monotonic()
            assembler.expire(now)
            sink.flush(now)
        elapsed = time.monotonic() - started_at
        sink.flush(time.monotonic() + FRAME_TIMEOUT)
        span = max((sink.last or 0) - (sink.first or 0), 0.001)
        report.update({
            "elapsed_seconds": round(elapsed, 3),
            "video_frames_received": sink.received,
            "video_frames_saved": sink.written,
            "video_arrival_fps": round(max(sink.received - 1, 0) / span, 2),
            "video_payload_mbps": round(sink.bytes * 8 / span / 1e6, 3),
            "keyframes_with_parameter_sets": sink.keyframes,
            "video_gap_events": sink.gaps,
            "video_frames_missing": sink.lost,
            "dependent_frames_discarded": sink.dependent_dropped,
            "late_video_frames": sink.late,
            "fec_recovered_frames": assembler.recovered,
            "max_video_frame_bytes": max_video_frame_bytes,
            "max_keyframe_bytes": max_keyframe_bytes,
            "first_keyframe_sizes_bytes": list(keyframe_header_sizes.values()),
            "max_keyframe_assembly_ms": round(assembler.max_keyframe_assembly_seconds * 1000, 3),
            "max_complete_frame_assembly_ms": round(assembler.max_assembly_seconds * 1000, 3),
            "expired_incomplete_frames": assembler.expired,
            "evicted_incomplete_frames": assembler.evicted,
            "simulated_packet_drops": simulated_drops,
            "audio_packets": audio_frames,
            "audio_gap_events": audio_gaps,
            "audio_state": "received" if audio_frames else "no packets (play audio on default PC endpoint to exercise loopback)",
            "udp_packets": udp_packets,
            "udp_mbps": round(udp_bytes * 8 / elapsed / 1e6, 3),
            "malformed_datagrams": malformed,
            "heartbeat_replies": pongs,
            "receive_buffer_bytes": udp.getsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF),
            "measurement_scope": "PC capture/encode + LAN arrival; TV decoding/display latency not measured",
        })
        if sink.received == 0 or sink.keyframes == 0 or sink.written == 0:
            raise RuntimeError("no complete decodable HEVC frames received")
        if malformed:
            raise RuntimeError(f"received {malformed} malformed/wrong-session datagrams")
        if args.strict and (report["video_arrival_fps"] < args.fps * 0.9 or sink.gaps):
            raise RuntimeError("strict check failed: arrival rate below 90% target or unrecovered video gap")
        report["ok"] = True
    except Exception as error:
        report["ok"] = False
        report["error"] = str(error)
    finally:
        try:
            channel.send({"type": "stop"})
            until = time.monotonic() + 2
            while time.monotonic() < until and not channel.closed:
                readable, _, _ = select.select([channel.socket], [], [], 0.05)
                if readable:
                    channel.receive()
            report["clean_disconnect"] = channel.closed
        except (OSError, ValueError):
            report["clean_disconnect"] = False
        channel.socket.close()
        udp.close()
        if output:
            output.close()
        if audio_output:
            audio_output.close()
    if args.strict and not report.get("clean_disconnect"):
        report["ok"] = False
        report.setdefault("error", "strict check failed: host did not close session within 2 seconds after stop")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=47990)
    parser.add_argument("--token", help="prefer MI_STREAM_TOKEN to keep token out of process arguments")
    parser.add_argument("--seconds", type=float, default=10)
    parser.add_argument("--width", type=int, default=2560)
    parser.add_argument("--height", type=int, default=1440)
    parser.add_argument("--fps", type=int, default=60)
    parser.add_argument("--bitrate", type=int, default=30)
    parser.add_argument("--no-audio", action="store_true")
    parser.add_argument("--output", type=Path, help="save ordered HEVC Annex B")
    parser.add_argument("--audio-output", type=Path, help="save received PCM as 48kHz stereo WAV")
    parser.add_argument("--report", type=Path, help="also save JSON report")
    parser.add_argument("--strict", action="store_true", help="require >=90%% target arrival FPS and no unrecovered video gaps")
    parser.add_argument("--skip-control-checks", action="store_true")
    parser.add_argument("--drop-every", type=int, default=0, help="simulate dropping every Nth video data packet (0 disables)")
    args = parser.parse_args()
    if args.seconds < 1 or args.drop_every < 0:
        parser.error("--seconds must be >=1 and --drop-every must be >=0")
    try:
        report = run(args)
    except Exception as error:
        report = {"ok": False, "error": str(error)}
    text = json.dumps(report, indent=2, ensure_ascii=False)
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(text + "\n", encoding="utf-8")
    print(text)
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
