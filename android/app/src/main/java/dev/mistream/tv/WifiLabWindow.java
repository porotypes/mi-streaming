package dev.mistream.tv;

import java.util.Locale;

/** Receiver monotonic time only. Counts last unique original fragments, before ordered delivery. */
final class WifiLabWindow implements VideoPacketStats.CompletionObserver {
    static final long SECOND = 1_000_000_000L;
    private static final long MS = 1_000_000L;
    private final long start, end;
    private final int fps;
    private final int[] bins = new int[1002];
    private long first, last, max;
    private int frames, longGaps;

    WifiLabWindow(long start, long end, int fps) {
        this.start = start; this.end = end; this.fps = fps;
    }

    @Override public synchronized void complete(long now) {
        if (now < start || now >= end || (frames != 0 && now < last)) return;
        if (frames != 0) {
            long gap = now - last;
            bins[(int) Math.min(bins.length - 1, (gap + MS - 1) / MS)]++;
            if (gap * fps > 2 * SECOND) longGaps++;
            max = Math.max(max, gap);
        } else first = now;
        last = now;
        frames++;
    }

    private String percentile(int percentile) {
        if (frames < 2) return "NA";
        int rank = ((frames - 1) * percentile + 99) / 100;
        for (int i = 0; i < bins.length; ++i) {
            rank -= bins[i];
            if (rank <= 0) return i == bins.length - 1 ? ">1000" : Integer.toString(i);
        }
        return "NA";
    }

    synchronized String summary() {
        long expected = (end - start) * fps / SECOND;
        return String.format(Locale.US, "pre_fec_complete=%d target_at_%dfps=%d gaps=%d "
                        + "p50_ms=%s p95_ms=%s p99_ms=%s gt_two_periods=%d max_ms=%.3f "
                        + "leading_ms=%.3f trailing_ms=%.3f",
                frames, fps, expected, Math.max(0, frames - 1), percentile(50), percentile(95),
                percentile(99), longGaps, max / 1e6,
                (frames == 0 ? end - start : first - start) / 1e6,
                (frames == 0 ? end - start : end - last) / 1e6);
    }
}
