package dev.mistream.tv;

/** Diagnostics only. Output and submission counts are published together per drain. */
final class DecoderCounters {
    static final class Snapshot {
        final long inputs, submitted, coalesced, keySkips, queueFull, inputTimeouts, flushes;

        Snapshot(long inputs, long submitted, long coalesced, long keySkips, long queueFull, long inputTimeouts, long flushes) {
            this.inputs = inputs; this.submitted = submitted; this.coalesced = coalesced;
            this.keySkips = keySkips; this.queueFull = queueFull; this.inputTimeouts = inputTimeouts;
            this.flushes = flushes;
        }
        static final Snapshot EMPTY = new Snapshot(0, 0, 0, 0, 0, 0, 0);

        long outputs() { return submitted + coalesced; }

        Snapshot since(Snapshot previous) {
            return new Snapshot(inputs - previous.inputs, submitted - previous.submitted,
                    coalesced - previous.coalesced, keySkips - previous.keySkips,
                    queueFull - previous.queueFull, inputTimeouts - previous.inputTimeouts,
                    flushes - previous.flushes);
        }
    }

    private long inputs, submitted, coalesced, keySkips, queueFull, inputTimeouts, flushes;

    synchronized void input() { inputs++; }
    synchronized void keySkip() { keySkips++; }
    synchronized void queueFull() { queueFull++; }
    synchronized void inputTimeout() { inputTimeouts++; }
    synchronized void flushed() { flushes++; }

    synchronized void outputBatch(int replaced, boolean sentToSurface) {
        coalesced += replaced;
        if (sentToSurface) submitted++;
    }

    synchronized Snapshot snapshot() {
        return new Snapshot(inputs, submitted, coalesced, keySkips, queueFull, inputTimeouts, flushes);
    }
}
