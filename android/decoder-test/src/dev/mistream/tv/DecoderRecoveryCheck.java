package dev.mistream.tv;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Build;
import android.view.Surface;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/** Runs the real VideoDecoder worker against the controlled input side of MediaCodec. */
public final class DecoderRecoveryCheck {
    private static final int WAIT_SECONDS = 2;

    public static void main(String[] args) throws Exception {
        lowLatencyConfigIsIsolated();
        staleWaitPreservesRecoveryKey();
        currentWaitStillResets();
        System.out.println("Decoder recovery checks passed (stale wait and real timeout)");
    }

    private static void lowLatencyConfigIsIsolated() throws Exception {
        int oldApi = Build.VERSION.SDK_INT;
        MediaCodecInfo[] oldCodecs = MediaCodecList.infos;
        MediaCodecInfo generic = new MediaCodecInfo("generic", false);
        MediaCodecInfo advertised = new MediaCodecInfo("advertised", true);
        Surface surface = new Surface();
        try {
            MediaCodecList.infos = new MediaCodecInfo[]{generic, advertised};
            Build.VERSION.SDK_INT = 35;
            Map<String, Integer> normal = configured(surface, false, "advertised", "已请求低延迟");
            check(Integer.valueOf(1).equals(normal.remove(MediaFormat.KEY_LOW_LATENCY)), "normal arm must request 1");
            Map<String, Integer> comparison = configured(surface, true, "advertised", "兼容测试：不请求低延迟");
            check(normal.equals(comparison), "A/B changed a second format key");
            check(!comparison.containsKey(MediaFormat.KEY_LOW_LATENCY), "comparison must omit the key, not write 0");
            MediaCodecList.infos = new MediaCodecInfo[]{generic};
            check(normal.equals(configured(surface, false, "generic", "低延迟未请求")), "no advertised feature");
            Build.VERSION.SDK_INT = 29;
            MediaCodecList.infos = new MediaCodecInfo[]{advertised};
            check(normal.equals(configured(surface, false, "advertised", "低延迟未请求")), "API 29 wrote the API 30 key");
            check(normal.equals(configured(surface, true, "advertised", "兼容测试：不请求低延迟")), "API 29 comparison");
            System.out.println("Decoder configuration A/B passed (same selected codec, format and Surface apart from low-latency key)");
        } finally {
            Build.VERSION.SDK_INT = oldApi;
            MediaCodecList.infos = oldCodecs;
        }
    }

    private static Map<String, Integer> configured(Surface surface, boolean omit, String name, String label) throws Exception {
        try (VideoDecoder decoder = new VideoDecoder(surface, 2560, 1440, 60, omit,
                message -> { throw new AssertionError(message); })) {
            check(decoder.codecName.equals(name), "unexpected codec selection: " + decoder.codecName);
            check(decoder.lowLatencyLabel().equals(label), "overlay must report requested, not presumed effective mode");
            MediaCodec codec = MediaCodec.current;
            check(codec.configuredSurface == surface && MediaFormat.MIMETYPE_VIDEO_HEVC.equals(codec.configured.mime),
                    "decoder changed Surface or video MIME type");
            return new HashMap<>(codec.configured.integers);
        }
    }

    private static void staleWaitPreservesRecoveryKey() throws Exception {
        AtomicReference<String> failure = new AtomicReference<>();
        CountDownLatch oldWaitEntered = new CountDownLatch(1);
        CountDownLatch finishOldWait = new CountDownLatch(1);
        try (VideoDecoder decoder = new VideoDecoder(new Surface(), 2560, 1440, 60, false, failure::set)) {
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
        try (VideoDecoder decoder = new VideoDecoder(new Surface(), 2560, 1440, 60, false, failure::set)) {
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
