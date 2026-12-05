package android.media;

import android.os.Handler;
import android.view.Surface;
import java.nio.ByteBuffer;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.function.IntSupplier;

/** Input-only test double. No platform codec or rendering behavior is simulated. */
public final class MediaCodec {
    public static final int INFO_OUTPUT_FORMAT_CHANGED = -2, INFO_OUTPUT_BUFFERS_CHANGED = -3;
    public static final int BUFFER_FLAG_CODEC_CONFIG = 2;
    public static final class CodecException extends RuntimeException {
        public static final int ERROR_INSUFFICIENT_RESOURCE = 1100, ERROR_RECLAIMED = 1101;
        public boolean isTransient() { return false; }
        public int getErrorCode() { return 0; }
    }
    public static final class BufferInfo { public int flags; public long presentationTimeUs; }
    public interface OnFrameRenderedListener { void rendered(MediaCodec codec, long pts, long renderNs); }

    public static MediaCodec current;
    private final MediaCodecInfo info;
    public MediaFormat configured;
    public Surface configuredSurface;
    private MediaCodec(MediaCodecInfo info) { this.info = info; }
    public volatile IntSupplier input = () -> 0;
    public final BlockingQueue<Long> queued = new LinkedBlockingQueue<>();
    public static MediaCodec createByCodecName(String name) throws java.io.IOException {
        for (MediaCodecInfo info : MediaCodecList.infos)
            if (info.getName().equals(name)) return current = new MediaCodec(info);
        throw new AssertionError("unknown fixture codec: " + name);
    }
    public MediaCodecInfo getCodecInfo() { return info; }
    public MediaFormat getOutputFormat() { return new MediaFormat(); }
    public void configure(MediaFormat format, Surface surface, Object crypto, int flags) { configured = format; configuredSurface = surface; }
    public void setOnFrameRenderedListener(OnFrameRenderedListener callback, Handler handler) { }
    public void start() { }
    public void flush() { }
    public void stop() { }
    public void release() { }
    public int dequeueInputBuffer(long timeout) { return input.getAsInt(); }
    public int dequeueOutputBuffer(BufferInfo info, long timeout) { return -1; }
    public ByteBuffer getInputBuffer(int index) { return ByteBuffer.allocate(16); }
    public void queueInputBuffer(int index, int offset, int size, long pts, int flags) {
        if (size > 0) queued.add(pts);
    }
    public void releaseOutputBuffer(int index, boolean render) { }
    public void releaseOutputBuffer(int index, long renderNs) { }
}
