package dev.mistream.tv;

import java.util.ArrayList;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.function.LongSupplier;

/** Bounded ordered HEVC access-unit assembly, single receive-thread ownership. */
final class VideoAssembler {
    static final long DEADLINE_NS = 35_000_000L;
    static final long MAX_ASSEMBLY_NS = 200_000_000L;
    interface Sink {
        void frame(Frame frame);
        void gap();
    }
    static final class Frame {
        final byte[] bytes;
        final long id, pts, receivedNs; // Legacy drain-trigger time, not packet reception.
        final boolean key;
        Frame(byte[] bytes, long id, long pts, long receivedNs, boolean key) {
            this.bytes = bytes; this.id = id; this.pts = pts; this.receivedNs = receivedNs; this.key = key;
        }
    }
    static final class DeliveryTiming {
        final long samples, assemblySumNs, assemblyMaxNs, orderSumNs, orderMaxNs;
        DeliveryTiming(long samples, long assemblySumNs, long assemblyMaxNs, long orderSumNs, long orderMaxNs) {
            this.samples = samples;
            this.assemblySumNs = assemblySumNs; this.assemblyMaxNs = assemblyMaxNs;
            this.orderSumNs = orderSumNs; this.orderMaxNs = orderMaxNs;
        }
    }
    private static final class Assembly {
        final long id, pts, firstNs;
        long lastNewNs, completedNs;
        final boolean key;
        final byte[] data;
        final boolean[] seen;
        final byte[][] parities = new byte[2][];
        int received;
        boolean repaired;
        boolean complete;
        Assembly(Wire.Packet p, long now) {
            id = p.id; pts = p.pts; key = p.key(); firstNs = now; lastNewNs = now;
            data = new byte[p.size]; seen = new boolean[p.count];
        }
    }
    private final LinkedHashMap<Long, Assembly> pending = new LinkedHashMap<>();
    private final LinkedHashMap<Long, Boolean> discarded = new LinkedHashMap<>();
    private final Sink sink;
    private final LongSupplier timingClock;
    private final Object timingLock = new Object();
    private long timingSamples, assemblySumNs, assemblyMaxNs, orderSumNs, orderMaxNs;
    private boolean waitingKey = true;
    private long expected;
    volatile long recovered, lost, malformed, delivered;

    VideoAssembler(Sink sink) { this(sink, System::nanoTime); }

    // Only diagnostics use this clock. Expiry and decoder timing keep the replayable "now".
    VideoAssembler(Sink sink, LongSupplier timingClock) {
        this.sink = sink; this.timingClock = timingClock;
    }

    DeliveryTiming takeDeliveryTiming() {
        synchronized (timingLock) {
            DeliveryTiming snapshot = new DeliveryTiming(timingSamples, assemblySumNs, assemblyMaxNs, orderSumNs, orderMaxNs);
            timingSamples = assemblySumNs = assemblyMaxNs = orderSumNs = orderMaxNs = 0;
            return snapshot;
        }
    }

    private void recordDelivery(Assembly a, long handedOffNs) {
        long assemblyNs = a.completedNs - a.firstNs;
        long orderNs = handedOffNs - a.completedNs;
        if (assemblyNs < 0 || orderNs < 0) return;
        synchronized (timingLock) {
            timingSamples++;
            assemblySumNs += assemblyNs; assemblyMaxNs = Math.max(assemblyMaxNs, assemblyNs);
            orderSumNs += orderNs; orderMaxNs = Math.max(orderMaxNs, orderNs);
        }
    }

    void offer(Wire.Packet p, long now) {
        if (p.kind != Wire.VIDEO) return;
        if (discarded.containsKey(p.id)) return;
        if (!waitingKey && Wire.distance(p.id, expected) >= 0x8000_0000L) return;
        if (!waitingKey && Wire.distance(p.id, expected) > 32) discontinuity();
        Assembly a = pending.get(p.id);
        if (a == null) {
            if (pending.size() >= 8) {
                // A full window is evidence that an expected frame cannot be delivered in budget.
                discontinuity();
            }
            a = new Assembly(p, now);
            pending.put(p.id, a);
        } else if (a.pts != p.pts || a.key != p.key() || a.data.length != p.size || a.seen.length != p.count) {
            malformed++; return;
        }
        if (a.complete) { drain(now); return; }
        if (p.parity()) {
            int stripe = p.oddParity() ? 1 : 0;
            if (a.parities[stripe] == null) {
                a.parities[stripe] = new byte[Wire.PAYLOAD];
                System.arraycopy(p.bytes, Wire.HEADER, a.parities[stripe], 0, Wire.PAYLOAD);
                a.lastNewNs = now;
            }
        } else if (!a.seen[p.index]) {
            System.arraycopy(p.bytes, Wire.HEADER, a.data, p.index * Wire.PAYLOAD, p.length);
            a.seen[p.index] = true;
            a.received++;
            a.lastNewNs = now;
        }
        if (a.seen.length - a.received <= 2 && a.received < a.seen.length) {
            recover(a, 1);
            if (a.received == a.seen.length - 1) recover(a, 0);
        }
        if (a.received == a.seen.length) {
            a.complete = true;
            if (a.repaired) recovered++;
        }
        if (a.complete) a.completedNs = timingClock.getAsLong();
        drain(now);
    }

    private static void recover(Assembly a, int stripe) {
        byte[] repair = a.parities[stripe];
        if (repair == null) return;
        int missing = -1, step = stripe == 0 ? 1 : 2;
        for (int i = stripe; i < a.seen.length; i += step) {
            if (a.seen[i]) continue;
            if (missing >= 0) return;
            missing = i;
        }
        if (missing < 0) return;
        for (int i = stripe; i < a.seen.length; i += step) {
            if (!a.seen[i]) continue;
            int offset = i * Wire.PAYLOAD, count = Math.min(Wire.PAYLOAD, a.data.length - offset);
            for (int j = 0; j < count; j++) repair[j] ^= a.data[offset + j];
        }
        int offset = missing * Wire.PAYLOAD;
        System.arraycopy(repair, 0, a.data, offset, Math.min(Wire.PAYLOAD, a.data.length - offset));
        a.seen[missing] = true;
        a.received++;
        a.repaired = true;
    }

    void tick(long now) { drain(now); }

    private void drain(long now) {
        if (waitingKey) {
            Assembly key = null;
            Iterator<Assembly> iterator = pending.values().iterator();
            while (iterator.hasNext()) {
                Assembly a = iterator.next();
                if (a.complete && a.key) { key = a; break; }
                if (expired(a, now)) { iterator.remove(); discard(a.id); if (!a.complete) lost++; }
            }
            if (key == null) return;
            expected = key.id;
            waitingKey = false;
            long first = expected;
            pending.entrySet().removeIf(e -> Wire.distance(e.getKey(), first) >= 0x8000_0000L);
        }
        while (true) {
            Assembly a = pending.get(expected);
            if (a != null && a.complete) {
                pending.remove(expected);
                Frame frame = new Frame(a.data, a.id, a.pts, now, a.key);
                long handedOffNs = timingClock.getAsLong();
                sink.frame(frame);
                recordDelivery(a, handedOffNs);
                delivered++; expected = Wire.next(expected);
                continue;
            }
            // A complete random-access frame no longer depends on the missing predecessor.
            // Resume immediately instead of holding it behind the 35 ms reorder deadline.
            // Keep following P frames, but never feed any P frame across the skipped gap.
            Assembly readyKey = null;
            for (Assembly entry : pending.values()) {
                long distance = Wire.distance(entry.id, expected);
                if (entry.key && entry.complete && distance > 0 && distance < 0x8000_0000L
                        && (readyKey == null || distance > Wire.distance(readyKey.id, expected))) readyKey = entry;
            }
            if (readyKey != null) {
                long restart = readyKey.id;
                Iterator<Assembly> entries = pending.values().iterator();
                while (entries.hasNext()) {
                    Assembly entry = entries.next();
                    if (Wire.distance(entry.id, restart) >= 0x8000_0000L) {
                        discard(entry.id); entries.remove();
                    }
                }
                lost++; sink.gap(); expected = restart;
                continue;
            }
            // A paced large I-frame may take >35 ms to serialize. Keep it while NEW fragments
            // make progress, but cap total assembly age to 200 ms; duplicates cannot extend it.
            boolean timedOut;
            if (a != null) timedOut = expired(a, now);
            else {
                long oldest = Long.MAX_VALUE;
                for (Assembly entry : pending.values()) oldest = Math.min(oldest, entry.firstNs);
                timedOut = oldest != Long.MAX_VALUE && now - oldest >= DEADLINE_NS;
            }
            if (timedOut) {
                // Keep a completed future random-access frame so recovery need not wait another GOP.
                ArrayList<Assembly> keys = new ArrayList<>();
                for (Assembly entry : pending.values()) if (entry.key && entry.complete) keys.add(entry);
                discontinuity();
                for (Assembly key : keys) { discarded.remove(key.id); pending.put(key.id, key); }
                if (!keys.isEmpty()) drain(now);
            }
            return;
        }
    }

    private void discontinuity() {
        for (long id : pending.keySet()) discard(id);
        pending.clear(); waitingKey = true; lost++; sink.gap();
    }
    private void discard(long id) {
        discarded.put(id, true);
        while (discarded.size() > 64) discarded.remove(discarded.keySet().iterator().next());
    }
    private boolean expired(Assembly a, long now) {
        return now - a.lastNewNs >= DEADLINE_NS || now - a.firstNs >= MAX_ASSEMBLY_NS;
    }
}
