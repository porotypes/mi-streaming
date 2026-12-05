# Mi Streaming protocol v1

TCP control defaults to port 47990. Each message is one UTF-8 JSON object followed by LF (maximum 4096 bytes). The client connects to the PC, binds a UDP socket and sends:

```json
{"type":"start","token":"PC-displayed-token","udp_port":47992,"width":2560,"height":1440,"fps":60,"bitrate_mbps":30,"audio":true}
```

The server replies after validation:

```json
{"type":"started","session_id":"0123456789abcdef","width":2560,"height":1440,"fps":60,"bitrate_mbps":30,"audio":true,"audio_rate":48000,"audio_channels":2}
```

`session_id` is exactly 16 lowercase hexadecimal digits encoding a u64. Failure: `{"type":"error","message":"..."}`. One active client. TCP connection ownership defines session lifetime. Client sends `{"type":"ping"}` every 2 seconds; server responds `{"type":"pong"}`. A client that is silent for 10 seconds is disconnected. `{"type":"stop"}` ends the session. Encoder/capture errors terminate the session with an error message. UDP is sent only to the TCP peer address and advertised port. Token is required, compared before starting capture. This protocol is for a trusted LAN: token and media are unencrypted.

The host binds media UDP to the concrete PC address of the accepted TCP connection, using an ephemeral source port. The receiver verifies the sender IP against its TCP peer before parsing media; it does not require a specific UDP source port. The advertised port is the TV destination port. No routing changes or relaxed source checks are required.

All UDP integers are unsigned and big endian. Datagrams are at most 1200 bytes, header 40 bytes, payload capacity 1160 bytes.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | ASCII `MST1` |
| 4 | 1 | version = 1 |
| 5 | 1 | kind: 1 = HEVC Annex B access unit, 2 = PCM s16le 48 kHz stereo |
| 6 | 2 | flags: bit 0 = random-access frame; bit 1 = XOR parity packet |
| 8 | 8 | session ID |
| 16 | 4 | frame ID; independent monotonic wrapping sequences per kind |
| 20 | 2 | fragment index; standard parity index = fragment count; optional odd parity index = count + 1 |
| 22 | 2 | data fragment count (excluding parity) |
| 24 | 8 | PTS in microseconds relative to stream start |
| 32 | 4 | total frame size |
| 36 | 2 | payload length |
| 38 | 2 | reserved = 0 |
| 40 | variable | payload |

Maximum frame size 4 MiB. Fragment count must equal ceil(frame size / 1160); all data fragments except the final one are exactly 1160 bytes. Every video frame has one optional XOR parity fragment of 1160 bytes: XOR all data fragments zero-padded to 1160. It recovers one lost fragment. Audio uses 5 ms packets (960 bytes), no parity. PCM is little endian despite network header byte order.

Optional burst protection adds one 1160-byte parity payload after the legacy parity to protected video frames with at least two fragments. `--keyframe-burst-fec` protects random-access frames only; `--video-burst-fec` protects both random-access and dependent frames and takes precedence when both are set. The new packet preserves the original key flag and sets the parity flag and index `count + 1`. It XORs zero-padded data fragments with **odd zero-based indices** only. Together, the two equations recover two missing fragments with opposite parity (including adjacent indices). If standard parity is lost, odd parity alone can recover one missing odd fragment; it cannot recover an even fragment. Two losses in the same stripe are not recoverable. No extra packets are sent for PCM. Legacy clients reject the extra packet and retain baseline playback; enable only for updated clients (default off).

Video access units include AUD (AMF native `-aud 1`) and, at random access, VPS/SPS/PPS. Decoder receives complete access units in frame order only. Receiver bounds reassembly to 8 video frames and expires incomplete frames after 35 ms without a NEW data/parity fragment, or 200 ms total, whichever occurs first. Duplicates do not refresh the deadline. On an unrecoverable video gap it discards dependent frames until the next random-access frame. GOP is 30 frames (500 ms at 60 fps), no B frames or lookahead. Video decode/render is immediate; queues must not grow. Audio is independently sequenced with a bounded jitter queue and starts fresh after discontinuity. PTS are for diagnostics/local scheduling, not a claim of synchronized PC/TV clocks or measured glass-to-glass latency.

The local FFmpeg stdout pipe uses stable NUT v3 with one HEVC video stream, per-packet flushing and no index. The bounded host parser validates container headers/CRC and extracts the complete Annex-B payload as soon as the packet's final byte arrives. It does not infer frame boundaries from OS read boundaries, idle timeouts, or the next frame's AUD. This container never crosses the network: the MST1 framing above remains in use. The host send queue is capped at three frames / 50 ms; a fresh random-access frame supersedes any queued reference chain. The receiver may immediately resume at a complete newer random-access frame across a gap. Android presents with its own monotonic time; wire PTS must not be used as an absolute Surface presentation timestamp.
