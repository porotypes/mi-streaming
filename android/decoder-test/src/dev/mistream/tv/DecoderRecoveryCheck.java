package dev.mistream.tv;

import android.media.MediaCodec;
import android.view.Surface;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/** Runs the real VideoDecoder worker against the controlled input side of MediaCodec. */
public final class DecoderRecoveryCheck {
    private static final int WAIT_SECONDS = 2;

    public static void main(String[] args) throws Exception {
        staleWaitPreservesRecoveryKey();
        currentWaitStillResets();
        System.out.println("Decoder recovery checks passed (stale wait and real timeout)");
    }

    private static void staleWaitPreservesRecoveryKey() throws Exception {
        AtomicReference<String> failure = new AtomicReference<>();
        CountDownLatch oldWaitEntered = new CountDownLatch(1);
        CountDownLatch finishOldWait = new CountDownLatch(1);
        try (VideoDecoder decoder = new VideoDecoder(new Surface(), 2560, 1440, 60, failure::set)) {
            MediaCodec codec = MediaCodec.current;
            decoder.offer(frame(1, true));
            expectQueued(codec, 1);
            codec.input = () -> {
                oldWaitEntered.countDown();
                try {
                    if (!finishOldWait.await(WAIT_SECONDS, TimeUnit.SECONDS))
                        throw new IllegalStateException("test never released old wait");
                } catch (InterruptedException interrupted) {
                    Thread.currentThread().interrupt();
                }
                return -1;
            };
            decoder.offer(frame(2, false));
            try {
                check(oldWaitEntered.await(WAIT_SECONDS, TimeUnit.SECONDS), "worker never entered old wait");
                decoder.gap();
                decoder.offer(frame(3, true));
                decoder.offer(frame(4, false));
                codec.input = () -> 0;
            } finally {
                finishOldWait.countDown();
            }
            expectQueued(codec, 3);
            expectQueued(codec, 4);
            check(decoder.counters().inputTimeouts == 0, "stale wait counted as timeout");
            check(decoder.counters().flushes == 1, "expected one flush for the real gap");
            check(failure.get() == null, failure.get());
        }
    }

    private static void currentWaitStillResets() throws Exception {
        AtomicReference<String> failure = new AtomicReference<>();
        try (VideoDecoder decoder = new VideoDecoder(new Surface(), 2560, 1440, 60, failure::set)) {
            MediaCodec codec = MediaCodec.current;
            decoder.offer(frame(1, true));
            expectQueued(codec, 1);
            codec.input = () -> -1;
            decoder.offer(frame(2, false));
            waitFor(() -> decoder.counters().inputTimeouts > 0);
            codec.input = () -> 0;
            decoder.offer(frame(3, false));
            decoder.offer(frame(4, true));
            expectQueued(codec, 4);
            DecoderCounters.Snapshot counters = decoder.counters();
            check(counters.inputTimeouts == 1 && counters.keySkips == 1 && counters.flushes == 1,
                    "genuine timeout should reset, skip the dependent frame and flush on keyframe");
            check(failure.get() == null, failure.get());
        }
    }

    private static VideoAssembler.Frame frame(long id, boolean key) {
        return new VideoAssembler.Frame(new byte[]{42}, id, id, System.nanoTime(), key);
    }

    private static void expectQueued(MediaCodec codec, long expected) throws InterruptedException {
        Long pts = codec.queued.poll(WAIT_SECONDS, TimeUnit.SECONDS);
        check(pts != null && pts == expected, "expected input PTS " + expected + ", got " + pts);
    }

    private static void waitFor(BooleanSupplier condition) throws InterruptedException {
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(WAIT_SECONDS);
        while (!condition.getAsBoolean() && System.nanoTime() < deadline) Thread.sleep(1);
        check(condition.getAsBoolean(), "timed out waiting for worker to count the genuine timeout");
    }

    private static void check(boolean ok, String message) {
        if (!ok) throw new AssertionError(message);
    }
}
