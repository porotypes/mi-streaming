package dev.mistream.tv;

/** Exercise diagnostic accounting for normal and delayed codec/receiver events. */
public final class DecoderCountersTest {
    private static void expect(long expected, long actual, String label) {
        if (expected != actual) throw new AssertionError(label + ": expected " + expected + ", got " + actual);
    }

    public static void main(String[] args) {
        DecoderCounters counters = new DecoderCounters();
        DecoderCounters.Snapshot before = counters.snapshot();
        for (int i = 0; i < 3; i++) counters.input();
        // Three ready pictures. The decoder renders only the newest one.
        counters.outputBatch(2, true);
        DecoderCounters.Snapshot current = counters.snapshot();
        DecoderCounters.Snapshot burst = current.since(before);
        expect(3, burst.inputs, "accepted codec inputs");
        expect(3, burst.outputs(), "available codec outputs");
        expect(2, burst.coalesced, "superseded outputs");
        expect(1, burst.submitted, "Surface submissions");

        counters.queueFull();
        counters.keySkip();
        counters.keySkip();
        counters.inputTimeout();
        counters.flushed();
        // One valid picture was already superseded; a generation change
        // invalidated the replacement before it could reach the Surface.
        counters.outputBatch(1, false);
        DecoderCounters.Snapshot recovery = counters.snapshot().since(current);
        expect(0, recovery.inputs, "nothing new submitted to the codec");
        expect(1, recovery.outputs(), "only the valid superseded output");
        expect(1, recovery.coalesced, "superseded before the generation change");
        expect(0, recovery.submitted, "no stale submission");
        expect(2, recovery.keySkips, "non-key pictures discarded during recovery");
        expect(1, recovery.queueFull, "queue pressure event");
        expect(1, recovery.inputTimeouts, "codec input timeout");
        expect(1, recovery.flushes, "actual codec flush");
        expect(0, counters.snapshot().since(counters.snapshot()).outputs(), "idle window");
        System.out.println("DecoderCountersTest passed");
    }
}
