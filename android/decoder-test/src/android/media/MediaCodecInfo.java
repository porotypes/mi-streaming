package android.media;

public final class MediaCodecInfo {
    public static final class CodecCapabilities {
        public static final String FEATURE_LowLatency = "low-latency";
        public VideoCapabilities getVideoCapabilities() { return new VideoCapabilities(); }
        public boolean isFeatureSupported(String feature) { return false; }
    }
    public static final class VideoCapabilities {
        public boolean areSizeAndRateSupported(int width, int height, double fps) { return true; }
    }
    public boolean isEncoder() { return false; }
    public boolean isHardwareAccelerated() { return true; }
    public String[] getSupportedTypes() { return new String[]{MediaFormat.MIMETYPE_VIDEO_HEVC}; }
    public CodecCapabilities getCapabilitiesForType(String type) { return new CodecCapabilities(); }
    public String getName() { return "test-codec"; }
}
