package android.media;

import java.util.HashMap;
import java.util.Map;

public final class MediaFormat {
    public static final String MIMETYPE_VIDEO_HEVC = "video/hevc", KEY_WIDTH = "width", KEY_HEIGHT = "height",
            KEY_FRAME_RATE = "frame-rate", KEY_PRIORITY = "priority", KEY_OPERATING_RATE = "operating-rate",
            KEY_MAX_INPUT_SIZE = "max-input-size", KEY_LOW_LATENCY = "low-latency";
    public String mime;
    public final Map<String, Integer> integers = new HashMap<>();
    public static MediaFormat createVideoFormat(String type, int width, int height) {
        MediaFormat format = new MediaFormat();
        format.mime = type;
        format.setInteger(KEY_WIDTH, width);
        format.setInteger(KEY_HEIGHT, height);
        return format;
    }
    public void setInteger(String key, int value) { integers.put(key, value); }
    public int getInteger(String key) { throw new AssertionError("no output-format changes in the fixture"); }
}
