package dev.mistream.tv;

import android.view.Surface;
import org.json.JSONObject;
import java.io.IOException;
import java.io.OutputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import java.util.function.BooleanSupplier;

final class StreamSession implements AutoCloseable {
    // Auto may probe both vendors (2 s each) and then wait up to 5 s for audio.
    private static final long START_REPLY_TIMEOUT_NS = 12_000_000_000L;
    interface Listener {
        default void preparingHost() { }
        void connected(String description);
        void firstFrameSubmitted();
        void closed(String reason);
    }
    static final class Config {
        final String host, token;
        final int port, width, height, bitrate;
        final boolean audio, omitDecoderLowLatency;
        Config(String host, int port, String token, int width, int height, int bitrate,
                boolean audio, boolean omitDecoderLowLatency) {
            this.host = host; this.port = port; this.token = token;
            this.width = width; this.height = height; this.bitrate = bitrate; this.audio = audio;
            this.omitDecoderLowLatency = omitDecoderLowLatency;
        }
    }
    private final Config config;
    private final Surface surface;
    private final Listener listener;
    private final Thread controlThread;
    private volatile boolean running = true;
    private volatile Socket tcp;
    private volatile DatagramSocket udp;
    private volatile VideoDecoder decoder;
    private volatile AudioPlayer audio;
    private volatile VideoAssembler assembler;
    private volatile AudioJitter jitter;
    private volatile String failure;
    private Thread receiver;
    private volatile long receivedBytes, invalidPackets;
    private volatile double networkRttMs = Double.NaN;
    private final VideoProgress videoProgress = new VideoProgress();
    private final VideoPacketStats packetStats = new VideoPacketStats();
    private long previousBytes, previousAssembled, previousStatsNs = System.nanoTime();
    private DecoderCounters.Snapshot previousDecode = DecoderCounters.Snapshot.EMPTY;

    StreamSession(Config config, Surface surface, Listener listener) {
        this.config = config; this.surface = surface; this.listener = listener;
        controlThread = new Thread(this::run, "mi-control");
    }

    void start() { controlThread.start(); }

    private void run() {
        try {
            if (!running) return;
            InetAddress address = InetAddress.getByName(config.host);
            if (!running) return;
            DatagramSocket udpSocket = new DatagramSocket(0);
            udp = udpSocket;
            udpSocket.setReceiveBufferSize(512 * 1024);
            udpSocket.setSoTimeout(5);
            // Firmware codec initialization can take hundreds of ms. Finish it before asking
            // the PC to start capture, otherwise the first I-frame overflows the UDP socket.
            BooleanSupplier sessionRunning = () -> running;
            VideoDecoder video = new VideoDecoder(surface, config.width, config.height, 60, config.omitDecoderLowLatency, sessionRunning, this::fail,
                    () -> { if (running) listener.firstFrameSubmitted(); });
            decoder = video;
            VideoDecoder.checkStartup(surface, sessionRunning);
            if (config.audio) audio = new AudioPlayer(this::fail);
            VideoDecoder.checkStartup(surface, sessionRunning);
            Socket socket = new Socket(); tcp = socket;
            if (!running) return;
            socket.connect(new InetSocketAddress(address, config.port), 5000);
            socket.setTcpNoDelay(true);
            OutputStream output = socket.getOutputStream();
            ControlLines lines = new ControlLines(socket);
            VideoDecoder.checkStartup(surface, sessionRunning);
            send(output, new JSONObject().put("type", "start").put("token", config.token)
                    .put("udp_port", udpSocket.getLocalPort()).put("width", config.width).put("height", config.height)
                    .put("fps", 60).put("bitrate_mbps", config.bitrate).put("audio", config.audio));
            long replyDeadline = System.nanoTime() + START_REPLY_TIMEOUT_NS;
            if (!running) return;
            listener.preparingHost();
            JSONObject response = new JSONObject(lines.nextBefore(replyDeadline));
            if (!running) return;
            if (!response.optString("type").equals("started"))
                throw new IOException(response.optString("message", "PC 未接受串流请求"));
            String sessionText = response.getString("session_id");
            if (!sessionText.matches("[0-9a-f]{16}")) throw new IOException("PC 返回了无效会话 ID");
            long session = Long.parseUnsignedLong(sessionText, 16);
            int width = response.getInt("width"), height = response.getInt("height"), fps = response.getInt("fps");
            if (width != config.width || height != config.height || fps != 60)
                throw new IOException("PC 返回的分辨率或帧率与请求不符");
            boolean audioEnabled = response.optBoolean("audio");
            if (audioEnabled && (response.optInt("audio_rate") != 48000 || response.optInt("audio_channels") != 2))
                throw new IOException("PC 返回了不支持的音频格式");
            if (!running) return;
            if (audioEnabled && audio == null) throw new IOException("PC 未遵守静音请求");
            if (!audioEnabled && audio != null) { audio.close(); audio = null; }
            assembler = new VideoAssembler(new VideoAssembler.Sink() {
                @Override public void frame(VideoAssembler.Frame frame) {
                    videoProgress.assembled(frame.receivedNs);
                    video.offer(frame);
                }
                @Override public void gap() { video.gap(); }
            });
            jitter = new AudioJitter((bytes, continuity, waitedNs) -> {
                AudioPlayer player = audio; if (player != null) player.offer(bytes, continuity, waitedNs);
            });
            receiver = new Thread(() -> receive(udpSocket, socket.getInetAddress(), session), "mi-udp-receive");
            // Queue acceptance before media can reach the decoder, so a fast first
            // frame cannot overtake the waiting-for-picture update on the UI thread.
            listener.connected(width + " × " + height + " · 60 fps · HEVC" + (audioEnabled ? " · PCM 音频" : " · 静音"));
            receiver.start();
            socket.setSoTimeout(500);
            long lastPing = 0, pendingPing = 0, lastReply = System.nanoTime();
            while (running) {
                long now = System.nanoTime();
                if (pendingPing == 0 && now - lastPing >= 2_000_000_000L) {
                    pendingPing = now;
                    send(output, new JSONObject().put("type", "ping")); lastPing = now;
                }
                try {
                    JSONObject message = new JSONObject(lines.next()); lastReply = System.nanoTime();
                    if (message.optString("type").equals("pong") && pendingPing != 0) {
                        networkRttMs = (lastReply - pendingPing) / 1e6; pendingPing = 0;
                    }
                    if (message.optString("type").equals("error")) throw new IOException(message.optString("message", "PC 推流失败"));
                } catch (SocketTimeoutException timeout) {
                    if (System.nanoTime() - lastReply > 7_000_000_000L) throw new IOException("PC 心跳超时，请检查网络和推流端");
                }
            }
        } catch (Exception ex) {
            if (running && failure == null) failure = VideoDecoder.usefulMessage(ex);
        } finally {
            close();
            if (receiver != null && receiver != Thread.currentThread())
                try { receiver.join(500); } catch (InterruptedException ex) { Thread.currentThread().interrupt(); }
            VideoDecoder video = decoder; if (video != null) video.close();
            AudioPlayer player = audio; if (player != null) player.close();
            listener.closed(failure);
        }
    }

    private void receive(DatagramSocket socket, InetAddress peer, long session) {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);
        // One extra byte makes oversized datagrams distinguishable from valid 1200-byte packets.
        byte[] bytes = new byte[Wire.DATAGRAM + 1];
        DatagramPacket datagram = new DatagramPacket(bytes, bytes.length);
        long lastMediaNs = System.nanoTime();
        try {
            while (running) {
                long now;
                try {
                    datagram.setLength(bytes.length); socket.receive(datagram); now = System.nanoTime();
                    if (!datagram.getAddress().equals(peer)) continue;
                    Wire.Packet packet = Wire.parse(bytes, datagram.getLength(), session);
                    if (packet == null) { invalidPackets++; continue; }
                    lastMediaNs = now; receivedBytes += datagram.getLength();
                    if (packet.kind == Wire.VIDEO) {
                        videoProgress.packet(now);
                        packetStats.offer(packet, now);
                        assembler.offer(packet, now);
                    }
                    else if (audio != null) jitter.offer(packet, now);
                } catch (SocketTimeoutException timeout) { now = System.nanoTime(); }
                assembler.tick(now); jitter.tick(now); packetStats.tick(now);
                if (now - lastMediaNs > 5_000_000_000L) throw new IOException("5 秒未收到音视频数据，请检查 Windows 防火墙和局域网");
            }
        } catch (Exception ex) { if (running) fail(VideoDecoder.usefulMessage(ex)); }
    }

    private void fail(String message) { if (running) { failure = message; close(); } }

    VideoProgress.Stall pictureStall() {
        VideoDecoder video = decoder;
        if (!running || video == null) return VideoProgress.Stall.NONE;
        long submittedNs = video.lastSubmittedNs;
        return videoProgress.stall(System.nanoTime(), submittedNs);
    }

    boolean isRunning() { return running; }
    InetAddress localAddress() {
        Socket socket = tcp;
        return socket != null && socket.isConnected() && !socket.isClosed() ? socket.getLocalAddress() : null;
    }
    void setLabWindow(WifiLabWindow window) { packetStats.labWindow = window; }

    record LabCounts(long delivered, long submitted, long expected, long missing) {
        String since(LabCounts baseline) {
            return "delivered_approx=" + (delivered - baseline.delivered)
                    + " submitted_approx=" + (submitted - baseline.submitted)
                    + " observed_packets_finalized=" + (expected - baseline.expected)
                    + " missing_packets_finalized=" + (missing - baseline.missing);
        }
    }
    LabCounts labCounts() {
        VideoAssembler assembly = assembler;
        VideoDecoder video = decoder;
        VideoPacketStats.Snapshot packets = packetStats.snapshot();
        return new LabCounts(assembly == null ? 0 : assembly.delivered,
                video == null ? 0 : video.counters().submitted, packets.expected, packets.missing);
    }

    String stats() {
        long now = System.nanoTime(), bytes = receivedBytes;
        VideoDecoder video = decoder;
        DecoderCounters.Snapshot decoded = video == null ? DecoderCounters.Snapshot.EMPTY : video.counters();
        DecoderCounters.Snapshot window = decoded.since(previousDecode);
        VideoAssembler assembly = assembler;
        long assembled = assembly == null ? 0 : assembly.delivered;
        double seconds = Math.max(0.001, (now - previousStatsNs) / 1e9);
        double mbps = (bytes - previousBytes) * 8 / seconds / 1e6;
        double assembledFps = (assembled - previousAssembled) / seconds;
        previousBytes = bytes; previousDecode = decoded; previousAssembled = assembled; previousStatsNs = now;
        VideoAssembler.DeliveryTiming delivery = assembly == null ? null : assembly.takeDeliveryTiming();
        String assemblyTiming = delivery == null || delivery.samples == 0
                ? "收片组帧 / 有序等待：暂无送解样本"
                : String.format(Locale.US, "收片组帧 %.1f / %.1f ms · 有序等待 %.1f / %.1f ms（均/最大，%d 帧）",
                        delivery.assemblySumNs / (double) delivery.samples / 1e6, delivery.assemblyMaxNs / 1e6,
                        delivery.orderSumNs / (double) delivery.samples / 1e6, delivery.orderMaxNs / 1e6, delivery.samples);
        AudioPlayer player = audio;
        AudioJitter audioJitter = jitter;
        VideoPacketStats.Snapshot packets = packetStats.snapshot();
        String rtt = Double.isNaN(networkRttMs) ? "测量中" : String.format(Locale.US, "%.1f ms", networkRttMs);
        String loss = packets.expected == 0 ? "测量中" : String.format(Locale.US, "%.2f%%", packets.lossPercent());
        VideoDecoder.RenderTiming timing = video == null ? null : video.renderTiming();
        String surfaceTiming = timing == null || timing.samples == 0
                ? "Surface 回报：无有效样本（非光子）"
                : String.format(Locale.US, "提交→Surface %.1f / %.1f ms（均/最大，%d 样本）\n有序送解→Surface %.1f / %.1f ms（非光子）",
                        timing.surfaceMeanMs, timing.surfaceMaxMs, timing.samples, timing.receiveMeanMs, timing.receiveMaxMs);
        VideoDecoder.DecodeTiming decode = video == null ? null : video.decodeTiming;
        String decodeTiming = decode == null ? "电视解码：暂无样本"
                : String.format(Locale.US, "等送解码 %.1f ms · 解码至提交 %.1f ms（最近帧）",
                        decode.inputWaitMs, decode.codecOutputMs);
        return String.format(Locale.US,
                "HEVC  %d × %d  ·  目标 60 fps\n组帧 %.1f / 入解 %.1f / 解出 %.1f / 提交 %.1f fps\n解码器 %s  ·  %s\n%.1f Mbps  ·  RTT %s\n近期：丢旧画面 %d · 等关键帧跳过 %d · 刷新解码 %d\n近期：输入队列满 %d · 等输入超时 %d\n%s\n%s\n%s\n视频分片丢包 %s（累计 / FEC 前）\nFEC 恢复 %d  ·  视频断续 %d\n音频断续 %d  ·  播放重置 %d  ·  缓冲 %.0f ms\n单包丢失后直接续播 %d\n无效数据包 %d\n丢包仅统计已见帧；延迟非端到端",
                video == null || video.outputWidth == 0 ? config.width : video.outputWidth,
                video == null || video.outputHeight == 0 ? config.height : video.outputHeight,
                assembledFps, window.inputs / seconds, window.outputs() / seconds, window.submitted / seconds,
                video == null ? "初始化中" : video.codecName, video == null ? "" : video.lowLatencyLabel(),
                mbps, rtt, window.coalesced, window.keySkips,
                window.flushes, window.queueFull, window.inputTimeouts, assemblyTiming, decodeTiming, surfaceTiming, loss,
                assembly == null ? 0 : assembly.recovered, assembly == null ? 0 : assembly.lost,
                audioJitter == null ? 0 : audioJitter.gaps,
                player == null ? 0 : player.resets, player == null ? 0 : player.bufferFrames / 48.0,
                player == null ? 0 : player.isolatedSkips,
                invalidPackets);
    }

    @Override public void close() {
        running = false;
        AudioPlayer player = audio; if (player != null) player.stop();
        closeSockets();
    }
    private void closeSockets() {
        DatagramSocket datagram = udp; if (datagram != null) datagram.close();
        Socket socket = tcp; if (socket != null) try { socket.close(); } catch (IOException ignored) { }
    }
    private static void send(OutputStream stream, JSONObject message) throws IOException {
        stream.write((message.toString() + "\n").getBytes(StandardCharsets.UTF_8)); stream.flush();
    }
}
