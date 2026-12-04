package dev.mistream.tv;

import android.media.AudioTrack;
import java.lang.reflect.Field;
import java.util.Arrays;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;

/** Exercises the real playback worker against a controllable AudioTrack double. */
public final class AudioPlayerCheck {
    private static int checks;

    private static void check(boolean ok, String label) {
        checks++;
        if (!ok) throw new AssertionError(label);
    }

    private static AudioPlayer start(int firmwareMinimum) {
        AudioTrack.reset(firmwareMinimum);
        return new AudioPlayer(message -> { throw new AssertionError(message); });
    }

    private static byte[] packet(int value) {
        byte[] bytes = new byte[960];
        Arrays.fill(bytes, (byte) value);
        return bytes;
    }

    private static void await(BooleanSupplier condition) throws Exception {
        long deadline = System.nanoTime() + 2_000_000_000L;
        while (!condition.getAsBoolean()) {
            if (System.nanoTime() >= deadline) throw new AssertionError("worker timeout");
            Thread.sleep(1);
        }
    }

    private static void overflow() throws Exception {
        try (AudioPlayer player = start(0)) {
            check(player.bufferFrames == 480, "initial effective buffer is 10 ms");
            check(AudioTrack.capacity >= 1920, "allocation permits adaptive growth to 40 ms");
            // The double holds the worker before dequeue, making overflow deterministic.
            for (int i = 1; i <= 7; i++) player.offer(packet(i), false);
            AudioTrack.gate.countDown();
            await(() -> AudioTrack.writes.size() == 1);
            check(AudioTrack.writes.equals(Arrays.asList(7)), "overflow discards old packets");
            check(AudioTrack.flushes == 1, "overflow flushes native audio before newest");
        }
    }

    private static void expiration() throws Exception {
        try (AudioPlayer player = start(0)) {
            player.offer(packet(1), false);
            // Age pending PCM without relying on sleep precision.
            Field queue = AudioPlayer.class.getDeclaredField("queue");
            queue.setAccessible(true);
            Object stale = ((ArrayBlockingQueue<?>) queue.get(player)).peek();
            Field age = stale.getClass().getDeclaredField("queuedNs");
            age.setAccessible(true);
            age.setLong(stale, System.nanoTime() - 50_000_000L);
            player.offer(packet(2), false);
            AudioTrack.gate.countDown();
            await(() -> AudioTrack.writes.size() == 1);
            check(AudioTrack.writes.equals(Arrays.asList(2)), "expired single packet is never played");
        }
    }

    private static void moderateBurst() throws Exception {
        try (AudioPlayer player = start(0)) {
            for (int i = 1; i <= 5; i++) player.offer(packet(i), false);
            AudioTrack.gate.countDown();
            await(() -> AudioTrack.writes.size() == 5);
            check(AudioTrack.writes.equals(Arrays.asList(1, 2, 3, 4, 5)) && AudioTrack.flushes == 0,
                    "25 ms receive burst does not reset playback");
        }
        try (AudioPlayer player = start(0)) {
            player.offer(packet(1), false);
            Field queue = AudioPlayer.class.getDeclaredField("queue");
            queue.setAccessible(true);
            Object delayed = ((ArrayBlockingQueue<?>) queue.get(player)).peek();
            Field age = delayed.getClass().getDeclaredField("queuedNs");
            age.setAccessible(true);
            age.setLong(delayed, System.nanoTime() - 25_000_000L);
            AudioTrack.gate.countDown();
            await(() -> AudioTrack.writes.size() == 1);
            check(AudioTrack.flushes == 0, "moderately delayed packet survives scheduler jitter");
        }
    }

    private static void nativeBacklogGuard() throws Exception {
        try (AudioPlayer player = start(0)) {
            AudioTrack.gate.countDown();
            // The double holds the playback head at zero. Permit temporary head
            // reporting lag, then verify that a genuinely growing backlog resets.
            for (int i = 1; i <= 10; i++) {
                player.offer(packet(i), false);
                final int count = i;
                await(() -> AudioTrack.writes.size() >= count);
                if (i == 8) check(AudioTrack.flushes == 0, "native guard tolerates 40 ms of head lag");
            }
            check(AudioTrack.flushes == 1, "native guard still rejects growing backlog");
        }
    }

    private static void triggerGrowth(AudioPlayer player, int targetFrames) throws Exception {
        long deadline = System.nanoTime() + 2_000_000_000L;
        while (player.bufferFrames < targetFrames) {
            if (System.nanoTime() >= deadline) throw new AssertionError("buffer failed to recover from underruns");
            int before = AudioTrack.writes.size();
            AudioTrack.underruns++;
            player.offer(packet(1), false);
            await(() -> AudioTrack.writes.size() > before);
            Thread.sleep(2);
        }
    }

    private static void underrunRecovery() throws Exception {
        try (AudioPlayer player = start(0)) {
            AudioTrack.advancePlaybackHead = true;
            AudioTrack.gate.countDown();
            // Repeated arrivals tolerate scheduler stalls, without a real-time test runner.
            Thread.sleep(275);
            triggerGrowth(player, 720);
            check(player.bufferFrames == 720, "underrun expands target by 5 ms");
            triggerGrowth(player, 960);
            check(player.bufferFrames == 960, "second growth reaches 20 ms");
            triggerGrowth(player, 1920);
            check(player.bufferFrames == 1920, "continued underruns grow past 20 ms to 40 ms");
        }
    }

    private static void stalledStartupRecovery() throws Exception {
        try (AudioPlayer player = start(0)) {
            AudioTrack.stallBelowMixerPeriod = true;
            AudioTrack.gate.countDown();
            long deadline = System.nanoTime() + 2_000_000_000L;
            while (player.bufferFrames < 960) {
                if (System.nanoTime() >= deadline) throw new AssertionError("startup remained stalled below mixer period");
                player.offer(packet(1), false);
                Thread.sleep(5);
            }
            check(AudioTrack.underruns == 0, "startup recovery does not depend on underrun feedback");
            check(player.bufferFrames == 960 && AudioTrack.flushes > 0,
                    "write deadlines grow stalled startup through the 18 ms mixer floor");
        }
    }

    private static void firmwareMinimum() throws Exception {
        try (AudioPlayer player = start(3360)) {
            check(player.bufferFrames == 3360, "firmware minimum preserved");
            AudioTrack.gate.countDown();
            for (int i = 1; i <= 10; i++) {
                player.offer(packet(i), false);
                final int count = i;
                await(() -> AudioTrack.writes.size() >= count);
            }
            check(AudioTrack.flushes == 0, "firmware minimum does not cause reset before playback can start");
        }
    }

    private static void replaceDeadTrack() throws Exception {
        AtomicReference<String> failure = new AtomicReference<>();
        AudioTrack.reset(0);
        AudioTrack.replacementGate = new CountDownLatch(1);
        try (AudioPlayer player = new AudioPlayer(failure::set)) {
            AudioTrack.gate.countDown();
            player.offer(packet(1), false);
            await(() -> AudioTrack.plays == 1);
            AudioTrack.errorAfterShortWrite = AudioTrack.ERROR_DEAD_OBJECT;
            player.offer(packet(2), false);
            await(() -> AudioTrack.builds == 2);
            check(AudioTrack.trace.contains("write:1:2:0:4")
                    && AudioTrack.trace.contains("error:1:4:-6"), "dead object follows a real partial write");
            check(AudioTrack.releases == 1, "failed track released before replacement installation");
            player.offer(packet(3), false);
            player.offer(packet(4), false);
            AudioTrack.replacementGate.countDown();
            await(() -> player.resets == 1);
            player.offer(packet(5), false);
            await(() -> AudioTrack.plays == 2);
            check(AudioTrack.trace.contains("write:2:5:0:960")
                    && AudioTrack.writes.equals(Arrays.asList(1, 2, 5)),
                    "replacement only accepts new PCM, starts at offset zero");
            check(failure.get() == null && player.bufferFrames == 480 && AudioTrack.flushes == 0,
                    "successful rebuild preserves session and resets per-track state");
            AudioTrack.nextError = AudioTrack.ERROR_DEAD_OBJECT;
            player.offer(packet(6), false);
            await(() -> failure.get() != null);
            check(failure.get().contains("-6") && AudioTrack.builds == 2, "second failure never loops");
        } finally { AudioTrack.replacementGate.countDown(); }
        check(AudioTrack.releases == 2, "both tracks released exactly once");
    }

    private static void fatalWritesAndFailedReplacement() throws Exception {
        for (int error : new int[]{AudioTrack.ERROR_DEAD_OBJECT, AudioTrack.ERROR_BAD_VALUE}) {
            AudioTrack.reset(0);
            AtomicReference<String> failure = new AtomicReference<>();
            try (AudioPlayer player = new AudioPlayer(failure::set)) {
                AudioTrack.gate.countDown();
                if (error == AudioTrack.ERROR_BAD_VALUE) {
                    player.offer(packet(1), false);
                    await(() -> AudioTrack.plays == 1);
                }
                AudioTrack.nextError = error;
                player.offer(packet(2), false);
                await(() -> failure.get() != null);
                check(AudioTrack.builds == 1 && failure.get().contains(Integer.toString(error)),
                        "initial dead object and other negative writes stay fatal");
            }
            check(AudioTrack.releases == 1, "fatal initial track released");
        }
        AudioTrack.reset(0);
        AudioTrack.failReplacement = true;
        AtomicReference<String> failure = new AtomicReference<>();
        try (AudioPlayer player = new AudioPlayer(failure::set)) {
            AudioTrack.gate.countDown();
            player.offer(packet(1), false);
            await(() -> AudioTrack.plays == 1);
            AudioTrack.nextError = AudioTrack.ERROR_DEAD_OBJECT;
            player.offer(packet(2), false);
            await(() -> failure.get() != null);
            check(failure.get().contains("AudioTrack 重建失败"), "replacement failure stays visible");
        }
        check(AudioTrack.builds == 2 && AudioTrack.releases == 2, "failed replacement also released");
    }

    private static void stopDuringReplacement() throws Exception {
        AudioTrack.reset(0);
        AudioTrack.replacementGate = new CountDownLatch(1);
        AtomicReference<String> failure = new AtomicReference<>();
        try (AudioPlayer player = new AudioPlayer(failure::set)) {
            AudioTrack.gate.countDown();
            player.offer(packet(1), false);
            await(() -> AudioTrack.plays == 1);
            AudioTrack.nextError = AudioTrack.ERROR_DEAD_OBJECT;
            player.offer(packet(2), false);
            await(() -> AudioTrack.builds == 2);
            player.stop();
            player.offer(packet(3), false);
            AudioTrack.replacementGate.countDown();
        } finally { AudioTrack.replacementGate.countDown(); }
        check(AudioTrack.releases == 2 && AudioTrack.plays == 1 && failure.get() == null,
                "Stop suppresses playback and errors, still releases a late native open");
    }

    public static void main(String[] args) throws Exception {
        overflow();
        expiration();
        moderateBurst();
        nativeBacklogGuard();
        underrunRecovery();
        stalledStartupRecovery();
        firmwareMinimum();
        replaceDeadTrack();
        fatalWritesAndFailedReplacement();
        stopDuringReplacement();
        System.out.println("AudioPlayer mocked playback checks passed: " + checks);
    }
}
