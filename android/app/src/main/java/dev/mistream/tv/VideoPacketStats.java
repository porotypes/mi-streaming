package dev.mistream.tv;

import java.util.BitSet;
import java.util.Iterator;
import java.util.LinkedHashMap;

/** Pre-FEC video data-packet loss estimate for observed frames, owned by the receive thread.
 * Wait for reordering independently of decoder deadlines. Entirely unseen frames have unknown
 * packet counts and are not included; parity packets establish a frame but are not data packets.
 */
final class VideoPacketStats {
    static final long WINDOW_NS = 250_000_000L;
    private static final int MAX_PENDING = 64;
    static final class Snapshot {
        final long expected, missing;
        Snapshot(long expected, long missing) { this.expected = expected; this.missing = missing; }
        double lossPercent() { return expected == 0 ? 0 : missing * 100.0 / expected; }
    }
    private static final class Frame {
        final long firstNs, pts;
        final int count, size;
        final BitSet seen;
        Frame(Wire.Packet p, long now) {
            firstNs = now; pts = p.pts; count = p.count; size = p.size; seen = new BitSet(count);
        }
    }
    private final LinkedHashMap<Long, Frame> pending = new LinkedHashMap<>();
    private boolean haveNewest;
    private long newest;
    private long nextExpiryNs = Long.MAX_VALUE;
    interface CompletionObserver { void complete(long now); }
    volatile CompletionObserver labWindow;
    private volatile Snapshot snapshot = new Snapshot(0, 0);

    Snapshot snapshot() { return snapshot; }

    void offer(Wire.Packet packet, long now) {
        if (packet.kind != Wire.VIDEO) return;
        tick(now);
        boolean advances = !haveNewest || Wire.distance(packet.id, newest) < 0x8000_0000L && packet.id != newest;
        if (advances) {
            newest = packet.id; haveNewest = true;
        }
        // Late duplicates outside our bounded sequence window cannot recreate finalized frames.
        if (Wire.distance(newest, packet.id) >= MAX_PENDING) return;
        Frame frame = pending.get(packet.id);
        if (frame == null) {
            // A finalized ID is retained as a tombstone until it leaves the sequence window.
            if (pending.containsKey(packet.id)) return;
            frame = new Frame(packet, now);
            pending.put(packet.id, frame);
            nextExpiryNs = Math.min(nextExpiryNs, now + WINDOW_NS);
        }
        if (frame.count != packet.count || frame.size != packet.size || frame.pts != packet.pts) return;
        if (!packet.parity()) {
            CompletionObserver lab = labWindow;
            boolean newForLab = lab != null && !frame.seen.get(packet.index);
            frame.seen.set(packet.index);
            if (newForLab && frame.seen.cardinality() == frame.count) lab.complete(now);
        }
        if (!advances) return;
        Iterator<java.util.Map.Entry<Long, Frame>> iterator = pending.entrySet().iterator();
        while (iterator.hasNext()) {
            java.util.Map.Entry<Long, Frame> entry = iterator.next();
            if (Wire.distance(newest, entry.getKey()) >= MAX_PENDING) {
                if (entry.getValue() != null) finish(entry.getValue());
                iterator.remove();
            }
        }
    }

    void tick(long now) {
        if (now < nextExpiryNs) return;
        nextExpiryNs = Long.MAX_VALUE;
        for (java.util.Map.Entry<Long, Frame> entry : pending.entrySet()) {
            Frame frame = entry.getValue();
            if (frame != null && now - frame.firstNs >= WINDOW_NS) {
                finish(frame); entry.setValue(null);
            } else if (frame != null) {
                nextExpiryNs = Math.min(nextExpiryNs, frame.firstNs + WINDOW_NS);
            }
        }
    }

    private void finish(Frame frame) {
        Snapshot previous = snapshot;
        snapshot = new Snapshot(previous.expected + frame.count,
                previous.missing + frame.count - frame.seen.cardinality());
    }
}
