package dev.mistream.tv;

/** Recent video milestones; does not infer the cause of a stall or actual screen scanout. */
final class VideoProgress {
    static final long NEVER = Long.MIN_VALUE;
    static final long STALL_NS = 2_000_000_000L;
    enum Stall { NONE, NO_VIDEO, NO_ASSEMBLED_FRAME, NO_SURFACE_SUBMISSION }

    // Both inputs are written only by the UDP receiver. UI polling reads the snapshots.
    private volatile long lastPacketNs = NEVER;
    private volatile long lastFrameNs = NEVER;

    void packet(long now) { lastPacketNs = now; }
    void assembled(long now) { lastFrameNs = now; }

    Stall stall(long now, long lastSubmittedNs) {
        // Startup has its own indication. Only warn after at least one successful submission.
        if (lastSubmittedNs == NEVER || recent(now, lastSubmittedNs)) return Stall.NONE;
        if (!recent(now, lastPacketNs)) return Stall.NO_VIDEO;
        if (!recent(now, lastFrameNs)) return Stall.NO_ASSEMBLED_FRAME;
        return Stall.NO_SURFACE_SUBMISSION;
    }

    private static boolean recent(long now, long milestone) {
        // A receiver may advance after the UI samples now; treat that as recent too.
        return milestone != NEVER && now - milestone < STALL_NS;
    }
}
