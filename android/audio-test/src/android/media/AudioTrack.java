package android.media;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.CountDownLatch;

/** Test double for firmware buffer clamping, stalled startup and underrun feedback. */
public final class AudioTrack {
    public static final int MODE_STREAM = 1, PERFORMANCE_MODE_LOW_LATENCY = 1;
    public static final int STATE_INITIALIZED = 1, WRITE_NON_BLOCKING = 1;
    public static final int ERROR_DEAD_OBJECT = -6, ERROR_BAD_VALUE = -2;
    public static volatile int minimum, underruns, flushes, configured, capacity;
    public static volatile int builds, releases, plays, nextError, errorAfterShortWrite;
    public static volatile boolean failReplacement;
    public static volatile CountDownLatch replacementGate = new CountDownLatch(0);
    public static final List<String> trace = Collections.synchronizedList(new ArrayList<>());
    private final int id;
    private boolean released;

    private AudioTrack(int id) { this.id = id; }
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
        trace.clear();
        builds = releases = plays = nextError = errorAfterShortWrite = 0;
        failReplacement = false;
        replacementGate = new CountDownLatch(0);
        gate = new CountDownLatch(1);
    }

    public static int getMinBufferSize(int rate, int channels, int encoding) { return 3840; }
    public static final class Builder {
        public Builder setAudioAttributes(AudioAttributes attributes) { return this; }
        public Builder setAudioFormat(AudioFormat format) { return this; }
        public Builder setTransferMode(int mode) { return this; }
        public Builder setBufferSizeInBytes(int bytes) { capacity = Math.max(minimum, bytes / 4); return this; }
        public Builder setPerformanceMode(int mode) { return this; }
        public AudioTrack build() {
            int id = ++builds;
            trace.add("build:" + id);
            if (id > 1) {
                // Native initialization may not honor a Java interrupt. Model
                // that explicitly, retaining the worker's interrupted flag.
                boolean interrupted = false;
                while (true) {
                    try { replacementGate.await(); break; }
                    catch (InterruptedException ex) { interrupted = true; }
                }
                if (interrupted) Thread.currentThread().interrupt();
            }
            return new AudioTrack(id);
        }
    }

    public int getState() { return failReplacement && id > 1 ? 0 : STATE_INITIALIZED; }
    public void release() {
        if (released) throw new AssertionError("AudioTrack released twice");
        released = true;
        trace.add("release:" + id);
        releases++;
    }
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
    public void play() {
        if (released) throw new AssertionError("play on released AudioTrack");
        plays++;
    }
    public int write(byte[] bytes, int offset, int length, int mode) {
        if (released) throw new AssertionError("write on released AudioTrack");
        int error = nextError;
        if (error != 0) {
            nextError = 0;
            trace.add("error:" + id + ":" + offset + ":" + error);
            return error;
        }
        if (errorAfterShortWrite != 0) {
            length = 4;
            nextError = errorAfterShortWrite;
            errorAfterShortWrite = 0;
        }
        trace.add("write:" + id + ":" + bytes[offset] + ":" + offset + ":" + length);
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
