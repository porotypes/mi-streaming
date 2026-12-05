#!/usr/bin/env python3
"""Wire smoke test: real local TCP/UDP, TV Java assembly, and FFmpeg software decode."""
import argparse
import importlib.util
import json
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
TV = HERE.parents[1] / "android/app/src/main/java/dev/mistream/tv"


def test_stop_and_reject():
    spec = importlib.util.spec_from_file_location("server", HERE / "serve-tv.py")
    server = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(server)
    for bad_token in (True, False):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            with socket.create_connection(listener.getsockname(), timeout=2) as tcp:
                incoming, peer = listener.accept()
                with incoming, tcp.makefile("rb") as response:
                    worker = threading.Thread(target=server.serve, daemon=True,
                                              args=(incoming, peer, [[bytes(41)]], "test", 120))
                    worker.start()
                    request = dict(type="start", token="wrong" if bad_token else "test",
                                   udp_port=49152, width=2560, height=1440, fps=60)
                    tcp.sendall(json.dumps(request).encode() + b"\n")
                    assert json.loads(response.readline())["type"] == ("error" if bad_token else "started")
                    if not bad_token:
                        tcp.sendall(b'{"type":"stop"}\n')
                    worker.join(1)
                    assert not worker.is_alive()


def test(seconds):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    with tempfile.TemporaryDirectory() as directory, subprocess.Popen(
            [sys.executable, HERE / "serve-tv.py", "--port", str(port), "--seconds", str(seconds)],
            stdout=subprocess.PIPE, text=True) as host:
        try:
            run(directory, host, port, seconds)
        finally:
            if host.poll() is None:
                host.kill()


def run(directory, host, port, seconds):
    token = re.search(r"token=(\w+)", host.stdout.readline()).group(1)
    captures = []
    errors = []
    stop = threading.Event()

    def receive(udp):
        while not stop.is_set():
            try:
                data, address = udp.recvfrom(1201)
                assert address[0] == "127.0.0.1" and data[8:16] == bytes.fromhex(session)
                captures.append((time.monotonic_ns() - origin, data))
            except socket.timeout:
                continue
            except Exception as error:
                errors.append(error)
                break

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp, socket.create_connection(
            ("127.0.0.1", port), timeout=3) as tcp, tcp.makefile("rb") as response:
        udp.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 512 * 1024)
        udp.bind(("127.0.0.1", 0))
        udp.settimeout(0.1)
        request = dict(type="start", token=token, udp_port=udp.getsockname()[1],
                       width=2560, height=1440, fps=60, bitrate_mbps=30, audio=True)
        # The Android reader can encounter TCP messages split across reads.
        start = json.dumps(request).encode() + b"\n"
        tcp.sendall(start[:12])
        time.sleep(0.02)
        tcp.sendall(start[12:])
        handshake = json.loads(response.readline())
        assert handshake["type"] == "started" and not handshake["audio"]
        assert (handshake["width"], handshake["height"], handshake["fps"]) == (2560, 1440, 60)
        assert handshake["bitrate_mbps"] > 0
        session = handshake["session_id"]
        assert re.fullmatch("[0-9a-f]{16}", session)
        origin = time.monotonic_ns()
        receiver = threading.Thread(target=receive, args=(udp,))
        receiver.start()
        try:
            for _ in range((seconds + 1) // 2):
                tcp.sendall(b'{"type":"ping"}\n')
                assert json.loads(response.readline()) == {"type": "pong"}
                time.sleep(2)
            assert response.readline() == b""
        finally:
            stop.set()
            receiver.join(1)
    assert not errors, errors
    assert host.wait(timeout=2) == 0
    output = host.stdout.read()
    print(output, end="")
    assert f"Sent {60 * seconds}/{60 * seconds} complete frames" in output
    assert re.search(r"Host last-UDP-send gap P99 [0-9.]+ ms", output)
    path = Path(directory)
    replay, hevc = path / "udp.bin", path / "received.hevc"
    with replay.open("wb") as f:
        f.write(struct.pack("!I", len(captures)))
        for stamp, data in captures:
            f.write(struct.pack("!QH", stamp, len(data)) + data)
    subprocess.run(["java", "-m", "jdk.compiler/com.sun.tools.javac.Main", "-encoding", "UTF-8",
                    "-d", path, TV / "Wire.java", TV / "VideoAssembler.java", HERE / "BurstReplay.java"],
                   check=True)
    results = subprocess.check_output(["java", "-cp", path, "dev.mistream.tv.BurstReplay",
                                       replay, hevc, session], text=True).splitlines()
    assembly_stats = results.pop()
    assert assembly_stats == "stats,0,0", (assembly_stats, len(results))
    assert [int(r.split(",")[0]) for r in results] == list(range(seconds * 60))
    output = subprocess.check_output(["ffprobe", "-v", "error", "-count_frames", "-select_streams",
                                      "v:0", "-show_entries", "stream=nb_read_frames",
                                      "-of", "default=nw=1:nk=1", hevc], text=True)
    assert int(output) == seconds * 60
    print(f"Production TV assembler and software decoder both produced {seconds * 60} frames")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=2, choices=(2, 20))
    seconds = parser.parse_args().seconds
    test_stop_and_reject()
    test(seconds)
