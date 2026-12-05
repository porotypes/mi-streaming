package dev.mistream.tv;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Log;
import android.view.Surface;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.CancellationException;
import java.util.function.BooleanSupplier;

/** A single codec-owning worker with a two-access-unit input queue. */
final class VideoDecoder implements AutoCloseable {
    private static final int MAX_RENDER_RECORDS = 256;
    private static final long RENDER_RECORD_AGE_NS = 5_000_000_000L;
    private static final long RENDER_REPORT_NS = 2_000_000_000L;
    static final class RenderTiming {
        final long samples, reportedNs;
        final double surfaceMeanMs, surfaceMaxMs, receiveMeanMs, receiveMaxMs;
        RenderTiming(long samples, long reportedNs, long surfaceSum, long surfaceMax, long receiveSum, long receiveMax) {
            this.samples = samples; this.reportedNs = reportedNs;
            surfaceMeanMs = samples == 0 ? Double.NaN : surfaceSum / (double) samples / 1e6;
            surfaceMaxMs = samples == 0 ? Double.NaN : surfaceMax / 1e6;
            receiveMeanMs = samples == 0 ? Double.NaN : receiveSum / (double) samples / 1e6;
            receiveMaxMs = samples == 0 ? Double.NaN : receiveMax / 1e6;
        }
    }
    private static final class RenderRecord {
        final long receivedNs, releasedNs;
        final int generation;
        RenderRecord(long receivedNs, long releasedNs, int generation) {
            this.receivedNs = receivedNs; this.releasedNs = releasedNs; this.generation = generation;
        }
    }
    private static final class Submission {
        final long assembledNs, codecInputNs;
        Submission(long assembledNs, long codecInputNs) {
            this.assembledNs = assembledNs;
            this.codecInputNs = codecInputNs;
        }
    }

    static final class DecodeTiming {
        final double inputWaitMs, codecOutputMs;
        DecodeTiming(Submission input, long releaseNs) {
            inputWaitMs = (input.codecInputNs - input.assembledNs) / 1e6;
            codecOutputMs = (releaseNs - input.codecInputNs) / 1e6;
        }
    }

    interface Listener { void failure(String message); }
    private static final class Work {
        final VideoAssembler.Frame frame;
        final int generation;
        final boolean reset;
        Work(VideoAssembler.Frame frame, int generation, boolean reset) {
            this.frame = frame; this.generation = generation; this.reset = reset;
        }
    }
    private final ArrayBlockingQueue<Work> queue = new ArrayBlockingQueue<>(2);
    private final MediaCodec codec;
    volatile long lastSubmittedNs = VideoProgress.NEVER;
    private final Listener listener;
    private final Runnable firstFrameSubmitted;
    private final Thread worker;
    private final HandlerThread renderThread = new HandlerThread("mi-render-timing");
    private final Object renderLock = new Object();
    private final LinkedHashMap<Long, RenderRecord> renderRecords = new LinkedHashMap<>();
    private long renderWindowNs = System.nanoTime();
    private long renderSamples, surfaceSumNs, surfaceMaxNs, receiveSumNs, receiveMaxNs;
    private long missingRenderRecords, invalidRenderTimes, expiredRenderRecords, releasedInWindow;
    private volatile RenderTiming renderTiming = new RenderTiming(0, 0, 0, 0, 0, 0);
    private volatile boolean running = true;
    private boolean awaitingKey = true;
    private volatile int generation;
    private final DecoderCounters counters = new DecoderCounters();
    volatile DecodeTiming decodeTiming;
    volatile int outputWidth, outputHeight;
    final String codecName;
    private final boolean omitLowLatency, requestedLowLatency;

    VideoDecoder(Surface surface, int width, int height, int fps, boolean omitLowLatency, Listener listener) throws Exception {
        this(surface, width, height, fps, omitLowLatency, () -> true, listener, () -> {});
    }

    VideoDecoder(Surface surface, int width, int height, int fps, boolean omitLowLatency, BooleanSupplier sessionRunning,
                 Listener listener, Runnable firstFrameSubmitted) throws Exception {
        this.listener = listener;
        this.omitLowLatency = omitLowLatency;
        this.firstFrameSubmitted = firstFrameSubmitted;
        checkStartup(surface, sessionRunning);
        List<MediaCodecInfo> candidates = decoderCandidates(width, height, fps);
        if (candidates.isEmpty())
            throw new IllegalStateException("电视未声明支持 " + width + "×" + height + " / " + fps + " fps HEVC 硬解，请尝试 1080p60");

        StartedCodec started = null;
        String picked = null;
        Set<String> attempted = new HashSet<>();
        IOException failure = new IOException("电视声明支持 " + width + "×" + height + " / " + fps + " fps，但 HEVC 硬解启动失败");
        for (MediaCodecInfo candidate : candidates) {
            if (attempted.size() == 2) break;
            if (!attempted.add(candidate.getCanonicalName())) continue;
            checkStartup(surface, sessionRunning);
            String name = candidate.getName();
            try {
                started = startCodec(name, surface, width, height, fps, omitLowLatency, sessionRunning);
                picked = name;
                if (attempted.size() > 1) Log.i("MiStreamLatency", "HEVC fallback started: " + name);
                break;
            } catch (IOException | MediaCodec.CodecException error) {
                checkStartup(surface, sessionRunning);
                Log.w("MiStreamLatency", "HEVC startup failed: " + name, error);
                failure.addSuppressed(error);
                if (error instanceof MediaCodec.CodecException) {
                    MediaCodec.CodecException codecError = (MediaCodec.CodecException) error;
                    if (codecError.isTransient() || codecError.getErrorCode() == MediaCodec.CodecException.ERROR_INSUFFICIENT_RESOURCE
                            || codecError.getErrorCode() == MediaCodec.CodecException.ERROR_RECLAIMED) break;
                }
            }
        }
        if (started == null) throw failure;
        codec = started.codec;
        requestedLowLatency = started.requestedLowLatency;
        codecName = picked;
        try {
            checkStartup(surface, sessionRunning);
            renderThread.start();
            try {
                codec.setOnFrameRenderedListener((ignored, pts, renderedNs) -> recordRendered(pts, renderedNs),
                        new Handler(renderThread.getLooper()));
            } catch (RuntimeException unsupported) {
                // Timing is diagnostic only. A firmware listener failure must not prevent playback.
                Log.w("MiStreamLatency", "Surface timing listener unavailable", unsupported);
                renderThread.quitSafely();
            }
            checkStartup(surface, sessionRunning);
            worker = new Thread(this::run, "mi-hevc-decode");
            worker.start();
        } catch (RuntimeException ex) {
            try { releaseOnStartupFailure(codec, ex); }
            finally { renderThread.quitSafely(); }
            throw ex;
        }
    }

    private record StartedCodec(MediaCodec codec, boolean requestedLowLatency) {}

    private static StartedCodec startCodec(String name, Surface surface, int width, int height, int fps,
                                           boolean omitLowLatency, BooleanSupplier sessionRunning) throws IOException {
        MediaCodec codec = MediaCodec.createByCodecName(name);
        try {
            checkStartup(surface, sessionRunning);
            MediaFormat format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_HEVC, width, height);
            format.setInteger(MediaFormat.KEY_FRAME_RATE, fps);
            format.setInteger(MediaFormat.KEY_PRIORITY, 0);
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, fps);
            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, Wire.MAX_FRAME);
            // KEY_LOW_LATENCY starts at API 30; API 29 must work without it.
            boolean requestedLowLatency = !omitLowLatency && android.os.Build.VERSION.SDK_INT >= 30 &&
                    codec.getCodecInfo().getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_HEVC)
                            .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency);
            if (requestedLowLatency) format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
            codec.configure(format, surface, null, 0);
            checkStartup(surface, sessionRunning);
            codec.start();
            return new StartedCodec(codec, requestedLowLatency);
        } catch (RuntimeException error) {
            releaseOnStartupFailure(codec, error);
            throw error;
        }
    }

    String lowLatencyLabel() {
        if (omitLowLatency) return "兼容测试：不请求低延迟";
        return requestedLowLatency ? "已请求低延迟" : "低延迟未请求";
    }

    private static void releaseOnStartupFailure(MediaCodec codec, RuntimeException cause) {
        try { codec.release(); }
        catch (RuntimeException releaseError) {
            // Don't acquire a second decoder if we couldn't release the first one.
            IllegalStateException failure = new IllegalStateException("电视 HEVC 解码器无法释放", cause);
            failure.addSuppressed(releaseError);
            throw failure;
        }
    }

    static void checkStartup(Surface surface, BooleanSupplier sessionRunning) {
        if (!sessionRunning.getAsBoolean()) throw new CancellationException();
        if (!surface.isValid()) throw new IllegalStateException("电视显示表面已失效，请重新开始串流");
    }

    private static List<MediaCodecInfo> decoderCandidates(int width, int height, int fps) {
        List<MediaCodecInfo> preferred = new ArrayList<>(), regular = new ArrayList<>();
        for (MediaCodecInfo info : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (info.isEncoder() || !info.isHardwareAccelerated()) continue;
            for (String type : info.getSupportedTypes()) {
                if (!type.equalsIgnoreCase(MediaFormat.MIMETYPE_VIDEO_HEVC)) continue;
                try {
                    MediaCodecInfo.CodecCapabilities capabilities = info.getCapabilitiesForType(type);
                    MediaCodecInfo.VideoCapabilities caps = capabilities.getVideoCapabilities();
                    if (caps == null || !caps.areSizeAndRateSupported(width, height, fps)) continue;
                    boolean lowLatency = android.os.Build.VERSION.SDK_INT >= 30 && capabilities
                            .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency);
                    (lowLatency ? preferred : regular).add(info);
                    break;
                } catch (IllegalArgumentException ignored) { }
            }
        }
        preferred.addAll(regular);
        return preferred;
    }

    synchronized void gap() {
        queue.clear(); generation++; awaitingKey = true; decodeTiming = null;
        synchronized (renderLock) { renderRecords.clear(); }
    }

    private synchronized void onInputTimeout(int expectedGeneration) {
        // A gap can publish a replacement keyframe while dequeueInputBuffer is waiting.
        // Only the still-current work may reset the queue, under the same lock as gap/offer.
        if (!running || expectedGeneration != generation) return;
        counters.inputTimeout();
        gap();
    }

    synchronized void offer(VideoAssembler.Frame frame) {
        if (!running) return;
        if (awaitingKey && !frame.key) {
            counters.keySkip();
            return;
        }
        if (queue.remainingCapacity() == 0) {
            counters.queueFull();
            gap();
            if (!frame.key) {
                counters.keySkip();
                return;
            }
        }
        boolean reset = awaitingKey;
        awaitingKey = false;
        queue.offer(new Work(frame, generation, reset));
    }

    private void run() {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        LinkedHashMap<Long, Submission> submitted = new LinkedHashMap<>();
        boolean codecHasInput = false;
        int codecGeneration = -1;
        try {
            while (running) {
                reportRenderTiming(System.nanoTime());
                drain(info, submitted, 0, codecGeneration);
                Work work = queue.poll();
                if (work == null) {
                    if (submitted.isEmpty()) work = queue.take();
                    else {
                        // Wait on the codec, which wakes as soon as output is ready. Sleeping
                        // on the input queue used to delay ready output by up to 2 ms.
                        drain(info, submitted, 1000, codecGeneration);
                        continue;
                    }
                }
                if (work == null || work.generation != generation) continue;
                if (work.reset && codecHasInput) {
                    codec.flush();
                    counters.flushed();
                    submitted.clear();
                }
                // Do not flush a freshly started decoder before its first parameter sets.
                codecGeneration = work.generation;
                long deadline = System.nanoTime() + 20_000_000L;
                int input;
                while ((input = codec.dequeueInputBuffer(1000)) < 0 && running && work.generation == generation && System.nanoTime() < deadline)
                    drain(info, submitted, 0, codecGeneration);
                if (!running) break;
                if (input < 0) {
                    onInputTimeout(work.generation);
                    continue;
                }
                ByteBuffer buffer = codec.getInputBuffer(input);
                if (buffer == null || buffer.capacity() < work.frame.bytes.length)
                    throw new IllegalStateException("HEVC 访问单元超过电视解码输入缓冲区");
                if (work.generation != generation) {
                    codec.queueInputBuffer(input, 0, 0, work.frame.pts, 0); continue;
                }
                buffer.clear(); buffer.put(work.frame.bytes);
                submitted.put(work.frame.pts, new Submission(work.frame.receivedNs, System.nanoTime()));
                while (submitted.size() > 64) submitted.remove(submitted.keySet().iterator().next());
                codec.queueInputBuffer(input, 0, work.frame.bytes.length, work.frame.pts, 0);
                counters.input();
                codecHasInput = true;
            }
        } catch (Exception ex) {
            if (running) listener.failure("HEVC 解码失败: " + usefulMessage(ex));
        } finally {
            try { codec.setOnFrameRenderedListener(null, null); } catch (Exception ignored) { }
            try { codec.stop(); } catch (Exception ignored) { }
            try { codec.release(); }
            finally {
                renderThread.quitSafely();
                synchronized (renderLock) { renderRecords.clear(); }
            }
        }
    }

    private void drain(MediaCodec.BufferInfo info, LinkedHashMap<Long, Submission> submitted, long timeoutUs, int codecGeneration) {
        int latest = -1, coalesced = 0;
        long latestPts = 0;
        while (running) {
            int index = codec.dequeueOutputBuffer(info, timeoutUs);
            timeoutUs = 0;
            if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                MediaFormat output = codec.getOutputFormat();
                outputWidth = output.getInteger(MediaFormat.KEY_WIDTH);
                outputHeight = output.getInteger(MediaFormat.KEY_HEIGHT);
                continue;
            }
            if (index == MediaCodec.INFO_OUTPUT_BUFFERS_CHANGED) continue;
            if (index < 0) break;
            if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0 || codecGeneration != generation) {
                codec.releaseOutputBuffer(index, false); submitted.remove(info.presentationTimeUs); continue;
            }
            if (latest >= 0) {
                codec.releaseOutputBuffer(latest, false);
                submitted.remove(latestPts);
                coalesced++;
            }
            latest = index; latestPts = info.presentationTimeUs;
        }
        if (latest >= 0) {
            if (codecGeneration != generation) {
                codec.releaseOutputBuffer(latest, false);
                submitted.remove(latestPts);
                if (coalesced > 0) counters.outputBatch(coalesced, false);
                return;
            }
            // Wire PTS belongs to the PC session, not the TV's monotonic clock. A remote
            // timestamp outside SurfaceView's 1 s scheduling window disables frame drops.
            // Use local "now" so SurfaceView can keep only the newest buffer per VSYNC.
            Submission input = submitted.remove(latestPts);
            long releaseNs = System.nanoTime();
            trackRelease(latestPts, input == null ? null : input.assembledNs, releaseNs, codecGeneration);
            codec.releaseOutputBuffer(latest, releaseNs);
            if (input != null) decodeTiming = new DecodeTiming(input, releaseNs);
            counters.outputBatch(coalesced, true);
            boolean first = lastSubmittedNs == VideoProgress.NEVER;
            lastSubmittedNs = System.nanoTime();
            if (first) firstFrameSubmitted.run();
        }
    }

    DecoderCounters.Snapshot counters() { return counters.snapshot(); }

    boolean requestedLowLatency() { return requestedLowLatency; }
    boolean workerStopped() { return !worker.isAlive(); }

    private void trackRelease(long pts, Long arrivalNs, long releaseNs, int codecGeneration) {
        synchronized (renderLock) {
            releasedInWindow++;
            expireRenderRecords(releaseNs);
            if (arrivalNs == null) { missingRenderRecords++; return; }
            while (renderRecords.size() >= MAX_RENDER_RECORDS) {
                renderRecords.remove(renderRecords.keySet().iterator().next()); expiredRenderRecords++;
            }
            renderRecords.put(pts, new RenderRecord(arrivalNs, releaseNs, codecGeneration));
        }
    }

    private void recordRendered(long pts, long renderedNs) {
        if (!running) return;
        long callbackNs = System.nanoTime();
        synchronized (renderLock) {
            expireRenderRecords(callbackNs);
            RenderRecord record = renderRecords.remove(pts);
            if (record == null || record.generation != generation) { missingRenderRecords++; return; }
            // API 23+ callbacks can be delayed, batched, or absent on this API 29 TV.
            // Only their supplied monotonic timestamp is useful; callback arrival is not.
            if (renderedNs < record.releasedNs || renderedNs < record.receivedNs || renderedNs > callbackNs) {
                invalidRenderTimes++; return;
            }
            long surfaceNs = renderedNs - record.releasedNs;
            long receiveNs = renderedNs - record.receivedNs;
            renderSamples++; surfaceSumNs += surfaceNs; receiveSumNs += receiveNs;
            surfaceMaxNs = Math.max(surfaceMaxNs, surfaceNs); receiveMaxNs = Math.max(receiveMaxNs, receiveNs);
        }
    }

    // Caller holds renderLock. This bounds records even when firmware omits every callback.
    private void expireRenderRecords(long now) {
        java.util.Iterator<RenderRecord> records = renderRecords.values().iterator();
        while (records.hasNext()) {
            if (now - records.next().releasedNs < RENDER_RECORD_AGE_NS) break;
            records.remove(); expiredRenderRecords++;
        }
    }

    private void reportRenderTiming(long now) {
        if (now - renderWindowNs < RENDER_REPORT_NS) return;
        String message;
        synchronized (renderLock) {
            expireRenderRecords(now);
            RenderTiming snapshot = new RenderTiming(renderSamples, now, surfaceSumNs, surfaceMaxNs, receiveSumNs, receiveMaxNs);
            renderTiming = snapshot;
            String latency = snapshot.samples == 0 ? "release_to_surface_ms=n/a ordered_handoff_to_surface_ms=n/a"
                    : String.format(Locale.US, "release_to_surface_ms=%.2f/%.2f ordered_handoff_to_surface_ms=%.2f/%.2f",
                            snapshot.surfaceMeanMs, snapshot.surfaceMaxMs, snapshot.receiveMeanMs, snapshot.receiveMaxMs);
            message = String.format(Locale.US,
                    "codec=%s window_ms=%.0f released=%d valid=%d %s pending=%d unmatched=%d invalid=%d expired=%d (mean/max; Surface fence report, not photon)",
                    codecName, (now - renderWindowNs) / 1e6, releasedInWindow, snapshot.samples, latency,
                    renderRecords.size(), missingRenderRecords, invalidRenderTimes, expiredRenderRecords);
            renderSamples = surfaceSumNs = surfaceMaxNs = receiveSumNs = receiveMaxNs = 0;
            missingRenderRecords = invalidRenderTimes = expiredRenderRecords = releasedInWindow = 0;
            renderWindowNs = now;
        }
        Log.i("MiStreamLatency", message);
    }

    RenderTiming renderTiming() {
        RenderTiming snapshot = renderTiming;
        return System.nanoTime() - snapshot.reportedNs <= RENDER_RECORD_AGE_NS
                ? snapshot : new RenderTiming(0, 0, 0, 0, 0, 0);
    }

    static String usefulMessage(Throwable error) {
        String message = error.getMessage();
        return message == null || message.isEmpty() ? error.getClass().getSimpleName() : message;
    }

    @Override public void close() {
        running = false; queue.clear(); worker.interrupt();
        if (Thread.currentThread() != worker) try { worker.join(1000); } catch (InterruptedException ex) { Thread.currentThread().interrupt(); }
    }
}
