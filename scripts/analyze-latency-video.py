"""Decode filmed diagnostic timestamps and calibrate slow-motion timing.

This never derives absolute input/panel latency from a TV-only recording. Source
timestamps determine clock *rate*, not the camera/PC clock offset. A separately
observed physical trigger is required for input-to-light timing.
"""
import argparse
import binascii
import csv
import json
import pathlib

import cv2
import numpy as np


def source_log(path):
    result = {}
    with open(path, newline="", encoding="utf-8-sig") as stream:
        for row in csv.DictReader(stream):
            result[int(row["qpc_us"])] = {key: int(row[key]) for key in
                ("frame", "input_sequence", "input_qpc_us", "bright")}
    return result


def anchors(frame):
    hsv = cv2.cvtColor(frame, cv2.COLOR_BGR2HSV)
    h, w = frame.shape[:2]
    sets = []
    for lo, hi in (((125, 65, 35), (175, 255, 255)), ((75, 55, 35), (110, 255, 255))):
        mask = cv2.inRange(hsv, lo, hi)
        # The portrait recording has a cyan keyboard in the lower portion.
        if h > w:
            mask[int(h * .7):] = 0
        contours, _ = cv2.findContours(mask, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE)
        points = []
        for contour in contours:
            area = cv2.contourArea(contour)
            x, y, cw, ch = cv2.boundingRect(contour)
            if area < 40 or ch < cw * 1.1 or cw < 4 or ch > h * .2:
                continue
            m = cv2.moments(contour)
            points.append((m["m10"] / m["m00"], m["m01"] / m["m00"], area))
        sets.append(points)
    magenta, cyan = sets
    if len(magenta) < 2 or len(cyan) < 2:
        raise ValueError("four color anchors unavailable")
    candidates = []
    for tl in magenta:
        for br in magenta:
            span = br[0] - tl[0]
            if span < w * .35 or abs(br[1] - tl[1]) > h * .25:
                continue
            expected_gap = span * (.13 * 9 / 16) / .88
            bl = min(cyan, key=lambda p: abs(p[0] - tl[0]) + abs(p[1] - tl[1] - expected_gap))
            tr = min(cyan, key=lambda p: abs(p[0] - br[0]) + abs(p[1] - br[1] + expected_gap))
            if bl is tr or bl[1] <= tl[1] or br[1] <= tr[1]:
                continue
            error = abs(bl[0] - tl[0]) + abs(tr[0] - br[0])
            if error > span * .15:
                continue
            candidates.append((error, [tl[:2], tr[:2], bl[:2], br[:2]]))
    if not candidates:
        raise ValueError("anchor geometry invalid")
    points = min(candidates, key=lambda pair: pair[0])[1]
    template = np.float32([[.06, .50], [.94, .50], [.06, .63], [.94, .63]])
    return cv2.getPerspectiveTransform(template, np.float32(points)), points


def sample(gray, transform, coordinates, radius=1):
    points = cv2.perspectiveTransform(np.float32([coordinates]), transform)[0]
    h, w = gray.shape
    values = []
    for x, y in points:
        x, y = int(round(float(x))), int(round(float(y)))
        if not radius <= x < w - radius or not radius <= y < h - radius:
            raise ValueError("projected sample outside image")
        values.append(float(np.median(gray[y-radius:y+radius+1, x-radius:x+radius+1])))
    return values


def decode(frame, known):
    transform, points = anchors(frame)
    gray = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
    accepted = {}
    for y in (.48, .50, .52, .61, .63, .65):
        values = np.array(sample(gray, transform,
                                [[.1 + .8 * (col + .5) / 64, y] for col in range(64)]))
        low, high = np.percentile(values, [10, 90])
        if high - low < 55:
            continue
        # Multiple thresholds only recover codes whose full CRC AND complete
        # timestamp match the independently written source CSV.
        for fraction in (.35, .45, .55, .65):
            bits = values > low + fraction * (high - low)
            if y > .56:
                bits = ~bits
            word = 0
            for bit in bits:
                word = (word << 1) | int(bit)
            stamp = word >> 16
            if stamp not in known or binascii.crc_hqx(stamp.to_bytes(6, "big"), 65535) != word & 65535:
                continue
            accepted.setdefault(stamp, set()).add(y)
    background = sample(gray, transform, [[.2, .19], [.35, .18], [.65, .18], [.8, .19]], radius=2)
    result = {
        "screen_background_luma": float(np.median(background)),
        "anchors": points,
        "accepted_codes": [{"source_qpc_us": stamp, "scan_rows": sorted(rows),
                            "source_frame": known[stamp]["frame"],
                            "input_sequence": known[stamp]["input_sequence"],
                            "bright": known[stamp]["bright"]}
                           for stamp, rows in sorted(accepted.items())],
    }
    if accepted:
        stamp = max(accepted, key=lambda key: (len(accepted[key]), key))
        row = known[stamp]
        result.update(source_qpc_us=stamp, source_frame=row["frame"],
                      input_sequence=row["input_sequence"], bright=row["bright"],
                      input_qpc_us=row["input_qpc_us"])
    return result


def calibration(rows, video_fps):
    valid = [r for r in rows if "source_qpc_us" in r]
    if len(valid) < 20:
        return {"error": "insufficient verified timestamps"}
    x = np.array([r["frame_index"] for r in valid], dtype=float)
    origin = valid[0]["source_qpc_us"]
    y = np.array([(r["source_qpc_us"] - origin) / 1e6 for r in valid])
    keep = np.ones(len(x), dtype=bool)
    for _ in range(6):
        slope, intercept = np.polyfit(x[keep], y[keep], 1)
        residual = y - slope * x - intercept
        center = np.median(residual)
        mad = np.median(abs(residual - center))
        keep = abs(residual - center) <= max(.04, 4 * 1.4826 * mad)
    windows = []
    for start in np.arange(0, max(x) + 1, video_fps * 5):
        select = keep & (x >= start) & (x < start + video_fps * 5)
        if np.sum(select) >= 15:
            local_slope = np.polyfit(x[select], y[select], 1)[0]
            windows.append({"from_export_s": start / video_fps,
                            "to_export_s": (start + video_fps * 5) / video_fps,
                            "real_ms_per_export_frame": local_slope * 1000,
                            "slowdown_factor": 1 / (local_slope * video_fps)})
    return {
        "real_ms_per_export_frame": float(slope * 1000),
        "effective_camera_sample_rate_hz": float(1 / slope),
        "slowdown_factor": float(1 / (slope * video_fps)),
        "verified_timestamp_frames": len(valid), "fit_inliers": int(sum(keep)),
        "residual_p95_ms": float(np.percentile(abs(residual[keep]), 95) * 1000),
        "five_second_windows": windows,
        "warning": "Rate calibration only. Fitted intercept includes unknown clock offset and display latency; never interpret it as total latency.",
    }


def transitions(rows):
    valid = [r for r in rows if "source_qpc_us" in r]
    levels = {}
    for bright in (0, 1):
        values = [r["screen_background_luma"] for r in valid if r["bright"] == bright]
        if not values:
            return {"error": "both screen states are required"}
        levels[bright] = float(np.median(values))
    dark, white = levels[0], levels[1]
    contrast = white - dark
    if contrast < 50:
        return {"error": "insufficient background contrast"}
    events = []
    stable = None
    last_stable = None
    pending = None
    for row in rows:
        if "screen_background_luma" not in row:
            continue
        value = row["screen_background_luma"]
        state = 0 if value < dark + contrast * .2 else 1 if value > dark + contrast * .8 else None
        if stable is None:
            if state is not None:
                stable = state
                last_stable = row
            continue
        if state == stable:
            last_stable = row
            pending = None
            continue
        if pending is None:
            pending = row
        if state is not None and state != stable:
            future = [r for r in valid if row["frame_index"] <= r["frame_index"] <= row["frame_index"] + 10
                      and r["bright"] == state]
            sequence = future[0]["input_sequence"] if future else None
            events.append({"last_old_frame": last_stable["frame_index"],
                           "first_changed_frame": pending["frame_index"],
                           "first_full_new_frame": row["frame_index"],
                           "new_bright": state, "nearby_verified_input_sequence": sequence})
            stable = state
            last_stable = row
            pending = None
    # A complete alternating run can fill otherwise unverified event labels by
    # order, but only after every independently decoded label agrees with it.
    numbered = [e["nearby_verified_input_sequence"] for e in events]
    known_pairs = [(i, n) for i, n in enumerate(numbered) if n is not None]
    if known_pairs:
        offset = known_pairs[0][1] - known_pairs[0][0]
        if all(n - i == offset for i, n in known_pairs):
            for i, event in enumerate(events):
                event["sequence_by_consistent_event_order"] = i + offset
    return {"dark_luma": dark, "white_luma": white,
            "definition": "Background upper-screen patches, 20/80% contrast thresholds. First changed/full frames are optical ROI thresholds, not electrical input times.",
            "events": events}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("video", type=pathlib.Path)
    parser.add_argument("--source-log", required=True, type=pathlib.Path)
    parser.add_argument("--output", required=True, type=pathlib.Path)
    args = parser.parse_args()
    known = source_log(args.source_log)
    cap = cv2.VideoCapture(str(args.video))
    fps = cap.get(cv2.CAP_PROP_FPS)
    if not cap.isOpened() or fps <= 0:
        raise SystemExit("cannot open video")
    rows = []
    index = 0
    previous_geometry = None
    previous_geometry_frame = None
    while True:
        ok, frame = cap.read()
        if not ok:
            break
        row = {"frame_index": index, "video_time_s": index / fps}
        try:
            row.update(decode(frame, known))
            previous_geometry = cv2.getPerspectiveTransform(
                np.float32([[.06, .50], [.94, .50], [.06, .63], [.94, .63]]),
                np.float32(row["anchors"]))
            previous_geometry_frame = index
        except ValueError as error:
            row["rejected"] = str(error)
            # A scan transition may obscure color anchors for one or two
            # frames. Reuse recent geometry only for the broad background ROI,
            # never for inventing a timestamp/CRC decode.
            if previous_geometry is not None and index - previous_geometry_frame <= 5:
                gray = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
                try:
                    levels = sample(gray, previous_geometry,
                                    [[.2, .19], [.35, .18], [.65, .18], [.8, .19]], radius=2)
                    row["screen_background_luma"] = float(np.median(levels))
                    row["brightness_geometry_age_frames"] = index - previous_geometry_frame
                except ValueError:
                    pass
        rows.append(row)
        index += 1
        if index % 150 == 0:
            print(f"{index} frames, {sum('source_qpc_us' in r for r in rows)} CRC/source-verified", flush=True)
    cap.release()
    report = {"video": str(args.video), "source_log": str(args.source_log),
              "export_frame_rate": fps, "frame_count": index,
              "scope": "Slow-motion rate calibration and visible TV changes; no absolute end-to-end result without a physical trigger in the same recording",
              "calibration": calibration(rows, fps), "screen_transitions": transitions(rows), "frames": rows}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"report": str(args.output), "frame_count": index,
                      "calibration": report["calibration"],
                      "screen_transition_count": len(report["screen_transitions"].get("events", []))}, indent=2))


if __name__ == "__main__":
    main()
