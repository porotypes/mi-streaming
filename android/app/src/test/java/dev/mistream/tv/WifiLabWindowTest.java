package dev.mistream.tv;

public final class WifiLabWindowTest {
    private static final long SEC = WifiLabWindow.SECOND;
    private static int checks;

    private static void has(String actual, String... expected) {
        for (String item : expected) {
            if (!actual.contains(item)) throw new AssertionError(item + " absent: " + actual);
            checks++;
        }
    }
    private static Wire.Packet packet(long frame, int fragment, int flags) {
        return new Wire.Packet(new byte[1], Wire.VIDEO, flags, 1, frame, fragment,
                2, frame * 16667, 1200, 1);
    }

    public static void main(String[] args) {
        WifiLabWindow smooth = new WifiLabWindow(10 * SEC, 40 * SEC, 60);
        WifiLabWindow batched = new WifiLabWindow(10 * SEC, 40 * SEC, 60);
        for (int i = 0; i < 1800; i++) {
            long now = 10 * SEC + i * SEC / 60;
            smooth.complete(now);
            batched.complete(i % 60 < 4 ? (10 + i / 60) * SEC + 62_000_000 : now);
        }
        smooth.complete(40 * SEC);  // end is exclusive
        has(smooth.summary(), "pre_fec_complete=1800", "target_at_60fps=1800", "gaps=1799",
                "p50_ms=17", "p95_ms=17", "p99_ms=17", "gt_two_periods=0");
        has(batched.summary(), "pre_fec_complete=1800", "p50_ms=17", "p99_ms=79", "gt_two_periods=29");

        WifiLabWindow missing = new WifiLabWindow(0, SEC, 60);
        has(missing.summary(), "pre_fec_complete=0", "p99_ms=NA", "leading_ms=1000.000", "trailing_ms=1000.000");
        missing.complete(-1);
        missing.complete(500_000_000);
        missing.complete(499_000_000);  // backwards timestamps rejected
        has(missing.summary(), "pre_fec_complete=1", "p99_ms=NA", "leading_ms=500.000", "trailing_ms=500.000");

        WifiLabWindow observed = new WifiLabWindow(0, SEC, 60);
        VideoPacketStats stats = new VideoPacketStats();
        stats.labWindow = observed;
        stats.offer(packet(10, 1, 0), 1);
        stats.offer(packet(10, 1, 0), 2);
        stats.offer(packet(10, 2, Wire.PARITY), 3);
        has(observed.summary(), "pre_fec_complete=0");
        stats.offer(packet(10, 0, 0), 4);
        stats.offer(packet(10, 0, 0), 5);
        stats.offer(packet(12, 0, 0), 6);
        stats.offer(packet(12, 1, 0), 60_000_000);
        stats.tick(400_000_000);
        stats.offer(packet(12, 1, 0), 500_000_000);
        has(observed.summary(), "pre_fec_complete=2", "gaps=1", "gt_two_periods=1");
        if (stats.snapshot().expected != 4 || stats.snapshot().missing != 0)
            throw new AssertionError("whole absent frame must not invent packet totals");
        checks++;
        System.out.println("Wi-Fi lab: " + checks + " checks passed");
    }
}
