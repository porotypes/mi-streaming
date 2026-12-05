package dev.mistream.tv;

import java.io.DataInputStream;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;

final class RepairCheck {
    static final long SESSION = 0xaabbccddeeff0011L;
    static final class Sink implements VideoAssembler.Sink {
        byte[] picture;
        int delivered;
        @Override public void frame(VideoAssembler.Frame frame) { picture = frame.bytes; delivered++; }
        @Override public void gap() {}
    }

    static Wire.Packet[] read(String file) throws Exception {
        ArrayList<Wire.Packet> packets = new ArrayList<>();
        try (InputStream stream = Files.newInputStream(Path.of(file)); DataInputStream in = new DataInputStream(stream)) {
            for (int high; (high = in.read()) >= 0;) {
                int length = (high << 8) | in.readUnsignedByte();
                byte[] b = in.readNBytes(length);
                Wire.Packet p = Wire.parse(b, b.length, SESSION);
                if (length != b.length || p == null) throw new AssertionError("bad fixture packet");
                packets.add(p);
            }
        }
        return packets.toArray(new Wire.Packet[0]);
    }

    static long simulate(Wire.Packet[] packets, int first, int second, boolean expect, boolean checkBytes) {
        Sink sink = new Sink();
        VideoAssembler assembly = new VideoAssembler(sink);
        long t = 0, cost = 0;
        for (Wire.Packet p : packets) {
            if (p.index == first || p.index == second) continue;
            if (!checkBytes && p.parity() && p.index > p.count) {
                long start = System.nanoTime();
                assembly.offer(p, t);
                cost = System.nanoTime() - start;
            } else assembly.offer(p, t);
            t += 1_000;
        }
        if (sink.delivered != (expect ? 1 : 0)) throw new AssertionError("expected completion=" + expect);
        if (checkBytes && expect) {
            for (int i = 0; i < sink.picture.length; i++) {
                byte expected = (byte) ((i * 31) ^ (i / 13));
                if (sink.picture[i] != expected) throw new AssertionError("incorrect byte " + i);
            }
        }
        return cost;
    }

    public static void main(String[] args) throws Exception {
        Wire.Packet[] odd = read(args[0]), weighted = read(args[1]);
        int count = weighted[0].count, size = weighted[0].size;
        if (odd[0].count != count || odd[0].size != size) throw new AssertionError("fixture mismatch");
        for (int i = 0; i <= count; i++)
            if (!Arrays.equals(odd[i].bytes, weighted[i].bytes)) throw new AssertionError("full XOR or source changed");
        if (weighted[count + 1].index != count + 2 || odd[count + 1].index != count + 1)
            throw new AssertionError("parity discriminator must differ");
        simulate(odd, 0, 2, false, true);
        simulate(weighted, 0, 2, true, true);
        simulate(weighted, 1, 3, true, true);
        simulate(weighted, 0, count - 1, true, true);
        simulate(weighted, count - 1, count, true, true); // weighted-only single, including short tail
        simulate(weighted, 0, count + 2, true, true); // full-XOR single, same old equation
        simulate(weighted, -1, -2, true, true);
        if (count > 256) simulate(weighted, 0, 256, true, true);

        int warm = size >= 4_000_000 ? 120 : 360, n = size >= 4_000_000 ? 120 : 300;
        long[][] costs = new long[2][n];
        for (int i = 0; i < warm + n; i++) {
            for (int j = 0; j < 2; j++) {
                int mode = (i + j) % 2;
                long nanos = simulate(mode == 0 ? odd : weighted, 0, 1, true, false);
                if (i >= warm) costs[mode][i - warm] = nanos;
            }
        }
        for (int mode = 0; mode < 2; mode++) {
            Arrays.sort(costs[mode]);
            System.out.printf("%d,%d,%d,%d,%d%n", size, mode, costs[mode][n / 2 - 1],
                    costs[mode][(95 * n + 99) / 100 - 1], costs[mode][(99 * n + 99) / 100 - 1]);
        }
    }
}

/** Compile against the unmodified client, not the temporary weighted overlay. */
final class LegacyParityCheck {
    public static void main(String[] args) throws Exception {
        int ignored = 0, accepted = 0;
        try (DataInputStream in = new DataInputStream(Files.newInputStream(Path.of(args[0])))) {
            for (int high; (high = in.read()) >= 0;) {
                int size = (high << 8) | in.readUnsignedByte();
                byte[] datagram = in.readNBytes(size);
                if (datagram.length != size) throw new AssertionError("short wire fixture");
                Wire.Packet packet = Wire.parse(datagram, size, RepairCheck.SESSION);
                if (packet == null) {
                    if ((Wire.u16(datagram, 6) & Wire.PARITY) == 0
                            || Wire.u16(datagram, 20) != Wire.u16(datagram, 22) + 2)
                        throw new AssertionError("legacy could not read data or full XOR");
                    ignored++;
                } else accepted++;
            }
        }
        if (ignored != 1 || accepted <= 2) throw new AssertionError("bad legacy compatibility");
    }
}
