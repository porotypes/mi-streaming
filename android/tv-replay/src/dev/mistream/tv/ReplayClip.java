package dev.mistream.tv;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.security.MessageDigest;
import java.util.Locale;

final class ReplayClip {
    static final int COUNT = 360, FPS = 60, WIDTH = 2560, HEIGHT = 1440;
    static final int MAX_BYTES = 16 * 1024 * 1024;
    final byte[][] bytes;
    final boolean[] randomAccess;
    final String sha256;

    private ReplayClip(byte[][] bytes, boolean[] randomAccess, String sha256) {
        this.bytes = bytes;
        this.randomAccess = randomAccess;
        this.sha256 = sha256;
    }

    static ReplayClip load(InputStream source) throws Exception {
        DataInputStream in = new DataInputStream(source);
        if (in.readInt() != 0x4d545231 || in.readInt() != COUNT) throw new IOException("Bad fixture header");
        int total = in.readInt();
        if (total <= 0 || total > MAX_BYTES) throw new IOException("Bad fixture size");
        byte[] expected = new byte[32];
        in.readFully(expected);
        int[] lengths = new int[COUNT];
        int remaining = total;
        for (int i = 0; i < COUNT; i++) {
            int length = in.readInt();
            if (length < 7 || length > 4 * 1024 * 1024 || length > remaining)
                throw new IOException("Bad access-unit length at " + i);
            lengths[i] = length;
            remaining -= length;
        }
        if (remaining != 0) throw new IOException("Bad fixture length table");
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        byte[][] bytes = new byte[COUNT][];
        boolean[] key = new boolean[COUNT];
        for (int i = 0; i < COUNT; i++) {
            byte[] part = new byte[lengths[i]];
            in.readFully(part);
            hash.update(part);
            key[i] = validatePart(part);
            if (key[i] != (i % 30 == 0)) throw new IOException("Unexpected IDR cadence at " + i);
            bytes[i] = part;
        }
        if (in.read() != -1 || !MessageDigest.isEqual(expected, hash.digest()))
            throw new IOException("Fixture checksum or trailing bytes mismatch");
        StringBuilder hex = new StringBuilder();
        for (byte b : expected) hex.append(String.format(Locale.ROOT, "%02x", b & 255));
        return new ReplayClip(bytes, key, hex.toString());
    }

    // Require one leading AUD and a VCL NAL; every random-access AU is an IDR with parameter sets.
    private static boolean validatePart(byte[] bytes) throws IOException {
        int seen = 0, units = 0;
        boolean vcl = false, idr = false;
        for (int i = 0; i + 4 < bytes.length; i++) {
            if (bytes[i] != 0 || bytes[i + 1] != 0) continue;
            int one = bytes[i + 2] == 0 ? i + 3 : i + 2;
            if (bytes[one] != 1 || one + 2 >= bytes.length) continue;
            int type = (bytes[one + 1] & 126) >> 1;
            if (units == 0 && (i != 0 || type != 35) || units != 0 && type == 35)
                throw new IOException("Missing or repeated AUD in one access unit");
            units++;
            if (type < 32) vcl = true;
            if (type == 19 || type == 20) idr = true;
            if (type >= 16 && type <= 23 && type != 19 && type != 20)
                throw new IOException("Fixture random-access picture must be an IDR");
            if (!vcl && type >= 32 && type <= 34) seen |= 1 << (type - 32);
            i = one + 2;
        }
        if (units < 2 || !vcl || idr && seen != 7)
            throw new IOException("Invalid picture or missing IDR parameter sets");
        return idr;
    }
}
