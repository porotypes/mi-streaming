package dev.mistream.tv;

import java.nio.ByteBuffer;

final class WeightedParity {
    private static final int LANES = Wire.PAYLOAD / Long.BYTES;
    private static final long LOW = 0x0001000100010001L, MASK = 0x7fff7fff7fff7fffL;
    private static final int[] WEIGHT = new int[(Wire.MAX_FRAME + Wire.PAYLOAD - 1) / Wire.PAYLOAD];

    static {
        WEIGHT[0] = 1;
        for (int i = 1; i < WEIGHT.length; i++) WEIGHT[i] = step(WEIGHT[i - 1]);
    }

    private static int step(int x) {
        return ((x << 1) & 65535) ^ ((x >>> 15) * 0x100b);
    }

    private static long step4(long x) {
        return ((x & MASK) << 1) ^ (((x >>> 15) & LOW) * 0x100bL);
    }

    private static int multiply(int a, int b) {
        int result = 0;
        while (b != 0) {
            result ^= -(b & 1) & a;
            a = step(a);
            b >>>= 1;
        }
        return result;
    }

    private static int inverse(int a) {
        int value = 1;
        for (int exponent = 65534; exponent != 0; exponent >>>= 1) {
            if ((exponent & 1) != 0) value = multiply(value, a);
            a = multiply(a, a);
        }
        return value;
    }

    private static int[] lut(int coefficient) {
        int[] result = new int[512];
        for (int i = 1; i < 256; i++) {
            int bit = Integer.lowestOneBit(i);
            result[i] = result[i ^ bit] ^ multiply(coefficient, bit);
            result[256 + i] = result[256 + (i ^ bit)] ^ multiply(coefficient, bit << 8);
        }
        return result;
    }

    private static int apply(int[] table, int word) {
        return table[word & 255] ^ table[256 + (word >>> 8)];
    }

    /** Returns the number restored. The ordinary parity can repair singles without this path. */
    static int repair(byte[] data, boolean[] seen, byte[] full, byte[] weighted) {
        if (weighted == null) return 0;
        int x = -1, y = -1;
        for (int i = 0; i < seen.length; i++) {
            if (seen[i]) continue;
            if (x < 0) x = i;
            else if (y < 0) y = i;
            else return 0;
        }
        if (x < 0 || y >= 0 && full == null) return 0;
        long[] p = new long[LANES], q = new long[LANES];
        ByteBuffer source = ByteBuffer.wrap(data);
        for (int i = 0; i < seen.length; i++) {
            int offset = i * Wire.PAYLOAD;
            if (!seen[i]) {
                for (int j = 0; j < LANES; j++) q[j] = step4(q[j]);
            } else if (offset <= data.length - Wire.PAYLOAD) {
                for (int j = 0; j < LANES; j++) {
                    long word = source.getLong(offset + j * 8);
                    if (y >= 0) p[j] ^= word;
                    q[j] = step4(q[j]) ^ word;
                }
            } else {
                for (int j = 0; j < LANES; j++) {
                    long word = 0;
                    for (int k = 0; k < 8 && offset + 8 * j + k < data.length; k++)
                        word |= (data[offset + 8 * j + k] & 255L) << (56 - 8 * k);
                    if (y >= 0) p[j] ^= word;
                    q[j] = step4(q[j]) ^ word;
                }
            }
        }
        int a = WEIGHT[seen.length - 1 - x], b = y < 0 ? 0 : WEIGHT[seen.length - 1 - y];
        int[] byB = y < 0 ? null : lut(b), divide = lut(inverse(a ^ b));
        ByteBuffer qq = ByteBuffer.wrap(weighted), pp = y < 0 ? null : ByteBuffer.wrap(full);
        for (int j = 0; j < Wire.PAYLOAD; j += 2) {
            int shift = 48 - (j & 7) * 8;
            int knownQ = (int) (q[j / 8] >>> shift) & 65535;
            int syndromeQ = (qq.getShort(j) & 65535) ^ knownQ;
            int syndromeP = y < 0 ? 0 : (pp.getShort(j) & 65535) ^ ((int) (p[j / 8] >>> shift) & 65535);
            int v = apply(divide, syndromeQ ^ (y < 0 ? 0 : apply(byB, syndromeP)));
            store(data, x * Wire.PAYLOAD + j, v);
            if (y >= 0) store(data, y * Wire.PAYLOAD + j, syndromeP ^ v);
        }
        seen[x] = true;
        if (y >= 0) seen[y] = true;
        return y < 0 ? 1 : 2;
    }

    private static void store(byte[] data, int at, int word) {
        if (at < data.length) data[at] = (byte) (word >>> 8);
        if (at + 1 < data.length) data[at + 1] = (byte) word;
    }
}
