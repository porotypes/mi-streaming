package dev.mistream.tv;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

public final class ReplayCheck {
    static int checks;

    static void check(boolean value, String label) {
        if (!value) throw new AssertionError(label);
        checks++;
    }

    static void reject(byte[] invalid, String label) throws Exception {
        try { ReplayClip.load(new ByteArrayInputStream(invalid)); }
        catch (IOException expected) { checks++; return; }
        throw new AssertionError(label + " accepted");
    }

    static final class Fake implements ReplayPacer.Clock, ReplayPacer.Sink {
        long time, pauseAt = Long.MAX_VALUE, last = Long.MIN_VALUE / 2;
        int frames, gaps, marks;
        boolean canceled;
        @Override public long now() { return time; }
        @Override public void sleep(long ns) {
            time += ns;
            if (time >= pauseAt) { time += 49_000_000; pauseAt = Long.MAX_VALUE; }
        }
        @Override public void mark(boolean start) {
            check(start == (marks == 0), "ordered boundaries");
            marks++;
        }
        @Override public void offer(int i, long now) {
            check(now - last >= 8_000_000, "never burst missed frames");
            last = now;
            if (++frames == 6 && canceled) time += 30_000_000;
        }
        @Override public void lost() { gaps++; }
    }

    public static void main(String[] args) throws Exception {
        byte[] file = Files.readAllBytes(Path.of(args[0]));
        ReplayClip clip = ReplayClip.load(new ByteArrayInputStream(file));
        check(clip.bytes.length == 360, "all AUs present");
        check(clip.sha256.equals(args[1]), "bitstream digest equals separate raw file");
        for (int i = 0; i < ReplayClip.COUNT; i++)
            check(clip.randomAccess[i] == (i % 30 == 0), "known recurring IDR");
        byte[] invalid = file.clone();
        invalid[0] = 0;
        reject(invalid, "bad magic");
        invalid = file.clone();
        ByteBuffer.wrap(invalid).putInt(8, ReplayClip.MAX_BYTES + 1);
        reject(invalid, "oversized total");
        invalid = file.clone();
        ByteBuffer.wrap(invalid).putInt(44, -1);
        reject(invalid, "negative frame length");
        invalid = file.clone();
        ByteBuffer.wrap(invalid).putInt(44, Integer.MAX_VALUE);
        reject(invalid, "oversized frame length");
        invalid = file.clone();
        invalid[12] ^= 1;
        reject(invalid, "bad digest");
        reject(Arrays.copyOf(file, file.length - 1), "truncated");
        reject(Arrays.copyOf(file, file.length + 1), "trailing bytes");
        Fake clock = new Fake();
        ReplayPacer.Summary normal = ReplayPacer.run(clock, () -> true, clock);
        check(clock.frames == 360 && clock.marks == 2 && clock.gaps == 0, "on-time replay");
        check(normal.offeredInWindow == 240 && normal.missedTotal == 0 && normal.maxLateNs == 0, "ideal counts");
        check(ReplayPacer.offsetNanos(300) - ReplayPacer.offsetNanos(60) == 4_000_000_000L,
                "exact steady-state denominator");
        Fake delayed = new Fake();
        delayed.pauseAt = 2_000_000_000L;
        ReplayPacer.Summary delayedResult = ReplayPacer.run(delayed, () -> true, delayed);
        check(delayed.gaps == 1 && delayedResult.missedUntilWindowEnd == 3, "skip expired input after blocking");
        check(delayedResult.offeredInWindow == 237 && delayedResult.maxLateNs >= 40_000_000,
                "late worker invalidates the steady-state result");
        Fake stopped = new Fake();
        stopped.canceled = true;
        check(ReplayPacer.run(stopped, () -> stopped.frames < 6, stopped) == null && stopped.frames == 6,
                "cancellation stops offers");
        System.out.println("Replay fixture and feeder: " + checks + " checks passed");
    }
}
