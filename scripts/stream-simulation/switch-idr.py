#!/usr/bin/env python3
"""Separate a rate step from decoder recovery in the deterministic queue model."""
import argparse
from collections import defaultdict
from importlib import import_module
import json

model = import_module("congestion-forecast")

ARMS = {
    "large-switch": {"extra_idr_bytes": 100_000},
    "small-switch": {"extra_idr_bytes": 0},
    "scheduled": {"extra_idr_bytes": 0, "key_at_switch": False},
    "recover-25": {"extra_idr_bytes": 0, "key_at_switch": False, "recovery_feedback_ms": 25},
    "recover-75": {"extra_idr_bytes": 0, "key_at_switch": False, "recovery_feedback_ms": 75},
    "feedback-lost": {"extra_idr_bytes": 0, "key_at_switch": False, "recovery_feedback_ms": 25,
                      "suppress_recovery_feedback": True},
}
GAP = "longest_playback_gap_ms"


def compare():
    data = []
    stats = {"large": defaultdict(list), "scheduled": defaultdict(list)}
    # Zero is the original 500 ms first interval. Other phases sample first
    # periodic IDRs shifted earlier, not a longer startup GOP.
    for case in (*model.CASES, "isolated_gap"):
        for phase in (frame * 1000 // 60 for frame in range(30)):
            # Isolate recovery without any rate transitions on the single-erasure
            # positive control. The other traces also exercise closed-loop adaptation.
            open_loop = [] if case == "isolated_gap" else None
            large = model.run(case, "forecast", 100, phase_ms=phase, fixed_commands=open_loop,
                              **ARMS["large-switch"])
            replays = ("fixed-commands",) if open_loop is not None else ("fixed-commands", "closed-loop")
            for replay in replays:
                command_trace = large["commands"] if replay == "fixed-commands" else None
                arms = {arm: model.run(case, "forecast", 100, phase_ms=phase,
                                       fixed_commands=command_trace, **params)
                        for arm, params in ARMS.items()}
                assert arms["large-switch"] == large
                assert arms["scheduled"] == arms["feedback-lost"], "missing alarm must fall back to periodic"
                assert not arms["scheduled"]["switch_keyframes"] and not arms["scheduled"]["repair_keyframes"]
                if case == "isolated_gap" and not phase:
                    assert arms["recover-25"][GAP] < arms["scheduled"][GAP], arms
                if command_trace is not None:
                    assert all(record["applied"] == large["applied"] and record["commands"] == command_trace
                               for record in arms.values())
                    assert all(record["first_drop_ms"] == arms["scheduled"]["first_drop_ms"]
                               for arm, record in arms.items() if arm.startswith("recover-"))
                if case in ("stable", "brief", "encoder_only", "decoder_only"):
                    assert all(record == {**large, "extra_idr_bytes": record["extra_idr_bytes"]}
                               for record in arms.values()), (case, phase, replay)
                for arm, record in arms.items():
                    data.append({"arm": arm, "replay": replay, "phase_ms": phase, **record})
                    for name, reference in (("large", "large-switch"), ("scheduled", "scheduled")):
                        if arm != reference:
                            stats[name][case, replay, arm].append(record[GAP] - arms[reference][GAP])
    summary = {
        "delta_vs_" + name: [
            {"case": case, "replay": replay, "arm": arm,
             "shorter": sum(x < 0 for x in values), "same": values.count(0),
             "longer": sum(x > 0 for x in values), "delta_ms_min": min(values), "delta_ms_max": max(values)}
            for (case, replay, arm), values in comparisons.items()
        ]
        for name, comparisons in stats.items()
    }
    return data, summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--full", action="store_true", help="include individual commands and trial metrics")
    args = parser.parse_args()
    trials, summary = compare()
    phase_zero = [
        {k: r[k] for k in ("case", "replay", "arm", GAP, "first_drop_ms", "stall_excess_ms",
                           "repair_keyframes", "switch_keyframes", "wire_bytes")}
        for r in trials if r["phase_ms"] == 0 and r["case"] in ("gradual", "abrupt", "mild", "isolated_gap")
    ]
    report = {"trial_count": len(trials), "phase_zero": phase_zero, **summary}
    if args.full:
        report["trials"] = trials
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
