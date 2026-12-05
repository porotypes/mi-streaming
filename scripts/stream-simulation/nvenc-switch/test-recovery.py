#!/usr/bin/env python3
"""Software test of the IDR control and false-positive detection; not a NVENC emulation."""
import csv
import importlib.util
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("recovery", HERE / "analyze-recovery.py")
r = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r)
from analyze import START, nal_types


def fixtures(path, forced_frames):
    cmd = ["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=60",
           "-frames:v", str(r.COUNT), "-an", "-pix_fmt", "yuv420p", "-c:v", "libx265",
           "-preset", "ultrafast", "-tune", "zerolatency", "-x265-params",
           "pools=none:frame-threads=1:aud=1:repeat-headers=1:keyint=30:scenecut=0:open-gop=0:bframes=0:log-level=error"]
    if forced_frames:
        cmd += ["-force_key_frames", "expr:" + "+".join(f"eq(n,{n})" for n in forced_frames)]
    subprocess.run(cmd + ["-f", "hevc", str(path)], check=True, timeout=60)
    data = path.read_bytes()
    boundaries = [m.start() for m in START.finditer(data) if (data[m.end()] >> 1) & 63 == 35]
    frames = [data[a:b] for a, b in zip(boundaries, boundaries[1:] + [len(data)])]
    assert len(frames) == r.COUNT
    return frames


def write_trace(path, frames, events, action):
    times = {when: loss for loss, when in events}
    with path.open("w", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(r.FIELDS)
        for i, part in enumerate(frames):
            types = nal_types(part)
            control = i in times
            invalidated = control and action == "invalidated"
            writer.writerow((i, i * 1_000_000 // r.FPS, r.HIGH, len(part), 100, -1,
                             action if control else "none", i - times[i] if invalidated else 0,
                             0 if invalidated else -1, 3 if r.IDR.intersection(types) else 0))


def main():
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for trial, events in r.TRIALS.items():
            first, resume = events[0][0], events[-1][1]
            forced = fixtures(root / f"{trial}-idr.hevc", [when for _, when in events])
            write_trace(root / f"{trial}-idr.csv", forced, events, "forced_idr")
            records, parts = r.read_arm(root, f"{trial}-idr", events, 6, False)
            assert parts == forced
            assert all(records[when]["actual_idr"] for _, when in events)
            report = r.simulated_receiver(root / f"{trial}-idr.hevc", parts, first, resume, (320, 180))
            assert report["match"] and report["first_verified_intact_frame"] == resume, report
        # Deliberate malformed plan: plausible timestamps and a P picture, but unmodified x265
        # retained unsafe references. The scorer must reject the falsely labeled "recovery".
        normal = fixtures(root / "unrepaired.hevc", [])
        events = r.TRIALS["early"]
        write_trace(root / "unrepaired.csv", normal, events, "invalidated")
        records, parts = r.read_arm(root, "unrepaired", events, 6, True)
        assert records[105]["actual_p"]
        report = r.simulated_receiver(root / "unrepaired.hevc", parts, 101, 105, (320, 180))
        assert not report["match"] and report["first_verified_intact_frame"] is None, report
        lines = (root / "unrepaired.csv").read_text().replace(",invalidated,4,0,", ",invalidated,3,0,")
        (root / "unrepaired.csv").write_text(lines)
        try:
            r.read_arm(root, "unrepaired", events, 6, True)
        except ValueError:
            pass
        else:
            raise AssertionError("invalid attempts count accepted")
        assert r.recovery_burst([{"au_bytes": x} for x in (1, 2, 6, 3, 7)], 2) == {
            "recovery_au_bytes": 6, "peak_50ms_bytes_around_recovery": 16}
    print("Recovery controls: three verified IDR resumes, rejected unhealed P and bad metadata")


if __name__ == "__main__":
    main()
