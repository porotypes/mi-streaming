package dev.mistream.tv;

import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.util.Log;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.TimeUnit;

/** Bound both packet count and age; stale PCM must not accumulate behind AudioTrack. */
final class AudioPlayer implements AutoCloseable {
    private static final long MAX_QUEUE_AGE_NS = 40_000_000L;
    private static final int PACKET_FRAMES = 240;
    private static final int INITIAL_BUFFER_FRAMES = PACKET_FRAMES * 2;
    private static final int MAX_TUNED_BUFFER_FRAMES = PACKET_FRAMES * 8;
    private static final int MAX_NATIVE_BACKLOG_FRAMES = PACKET_FRAMES * 8;
    private static final class Chunk {
        final byte[] bytes;
        final boolean reset, isolated;
        final long reorderWaitNs;
        final String resetReason;
        final long queuedNs = System.nanoTime();
        Chunk(byte[] bytes, String resetReason, boolean isolated, long reorderWaitNs) {
            this.bytes = bytes; this.resetReason = resetReason; this.reset = resetReason != null;
            this.isolated = isolated; this.reorderWaitNs = reorderWaitNs;
        }
    }
    // Six packets tolerate a 30 ms receive burst without adding a prebuffer:
    // each packet is still submitted as soon as it arrives.
    private final ArrayBlockingQueue<Chunk> queue = new ArrayBlockingQueue<>(6);
    // Owned by the playback worker after initial construction.
    private AudioTrack track;
    private final Thread worker;
    private final VideoDecoder.Listener listener;
    private volatile boolean running = true;
    volatile long resets, isolatedSkips;
    volatile int bufferFrames;

    AudioPlayer(VideoDecoder.Listener listener) {
        this.listener = listener;
        track = openTrack();
        worker = new Thread(this::run, "mi-pcm-play"); worker.start();
    }

    private AudioTrack openTrack() {
        int min = AudioTrack.getMinBufferSize(48000, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT);
        if (min <= 0) throw new IllegalStateException("电视不支持 48 kHz 双声道 PCM 播放");
        AudioTrack opened = new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
                .setAudioFormat(new AudioFormat.Builder().setSampleRate(48000).setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setBufferSizeInBytes(Math.max(min, MAX_TUNED_BUFFER_FRAMES * 4))
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY).build();
        try {
            if (opened.getState() != AudioTrack.STATE_INITIALIZED)
                throw new IllegalStateException("AudioTrack 初始化失败");
            // Keep the allocation large enough for conservative firmware, but limit
            // the effective write buffer to 10 ms where the output device allows it.
            opened.setBufferSizeInFrames(INITIAL_BUFFER_FRAMES);
            bufferFrames = opened.getBufferSizeInFrames();
            return opened;
        } catch (RuntimeException error) {
            try { opened.release(); } catch (RuntimeException releaseError) { error.addSuppressed(releaseError); }
            throw error;
        }
    }

    private void releaseTrack(boolean flushBeforeRelease) {
        AudioTrack previous = track;
        track = null;
        if (previous == null) return;
        if (flushBeforeRelease) try { previous.pause(); previous.flush(); } catch (RuntimeException ignored) { }
        previous.release();
    }

    void offer(byte[] data, boolean discontinuity) {
        offer(data, discontinuity ? AudioJitter.Continuity.RESET : AudioJitter.Continuity.CONTIGUOUS, 0);
    }

    synchronized void offer(byte[] data, AudioJitter.Continuity continuity, long reorderWaitNs) {
        if (!running) return;
        boolean reset = continuity == AudioJitter.Continuity.RESET;
        if (reset || queue.remainingCapacity() == 0) {
            queue.clear(); queue.offer(new Chunk(data, reset ? "discontinuity" : "offer-overflow", false, 0));
        } else queue.offer(new Chunk(data, null, continuity == AudioJitter.Continuity.ONE_MISSING, reorderWaitNs));
    }

    private void run() {
        long written = 0, previousHead = 0;
        long lastPacket = 0;
        long lastGrowth = System.nanoTime();
        boolean playing = false;
        boolean established = false;
        boolean replaced = false;
        try {
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_AUDIO);
            int previousUnderruns = track.getUnderrunCount();
            playback:
            while (running) {
                Chunk chunk = queue.poll(10, TimeUnit.MILLISECONDS);
                if (!running) break;
                if (chunk == null) continue;
                long now = System.nanoTime();
                // A bounded packet count alone is not enough after a scheduler
                // stall: even a single packet may already be too old to play.
                if (now - chunk.queuedNs >= MAX_QUEUE_AGE_NS) {
                    if (playing || written != 0) {
                        resetPlayback("age", chunk, written, lastPacket);
                        written = previousHead = 0; playing = false;
                    }
                    continue;
                }
                int underruns = track.getUnderrunCount();
                if (playing && !chunk.reset && lastPacket != 0 && now - lastPacket < MAX_QUEUE_AGE_NS
                        && underruns > previousUnderruns && now - lastGrowth >= 250_000_000L
                        && bufferFrames < MAX_TUNED_BUFFER_FRAMES) {
                    // Some TV mixers consume 18 ms per cycle. Allow two such
                    // periods instead of pinning an underrunning device at 20 ms.
                    if (growBuffer("underrun")) lastGrowth = now;
                }
                previousUnderruns = underruns;
                long played = Integer.toUnsignedLong(track.getPlaybackHeadPosition());
                // Playback-head updates may lag a native mixer period.
                // Keep 10 ms of headroom and the proven 40 ms floor.
                String resetReason = chunk.reset ? chunk.resetReason
                        : lastPacket != 0 && now - lastPacket > 50_000_000L ? "idle"
                        : written - played > Math.max(bufferFrames + PACKET_FRAMES * 2, MAX_NATIVE_BACKLOG_FRAMES)
                                ? "native-backlog" : null;
                long backlog = written - played;
                // Zero, regression, or impossible backlog cannot prove a healthy queue.
                long ageNs = now - chunk.queuedNs + chunk.reorderWaitNs;
                if (resetReason == null && chunk.isolated) {
                    boolean trusted = playing && played > 0 && played >= previousHead
                            && backlog >= 0 && backlog <= bufferFrames
                            && ageNs + (backlog * 1_000_000L / 48) < MAX_QUEUE_AGE_NS;
                    if (!trusted) resetReason = "isolated-untrusted";
                }
                previousHead = played;
                if (resetReason != null) {
                    resetPlayback(resetReason, chunk, written, lastPacket);
                    written = previousHead = 0; playing = false;
                }
                lastPacket = now;
                int offset = 0;
                long deadline = chunk.queuedNs + MAX_QUEUE_AGE_NS;
                while (offset < chunk.bytes.length && running) {
                    if (System.nanoTime() >= deadline) {
                        long timeoutNow = System.nanoTime();
                        long head = Integer.toUnsignedLong(track.getPlaybackHeadPosition());
                        if (!queue.isEmpty() && bufferFrames < MAX_TUNED_BUFFER_FRAMES
                                && ((head == 0 && written > 0) || timeoutNow - lastGrowth >= 250_000_000L)) {
                            // An effective buffer smaller than a mixer cycle can
                            // stall startup before the first underrun is reported.
                            // Each 40 ms write deadline may grow that stalled track;
                            // normal playback keeps the 250 ms growth interval.
                            if (growBuffer("write-timeout")) lastGrowth = timeoutNow;
                        }
                        resetPlayback("write-timeout", chunk, written, lastPacket);
                        written = previousHead = 0; playing = false; break;
                    }
                    int count = track.write(chunk.bytes, offset, chunk.bytes.length - offset, AudioTrack.WRITE_NON_BLOCKING);
                    if (count == AudioTrack.ERROR_DEAD_OBJECT && established && !replaced) {
                        // A successful partial write may precede DEAD_OBJECT. Never
                        // replay its tail or any packets queued during the rebuild.
                        replaced = true;
                        releaseTrack(false);
                        if (!running) break playback;
                        try {
                            track = openTrack();
                        } catch (RuntimeException error) {
                            throw new IllegalStateException("AudioTrack 重建失败: " +
                                    VideoDecoder.usefulMessage(error), error);
                        }
                        if (!running) break playback;
                        written = previousHead = 0;
                        lastPacket = 0;
                        lastGrowth = System.nanoTime();
                        previousUnderruns = track.getUnderrunCount();
                        playing = false;
                        synchronized (this) {
                            if (!running) break playback;
                            // Serialize the freshness boundary with the receiver.
                            queue.clear();
                            resets++;
                        }
                        Log.i("MiAudio", "reset=dead-object bufferMs=" + bufferFrames / 48.0);
                        continue playback;
                    }
                    if (count < 0) throw new IllegalStateException("AudioTrack 写入错误 " + count);
                    offset += count; written += count / 4;
                    if (!playing && offset > 0 && running) { track.play(); playing = true; }
                    if (playing && offset == chunk.bytes.length) {
                        established = true;
                        if (chunk.isolated && resetReason == null) isolatedSkips++;
                    }
                    if (count == 0) {
                        Thread.sleep(1);
                    }
                }
            }
        } catch (InterruptedException ignored) {
        } catch (Exception ex) {
            if (running) listener.failure("音频播放失败: " + VideoDecoder.usefulMessage(ex));
        } finally {
            try { releaseTrack(true); }
            catch (RuntimeException ex) { Log.i("MiAudio", "AudioTrack release failed"); }
        }
    }

    private boolean growBuffer(String reason) {
        int previous = bufferFrames;
        track.setBufferSizeInFrames(Math.min(MAX_TUNED_BUFFER_FRAMES, previous + PACKET_FRAMES));
        bufferFrames = track.getBufferSizeInFrames();
        if (bufferFrames <= previous) return false;
        Log.i("MiAudio", "grow=" + reason + " oldMs=" + previous / 48.0
                + " bufferMs=" + bufferFrames / 48.0 + " capacityMs=" + track.getBufferCapacityInFrames() / 48.0);
        return true;
    }

    private void resetPlayback(String reason, Chunk chunk, long written, long lastPacket) {
        // Emit only on recovery, never for every PCM packet. Keep raw head and
        // written counts so native flush/underrun position behavior is visible.
        long now = System.nanoTime();
        long played = Integer.toUnsignedLong(track.getPlaybackHeadPosition());
        Log.i("MiAudio", "reset=" + reason + " ageMs=" + (now - chunk.queuedNs) / 1_000_000.0
                + " written=" + written + " played=" + played
                + " backlogMs=" + (written - played) / 48.0 + " bufferMs=" + bufferFrames / 48.0
                + " idleMs=" + (lastPacket == 0 ? 0 : (now - lastPacket) / 1_000_000.0)
                + " pending=" + queue.size() + " underruns=" + track.getUnderrunCount());
        track.pause(); track.flush(); resets++;
    }

    synchronized void stop() {
        if (!running) return;
        running = false; queue.clear(); worker.interrupt();
    }
    @Override public void close() {
        stop();
        if (Thread.currentThread() != worker) try { worker.join(1000); } catch (InterruptedException ex) { Thread.currentThread().interrupt(); }
    }
}
