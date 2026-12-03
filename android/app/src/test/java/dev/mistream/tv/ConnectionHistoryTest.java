package dev.mistream.tv;

import java.util.ArrayList;
import java.util.List;

final class ConnectionHistoryTest {
    private static int assertions;

    static void run() {
        var known = profile("known-pc", 0, true);
        var pending = profile("pending-pc", 2, false);
        var replacement = profile("replacement-pc", 1, false);
        List<ConnectionHistory.Profile> writes = new ArrayList<>();
        var history = new ConnectionHistory(known, writes::add);

        history.connecting(pending);
        check(history.working() == known && writes.isEmpty(), "attempt must not replace last success");
        history.canceled();
        check(!history.accepted(pending), "canceled connection cannot save even if its callback arrives");
        check(history.working() == known && writes.isEmpty(), "canceled or failed attempt preserves last success");

        history.connecting(pending);
        history.connecting(replacement);
        history.abandoned(pending);
        check(!history.accepted(pending), "old callback cannot save stale settings");
        check(history.accepted(replacement), "replacement accepted");
        check(history.working() == replacement && writes.equals(List.of(replacement)),
                "successful handshake saves the exact attempt once");
        check(history.working().bitrateIndex == 1 && !history.working().audio &&
                "bottom-right".equals(history.working().statsCorner), "restoring includes quality, audio and overlays");
        check(!history.accepted(replacement) && writes.size() == 1, "duplicate callback must not write twice");
        history.abandoned(replacement);
        check(history.working() == replacement, "disconnecting a successful session must not remove its settings");

        writes.clear();
        var first = new ConnectionHistory(null, writes::add);
        first.connecting(pending);
        check(first.working() == null && writes.isEmpty(), "new installs have no restore target before a handshake");
        check(first.accepted(pending) && first.working() == pending, "first handshake adds a restore target");
        System.out.println("Connection history tests passed (" + assertions + " assertions)");
    }

    private static ConnectionHistory.Profile profile(String host, int rate, boolean audio) {
        return new ConnectionHistory.Profile(host, 47990, "fixture-pairing-token", 1, rate, audio, true, "bottom-right");
    }

    private static void check(boolean ok, String message) {
        if (!ok) throw new AssertionError(message);
        assertions++;
    }
}
