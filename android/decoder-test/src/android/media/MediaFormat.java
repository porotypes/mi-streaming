package android.media;

public final class MediaFormat {
    public static final String MIMETYPE_VIDEO_HEVC = "video/hevc", KEY_WIDTH = "width", KEY_HEIGHT = "height",
            KEY_FRAME_RATE = "frame-rate", KEY_PRIORITY = "priority", KEY_OPERATING_RATE = "operating-rate",
            KEY_MAX_INPUT_SIZE = "max-input-size", KEY_LOW_LATENCY = "low-latency";
    public static MediaFormat createVideoFormat(String type, int width, int height) { return new MediaFormat(); }
    public void setInteger(String key, int value) { }
    public int getInteger(String key) { throw new AssertionError("no output-format changes in the fixture"); }
}
