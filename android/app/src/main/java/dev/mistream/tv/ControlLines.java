package dev.mistream.tv;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.TimeUnit;

/** One bounded, incremental reader across Start and subsequent control replies. */
final class ControlLines {
    private static final int MAX_BYTES = 4096;
    private final Socket socket;
    private final InputStream input;
    private final ByteArrayOutputStream partial = new ByteArrayOutputStream(512);

    ControlLines(Socket socket) throws IOException {
        this.socket = socket;
        input = socket.getInputStream();
    }

    String next() throws IOException { return read(false, 0); }

    // SO_TIMEOUT limits an individual read, not a line. Recompute the remaining
    // time so even a peer sending one byte at a time cannot postpone Start.
    String nextBefore(long deadlineNs) throws IOException { return read(true, deadlineNs); }

    private String read(boolean useDeadline, long deadlineNs) throws IOException {
        int lastTimeout = -1;
        while (true) {
            if (useDeadline) {
                long remaining = remainingNanos(deadlineNs);
                int timeout = (int) Math.min(Integer.MAX_VALUE,
                        TimeUnit.NANOSECONDS.toMillis(remaining - 1) + 1);
                if (lastTimeout != timeout) {
                    socket.setSoTimeout(timeout);
                    lastTimeout = timeout;
                }
            }
            int value;
            try {
                value = input.read();
            } catch (SocketTimeoutException ex) {
                if (!useDeadline) throw ex;
                // Some systems can wake the socket slightly early. Check the
                // real deadline rather than losing a partly received reply.
                continue;
            }
            if (useDeadline) remainingNanos(deadlineNs);
            if (value < 0) throw new IOException("PC 已断开连接");
            if (value == '\n') {
                String line = partial.toString(StandardCharsets.UTF_8.name());
                partial.reset();
                return line;
            }
            if (partial.size() >= MAX_BYTES) throw new IOException("控制消息过长");
            partial.write(value);
        }
    }

    private static long remainingNanos(long deadlineNs) throws SocketTimeoutException {
        long remaining = deadlineNs - System.nanoTime();
        if (remaining <= 0) throw new SocketTimeoutException("等待电脑确认串流超时，请查看电脑端状态");
        return remaining;
    }
}
