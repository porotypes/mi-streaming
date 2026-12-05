# System audio capture

The host captures the current **default Windows speaker/output endpoint**, not the microphone. It opens shared WASAPI loopback with `AUTOCONVERTPCM` and `SRC_DEFAULT_QUALITY`: Windows converts the endpoint mix format to PCM signed 16-bit, 48 kHz, stereo. Each network payload contains exactly 240 stereo sample frames (5 ms, 960 bytes, 1.536 Mbit/s before headers).

Capture runs on a dedicated COM-initialized thread using WASAPI events and best-effort MMCSS Audio scheduling (reverted on exit). Shared event initialization requests a zero buffer duration, allowing the engine to choose its minimum; the actual period remains device-dependent. A 20 ms event wait bounds stop responsiveness and is not an audio buffering delay or an end-to-end latency measurement. Only a single partial 5 ms packet is retained; a discontinuity or long period without packets discards it. Silence flags are handled without dereferencing the optional capture buffer pointer. The network callback runs after releasing the WASAPI buffer.

`audio::spawn_loopback(stop, stream_start, callback)` waits for successful initialization before returning a join handle. Callback arguments are `(pts_us, pcm_bytes)`. Callers must set the stop flag and join on teardown, and propagate the returned thread error. There is no hidden fallback to microphone capture. Loopback silence may produce no events; that is normal and does not fail the session. After startup, a WASAPI endpoint invalidation (e.g. unplugging the active output) releases the old interfaces and retries the current default output on the audio thread, without restarting video or changing the network format. The retry waits are 100/200/400 ms, plus device setup time. A reopened endpoint running for at least two seconds gets a fresh retry budget. PCM gathered before the interruption is not replayed; the TV's existing idle reset handles the pause. If opening still fails, or if startup, audio-service, or packet-send errors occur, the session reports the failure as before. Changing the default output while connected does not migrate the active capture stream automatically. Exclusive-mode and protected-content playback may not be available to shared loopback capture.

**Experimental PCM transport:** `mi-stream-host.exe serve --test-isolated-audio` opts into a separate nonblocking UDP socket for PCM. It uses the accepted TCP connection's local IP and the same TV UDP destination. The host uses a different audio source port but does not change the wire format or the paced, blocking video socket. With the flag off, both kinds still use the original socket.

The experiment drops only an isolated local `WouldBlock`, without retry, substitution or a new queue. Its original sequence number and timestamp are consumed. Another local refusal within 100 ms, a partial send or a different error is still terminal, reported as a transport failure. The session log counts only isolated local refusals, not Wi-Fi drops or audible gaps. Separate sockets do not imply separate NIC/AP queues. No default change until this path is verified on Windows and a real TV.

The timestamps use a sample-count clock anchored to the host session's monotonic clock; they are diagnostics and approximate stream-relative capture times. They do not establish a synchronized audio/video presentation clock on the TV. The receiver must independently bound playback latency and flush after large gaps.

The Android receiver keeps at most six 5 ms packets and rejects packets older than 40 ms. AudioTrack initially requests a 10 ms effective buffer. Observed underruns during continuous playback grow that request in 5 ms steps up to 40 ms, at most once per 250 ms during normal playback. Allocation capacity is at least 40 ms so adaptation is not clamped at the original 20 ms capacity. A sustained write timeout also grows the effective buffer; if playback has never advanced, each 40 ms deadline may grow it by one step to escape a buffer smaller than the hardware mixer period. Firmware may impose a larger minimum, which is respected. The overlay reports the actual effective buffer capacity, not the amount currently queued or measured speaker latency. The 10 ms reorder deadline applies only to missing/out-of-order packets; in-order PCM is delivered immediately.

References: [Microsoft endpoint recovery](https://learn.microsoft.com/en-us/windows/win32/coreaudio/recovering-from-an-invalid-device-error), [Microsoft loopback recording](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording), [capture buffer and silence flags](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer), [shared stream initialization](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize).

## 丢失单个音频包时的续播

电视仍先等现有的 10 ms 重排窗口。刚收到的两端音频包如果只隔一个序号，PCM
时间戳正好差 10,000 µs，且前包仍新鲜，才标记为单包缺失。播放线程还会验证
AudioTrack 已经播放、读到可信的单调播放头，且待播数据和新包的估算年龄仍低于
原有 40 ms 预算；否则沿用重置。通过这些检查时，跳过缺失的 5 ms，保留之前已
排队的有效 PCM，按原顺序直接送入后续音频。不增加启动预缓冲，不生成静音，不改变
PCM 格式或协议，不影响视频。

超过一个连续丢包、时间戳重新对齐、旧数据、队列满以及设备失效仍走原来的恢复流程。
性能统计分别显示音频断续、播放重置，以及单包丢失后真正成功送入下一包的次数。

软件对照（推进 AudioTrack 替身采样时钟）：判定时如果还有 5 ms 的有效声音，旧版
先丢掉这 5 ms，新方案保留并播完，下一块新音频相应晚 5 ms 开始；再补 5 ms
静音则会晚 10 ms，因此不选补静音。如果队列已空，新旧在模型中都是立即送播新音频，
但新方案不用清空或重启 AudioTrack。这既不会恢复网络丢失的样本，也不代表真实电视
听不到断续。还没有无线链路、电视声学或音画同步测量。
