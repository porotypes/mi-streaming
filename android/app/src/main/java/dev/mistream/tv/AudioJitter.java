package dev.mistream.tv;

import java.util.LinkedHashMap;

/** At most 8 PCM packets, at most 10 ms of reordering. Never conceal a long gap with backlog. */
final class AudioJitter {
    enum Continuity { CONTIGUOUS, ONE_MISSING, RESET }
    interface Sink { void frame(byte[] bytes, Continuity continuity, long waitedNs); }
    private static final long REORDER_NS = 10_000_000L;
    private static final long RECENT_NS = 40_000_000L;
    private static final class Chunk {
        final byte[] bytes = new byte[960];
        final long arrival, pts;
        Chunk(Wire.Packet p, long now) { System.arraycopy(p.bytes, Wire.HEADER, bytes, 0, 960); arrival = now; pts = p.pts; }
    }
    private final LinkedHashMap<Long, Chunk> pending = new LinkedHashMap<>();
    private final Sink sink;
    private boolean started;
    private Continuity next = Continuity.CONTIGUOUS;
    private long expected, lastPts = -1, lastArrival;
    volatile long gaps;
    AudioJitter(Sink sink) { this.sink = sink; }
    void offer(Wire.Packet p, long now) {
        if (p.kind != Wire.AUDIO) return;
        if (!started) { expected = p.id; started = true; }
        long delta = Wire.distance(p.id, expected);
        if (delta >= 0x8000_0000L) return;
        if (delta > 8 || pending.size() >= 8) {
            pending.clear(); expected = p.id; next = Continuity.RESET; gaps++;
        }
        if (!pending.containsKey(p.id)) pending.put(p.id, new Chunk(p, now));
        tick(now);
    }
    void tick(long now) {
        while (true) {
            Chunk chunk = pending.remove(expected);
            if (chunk != null) {
                sink.frame(chunk.bytes, next, Math.max(0, now - chunk.arrival));
                next = Continuity.CONTIGUOUS;
                lastPts = chunk.pts; lastArrival = chunk.arrival;
                expected = Wire.next(expected); continue;
            }
            long first = Long.MAX_VALUE, best = expected, bestDelta = Long.MAX_VALUE;
            for (java.util.Map.Entry<Long, Chunk> entry : pending.entrySet()) {
                first = Math.min(first, entry.getValue().arrival);
                long delta = Wire.distance(entry.getKey(), expected);
                if (delta < bestDelta) { best = entry.getKey(); bestDelta = delta; }
            }
            if (first != Long.MAX_VALUE && now - first >= REORDER_NS) {
                Chunk later = pending.get(best);
                // Sequence distance and timestamp must agree. A producer re-anchor,
                // stale timeline, or gap of several packets remains a real reset.
                next = bestDelta == 1 && lastPts >= 0 && later.pts - lastPts == 10_000
                        && now - lastArrival < RECENT_NS && now - later.arrival < RECENT_NS
                        ? Continuity.ONE_MISSING : Continuity.RESET;
                expected = best; gaps++; continue;
            }
            return;
        }
    }
}
