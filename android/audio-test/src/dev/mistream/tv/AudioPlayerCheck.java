package dev.mistream.tv;

import android.media.AudioTrack;
import java.lang.reflect.Field;
import java.nio.ByteBuffer;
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

    private static Wire.Packet wireAudio(int sequence, byte sample) {
        byte[] data = new byte[Wire.HEADER + 960];
        ByteBuffer.wrap(data).putInt(0x4d535431).put((byte) 1).put((byte) Wire.AUDIO)
                .putShort((short) 0).putLong(7).putInt(sequence).putShort((short) 0).putShort((short) 1)
                .putLong(sequence * 5000L).putInt(960).putShort((short) 960).putShort((short) 0);
        Arrays.fill(data, Wire.HEADER, data.length, sample);
        return Wire.parse(data, data.length, 7);
    }

    private static void endpointPauseWithContiguousSequence() throws Exception {
        try (AudioPlayer player = start(0)) {
            AudioJitter jitter = new AudioJitter(player::offer);
            AudioTrack.advancePlaybackHead = true;
            AudioTrack.gate.countDown();
            jitter.offer(wireAudio(10, (byte) 1), System.nanoTime());
            await(() -> AudioTrack.writes.size() == 1);
            // The host's first endpoint reopen waits at least 100 ms.
            Thread.sleep(100);
            jitter.offer(wireAudio(11, (byte) 2), System.nanoTime());
            await(() -> AudioTrack.writes.size() == 2);
            check(jitter.gaps == 0, "reopen does not manufacture packet loss");
            check(AudioTrack.flushes == 1 && AudioTrack.writes.equals(Arrays.asList(1, 2)),
                    "existing idle reset flushes native playback before new endpoint PCM");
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

    private static Wire.Packet audio(long sequence, long pts, int mark) {
        byte[] data = new byte[1000];
        java.nio.ByteBuffer.wrap(data).putInt(0x4d535431).put((byte) 1).put((byte) 2).putShort((short) 0)
                .putLong(7).putInt((int) sequence).putShort((short) 0).putShort((short) 1)
                .putLong(pts).putInt(960).putShort((short) 960).putShort((short) 0);
        Arrays.fill(data, 40, data.length, (byte) mark);
        Wire.Packet result = Wire.parse(data, data.length, 7);
        if (result == null) throw new AssertionError("bad PCM fixture");
        return result;
    }

    private static void jitterClassification() {
        var output = new java.util.ArrayList<AudioJitter.Continuity>();
        var markers = new java.util.ArrayList<Integer>();
        AudioJitter j = new AudioJitter((bytes, continuity, wait) -> { output.add(continuity); markers.add((int) bytes[0]); });
        j.offer(audio(0xffff_ffffL, 20000, 1), 0);
        j.offer(audio(1, 30000, 3), 5_000_000);
        j.tick(14_999_999);
        check(output.size() == 1, "same 10 ms reorder wait");
        j.tick(15_000_000);
        check(output.get(1) == AudioJitter.Continuity.ONE_MISSING, "one erasure across sequence wrap");
        j.offer(audio(0, 25000, 2), 16_000_000);
        check(markers.equals(Arrays.asList(1, 3)), "late packet ignored");
        j.offer(audio(3, 45000, 5), 20_000_000);
        j.tick(30_000_000);
        check(output.get(2) == AudioJitter.Continuity.RESET, "PTS re-anchor fails closed");
        j.offer(audio(6, 60000, 8), 40_000_000);
        j.tick(50_000_000);
        check(output.get(3) == AudioJitter.Continuity.RESET, "two missing remains a reset");
        j.offer(audio(8, 70000, 9), 90_000_000);
        j.tick(100_000_000);
        check(output.get(4) == AudioJitter.Continuity.RESET, "stale predecessor not eligible");
        j.offer(audio(10, 80000, 11), 105_000_000);
        j.offer(audio(9, 75000, 10), 111_000_000);
        check(markers.subList(5,7).equals(Arrays.asList(10,11)) &&
                output.subList(5,7).equals(Arrays.asList(AudioJitter.Continuity.CONTIGUOUS,
                        AudioJitter.Continuity.CONTIGUOUS)), "in-window reorder preserves real PCM");
    }

    private static void timeline(boolean baseline, boolean drained) throws Exception {
        try (AudioPlayer player = start(1440)) {
            AudioTrack.manualPlayback = true;
            AudioTrack.gate.countDown();
            AudioJitter jitter = new AudioJitter((b, c, w) -> {
                if (baseline && c == AudioJitter.Continuity.ONE_MISSING) player.offer(b, true);
                else player.offer(b, c, w);
            });
            AudioTrack track = AudioTrack.active;
            jitter.offer(audio(0, 10000, 1), 0);
            jitter.offer(audio(1, 15000, 2), 5_000_000);
            await(() -> AudioTrack.writes.size() >= 2);
            track.advance(240); // warm track and obtain a nonzero playback head
            for (int i = 2; i <= 4; ++i) {
                jitter.offer(audio(i, 10000 + i * 5000L, i + 1), 5_000_000L * i);
                int expected = i + 1;
                await(() -> AudioTrack.writes.size() == expected);
            }
            if (drained) track.advance(480); // start the loss with two packets / 10 ms queued
            jitter.offer(audio(6, 40000, 7), 30_000_000);
            track.advance(720); // playback clock advances 15 ms before the decision
            int decisionFrame = drained ? 1440 : 960;
            int mutedAtDecision = AudioTrack.mutedFrames;
            check(mutedAtDecision == (drained ? 240 : 0), "fixture underrun timing");
            jitter.tick(40_000_000);
            await(() -> AudioTrack.writes.contains(7));
            track.advance(960);
            int index = track.rendered.indexOf(7);
            check(index >= 0, "next PCM audibly reaches mocked output");
            int firstGood = track.renderedAt.get(index) - decisionFrame;
            if (baseline) {
                check(player.resets == 1 && track.discarded.size() == (drained ? 0 : 240) && firstGood == 0,
                        "current reset discards valid queued PCM, immediate next PCM");
            } else if (drained) {
                check(player.resets == 0 && player.isolatedSkips == 1 &&
                        track.discarded.isEmpty() && firstGood == 0, "drained track resumes real PCM without extra filler");
            } else {
                check(player.resets == 0 && player.isolatedSkips == 1 && track.discarded.isEmpty() &&
                        firstGood == 240, "preserve remaining real PCM, then immediately play next real packet");
                check(track.rendered.contains(5) && track.rendered.stream().noneMatch(v -> v == 0),
                        "preserve input PCM, do not synthesize filler");
            }
            System.out.printf("gap timeline reset=%s drained=%s: discarded %d frames, first real PCM +%.1f ms%n",
                    baseline, drained, track.discarded.size(), firstGood / 48.0);
        }
    }

    private static void noLossBytes() throws Exception {
        try (AudioPlayer player = start(0)) {
            AudioTrack.recordBytes = true;
            AudioTrack.advancePlaybackHead = true;
            AudioTrack.gate.countDown();
            Wire.Packet[] source = {audio(0, 10000, 1), audio(1, 15000, 2), audio(2, 20000, 3)};
            // Different left/right channels, low and high bytes, not a constant marker.
            for (int i = 0; i < 3; ++i)
                for (int j = 40; j < 1000; ++j) source[i].bytes[j] = (byte) (j * (i + 3));
            AudioJitter jitter = new AudioJitter(player::offer);
            jitter.offer(source[0], 0);
            jitter.offer(source[2], 5_000_000);
            jitter.offer(source[1], 9_000_000);
            await(() -> AudioTrack.payloads.size() == 3);
            for (int i = 0; i < 3; ++i)
                check(Arrays.equals(AudioTrack.payloads.get(i), Arrays.copyOfRange(source[i].bytes, 40, 1000)),
                        "reordered real PCM is byte-identical");
            check(player.resets == 0 && player.isolatedSkips == 0, "no-loss case avoids all recovery");
        }
    }

    private static void isolatedWithoutTrust() throws Exception {
        try (AudioPlayer player = start(0)) {
            AudioTrack.gate.countDown();
            player.offer(packet(1), false);
            await(() -> AudioTrack.writes.size() == 1);
            player.offer(packet(3), AudioJitter.Continuity.ONE_MISSING, 10_000_000L);
            await(() -> AudioTrack.writes.size() == 2);
            check(player.resets == 1 && player.isolatedSkips == 0, "zero/untrusted head uses old reset");
        }
        try (AudioPlayer player = start(0)) {
            for (int i = 1; i <= 6; i++) player.offer(packet(i), false);
            player.offer(packet(7), AudioJitter.Continuity.ONE_MISSING, 10_000_000L);
            AudioTrack.gate.countDown();
            await(() -> AudioTrack.writes.size() == 1);
            check(player.resets == 1 && AudioTrack.writes.equals(Arrays.asList(7)), "overflow has priority over a bridge");
        }
    }

    private static void staleOrDeadIsNotASkip() throws Exception {
        try (AudioPlayer player = start(1440)) {
            AudioTrack.advancePlaybackHead = true;
            AudioTrack.gate.countDown();
            player.offer(packet(1), false);
            await(() -> AudioTrack.writes.size() == 1);
            player.offer(packet(3), AudioJitter.Continuity.ONE_MISSING, 40_000_000L);
            await(() -> AudioTrack.writes.size() == 2);
            check(player.resets == 1 && player.isolatedSkips == 0, "old real PCM cannot preserve stale audio");
        }
        try (AudioPlayer player = start(0)) {
            AudioTrack.advancePlaybackHead = true;
            AudioTrack.gate.countDown();
            player.offer(packet(1), false);
            await(() -> AudioTrack.plays == 1);
            AudioTrack.nextError = AudioTrack.ERROR_DEAD_OBJECT;
            player.offer(packet(3), AudioJitter.Continuity.ONE_MISSING, 10_000_000L);
            await(() -> player.resets == 1);
            check(AudioTrack.builds == 2 && player.isolatedSkips == 0,
                    "endpoint death cannot be counted as a successful skip");
            player.offer(packet(4), false);
            await(() -> AudioTrack.plays == 2);
            check(AudioTrack.writes.equals(Arrays.asList(1, 4)), "no replay after failed track");
        }
    }

    public static void main(String[] args) throws Exception {
        overflow();
        expiration();
        moderateBurst();
        nativeBacklogGuard();
        underrunRecovery();
        stalledStartupRecovery();
        firmwareMinimum();
        endpointPauseWithContiguousSequence();
        replaceDeadTrack();
        fatalWritesAndFailedReplacement();
        stopDuringReplacement();
        jitterClassification();
        timeline(true, false);
        timeline(false, false);
        timeline(true, true);
        timeline(false, true);
        noLossBytes();
        isolatedWithoutTrust();
        staleOrDeadIsNotASkip();
        System.out.println("AudioPlayer mocked playback checks passed: " + checks);
    }
}
