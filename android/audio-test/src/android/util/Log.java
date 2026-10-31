package android.util;

/** Diagnostics remain visible when the real worker runs in standalone JVM tests. */
public final class Log {
    public static int i(String tag, String message) {
        System.out.println(tag + ": " + message);
        return 0;
    }
}
