package dev.mistream.tv;

/** Network header validation shared with the executable JVM tests. */
final class Wire {
    static final int HEADER = 40, PAYLOAD = 1160, DATAGRAM = 1200, MAX_FRAME = 4 * 1024 * 1024;
    static final int VIDEO = 1, AUDIO = 2, KEY = 1, PARITY = 2;
    static final long MASK = 0xffff_ffffL;

    static final class Packet {
        final int kind, flags, index, count, size, length;
        final long session, id, pts;
        final byte[] bytes;
        Packet(byte[] bytes, int kind, int flags, long session, long id, int index,
               int count, long pts, int size, int length) {
            this.bytes = bytes; this.kind = kind; this.flags = flags; this.session = session;
            this.id = id; this.index = index; this.count = count; this.pts = pts;
            this.size = size; this.length = length;
        }
        boolean key() { return (flags & KEY) != 0; }
        boolean parity() { return (flags & PARITY) != 0; }
        boolean oddParity() { return parity() && index == count + 1; }
    }

    static Packet parse(byte[] b, int length, long session) {
        if (length < HEADER || length > DATAGRAM || b.length < length ||
                b[0] != 'M' || b[1] != 'S' || b[2] != 'T' || b[3] != '1' || b[4] != 1) return null;
        int kind = b[5] & 255, flags = u16(b, 6), index = u16(b, 20), count = u16(b, 22);
        long sid = u64(b, 8), id = u32(b, 16), pts = u64(b, 24), sizeLong = u32(b, 32);
        int size = (int) sizeLong, payload = u16(b, 36);
        if ((kind != VIDEO && kind != AUDIO) || (flags & ~3) != 0 || sid != session ||
                pts < 0 || sizeLong == 0 || sizeLong > MAX_FRAME || count != (size + PAYLOAD - 1) / PAYLOAD ||
                u16(b, 38) != 0 || length != HEADER + payload) return null;
        if ((flags & PARITY) != 0) {
            boolean odd = (flags & KEY) != 0 && count >= 2 && index == count + 1;
            if (kind != VIDEO || (index != count && !odd) || payload != PAYLOAD) return null;
        } else {
            if (index >= count || payload != Math.min(PAYLOAD, size - index * PAYLOAD)) return null;
        }
        if (kind == AUDIO && (size != 960 || count != 1 || flags != 0)) return null;
        return new Packet(b, kind, flags, sid, id, index, count, pts, size, payload);
    }

    static long distance(long id, long expected) { return (id - expected) & MASK; }
    static long next(long id) { return (id + 1) & MASK; }
    static int u16(byte[] b, int o) { return ((b[o] & 255) << 8) | (b[o + 1] & 255); }
    static long u32(byte[] b, int o) { return ((long) u16(b, o) << 16) | u16(b, o + 2); }
    static long u64(byte[] b, int o) { return (u32(b, o) << 32) | u32(b, o + 4); }
}
