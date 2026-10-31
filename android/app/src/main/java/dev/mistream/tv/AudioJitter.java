package dev.mistream.tv;

import java.util.LinkedHashMap;

/** At most 8 PCM packets, at most 10 ms of reordering. Never conceal a long gap with backlog. */
final class AudioJitter {
    interface Sink { void frame(byte[] bytes, boolean discontinuity); }
    private static final class Chunk {
        final byte[] bytes = new byte[960];
        final long arrival;
        Chunk(Wire.Packet p, long now) { System.arraycopy(p.bytes, Wire.HEADER, bytes, 0, 960); arrival = now; }
    }
    private final LinkedHashMap<Long, Chunk> pending = new LinkedHashMap<>();
    private final Sink sink;
    private boolean started, reset;
    private long expected;
    volatile long gaps;
    AudioJitter(Sink sink) { this.sink = sink; }
    void offer(Wire.Packet p, long now) {
        if (p.kind != Wire.AUDIO) return;
        if (!started) { expected = p.id; started = true; }
        long delta = Wire.distance(p.id, expected);
        if (delta >= 0x8000_0000L) return;
        if (delta > 8 || pending.size() >= 8) {
            pending.clear(); expected = p.id; reset = true; gaps++;
        }
        if (!pending.containsKey(p.id)) pending.put(p.id, new Chunk(p, now));
        tick(now);
    }
    void tick(long now) {
        while (true) {
            Chunk chunk = pending.remove(expected);
            if (chunk != null) {
                sink.frame(chunk.bytes, reset); reset = false; expected = Wire.next(expected); continue;
            }
            long first = Long.MAX_VALUE, best = expected, bestDelta = Long.MAX_VALUE;
            for (java.util.Map.Entry<Long, Chunk> entry : pending.entrySet()) {
                first = Math.min(first, entry.getValue().arrival);
                long delta = Wire.distance(entry.getKey(), expected);
                if (delta < bestDelta) { best = entry.getKey(); bestDelta = delta; }
            }
            if (first != Long.MAX_VALUE && now - first >= 10_000_000L) {
                expected = best; reset = true; gaps++; continue;
            }
            return;
        }
    }
}
