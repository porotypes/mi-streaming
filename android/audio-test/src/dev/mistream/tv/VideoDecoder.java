package dev.mistream.tv;

/** The audio worker only needs the listener interface, not MediaCodec itself. */
final class VideoDecoder {
    interface Listener { void failure(String message); }
    static String usefulMessage(Throwable error) { return error.toString(); }
}
