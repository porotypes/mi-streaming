package dev.mistream.tv;

import android.app.Activity;
import android.graphics.Color;
import android.os.Build;
import android.os.Bundle;
import android.view.Gravity;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.InputStream;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.concurrent.locks.LockSupport;

public final class ReplayActivity extends Activity implements SurfaceHolder.Callback {
    private static final AtomicBoolean CODEC_BUSY = new AtomicBoolean();
    private final AtomicBoolean canceled = new AtomicBoolean();
    private SurfaceView view;
    private Button button;
    private TextView status;
    private boolean foreground, testing;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        FrameLayout layout = new FrameLayout(this);
        layout.setBackgroundColor(Color.BLACK);
        view = new SurfaceView(this);
        view.getHolder().addCallback(this);
        layout.addView(view, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));
        LinearLayout slate = new LinearLayout(this);
        slate.setOrientation(LinearLayout.VERTICAL);
        slate.setPadding(24, 16, 24, 16);
        slate.setBackgroundColor(0xee111827);
        status = new TextView(this);
        status.setTextColor(Color.WHITE);
        status.setTextSize(15);
        status.setText("电视硬解自检 · 1440p60\n播放内置编号画面，无需电脑或 Wi-Fi。不读取原应用配置。");
        slate.addView(status);
        button = new Button(this);
        button.setText("开始自检");
        button.setOnClickListener(ignored -> {
            if (testing) cancel();
            else startTest();
        });
        slate.addView(button);
        layout.addView(slate, new FrameLayout.LayoutParams(-1, -2, Gravity.TOP));
        setContentView(layout);
        button.requestFocus();
    }

    private void update(String summary) {
        runOnUiThread(() -> { if (!isDestroyed() && !canceled.get()) status.setText(summary); });
    }

    private void displayHint(Surface surface, boolean busy) {
        if (busy) getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setPreferMinimalPostProcessing(busy);
            try {
                if (surface.isValid())
                    surface.setFrameRate(busy ? ReplayClip.FPS : 0f, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
            } catch (IllegalStateException ignored) {
                // Surface teardown can race the optional display hint.
            }
        }
    }

    private void startTest() {
        Surface surface = view.getHolder().getSurface();
        if (!foreground || !surface.isValid()) { status.setText("电视画面尚未就绪，请稍后重试。"); return; }
        if (!CODEC_BUSY.compareAndSet(false, true)) {
            status.setText("上一次的解码器正在退出。如果一直未释放，请关闭自检应用后重开。");
            return;
        }
        testing = true;
        canceled.set(false);
        displayHint(surface, true);
        button.setText("取消");
        status.setText("正在验证内置样片…");
        new Thread(() -> runReplay(surface), "mi-local-replay").start();
    }

    private void cancel() {
        canceled.set(true);
        status.setText("已请求取消，等待解码器退出…");
        button.setEnabled(false);
    }

    private boolean keepGoing(Surface s) { return !canceled.get() && s.isValid(); }

    private void runReplay(Surface surface) {
        StringBuilder report = new StringBuilder();
        try (InputStream source = getAssets().open("numbered.mtr")) {
            ReplayClip clip = ReplayClip.load(source);
            report.append("1440p60 · API ").append(Build.VERSION.SDK_INT).append(" · SHA-256\n").append(clip.sha256);
            if (!keepGoing(surface)) return;
            Arm first = runArm(surface, clip, false, "A1", null, report);
            if (first == null || !keepGoing(surface)) return;
            if (!first.requested) {
                report.append("\n该解码器没有发出低延迟请求；本机仅跑一轮，不能比较开关。");
            } else {
                Arm second = runArm(surface, clip, true, "B", first.codec, report);
                if (second == null || !keepGoing(surface)) return;
                Arm again = runArm(surface, clip, false, "A2", first.codec, report);
                if (again != null && (!again.requested || second.requested)) {
                    report.append("\n低延迟请求不一致，不能比较。");
                }
            }
        } catch (Exception error) {
            report.append("\n自检未完成：").append(VideoDecoder.usefulMessage(error));
        } finally {
            String result = report.toString();
            runOnUiThread(() -> {
                if (isDestroyed()) return;
                displayHint(surface, false);
                testing = false;
                button.setEnabled(true);
                button.setText("重新自检");
                button.requestFocus();
                status.setText(canceled.get() ? "自检已取消。" : result);
            });
            // Some firmware calls hang beyond the bounded close. Do not open another codec over it.
            if (allowNext) CODEC_BUSY.set(false);
        }
    }

    private boolean allowNext = true;

    private static final class Arm {
        final String codec;
        final boolean requested;
        Arm(String codec, boolean requested) { this.codec = codec; this.requested = requested; }
    }

    private Arm runArm(Surface surface, ReplayClip clip, boolean omit, String name, String expectedCodec,
                       StringBuilder report) throws Exception {
        update(report + "\n" + name + " · 正在播放编号画面（6 秒）");
        AtomicReference<String> failure = new AtomicReference<>();
        VideoDecoder decoder = new VideoDecoder(surface, ReplayClip.WIDTH, ReplayClip.HEIGHT,
                ReplayClip.FPS, omit, failure::set);
        try {
            if (expectedCodec == null) report.append("\n硬解：").append(decoder.codecName);
            else if (!expectedCodec.equals(decoder.codecName))
                throw new IllegalStateException("硬解选择发生变化，不能比较");
            DecoderCounters.Snapshot[] snapshots = new DecoderCounters.Snapshot[2];
            long[] times = new long[2];
            ReplayPacer.Summary feed = ReplayPacer.run(new ReplayPacer.Clock() {
                @Override public long now() { return System.nanoTime(); }
                @Override public void sleep(long ns) { LockSupport.parkNanos(ns); }
            }, () -> keepGoing(surface) && failure.get() == null, new ReplayPacer.Sink() {
                @Override public void mark(boolean start) {
                    int index = start ? 0 : 1;
                    snapshots[index] = decoder.counters();
                    times[index] = System.nanoTime();
                }
                @Override public void offer(int index, long now) {
                    decoder.offer(new VideoAssembler.Frame(clip.bytes[index], index,
                            ReplayPacer.offsetNanos(index) / 1_000, now, clip.randomAccess[index]));
                }
                @Override public void lost() { decoder.gap(); }
            });
            if (failure.get() != null) throw new IllegalStateException(name + " " + failure.get());
            if (feed == null || !keepGoing(surface)) return null;
            DecoderCounters.Snapshot window = snapshots[1].since(snapshots[0]);
            double secs = (times[1] - times[0]) / 1e9;
            report.append(String.format(Locale.ROOT,
                    "\n%s %s：喂入/入解/解出/提交 %d/%d/%d/%d（%.2fs）"
                    + "\n  排队丢弃 %d · 等关键帧 %d · 替换旧输出 %d · 喂入错过 %d · 最大迟到 %.1f ms",
                    name, decoder.requestedLowLatency() ? "请求低延迟" : "不请求低延迟",
                    feed.offeredInWindow, window.inputs, window.outputs(), window.submitted, secs,
                    window.queueFull, window.keySkips, window.coalesced, feed.missedTotal, feed.maxLateNs / 1e6));
            if (feed.missedUntilWindowEnd != 0)
                report.append("\n  喂入节奏失准，本轮不用来判断解码速度。");
            return new Arm(decoder.codecName, decoder.requestedLowLatency());
        } finally {
            decoder.close();
            allowNext = decoder.workerStopped();
            if (!allowNext) throw new IllegalStateException("解码器未及时退出。已停止后续轮次。");
        }
    }

    @Override public void surfaceCreated(SurfaceHolder h) {}
    @Override public void surfaceChanged(SurfaceHolder h, int format, int width, int height) {}
    @Override public void surfaceDestroyed(SurfaceHolder h) { if (testing) cancel(); }
    @Override protected void onResume() { super.onResume(); foreground = true; }
    @Override protected void onPause() {
        foreground = false;
        if (testing) {
            cancel();
            displayHint(view.getHolder().getSurface(), false);
        }
        super.onPause();
    }
    @SuppressWarnings("deprecation")
    @Override public void onBackPressed() { if (testing) cancel(); else super.onBackPressed(); }
}
