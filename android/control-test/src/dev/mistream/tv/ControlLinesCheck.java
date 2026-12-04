package dev.mistream.tv;

import java.io.IOException;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.TimeUnit;

/** Real loopback sockets; no Android classes, network service, or credentials required. */
public final class ControlLinesCheck {
    private static int checks;

    private static void check(boolean ok, String label) {
        if (!ok) throw new AssertionError(label);
        checks++;
    }

    private static long afterMs(long ms) {
        return System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(ms);
    }

    private static final class Pair implements AutoCloseable {
        final Socket tv, pc;
        final ControlLines lines;

        Pair() throws IOException {
            InetAddress local = InetAddress.getLoopbackAddress();
            try (ServerSocket server = new ServerSocket(0, 1, local)) {
                tv = new Socket(local, server.getLocalPort());
                pc = server.accept();
            }
            pc.setTcpNoDelay(true);
            tv.setSoTimeout(1500);
            lines = new ControlLines(tv);
        }

        void send(String text) throws IOException {
            pc.getOutputStream().write(text.getBytes(StandardCharsets.UTF_8));
            pc.getOutputStream().flush();
        }

        @Override public void close() throws IOException {
            try { tv.close(); } finally { pc.close(); }
        }
    }

    private static void fragmentedAndCoalesced() throws Exception {
        try (Pair sockets = new Pair()) {
            String line = "{\"type\":\"error\",\"message\":\"测试\"}";
            sockets.send(line.substring(0, 10));
            Thread rest = new Thread(() -> {
                try {
                    Thread.sleep(60);
                    sockets.send(line.substring(10) + "\n{\"type\":\"pong\"}\n");
                } catch (InterruptedException error) {
                    Thread.currentThread().interrupt();
                } catch (IOException error) {
                    throw new AssertionError(error);
                }
            });
            rest.setDaemon(true);
            rest.start();
            check(sockets.lines.nextBefore(afterMs(1500)).equals(line), "fragmented UTF-8 Start reply");
            check(sockets.lines.next().equals("{\"type\":\"pong\"}"), "following line still readable");
            rest.join();
        }
    }

    private static void silentAndDripping() throws Exception {
        for (boolean drip : new boolean[]{false, true}) {
            try (Pair sockets = new Pair()) {
                if (drip) {
                    Thread peer = new Thread(() -> {
                        for (int i = 0; i < 25; i++) {
                            try {
                                sockets.send("x");
                                Thread.sleep(50);
                            } catch (IOException closed) {
                                return;
                            } catch (InterruptedException stop) {
                                Thread.currentThread().interrupt();
                                return;
                            }
                        }
                        try { sockets.pc.shutdownOutput(); } catch (IOException ignored) { }
                    });
                    peer.setDaemon(true);
                    peer.start();
                }
                long now = System.nanoTime();
                try {
                    sockets.lines.nextBefore(afterMs(300));
                    throw new AssertionError("an incomplete reply returned");
                } catch (SocketTimeoutException expected) {
                    long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - now);
                    check(expected.getMessage().contains("等待电脑确认串流超时")
                            && elapsedMs >= 290 && elapsedMs < 1000,
                            "absolute deadline, drip=" + drip + ", elapsed " + elapsedMs);
                }
            }
        }
    }

    private static void limitsAndHeartbeat() throws Exception {
        try (Pair sockets = new Pair()) {
            sockets.send("x".repeat(4096) + "\n" + "y".repeat(4097) + "\n");
            check(sockets.lines.nextBefore(afterMs(1500)).length() == 4096, "exact byte cap accepted");
            try {
                sockets.lines.nextBefore(afterMs(1500));
                throw new AssertionError("oversize accepted");
            } catch (IOException expected) {
                check(expected.getMessage().contains("控制消息过长"), "oversize rejected");
            }
        }
        try (Pair sockets = new Pair()) {
            sockets.tv.setSoTimeout(60);
            sockets.send("po");
            try {
                sockets.lines.next();
                throw new AssertionError("partial line accepted");
            } catch (SocketTimeoutException expected) {
                checks++;
            }
            sockets.send("ng\n");
            check(sockets.lines.next().equals("pong"), "ordinary timeout retains partial line");
        }
        try (Pair sockets = new Pair()) {
            sockets.pc.shutdownOutput();
            try {
                sockets.lines.nextBefore(afterMs(1500));
                throw new AssertionError("EOF accepted");
            } catch (IOException expected) {
                check(expected.getMessage().contains("已断开连接"), "early host EOF");
            }
        }
    }

    public static void main(String[] args) throws Exception {
        fragmentedAndCoalesced();
        silentAndDripping();
        limitsAndHeartbeat();
        System.out.println("Control reply checks passed (" + checks + " assertions)");
    }
}
