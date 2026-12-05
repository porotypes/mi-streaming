"""Compare proactive parity with a hypothetical deadline-bounded selective resend.

No production NACK, packet cache, TCP timing, Wi-Fi driver or decoder latency
is modeled. A synthetic loss event changes packet arrivals into the real TV
assembler; FFmpeg decodes the exact bytes that assembler emits.
"""
from collections import defaultdict
import json
from pathlib import Path
import struct
import subprocess
import sys

work = Path(sys.argv[1])
wire = struct.Struct("!4sBBHQIHHQIHH")
source = work / "fixed-1440p60.hevc"
idle_ns = 35_000_000


def packet_list(mode):
    blob = subprocess.check_output([str(work / "packetize"), str(source), mode])
    offsets = 0
    packets = []
    while offsets < len(blob):
        size, = struct.unpack_from("!H", blob, offsets)
        packet = blob[offsets + 2: offsets + 2 + size]
        offsets += 2 + size
        _, _, _, flags, _, frame, index, count, _, _, _, _ = wire.unpack_from(packet)
        packets.append((frame, index, count, flags, packet))
    assert offsets == len(blob)
    return packets


modes = {mode: packet_list(mode) for mode in ("burst", "video")}
frames = defaultdict(bytearray)
for frame, _, _, flags, payload in modes["burst"]:
    if not flags & 2:
        frames[frame] += payload[wire.size:]
assert len(frames) == 120 and b"".join(frames.values()) == source.read_bytes()


def run(mode, name, omitted=(), rtt=None, reply_loss=False, late_index=None):
    target = 33
    waits = 0
    trace = []
    sent_bytes = 0
    lost_at = None
    target_seen = {}
    target_data = {}
    for frame, index, count, flags, p in modes[mode]:
        waits = max(waits, frame * 1_000_000_000 // 60)
        waits += len(p) * 100  # ideal serialized UDP at 80 Mbps
        sent_bytes += len(p)
        parity = "global" if index == count else "odd" if index == count + 1 else index
        if frame == target and not flags & 2:
            target_data[index] = p
        if frame == target and parity in omitted:
            if lost_at is None:
                lost_at = waits
            continue
        jitter = (index * 13 + frame * 7) % 11 * 150_000
        if frame == target and index == late_index:
            jitter += 12_000_000
        when = waits + jitter
        trace.append((when, p))
        if frame == target:
            target_seen[parity] = when

    # Only start a timer once global parity is observed. Latest observed
    # progress extends the idle timer; a four-ms reorder guard avoids many,
    # not all, early NACKs. The model performs at most one request per frame.
    requested = False
    request_ms = None
    if rtt is not None and "global" in target_seen:
        parity_at = target_seen["global"]
        request = parity_at + 4_000_000
        progress = max(stamp for stamp in target_seen.values() if stamp <= request)
        missing = [index for index in target_data if target_seen.get(index, float("inf")) > request]
        effective_deadline = min(progress + idle_ns, min(target_seen.values()) + 200_000_000)
        if len(missing) == 2 and request + rtt * 1_000_000 + 3_000_000 < effective_deadline:
            requested = True
            request_ms = None if lost_at is None else round((request - lost_at) / 1e6, 3)
            repair_payload = target_data[missing[0]]
            sent_bytes += len(repair_payload)
            if not reply_loss:
                trace.append((request + rtt * 1_000_000, repair_payload))

    trace.sort(key=lambda event: event[0])
    path = work / f"compare-{name}"
    with path.with_suffix(".bin").open("wb") as stream:
        stream.write(struct.pack("!I", len(trace)))
        for stamp, payload in trace:
            stream.write(struct.pack("!QH", stamp, len(payload)) + payload)
    hevc = path.with_suffix(".hevc")
    rows = subprocess.check_output(["java", "-cp", str(work / "java"), "dev.mistream.tv.BurstReplay",
                                    str(path.with_suffix(".bin")), str(hevc)], text=True).splitlines()
    _, gaps, repairs = rows.pop().split(",")
    actual = dict(tuple(map(int, row.split(","))) for row in rows)
    assert hevc.read_bytes() == b"".join(frames[i] for i in actual)
    subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-threads", "2", "-i", str(hevc),
                    "-f", "null", "-"], check=True)
    return {"case": name, "sent_udp_bytes": sent_bytes, "requests": int(requested),
            "request_after_loss_ms": request_ms, "gaps": int(gaps), "fec_frames": int(repairs),
            "target_delivered": target in actual, "received": len(actual),
            "loss_to_next_assembled_ms": None if lost_at is None else
                round((next(t for i, t in actual.items() if i >= target) - lost_at) / 1e6, 3),
            "clean_timestamps": actual if not omitted else {}}


rows = [run("burst", "clean-key"), run("video", "clean-video"),
        run("burst", "adjacent-key", (0, 1)), run("video", "adjacent-video", (0, 1)),
        run("video", "same-stripe-video", (0, 2)),
        run("video", "lost-global-and-odd-data", (1, "global")),
        run("burst", "lost-global-and-nack", (1, "global"), 5)]
for rtt in (5, 20, 35):
    rows.append(run("burst", f"adjacent-nack-{rtt}ms", (0, 1), rtt))
rows.extend([run("burst", "nack-same-stripe", (0, 2), 20),
             run("burst", "nack-lost-reply", (0, 1), 20, reply_loss=True),
             run("burst", "nack-reordered", (0,), 20, late_index=2)])

indexed = {row["case"]: row for row in rows}
expected = {"clean-key", "clean-video", "adjacent-video", "lost-global-and-odd-data",
            "adjacent-nack-5ms", "adjacent-nack-20ms", "nack-same-stripe", "nack-reordered"}
for name, row in indexed.items():
    assert row["target_delivered"] == (name in expected), (name, row)
    assert row["gaps"] == int(name not in expected), (name, row)
assert indexed["adjacent-nack-35ms"]["requests"] == 0
assert indexed["nack-lost-reply"]["requests"] == 1
assert indexed["nack-reordered"]["requests"] == 1  # unnecessary resend: late data enables normal XOR first
assert indexed["lost-global-and-nack"]["requests"] == 0
clean, video = rows[:2]
delta = sorted((video["clean_timestamps"][i] - t) / 1e6
               for i, t in clean["clean_timestamps"].items())
extra = video["sent_udp_bytes"] - clean["sent_udp_bytes"]
assert extra == sum(len(p) for i, j, count, flags, p in modes["video"]
                    if j == count + 1 and not flags & 1)
assert max(delta) <= 0.12001
for row in rows:
    del row["clean_timestamps"]
report = {"scope": "deterministic UDP arrivals into production assembler; modeled resend, not implemented",
          "clean_video_extra_bytes": extra, "clean_video_extra_percent": round(100 * extra / clean["sent_udp_bytes"], 3),
          "clean_added_p95_ms": round(delta[(len(delta) * 95 + 99) // 100 - 1], 3),
          "clean_added_max_ms": round(max(delta), 3), "cases": rows}
(work / "repair-compare-report.json").write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps(report, indent=2))
