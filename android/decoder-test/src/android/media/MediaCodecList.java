package android.media;

public final class MediaCodecList {
    public static final int REGULAR_CODECS = 0;
    public MediaCodecList(int type) { }
    public static MediaCodecInfo[] infos = {new MediaCodecInfo("test-codec", false)};
    public MediaCodecInfo[] getCodecInfos() { return infos; }
}
