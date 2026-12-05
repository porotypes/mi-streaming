package dev.mistream.tv;

import java.io.DataInputStream;
import java.io.EOFException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;

/** Replay deterministic network arrivals through the production TV assembler. */
public final class BurstReplay {
    public static void main(String[] args) throws Exception {
        try (DataInputStream in = new DataInputStream(Files.newInputStream(Path.of(args[0])));
             OutputStream out = Files.newOutputStream(Path.of(args[1]))) {
            long session = args.length > 2 ? Long.parseUnsignedLong(args[2], 16) : 0xaabbccddeeff0011L;
            int[] gaps = {0};
            long last = 0;
            VideoAssembler rx = new VideoAssembler(new VideoAssembler.Sink() {
                public void gap() { gaps[0]++; }
                public void frame(VideoAssembler.Frame frame) {
                    try { out.write(frame.bytes); }
                    catch (java.io.IOException e) { throw new java.io.UncheckedIOException(e); }
                    System.out.printf("%d,%d%n", frame.id, frame.receivedNs);
                }
            });
            int packets = in.readInt();
            for (int i = 0; i < packets; i++) {
                long now = in.readLong();
                last = now;
                int size = in.readUnsignedShort();
                byte[] data = in.readNBytes(size);
                if (data.length != size) throw new EOFException("truncated replay datagram");
                Wire.Packet packet = Wire.parse(data, size, session);
                if (packet == null) throw new AssertionError("replay emitted invalid UDP");
                rx.tick(now);
                rx.offer(packet, now);
            }
            rx.tick(last + 1_000_000_000L);
            if (rx.malformed != 0) throw new AssertionError("conflicting frame metadata");
            System.out.printf("stats,%d,%d%n", gaps[0], rx.recovered);
        }
    }
}
