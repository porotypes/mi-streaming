#!/usr/bin/env python3
"""Loopback test of direct TV start and desktop stop (also during warmup)."""
import argparse
import contextlib
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import socket
import subprocess
import tempfile
import time
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request, urlopen

SHIM = """#!/usr/bin/env python3
import os, sys, time
from pathlib import Path
args = sys.argv[1:]
probe = '-frames:v' in args
with Path('encoder-calls').open('a') as calls:
    calls.write('probe\\n' if probe else 'stream\\n')
if probe and not Path('slow-probe-used').exists():
    Path('slow-probe-used').touch()
    Path('slow-probe-pid').write_text(str(os.getpid()))
    time.sleep(4)
    sys.exit(1)
cmd = [os.environ['MI_TEST_FFMPEG'], '-hide_banner', '-loglevel', 'error',
       '-re', '-f', 'lavfi', '-i', 'testsrc2=size=1280x720:rate=30',
       '-c:v', 'libx265', '-pix_fmt', 'yuv420p', '-preset', 'ultrafast',
       '-tune', 'zerolatency', '-x265-params',
       'aud=1:repeat-headers=1:keyint=15:open-gop=0:pools=1:frame-threads=1:log-level=error',
       '-flush_packets', '1']
if probe:
    cmd += ['-frames:v', args[args.index('-frames:v') + 1]]
os.execv(cmd[0], cmd + ['-f', 'nut', 'pipe:1'])
"""


def free_port():
    with socket.socket() as server:
        server.bind(("127.0.0.1", 0))
        return server.getsockname()[1]


def eventually(predicate, message, timeout=6):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if predicate():
            return
        time.sleep(0.04)
    raise AssertionError(message)


def check(host, ffmpeg):
    control_port, panel_port = free_port(), free_port()
    while control_port == panel_port:
        panel_port = free_port()
    with tempfile.TemporaryDirectory(prefix="mi-direct-tv-") as temp:
        work = Path(temp)
        shim = work / "software-ffmpeg"
        shim.write_text(SHIM)
        shim.chmod(0o700)
        state = work / "state"
        env = {k: v for k, v in os.environ.items() if not k.startswith("MI_STREAM_")
               and k not in {"ANDROID_HOME", "ANDROID_SDK_ROOT", "LOCALAPPDATA"}}
        env.update(MI_STREAM_STATE_DIR=str(state), MI_TEST_FFMPEG=ffmpeg)
        token = secrets.token_hex(16)
        with (work / "host.log").open("w") as log:
            proc = subprocess.Popen(
                [str(host), "--no-browser", "--bind", "127.0.0.1", "--port", str(control_port),
                 "--ui-port", str(panel_port), "--ffmpeg", str(shim), "--token", token,
                 "--encoder", "nvenc", "--test-pattern"], cwd=temp, env=env, stdout=log, stderr=log)
            try:
                eventually(lambda: (state / "panel-url").exists(), "panel startup failed")
                panel = urlsplit((state / "panel-url").read_text())
                panel_token = parse_qs(panel.fragment)["token"][0]

                def call(path, post=False):
                    request = Request(f"http://127.0.0.1:{panel_port}/api/{path}",
                                      data=b"{}" if post else None,
                                      headers={"X-Mi-Token": panel_token, "Content-Type": "application/json"})
                    with urlopen(request, timeout=4) as response:
                        return json.load(response)

                initial = call("status")
                assert not initial["adb_available"] and not initial["apk_available"]
                assert not initial["streaming"] and not (work / "encoder-calls").exists()
                assert not initial["settings"]["tv_ip"], "test deliberately leaves PC-side TV IP blank"
                assert not call("stop", True)["streaming"], "idle stop must not start anything"
                assert not (work / "encoder-calls").exists()
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                    udp.bind(("127.0.0.1", 0))
                    udp.settimeout(5)
                    start = {"type": "start", "token": token, "udp_port": udp.getsockname()[1],
                             "width": 1280, "height": 720, "fps": 30, "bitrate_mbps": 20, "audio": False}

                    def connect(values):
                        ctrl = socket.create_connection(("127.0.0.1", control_port), timeout=5)
                        ctrl.sendall(json.dumps(values).encode() + b"\n")
                        return ctrl

                    with connect({**start, "token": secrets.token_hex(16)}) as rejected, rejected.makefile("rb") as lines:
                        assert json.loads(lines.readline())["type"] == "error"
                    assert not (work / "encoder-calls").exists(), "invalid pairing launched the encoder"

                    pid_path = work / "slow-probe-pid"
                    with connect(start) as warming, warming.makefile("rb") as lines:
                        eventually(lambda: pid_path.exists() and pid_path.stat().st_size,
                                   "slow encoder probe was not launched")
                        pid = int(pid_path.read_text())
                        os.kill(pid, 0)
                        began = time.monotonic()
                        call("stop", True)
                        warming.settimeout(1)
                        assert lines.readline() == b"", "canceled Start emitted a control reply"
                        eventually(lambda: not call("status")["streaming"],
                                   "canceled startup did not release slot", timeout=1)
                        elapsed_ms = (time.monotonic() - began) * 1000
                        assert elapsed_ms < 1000, f"Stop took {elapsed_ms:.1f} ms"
                        try:
                            os.kill(pid, 0)
                        except ProcessLookupError:
                            pass
                        else:
                            raise AssertionError("encoder probe still exists after Stop")
                        udp.settimeout(0.10)
                        try:
                            udp.recvfrom(1200)
                        except socket.timeout:
                            pass
                        else:
                            raise AssertionError("canceled Start emitted media")
                        print(f"Canceled stalled encoder probe in {elapsed_ms:.1f} ms; no reply or media.")

                    for attempt in range(2):
                        with connect(start) as tv, tv.makefile("rb") as lines:
                            reply = json.loads(lines.readline())
                            assert reply["type"] == "started" and reply["width"] == 1280, reply
                            assert call("status")["streaming"]
                            session_bytes = bytes.fromhex(reply["session_id"])
                            deadline = time.monotonic() + 5
                            while True:
                                udp.settimeout(max(0.01, deadline - time.monotonic()))
                                payload, _ = udp.recvfrom(1200)
                                if payload.startswith(b"MST1") and payload[8:16] == session_bytes:
                                    break
                                assert time.monotonic() < deadline, "no UDP for this session"
                            if attempt == 0:
                                call("stop", True)
                            else:
                                tv.sendall(b'{"type":"stop"}\n')
                            assert lines.readline() == b"", "control connection did not close cleanly"
                        eventually(lambda: not call("status")["streaming"], "session slot did not release")
                assert (work / "encoder-calls").read_text().splitlines() == ["probe"] + ["probe", "stream"] * 2
                assert not (state / "desktop.json").exists(), "direct sessions wrote desktop settings"
            except Exception:
                # Leave pairing credentials out of copied failure logs.
                print((work / "host.log").read_text().replace(token, "[test token]"))
                raise
            finally:
                with contextlib.suppress(ProcessLookupError):
                    proc.send_signal(signal.SIGINT)
                try:
                    proc.wait(timeout=6)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
    print("Direct TV start, local stop, and next-session recovery passed (loopback software HEVC).")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("host", type=Path, help="built Linux mi-stream-host executable")
    args = p.parse_args()
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        p.error("FFmpeg with libx265 is required")
    check(args.host.resolve(), ffmpeg)


if __name__ == "__main__":
    main()
