package android.media;

public final class MediaCodecInfo {
    private final String name;
    private final boolean lowLatency;
    public MediaCodecInfo(String name, boolean lowLatency) { this.name = name; this.lowLatency = lowLatency; }
    public final class CodecCapabilities {
        public static final String FEATURE_LowLatency = "low-latency";
        public VideoCapabilities getVideoCapabilities() { return new VideoCapabilities(); }
        public boolean isFeatureSupported(String feature) { return FEATURE_LowLatency.equals(feature) && lowLatency; }
    }
    public static final class VideoCapabilities {
        public boolean areSizeAndRateSupported(int width, int height, double fps) { return true; }
    }
    public boolean isEncoder() { return false; }
    public boolean isHardwareAccelerated() { return true; }
    public String[] getSupportedTypes() { return new String[]{MediaFormat.MIMETYPE_VIDEO_HEVC}; }
    public CodecCapabilities getCapabilitiesForType(String type) { return new CodecCapabilities(); }
    public String getCanonicalName() { return getName(); }
    public String getName() { return name; }
}
