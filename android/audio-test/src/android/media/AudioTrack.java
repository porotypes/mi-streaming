package android.media;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.CountDownLatch;

/** Test double for firmware buffer clamping, stalled startup and underrun feedback. */
public final class AudioTrack {
    public static final int MODE_STREAM = 1, PERFORMANCE_MODE_LOW_LATENCY = 1;
    public static final int STATE_INITIALIZED = 1, WRITE_NON_BLOCKING = 1;
    public static volatile int minimum, underruns, flushes, configured, capacity;
    public static volatile boolean stallBelowMixerPeriod, advancePlaybackHead;
    private int queuedFrames, submittedFrames;
    public static final List<Integer> writes = Collections.synchronizedList(new ArrayList<>());
    public static volatile CountDownLatch gate = new CountDownLatch(1);

    public static void reset(int floor) {
        minimum = floor;
        underruns = flushes = configured = capacity = 0;
        stallBelowMixerPeriod = false;
        advancePlaybackHead = false;
        writes.clear();
        gate = new CountDownLatch(1);
    }

    public static int getMinBufferSize(int rate, int channels, int encoding) { return 3840; }
    public static final class Builder {
        public Builder setAudioAttributes(AudioAttributes attributes) { return this; }
        public Builder setAudioFormat(AudioFormat format) { return this; }
        public Builder setTransferMode(int mode) { return this; }
        public Builder setBufferSizeInBytes(int bytes) { capacity = Math.max(minimum, bytes / 4); return this; }
        public Builder setPerformanceMode(int mode) { return this; }
        public AudioTrack build() { return new AudioTrack(); }
    }

    public int getState() { return STATE_INITIALIZED; }
    public void release() { }
    public int setBufferSizeInFrames(int frames) { return configured = Math.min(capacity, Math.max(minimum, frames)); }
    public int getBufferSizeInFrames() { return configured; }
    public int getBufferCapacityInFrames() { return capacity; }
    public int getUnderrunCount() {
        try { gate.await(); }
        catch (InterruptedException error) { Thread.currentThread().interrupt(); }
        return underruns;
    }
    public int getPlaybackHeadPosition() { return advancePlaybackHead ? submittedFrames : 0; }
    public void pause() { }
    public void flush() { queuedFrames = submittedFrames = 0; flushes++; }
    public void play() { }
    public int write(byte[] bytes, int offset, int length, int mode) {
        if (stallBelowMixerPeriod && configured < 864) {
            int available = configured - queuedFrames;
            if (available < length / 4) return 0;
            queuedFrames += length / 4;
        }
        submittedFrames += length / 4;
        writes.add((int) bytes[offset]);
        return length;
    }
}
