#!/usr/bin/env python3
"""Compare native NVENC reference invalidation and force-IDR, with a retained decoder DPB."""
import argparse
import csv
import json
from pathlib import Path
import subprocess
import tempfile

from analyze import COUNT, FPS, HEIGHT, HIGH, WIDTH, nal_types

TRIALS = {"early": ((101, 105),), "late": ((101, 108),),
          "repeated": ((101, 105), (105, 109))}
FIELDS = ("frame", "pts_us", "target_bps", "au_bytes", "encode_us", "switch_us",
          "action", "attempts", "api_status", "picture_type")
IDR = {19, 20}
SETS = {32, 33, 34}
INTRA_TYPES = {2, 3}  # NV_ENC_PIC_TYPE_I and NV_ENC_PIC_TYPE_IDR
CAP = 240 * 1024 * 1024


def is_complete_idr(types):
    return bool(IDR.intersection(types) and SETS.issubset(types))


def read_arm(folder, name, events, refs, experiment):
    trace = folder / f"{name}.csv"
    stream = folder / f"{name}.hevc"
    if trace.stat().st_size > 64 * 1024 or stream.stat().st_size > CAP:
        raise ValueError(f"{name}: oversized trace or bitstream")
    rows, parts = [], []
    by_time = {when: loss for loss, when in events}
    earliest = events[0][0]
    with trace.open(newline="") as source, stream.open("rb") as bitstream:
        records = csv.DictReader(source)
        if tuple(records.fieldnames or ()) != FIELDS:
            raise ValueError(f"{name}: unexpected trace columns")
        for i, line in enumerate(records):
            if not 0 <= i < COUNT or set(line) != set(FIELDS):
                raise ValueError(f"{name}: unexpected trace row")
            row = {k: v if k == "action" else int(v) for k, v in line.items()}
            size = row["au_bytes"]
            if (row["frame"] != i or row["pts_us"] != i * 1_000_000 // FPS
                    or row["target_bps"] != HIGH or not 0 < size <= WIDTH * HEIGHT * 3
                    or row["switch_us"] != -1 or row["encode_us"] < 0):
                raise ValueError(f"{name}: invalid frame {i} metadata")
            au = bitstream.read(size)
            if len(au) != size:
                raise ValueError(f"{name}: short AU {i}")
            types = set(nal_types(au))
            if row["picture_type"] not in ({0} | INTRA_TYPES):
                raise ValueError(f"{name}: unrecognized or reordered picture type at {i}")
            action, attempts, status = row["action"], row["attempts"], row["api_status"]
            if i not in by_time:
                valid = action == "none" and attempts == 0 and status == -1
            elif not experiment:
                valid = action == "forced_idr" and attempts == 0 and status == -1
            elif action == "unsupported_idr":
                valid = attempts == 0 and status == -1
            elif i - earliest >= refs:
                valid = action == "exhausted_idr" and attempts == 0 and status == -1
            elif action == "invalidated":
                valid = attempts == i - by_time[i] and status == 0
            else:
                valid = action == "api_error_idr" and 1 <= attempts <= i - by_time[i] and status > 0
            if not valid:
                raise ValueError(f"{name}: inconsistent action at {i}")
            if (i == 0 or action.endswith("_idr")) and not is_complete_idr(types):
                raise ValueError(f"{name}: independent IDR with parameter sets missing at {i}")
            row["actual_idr"] = bool(IDR.intersection(types))
            row["actual_p"] = row["picture_type"] == 0 and not any(16 <= t <= 23 for t in types)
            rows.append(row)
            parts.append(au)
        if len(parts) != COUNT or bitstream.read(1):
            raise ValueError(f"{name}: unexpected stream length")
    return rows, parts


def decoded_hashes(path, dimensions):
    run = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-err_detect", "explode", "-threads", "2",
         "-f", "hevc", "-i", str(path), "-map", "0:v:0", "-pix_fmt", "yuv420p",
         "-fps_mode", "passthrough", "-f", "framehash", "-hash", "sha256", "-"],
        capture_output=True, text=True, timeout=120)
    if run.returncode or run.stderr.strip():
        return None  # decoder rejected/damaged pictures; never infer a positive recovery
    if f"#dimensions 0: {dimensions[0]}x{dimensions[1]}" not in run.stdout.splitlines():
        raise ValueError("unexpected decoded dimensions")
    return [line.rsplit(",", 1)[1].strip() for line in run.stdout.splitlines()
            if line and not line.startswith("#")]


def simulated_receiver(full_path, parts, first_missing, resume, dimensions=(WIDTH, HEIGHT)):
    clean = decoded_hashes(full_path, dimensions)
    if clean is None or len(clean) != len(parts):
        raise ValueError("clean control must decode one picture per AU")
    # Preserve old decoder references by never restarting the software decoder.
    # Skip withheld dependencies, including the first confirmation in the repeated case.
    with tempfile.TemporaryDirectory(prefix="mi-rfi-") as work:
        withheld = Path(work) / "receiver.hevc"
        with withheld.open("wb") as output:
            for i, part in enumerate(parts):
                if not first_missing <= i < resume:
                    output.write(part)
        seen = decoded_hashes(withheld, dimensions)
    expected = clean[:first_missing] + clean[resume:]
    count = None if seen is None else len(seen)
    if count != len(expected):
        return {"match": False, "decoded": count, "expected": len(expected),
                "first_verified_intact_frame": None}
    # With a complete output, compare the entire surviving sequence using that arm's clean decode.
    verified = seen == expected
    return {"match": verified, "decoded": count, "expected": len(expected),
            "first_verified_intact_frame": resume if verified else None}


def recovery_burst(rows, when):
    sizes = [r["au_bytes"] for r in rows]
    start, end = max(0, when - 2), min(when, len(sizes) - 3)
    return {"recovery_au_bytes": sizes[when],
            "peak_50ms_bytes_around_recovery": max(sum(sizes[i:i + 3]) for i in range(start, end + 1))}


def analyze(folder):
    refs = int((folder / "requested-dpb-refs.txt").read_text().strip())
    if refs not in (5, 6, 8):
        raise ValueError("unexpected requested DPB depth")
    report = {"requested_dpb_refs": refs, "fps": FPS, "trials": {}}
    positive_control = True
    for trial, events in TRIALS.items():
        first, resume = events[0][0], events[-1][1]
        comparison = {}
        for arm in ("idr", "rfi"):
            name = f"{trial}-{arm}"
            rows, parts = read_arm(folder, name, events, refs, arm == "rfi")
            decoded = simulated_receiver(folder / f"{name}.hevc", parts, first, resume)
            actions = [{**{k: rows[when][k] for k in ("action", "attempts", "api_status", "actual_idr", "actual_p")},
                        "frame": when, "newly_missing_frame": loss, **recovery_burst(rows, when)}
                       for loss, when in events]
            comparison[arm] = {**decoded, "events": actions,
                               "planned_fresh_picture_gap_ms": round((resume - first + 1) * 1000 / FPS, 2)}
        idr, rfi = comparison["idr"], comparison["rfi"]
        positive_control &= idr["match"]
        final_rfi, final_idr = rfi["events"][-1], idr["events"][-1]
        comparison["p_recovery_verified"] = bool(
            idr["match"] and rfi["match"] and final_rfi["action"] == "invalidated" and final_rfi["actual_p"])
        comparison["fewer_bytes_in_both_windows"] = bool(
            comparison["p_recovery_verified"] and
            all(final_rfi[k] < final_idr[k] for k in ("recovery_au_bytes", "peak_50ms_bytes_around_recovery")))
        report["trials"][trial] = comparison
    return report, positive_control


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("result", type=Path)
    args = cli.parse_args()
    report, control = analyze(args.result)
    print(json.dumps(report, indent=2))
    if not control:
        raise SystemExit("IDR positive control failed; do not trust the comparison")


if __name__ == "__main__":
    main()
