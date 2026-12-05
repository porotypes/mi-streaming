#!/usr/bin/env python3
"""Same packet budgets, deterministic shaped arrivals, actual Java assembly and HEVC decoding."""
from collections import defaultdict
import hashlib
import json
import re
from pathlib import Path
import struct
import subprocess
import sys

HEADER = struct.Struct("!4sBBHQIHHQIHH")
SESSION = 0xaabbccddeeff0011
DECODED = set()
CASES = {
    "clean": (None, (), True, True),
    "startup-same-stripe": (0, (0, 2), False, True),
    "idr-adjacent": (30, (0, 1), True, True),
    "idr-same-stripe": (30, (0, 2), False, True),
    "idr-data-plus-full-odd": (30, (1, "full"), True, True),
    "idr-data-plus-full-even": (30, (0, "full"), False, True),
    "idr-data-plus-extra": (30, (0, "extra"), True, True),
    "idr-three": (30, (0, 1, 2), False, False),
    "non-idr-two": (33, (0, 1), False, False),
}


def packet_groups(out, mode, filename="fixed.hevc"):
    hevc = out / filename
    raw = subprocess.check_output([out / "packetize-weighted", hevc, mode], timeout=30)
    frames = defaultdict(list)
    expected = defaultdict(bytearray)
    pos = 0
    while pos < len(raw):
        size, = struct.unpack_from("!H", raw, pos)
        packet = raw[pos + 2: pos + 2 + size]
        pos += size + 2
        _, _, _, flags, session, frame, index, count, _, _, _, _ = HEADER.unpack_from(packet)
        assert session == SESSION and size <= 1200
        role = "full" if index == count else "extra" if index > count else index
        if not flags & 2:
            assert role == index
            expected[frame].extend(packet[40:])
        elif role == "extra":
            assert index == count + (1 if mode == "odd" else 2)
        # Treat the extra parity position identically in the link model.
        frames[frame].append((min(index, count + 1), role, packet))
    assert pos == len(raw) and len(frames) == 120
    assert [i for i, frame in frames.items() if HEADER.unpack_from(frame[0][2])[3] & 1] == [0, 30, 60, 90]
    assert b"".join(expected.values()) == hevc.read_bytes()
    return frames, expected


def run(out, mode, name, cap, frames, expected, decoder="java"):
    failed, omitted, odd_ok, weighted_ok = CASES[name]
    should_pass = odd_ok if mode == "odd" else weighted_ok
    if decoder == "legacy":
        assert mode == "weighted" and name == "idr-same-stripe"
        should_pass = False
    scheduled = 0
    packets = []
    first_drop = None
    wire_bytes = 0
    dropped = 0
    for frame, datagrams in frames.items():
        scheduled = max(scheduled, frame * 1_000_000_000 // 60)
        for position, role, body in datagrams:
            scheduled += (len(body) * 8000 + cap - 1) // cap
            wire_bytes += len(body)
            if frame == failed and role in omitted:
                dropped += 1
                if first_drop is None:
                    first_drop = scheduled
                continue
            if decoder == "legacy" and role == "extra":
                # Old Wire.parse rejects index count+2; retain its serialization time.
                continue
            jitter = ((position * 13 + frame * 7) % 11) * 150_000
            packets.append((scheduled + jitter, body))
    assert dropped == len(omitted)
    packets.sort(key=lambda value: value[0])
    path = out / "replay.bin"
    with path.open("wb") as stream:
        stream.write(struct.pack("!I", len(packets)))
        for now, body in packets:
            stream.write(struct.pack("!QH", now, len(body)))
            stream.write(body)
    hevc = out / "reassembled.hevc"
    lines = subprocess.check_output(["java", "-cp", out / decoder, "dev.mistream.tv.BurstReplay",
                                     path, hevc], text=True, timeout=20).splitlines()
    _, gaps, repairs = lines.pop().split(",")
    arrival = dict(tuple(map(int, row.split(","))) for row in lines)
    next_idr = None if failed is None else (failed // 30 + 1) * 30
    wanted = list(range(120)) if should_pass else [i for i in range(120) if not failed <= i < next_idr]
    assert list(arrival) == wanted, (cap, mode, name, list(arrival))
    assembled = hevc.read_bytes()
    assert assembled == b"".join(expected[i] for i in wanted)
    # Decode every distinct result, including those from the negative cases.
    digest = hashlib.sha256(assembled).digest()
    if digest not in DECODED:
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "2",
                        "-i", hevc, "-f", "null", "-"], check=True, timeout=30)
        DECODED.add(digest)
    return {
        "mode": mode, "case": name, "link_mbps": cap,
        "deliveries": len(arrival), "gaps": int(gaps), "repairs": int(repairs),
        "wire_bytes": wire_bytes,
        "loss_to_next_assembled_ms": None if first_drop is None else
        round((next(t for i, t in arrival.items() if i >= failed) - first_drop) / 1e6, 3),
        "assembly_times": list(arrival.values()) if name == "clean" else [],
    }


def with_large_startup(out):
    # A legal HEVC filler NAL sizes just the first AU to the prior large-startup fixture's
    # 485,145 bytes. It changes wire load, not image content or encoder timing.
    raw = (out / "fixed.hevc").read_bytes()
    aud = [m.start() for m in re.finditer(rb"\x00\x00(?:\x00)?\x01(?=\x46\x01)", raw)]
    assert len(aud) == 120 and aud[0] == 0 and aud[1] < 485_138
    extension = b"\x00\x00\x00\x01\x4c\x01" + b"\xff" * (485_138 - aud[1]) + b"\x80"
    (out / "large-startup.hevc").write_bytes(raw[:aud[1]] + extension + raw[aud[1]:])
    cases = []
    for mode in ("odd", "weighted"):
        frames, expected = packet_groups(out, mode, "large-startup.hevc")
        assert len(expected[0]) == 485_145 and len(frames[0]) == 421
        for cap in (80, 45):
            clean = run(out, mode, "clean", cap, frames, expected)
            failure = run(out, mode, "startup-same-stripe", cap, frames, expected)
            cases += [clean, failure]
    result = []
    for cap in (80, 45):
        subset = [row for row in cases if row["link_mbps"] == cap]
        assert subset[0]["assembly_times"] == subset[2]["assembly_times"] and all(
            row["wire_bytes"] == subset[0]["wire_bytes"] for row in subset)
        for row in (subset[1], subset[3]):
            del row["assembly_times"]
            result.append(row)
    return result


def main(out):
    old, expected = packet_groups(out, "odd")
    new, ref = packet_groups(out, "weighted")
    assert expected == ref
    for frame in old:
        assert len(old[frame]) == len(new[frame])
        for left, right in zip(old[frame], new[frame]):
            if left[1] != "extra":
                assert left == right
            else:
                assert len(left[2]) == len(right[2]) == 1200
    report = []
    for cap in (80, 45):
        for name in CASES:
            rows = [run(out, mode, name, cap, frames, expected)
                    for mode, frames in (("odd", old), ("weighted", new))]
            assert rows[0]["wire_bytes"] == rows[1]["wire_bytes"]
            if name == "clean":
                assert rows[0]["assembly_times"] == rows[1]["assembly_times"]
            for row in rows:
                del row["assembly_times"]
                report.append(row)
    compatibility = run(out, "weighted", "idr-same-stripe", 80, new, expected, decoder="legacy")
    output = {"scope": "software HEVC and deterministic model, no network or Android firmware timing",
              "legacy_weighted_ignored": compatibility, "cases": report,
              "large_startup_419_fragments": with_large_startup(out)}
    (out / "replay-report.json").write_text(json.dumps(output, indent=2) + "\n")
    print(json.dumps(output, indent=2))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
