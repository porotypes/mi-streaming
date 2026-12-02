package android.media;

public final class MediaCodecList {
    public static final int REGULAR_CODECS = 0;
    public MediaCodecList(int type) { }
    public MediaCodecInfo[] getCodecInfos() { return new MediaCodecInfo[]{new MediaCodecInfo()}; }
}
