#!/usr/bin/env python3
"""Build the numbered HEVC sample and a bounded local fixture container."""
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

FRAMES = 360
LIMIT = 16 * 1024 * 1024


def pack(source, target):
    data = source.read_bytes()
    if not data or len(data) > LIMIT:
        raise ValueError("fixture must be between 1 byte and 16 MiB")
    starts = list(re.finditer(rb"\x00\x00(?:\x00)?\x01(?=[\x00-\x7f][\x01-\xff])", data))
    aud = []
    for m in starts:
        if (data[m.end()] >> 1) & 63 == 35:
            aud.append(m.start())
    if len(aud) != FRAMES or aud[0] != 0:
        raise ValueError("expected one AUD at the start of each of 360 access units")
    with target.open("wb") as out:
        out.write(b"MTR1" + struct.pack(">II", FRAMES, len(data)) + hashlib.sha256(data).digest())
        for start, end in zip(aud, aud[1:] + [len(data)]):
            out.write(struct.pack(">I", end - start))
        out.write(data)


def main(output, font):
    output.mkdir(parents=True, exist_ok=True)
    raw = output / "numbered-1440p60.hevc"
    # Pass the font through a safe staging name, not a user-supplied filter expression.
    subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y",
                    "-f", "lavfi", "-i", "testsrc2=size=2560x1440:rate=60",
                    "-vf", "drawtext=fontfile=fixture-font.ttf:text='%{n}':fontsize=160:"
                    "fontcolor=white:box=1:boxcolor=black:boxborderw=20:x=(w-tw)/2:y=(h-th)/2",
                    "-frames:v", str(FRAMES), "-an", "-c:v", "libx265", "-preset", "ultrafast",
                    "-tune", "zerolatency", "-pix_fmt", "yuv420p", "-crf", "25", "-maxrate", "12000k", "-bufsize", "2000k", "-x265-params",
                    "log-level=error:pools=2:frame-threads=1:repeat-headers=1:aud=1:"
                    "keyint=30:min-keyint=30:scenecut=0:bframes=0:open-gop=0",
                    "-f", "hevc", raw], cwd=font.parent, check=True)
    check = subprocess.check_output(["ffprobe", "-v", "error", "-f", "hevc", "-count_frames",
              "-select_streams", "v:0", "-show_entries",
              "stream=width,height,pix_fmt,has_b_frames,profile,r_frame_rate,nb_read_frames",
              "-of", "json", raw], text=True)
    expected = dict(width=2560, height=1440, pix_fmt="yuv420p", has_b_frames=0,
                    profile="Main", r_frame_rate="60/1", nb_read_frames=str(FRAMES))
    streams = json.loads(check)["streams"]
    if len(streams) != 1 or any(streams[0].get(k) != v for k, v in expected.items()):
        raise ValueError(f"unexpected fixture metadata: {streams}")
    pack(raw, output / "numbered.mtr")
    print(f"Fixture SHA-256: {hashlib.sha256(raw.read_bytes()).hexdigest()}", flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
