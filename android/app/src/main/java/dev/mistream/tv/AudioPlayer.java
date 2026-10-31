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
        final boolean reset;
        final String resetReason;
        final long queuedNs = System.nanoTime();
        Chunk(byte[] bytes, String resetReason) {
            this.bytes = bytes; this.resetReason = resetReason; this.reset = resetReason != null;
        }
    }
    // Six packets tolerate a 30 ms receive burst without adding a prebuffer:
    // each packet is still submitted as soon as it arrives.
    private final ArrayBlockingQueue<Chunk> queue = new ArrayBlockingQueue<>(6);
    private final AudioTrack track;
    private final Thread worker;
    private final VideoDecoder.Listener listener;
    private volatile boolean running = true;
    volatile long resets;
    volatile int bufferFrames;

    AudioPlayer(VideoDecoder.Listener listener) {
        this.listener = listener;
        int min = AudioTrack.getMinBufferSize(48000, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT);
        if (min <= 0) throw new IllegalStateException("电视不支持 48 kHz 双声道 PCM 播放");
        track = new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
                .setAudioFormat(new AudioFormat.Builder().setSampleRate(48000).setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setBufferSizeInBytes(Math.max(min, MAX_TUNED_BUFFER_FRAMES * 4))
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY).build();
        if (track.getState() != AudioTrack.STATE_INITIALIZED) { track.release(); throw new IllegalStateException("AudioTrack 初始化失败"); }
        // Keep the allocation large enough for conservative firmware, but limit
        // the effective write buffer to 10 ms where the output device allows it.
        track.setBufferSizeInFrames(INITIAL_BUFFER_FRAMES);
        bufferFrames = track.getBufferSizeInFrames();
        worker = new Thread(this::run, "mi-pcm-play"); worker.start();
    }

    synchronized void offer(byte[] data, boolean discontinuity) {
        if (!running) return;
        if (discontinuity || queue.remainingCapacity() == 0) {
            queue.clear(); queue.offer(new Chunk(data, discontinuity ? "discontinuity" : "offer-overflow"));
        } else queue.offer(new Chunk(data, null));
    }

    private void run() {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_AUDIO);
        long written = 0;
        long lastPacket = 0;
        long lastGrowth = System.nanoTime();
        int previousUnderruns = track.getUnderrunCount();
        boolean playing = false;
        try {
            while (running) {
                Chunk chunk = queue.poll(10, TimeUnit.MILLISECONDS);
                if (chunk == null) continue;
                long now = System.nanoTime();
                // A bounded packet count alone is not enough after a scheduler
                // stall: even a single packet may already be too old to play.
                if (now - chunk.queuedNs >= MAX_QUEUE_AGE_NS) {
                    if (playing || written != 0) {
                        resetPlayback("age", chunk, written, lastPacket);
                        written = 0; playing = false;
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
                if (resetReason != null) {
                    resetPlayback(resetReason, chunk, written, lastPacket);
                    written = 0; playing = false;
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
                        written = 0; playing = false; break;
                    }
                    int count = track.write(chunk.bytes, offset, chunk.bytes.length - offset, AudioTrack.WRITE_NON_BLOCKING);
                    if (count < 0) throw new IllegalStateException("AudioTrack 写入错误 " + count);
                    offset += count; written += count / 4;
                    if (!playing && offset > 0) { track.play(); playing = true; }
                    if (count == 0) {
                        Thread.sleep(1);
                    }
                }
            }
        } catch (InterruptedException ignored) {
        } catch (Exception ex) {
            if (running) listener.failure("音频播放失败: " + VideoDecoder.usefulMessage(ex));
        } finally {
            try { track.pause(); track.flush(); } catch (Exception ignored) { }
            track.release();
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

    @Override public void close() {
        running = false; queue.clear(); worker.interrupt();
        if (Thread.currentThread() != worker) try { worker.join(1000); } catch (InterruptedException ex) { Thread.currentThread().interrupt(); }
    }
}
