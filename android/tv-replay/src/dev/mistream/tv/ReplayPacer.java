package dev.mistream.tv;

import java.util.function.BooleanSupplier;

final class ReplayPacer {
    static final int WINDOW_FIRST = 60, WINDOW_END = 300;
    static final long MAX_LATE_NS = 8_000_000L;
    interface Clock {
        long now();
        void sleep(long ns);
    }
    interface Sink {
        void mark(boolean start);
        void offer(int index, long now);
        void lost();
    }
    static final class Summary {
        int offeredInWindow, missedUntilWindowEnd, missedTotal;
        long maxLateNs;
    }

    static long offsetNanos(int index) {
        return index * 1_000_000_000L / ReplayClip.FPS;
    }

    static Summary run(Clock clock, BooleanSupplier running, Sink sink) {
        long start = clock.now() + 100_000_000L;
        Summary result = new Summary();
        boolean inGap = false;
        for (int frame = 0; frame < ReplayClip.COUNT; frame++) {
            long due = start + offsetNanos(frame);
            long now = clock.now();
            while (running.getAsBoolean() && due - now > 0) {
                clock.sleep(Math.min(due - now, 10_000_000L));
                now = clock.now();
            }
            if (!running.getAsBoolean()) return null;
            // Snapshot before this frame enters the queue. A late feed invalidates rate inference.
            if (frame == WINDOW_FIRST) sink.mark(true);
            if (frame == WINDOW_END) sink.mark(false);
            now = clock.now();
            if (frame < WINDOW_END) result.maxLateNs = Math.max(result.maxLateNs, now - due);
            if (now - due > MAX_LATE_NS) {
                result.missedTotal++;
                if (frame < WINDOW_END) result.missedUntilWindowEnd++;
                if (!inGap) sink.lost();
                inGap = true;
                continue;
            }
            inGap = false;
            sink.offer(frame, now);
            if (frame >= WINDOW_FIRST && frame < WINDOW_END) result.offeredInWindow++;
        }
        return result;
    }
}
