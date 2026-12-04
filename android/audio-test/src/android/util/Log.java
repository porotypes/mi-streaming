package android.util;

/** Logcat substitute without console I/O on the timing-sensitive PCM worker. */
public final class Log {
    public static int i(String tag, String message) { return 0; }
}
