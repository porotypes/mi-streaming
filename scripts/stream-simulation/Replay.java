package dev.mistream.tv;
import java.io.*;
import java.nio.file.*;
import java.util.*;

public class Replay {
    public static void main(String[] args) throws Exception {
        List<Long> ids = new ArrayList<>();
        int[] gaps = {0};
        VideoAssembler assembler = new VideoAssembler(new VideoAssembler.Sink() {
            public void gap() { gaps[0]++; }
            public void frame(VideoAssembler.Frame f) { ids.add(f.id); }
        });
        try (DataInputStream in = new DataInputStream(Files.newInputStream(Path.of(args[0])))) {
            for (int i = in.readInt(); i > 0; --i) {
                long time = in.readLong();
                byte[] bytes = in.readNBytes(in.readUnsignedShort());
                Wire.Packet p = Wire.parse(bytes, bytes.length, 0xaabbccddeeff0011L);
                if (p == null) throw new AssertionError("invalid generated packet");
                assembler.tick(time);
                assembler.offer(p, time);
            }
        }
        assembler.tick(10_000_000_000L);
        int gop = Integer.parseInt(args[1]);
        int lost = Integer.parseInt(args[2]);
        List<Long> expected = new ArrayList<>();
        for (long i = 0; i < 240; i++) {
            if (lost == -1 || i < lost || i >= (lost / gop + 1) * gop) expected.add(i);
        }
        if (!ids.equals(expected) || gaps[0] != (lost == -1 ? 0 : 1) || assembler.malformed != 0)
            throw new AssertionError("unexpected IDs/metrics: " + ids + " gaps=" + gaps[0]);
        System.out.printf("real Android assembler: %d frames, %d FEC completions, %d gaps%n",
                ids.size(), assembler.recovered, gaps[0]);
    }
}
