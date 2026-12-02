#!/usr/bin/env python3
"""Deterministic rate-control experiment; no live FFmpeg reconfiguration."""
from collections import deque
from dataclasses import dataclass
import json
import math

DURATION = 6500
RATE = (30, 22, 15, 10)
WINDOW = 100
# This is an aggregate encoder-to-receiver queue budget, NOT the production
# host's per-AU queue or the real Android assembler's expiration timer.
MAX_AGE = 90
PROP = 5
FEEDBACK = 25
IDR_INTERVAL = 500
CASES = ("stable", "brief", "gradual", "mild", "abrupt", "decoder_only", "encoder_only")


@dataclass
class Frame:
    number: int
    at: int
    key: bool
    left: float


def capacity(case, now):
    if case == "brief" and 2050 <= now < 2100:
        return 24
    if case == "abrupt" and 2000 <= now < 4300:
        return 18
    if case == "mild":
        if 2000 <= now < 3000:
            return 54 - (now - 2000) * 30 / 1000
        if 3000 <= now < 4300:
            return 24
    if case == "gradual":
        if 2000 <= now < 2700:
            return 54 - (now - 2000) * 36 / 700
        if 2700 <= now < 4300:
            return 18
    return 54


def stats_age(samples, p):
    return round(sorted(samples)[math.ceil(len(samples) * p) - 1], 2) if samples else 0


def run(case, policy, actuation_ms, extra_idr_bytes):
    assert case in CASES and policy in ("fixed", "loss", "forecast")
    source, level, next_key = 0, 0, 0
    forced_burst = False
    queue, received, network_feedback, display_queue = deque(), deque(), deque(), deque()
    pending = None
    commands, applied = [], []
    window_in = window_completed = window_loss = pressure_ms = 0
    peak_age = 0
    weak = quiet = 0
    bytes_on_wire = rate_ms = first_drop = 0
    waiting_key = True
    decodable_frames = 0
    rendered = []
    lowest = RATE[0]
    # Fixed transport/FEC assumption for all arms: same legacy XOR overhead;
    # neither fresh-keyframe preemption nor adaptive FEC is used in this model.
    for now in range(DURATION + MAX_AGE + PROP + 55):
        ongoing = now < DURATION
        if ongoing:
            rate_ms += RATE[level]
        if ongoing and pending and now >= pending[0]:
            _, level = pending
            pending = None
            next_key = now
            weak = quiet = 0
            forced_burst = True
            lowest = min(lowest, RATE[level])
            applied.append((now, RATE[level]))

        # A scene-independent deterministic trace: a regular keyframe is
        # 3 times the underlying mean AU; a fixed sequence of smaller and
        # larger P AUs keeps each 500 ms source interval near its rate target.
        while ongoing and source * 1000 // 60 <= now:
            i = source
            source += 1
            if case == "encoder_only" and 2050 <= now < 4150 and i % 2:
                continue
            key = now >= next_key
            if key:
                next_key = now + IDR_INTERVAL
            mean = RATE[level] * 1_000_000 / (8 * 60)
            scale = 3 if key else (27 / 29) * ([.8, .95, 1.1, 1.15][i % 4])
            body = round(mean * scale)
            if key and forced_burst:
                body += extra_idr_bytes
                forced_burst = False
            overhead = 40 * math.ceil(body / 1160) + 1200
            queue.append(Frame(i, now, key, body + overhead))
            window_in += 1

        # The model declares an incomplete frame late after MAX_AGE. No
        # bandwidth can be recovered for bytes that already drained.
        while queue and now - queue[0].at >= MAX_AGE:
            frame = queue.popleft()
            if not first_drop:
                first_drop = now
            network_feedback.append((now + PROP + FEEDBACK, False))
            received.append((now + PROP, frame, False))
        if queue:
            age = now - queue[0].at
            peak_age = max(peak_age, age)
            pressure_ms += age >= 35

        allowance = capacity(case, now) * 125
        while queue and allowance > 0:
            frame = queue[0]
            sent = min(allowance, frame.left)
            frame.left -= sent
            bytes_on_wire += sent
            allowance -= sent
            if frame.left <= 0:
                queue.popleft()
                received.append((now + PROP, frame, True))
                network_feedback.append((now + PROP + FEEDBACK, True))

        while network_feedback and network_feedback[0][0] <= now:
            _, valid = network_feedback.popleft()
            if valid:
                window_completed += 1
            else:
                window_loss += 1
        while received and received[0][0] <= now:
            _, frame, valid = received.popleft()
            if not valid:
                waiting_key = True
            elif frame.key or not waiting_key:
                waiting_key = False
                decodable_frames += 1
                # Model decoder slowness after assembly, independent of feedback.
                slow = case == "decoder_only" and 2050 <= now < 4150
                present_at = now + (52 if slow else 6)
                if not slow or frame.number % 3 == 0:
                    display_queue.append((present_at, frame.at))
        if display_queue and min(display_queue)[0] <= now:
            # Coalesce output if several become available simultaneously. Never
            # present an older picture behind a newer one.
            due = [t for deadline, t in display_queue if deadline <= now]
            display_queue = deque(pair for pair in display_queue if pair[0] > now)
            newest = max(due)
            if not rendered or newest > rendered[-1][1]:
                rendered.append((now, newest))

        if (now + 1) % WINDOW or not ongoing:
            continue
        reactive = window_loss >= 1
        # Compare this window's assembled frame count to actual encoded output,
        # not the nominal 60 FPS and not the TV's rendered FPS.
        lagging = window_completed <= window_in - 1
        risky = pressure_ms >= 20 and (lagging or peak_age >= 50)
        weak = weak + 1 if risky else 0
        clean = not reactive and peak_age < 35 and window_completed >= window_in - 1
        quiet = quiet + 1 if clean else 0
        if not pending and policy != "fixed":
            urgent = reactive or (policy == "forecast" and weak >= 2)
            target = level + 1 if urgent and level < len(RATE) - 1 else level
            if not urgent and quiet >= 9 and level > 0:
                target = level - 1
            if target != level:
                commands.append((now + 1, RATE[target], ("lost" if reactive else "pressure") if urgent else "probe"))
                pending = (now + 1 + actuation_ms, target)
                quiet = weak = 0
        window_in = window_completed = window_loss = pressure_ms = peak_age = 0

    gaps = [b[0] - a[0] for a, b in zip(rendered, rendered[1:])]
    if rendered:
        gaps += [max(0, DURATION - rendered[-1][0])]
    return {
        "case": case, "policy": policy, "actuation_ms": actuation_ms, "extra_idr_bytes": extra_idr_bytes,
        "first_drop_ms": first_drop or None, "commands": commands,
        "applied": applied, "minimum_target_mbps": lowest,
        "mean_target_mbps": round(rate_ms / DURATION, 2),
        "wire_bytes": round(bytes_on_wire), "decodable_frames": decodable_frames,
        "rendered_frames": len(rendered), "longest_playback_gap_ms": max(gaps, default=0),
        "stall_excess_ms": sum(max(0, gap - 50) for gap in gaps),
        "p95_delivered_age_ms": stats_age([now - made for now, made in rendered], .95),
    }


def main():
    measurements = []
    for case in CASES:
        measurements.append(run(case, "fixed", 0, 0))
        for policy in ("loss", "forecast"):
            for delay, burst in [(0, 0), (100, 0), (100, 100000), (300, 100000), (500, 100000)]:
                data = run(case, policy, delay, burst)
                if case in ("stable", "decoder_only", "encoder_only", "brief"):
                    assert not data["commands"], data
                measurements.append(data)
    def get(case, policy, delay, burst):
        return next(record for record in measurements
                    if (record["case"], record["policy"], record["actuation_ms"],
                        record["extra_idr_bytes"]) == (case, policy, delay, burst))

    loss = get("gradual", "loss", 100, 100000)
    early = get("gradual", "forecast", 100, 100000)
    assert early["commands"][0][0] < loss["commands"][0][0]
    assert early["first_drop_ms"] <= early["applied"][0][0]
    assert early["longest_playback_gap_ms"] < loss["longest_playback_gap_ms"]
    assert early["longest_playback_gap_ms"] > get("gradual", "forecast", 100, 0)["longest_playback_gap_ms"]
    # Negative comparison: the probe can upshift too soon while the link is still weak.
    flat = get("abrupt", "loss", 100, 100000)
    risk = get("abrupt", "forecast", 100, 100000)
    assert risk["stall_excess_ms"] > flat["stall_excess_ms"]
    assert risk["mean_target_mbps"] < flat["mean_target_mbps"]
    assert get("gradual", "forecast", 0, 0)["applied"][-1][1] == RATE[0]
    print(json.dumps(measurements, indent=2))


if __name__ == "__main__":
    main()
