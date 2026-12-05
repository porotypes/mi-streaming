# Keep rate switches and decoder recovery separate

Run `python3 scripts/stream-simulation/switch-idr.py --full` (Python 3.8+;
no encoder or network needed). The original `congestion-forecast.py` entry
still generates its original 77 trials, with two new keyframe counters.

The 2,700 trials vary the pre-fade keyframe phase (30 positions), channel
conditions, and keyframe policy. Most test runs use both a frozen command
trace and closed-loop feedback. The frozen trace uses the same commands
from the large-switch controller and the same 100 ms actuation in every
arm. The first periodic keyframe after startup is between 16 and 500 ms;
subsequent scheduled keys retain the approximately 500 ms cadence.
Startup phase zero preserves the old model's timing.

- **Large/small switch:** applying a new rate forces a fresh IDR and
  restarts periodic cadence. Both include the standard modeled keyframe
  size (3× mean AU); large adds another 100 kB.
- **Scheduled:** rate transitions leave the periodic clock alone.
- **Recover:** same clock, plus one new keyframe request per reported
  broken chain when the next scheduled key is more than 50 ms away
  and no keyframe has been encoded in the past 150 ms. Feedback has
  fixed 25 or 75 ms delay; all lost gap reports form a fallback control.
  These are test values, not production thresholds. The repair key is
  encoded at the next frame opportunity, gets normal FIFO treatment,
  and can itself be late or respond to a stale report.

## What held up

Longest gap between modeled fresh pictures, original phase, frozen
commands (closed loop agrees here):

| Link trace | Large forced IDR | Smaller forced IDR | Scheduled only | Recover (25 ms) |
| --- | ---: | ---: | ---: | ---: |
| Gradual severe fade | 1,058 ms | 604 ms | 858 ms | 858 ms |
| Abrupt severe fade | 1,143 ms | 685 ms | 943 ms | 943 ms |
| One isolated loss, otherwise healthy; no rate changes | 419 ms | 419 ms | 419 ms | 85 ms |

First loss in the severe fades is unchanged: the benefit is recovery,
not avoidance. Smaller forced IDRs beat large ones at every tested
phase on all three bandwidth-fade traces. Keeping the periodic schedule
beat large forced IDRs across all severe phases, but lost 9 of 30 mild
phases (up to 148 ms). Gap-triggered keys did not shorten the longest gap
versus scheduled-only in either severe fade; in a mild phase they could
lengthen it by up to 435 ms at 25 ms feedback, or 440 ms at 75 ms. In the
isolated-loss control, 25 ms feedback improved 25 of 30 phases and tied
five. At the original phase, 75 ms feedback gave 135 ms; losing the gap
report returned to 419 ms.

**Decision:** measure real switch access-unit sizes before choosing a
rate-change path. Do not replace periodic keys with requests or treat
gap-triggered keys as a congestion fix. The model has no real encoder,
quality/VBV constraint, packet-level Wi-Fi, or TV display timing. A
smaller IDR is an input to the experiment, not an encoder result.

For a native NVIDIA A/B, check
`NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE`, feed the same deterministic
1440p60 NV12 sequence, and change only the CBR target mid-GOP. Compare
steady encoding, reconfigure with both `resetEncoder` and `forceIDR`
clear, and reconfigure with both set. Save all HEVC NAL types,
per-AU byte counts, frame timestamps, rate-settling time, and
same-frame quality around the rate step. Decode each full stream for
continuity. Replay measured AU sizes before claiming any wire benefit.
[NVIDIA reconfigure API](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html#reconfigure-api).
