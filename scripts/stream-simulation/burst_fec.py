"""Compare baseline vs IDR-only burst parity with actual Rust UDP and TV Java framing."""
from collections import defaultdict
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import sys

work, repo = map(Path, sys.argv[1:])
spec = importlib.util.spec_from_file_location("smoke_stream", repo / "scripts/smoke-stream.py")
smoke = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = smoke
spec.loader.exec_module(smoke)
wire = struct.Struct("!4sBBHQIHHQIHH")
source = work / "fixed-1440p60.hevc"
cases = {"clean": (None, ()), "idr2": (30, (0, 1)), "p2": (33, (0, 1)),
         "same-stripe": (30, (0, 2)), "global-missing": (30, (1, "global")),
         "odd-missing": (30, (0, "odd")), "idr3": (30, (0, 1, "odd"))}


def packets(blob):
    by_id = defaultdict(list)
    expected = defaultdict(bytearray)
    offset = 0
    while offset < len(blob):
        size, = struct.unpack_from("!H", blob, offset)
        packet = blob[offset + 2: offset + 2 + size]
        offset += 2 + size
        _, _, _, flags, _, frame, index, count, _, _, _, _ = wire.unpack_from(packet)
        by_id[frame].append((index, count, packet))
        if not flags & 2:
            expected[frame] += packet[wire.size:]
    assert offset == len(blob)
    keys = [i for i, seq in by_id.items() if wire.unpack_from(seq[0][2])[3] & 1]
    assert keys == [0, 30, 60, 90] and len(by_id) == 120
    assert len(by_id[30]) > 4 and len(by_id[33]) > 3
    return by_id, expected


def run(mode, name, groups, frames):
    fail, omit = cases[name]
    waiting = 0
    trace = []
    loss_at = None
    paced_bytes = 0
    dropped = 0
    for frame, seq in groups.items():
        waiting = max(waiting, frame * 1_000_000_000 // 60)
        for index, count, payload in seq:
            # 80 Mbps payload ceiling; timestamps include serialized datagrams even if dropped.
            waiting += len(payload) * 100
            paced_bytes += len(payload)
            target = "global" if index == count else "odd" if index == count + 1 else index
            if frame == fail and target in omit:
                dropped += 1
                if loss_at is None:
                    loss_at = waiting
                continue
            # Packet reordering, independent of CPU scheduling. Same data gets same jitter in both arms.
            jitter = (index * 13 + frame * 7) % 11 * 150_000
            trace.append((waiting + jitter, payload))
    trace.sort(key=lambda p: p[0])
    path = work / f"{mode}-{name}"
    with path.with_suffix(".bin").open("wb") as output:
        output.write(struct.pack("!I", len(trace)))
        for stamp, payload in trace:
            output.write(struct.pack("!QH", stamp, len(payload)) + payload)
    hevc = path.with_suffix(".hevc")
    lines = subprocess.check_output(["java", "-cp", str(work / "java"), "dev.mistream.tv.BurstReplay",
                                     str(path.with_suffix(".bin")), str(hevc)], text=True).splitlines()
    _, gaps, repairs = lines.pop().split(",")
    arrivals = dict(tuple(map(int, row.split(","))) for row in lines)
    should_pass = name == "clean" or (mode == "burst" and name in ("idr2", "global-missing", "odd-missing")) or (mode == "baseline" and name == "odd-missing")
    after = [] if should_pass else list(range(fail, 60))
    # P33 is deliberately a negative control: extra parity only helps real IDRs.
    assert list(arrivals) == [i for i in range(120) if i not in after], (mode, name, list(arrivals))
    assert int(gaps) == int(not should_pass)
    assert dropped == len(omit) - int(mode == "baseline" and "odd" in omit)
    assert hevc.read_bytes() == b"".join(frames[i] for i in arrivals)
    diagnostic = smoke.Reassembler(0xaabbccddeeff0011)
    completed = {}
    for stamp, payload in trace:
        if frame := diagnostic.push(smoke.parse_packet(payload), stamp / 1e9):
            completed[frame.frame_id] = frame.data
    assert len(completed) == 120 - int(not should_pass)
    assert all(body == frames[i] for i, body in completed.items())
    subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-threads", "2", "-i", str(hevc),
                    "-f", "null", "-"], check=True)
    return {"mode": mode, "case": name, "frames": len(arrivals), "repaired_frames": int(repairs),
            "gaps": int(gaps), "paced_udp_bytes": paced_bytes, "packets_dropped": dropped,
            "loss_to_next_assembled_ms": None if loss_at is None else
                round((next(t for i, t in arrivals.items() if i >= fail) - loss_at) / 1e6, 3),
            "arrival_at_assembly_ns": arrivals if name == "clean" else {}}


report = []
for mode in ("baseline", "burst"):
    groups, frames = packets(subprocess.check_output([str(work / "packetize"), str(source), mode]))
    assert b"".join(frames.values()) == source.read_bytes()
    for name in cases:
        report.append(run(mode, name, groups, frames))
clean, enhanced = [r for r in report if r["case"] == "clean"]
delays = sorted((enhanced["arrival_at_assembly_ns"][i] - t) / 1e6
                for i, t in clean["arrival_at_assembly_ns"].items())
for row in report:
    del row["arrival_at_assembly_ns"]
output = {"scope": "1440p60 software encoder, paced deterministic replay; no live Wi-Fi/MediaCodec",
          "clean_added_assembly_p95_ms": delays[(len(delays) * 95 + 99) // 100 - 1],
          "clean_added_assembly_max_ms": max(delays),
          "extra_clean_udp_bytes": enhanced["paced_udp_bytes"] - clean["paced_udp_bytes"], "cases": report}
assert output["extra_clean_udp_bytes"] == 4 * 1200
assert output["clean_added_assembly_max_ms"] <= 0.12001
(work / "burst-fec-report.json").write_text(json.dumps(output, indent=2) + "\n")
print(json.dumps(output, indent=2))
