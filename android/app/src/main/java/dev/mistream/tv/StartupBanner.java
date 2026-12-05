package dev.mistream.tv;

/** Main-thread lifecycle of the connection banner, independent of diagnostic overlays. */
final class StartupBanner {
    private enum Phase { IDLE, CONNECTING, WAITING_FOR_PICTURE, SUBMITTED }
    private Phase phase = Phase.IDLE;
    private int generation;

    void begin(int generation) {
        this.generation = generation;
        phase = Phase.CONNECTING;
    }

    boolean accepted(int generation) {
        return transition(generation, Phase.CONNECTING, Phase.WAITING_FOR_PICTURE);
    }

    boolean submitted(int generation) {
        return transition(generation, Phase.WAITING_FOR_PICTURE, Phase.SUBMITTED);
    }

    boolean dismiss(int generation) {
        return transition(generation, Phase.SUBMITTED, Phase.IDLE);
    }

    void reset() { phase = Phase.IDLE; }

    private boolean transition(int generation, Phase before, Phase after) {
        if (generation != this.generation || phase != before) return false;
        phase = after;
        return true;
    }
}
