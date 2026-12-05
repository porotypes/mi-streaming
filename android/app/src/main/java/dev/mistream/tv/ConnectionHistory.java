package dev.mistream.tv;

import java.util.function.Consumer;

/** Main-thread only. A form remains a draft until its own session is accepted. */
final class ConnectionHistory {
    static final class Profile {
        final String address, secret, statsCorner;
        final int port, resolution, bitrateIndex;
        final boolean audio, statsVisible;

        Profile(String address, int port, String secret, int resolution, int bitrateIndex,
                boolean audio, boolean statsVisible, String statsCorner) {
            this.address = address;
            this.port = port;
            this.secret = secret;
            this.resolution = resolution;
            this.bitrateIndex = bitrateIndex;
            this.audio = audio;
            this.statsVisible = statsVisible;
            this.statsCorner = statsCorner;
        }
    }

    private final Consumer<Profile> save;
    private Profile working, pending;

    ConnectionHistory(Profile saved, Consumer<Profile> save) {
        working = saved;
        this.save = save;
    }

    Profile working() { return working; }

    void connecting(Profile attempt) { pending = attempt; }

    void canceled() { pending = null; }

    void abandoned(Profile attempt) {
        if (pending == attempt) pending = null;
    }

    boolean accepted(Profile attempt) {
        if (attempt == null || pending != attempt) return false;
        pending = null;
        save.accept(attempt);
        working = attempt;
        return true;
    }
}
