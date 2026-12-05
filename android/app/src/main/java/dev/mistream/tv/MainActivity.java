package dev.mistream.tv;

import android.app.Activity;
import android.content.SharedPreferences;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.StateListDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.InputFilter;
import android.text.InputType;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.Spinner;
import android.widget.ScrollView;
import android.widget.TextView;
import java.util.HashMap;

public final class MainActivity extends Activity implements SurfaceHolder.Callback {
    private static final int BACKGROUND = Color.rgb(12, 20, 30), PANEL = Color.rgb(22, 34, 47);
    private static final int TEXT = Color.rgb(235, 243, 248), MUTED = Color.rgb(151, 171, 189), ACCENT = Color.rgb(97, 225, 190);
    private final Handler handler = new Handler(Looper.getMainLooper());
    private SurfaceView surface;
    private LinearLayout setup;
    private ScrollView setupLayer;
    private TextView error, status, stats, pictureWarning;
    private EditText host, port, token;
    private Spinner resolution, bitrate, statsCorner, wifiExperiment;
    private WifiLab wifiLab;
    private CheckBox audio, statsEnabled, testOmitDecoderLowLatency;
    private Button connect, restoreProfile;
    private SharedPreferences preferences;
    private ConnectionHistory history;
    private StreamSession session;
    private int connectionGeneration;
    private int closingSessions;
    private int provisioningGeneration;
    private boolean showStats;
    private boolean foreground, pendingAutoStart;
    private VideoProgress.Stall shownStall = VideoProgress.Stall.NONE;
    private final Runnable pictureTick = new Runnable() {
        @Override public void run() {
            StreamSession active = session;
            if (active == null) return;
            showPictureStall(active.pictureStall());
            handler.postDelayed(this, 500);
        }
    };
    private final Runnable statsTick = new Runnable() {
        @Override public void run() {
            if (session != null) {
                String value = session.stats();
                if (showStats) stats.setText(wifiLab == null ? value : value + "\n" + wifiLab.label());
                handler.postDelayed(this, 1000);
            }
        }
    };
    private final StartupBanner startupBanner = new StartupBanner();
    private Runnable hideStatus;

    @Override public void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN | WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        preferences = getSharedPreferences("connection", MODE_PRIVATE);
        getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        FrameLayout root = new FrameLayout(this); root.setBackgroundColor(BACKGROUND);
        surface = new SurfaceView(this); surface.getHolder().addCallback(this); surface.setFocusable(true); surface.setFocusableInTouchMode(true);
        root.addView(surface, new FrameLayout.LayoutParams(-1, -1));

        setup = new LinearLayout(this); setup.setOrientation(LinearLayout.VERTICAL);
        setup.setPadding(dp(44), dp(24), dp(44), dp(24)); setup.setGravity(Gravity.CENTER_VERTICAL);
        setup.setBackgroundColor(BACKGROUND);
        setupLayer = new ScrollView(this); setupLayer.setFillViewport(true); setupLayer.setBackgroundColor(BACKGROUND);
        setupLayer.addView(setup, new ScrollView.LayoutParams(-1, -2));
        root.addView(setupLayer, new FrameLayout.LayoutParams(-1, -1));
        TextView brand = text("MI STREAMING", 13, ACCENT); brand.setLetterSpacing(0.16f); brand.setTypeface(null, Typeface.BOLD);
        setup.addView(brand);
        TextView title = text("把游戏带到大屏", 30, TEXT); title.setTypeface(null, Typeface.BOLD);
        setup.addView(title, margins(-1, -2, 0, 4, 0, 3));
        setup.addView(text("Windows → Android TV  ·  局域网 HEVC 硬解串流", 14, MUTED));

        LinearLayout content = new LinearLayout(this); content.setOrientation(LinearLayout.HORIZONTAL);
        setup.addView(content, margins(-1, -2, 0, 20, 0, 0));
        LinearLayout form = new LinearLayout(this); form.setOrientation(LinearLayout.VERTICAL);
        content.addView(form, new LinearLayout.LayoutParams(0, -2, 1f));

        LinearLayout addressRow = new LinearLayout(this);
        LinearLayout hostColumn = column(addressRow, 1f), portColumn = column(addressRow, 0.30f);
        hostColumn.addView(text("电脑局域网地址", 13, MUTED));
        host = input("192.168.1.100", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        host.setText(preferences.getString("host", "")); hostColumn.addView(host, margins(-1, dp(46), 0, 0, 10, 0));
        portColumn.addView(text("控制端口", 13, MUTED));
        port = input("47990", InputType.TYPE_CLASS_NUMBER); port.setText(preferences.getString("port", "47990"));
        port.setFilters(new InputFilter[]{new InputFilter.LengthFilter(5)}); portColumn.addView(port, new LinearLayout.LayoutParams(-1, dp(46)));
        form.addView(addressRow);
        form.addView(text("配对口令（见电脑推流端）", 13, MUTED), margins(-1, -2, 0, 9, 0, 0));
        token = input("输入电脑显示的口令", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD);
        token.setFilters(new InputFilter[]{new InputFilter.LengthFilter(128)}); token.setText(preferences.getString("token", ""));
        form.addView(token, new LinearLayout.LayoutParams(-1, dp(46)));

        LinearLayout options = new LinearLayout(this);
        LinearLayout sizeColumn = column(options, 1f), rateColumn = column(options, 1f);
        sizeColumn.addView(text("画面", 13, MUTED));
        resolution = spinner(new String[]{"1440p · 60 fps", "1080p · 60 fps"});
        resolution.setSelection(preferences.getInt("resolution", 0) == 1 ? 1 : 0);
        sizeColumn.addView(resolution, margins(-1, dp(42), 0, 0, 10, 0));
        rateColumn.addView(text("视频码率", 13, MUTED));
        bitrate = spinner(new String[]{"30 Mbps · 推荐", "20 Mbps · 稳定", "40 Mbps · 高画质", "50 Mbps · 有线网络"});
        bitrate.setSelection(Math.max(0, Math.min(3, preferences.getInt("bitrate", 0))));
        rateColumn.addView(bitrate, new LinearLayout.LayoutParams(-1, dp(42)));
        form.addView(options, margins(-1, -2, 0, 9, 0, 0));
        audio = new CheckBox(this); audio.setText("播放电脑声音"); audio.setTextColor(TEXT); audio.setTextSize(14);
        audio.setButtonTintList(ColorStateList.valueOf(ACCENT)); audio.setChecked(preferences.getBoolean("audio", true));
        form.addView(audio, new LinearLayout.LayoutParams(-1, dp(36)));
        LinearLayout overlayOptions = new LinearLayout(this); overlayOptions.setGravity(Gravity.CENTER_VERTICAL);
        statsEnabled = new CheckBox(this); statsEnabled.setText("显示推流信息"); statsEnabled.setTextColor(TEXT); statsEnabled.setTextSize(14);
        statsEnabled.setButtonTintList(ColorStateList.valueOf(ACCENT)); statsEnabled.setChecked(preferences.getBoolean("statsVisible", true));
        overlayOptions.addView(statsEnabled, new LinearLayout.LayoutParams(0, dp(40), 1f));
        statsCorner = spinner(new String[]{"左上角", "右上角", "左下角", "右下角"});
        statsCorner.setSelection(Math.max(0, Provisioning.cornerIndex(preferences.getString("statsCorner", "top-left"))));
        statsCorner.setEnabled(statsEnabled.isChecked());
        statsEnabled.setOnCheckedChangeListener((button, checked) -> statsCorner.setEnabled(checked));
        overlayOptions.addView(statsCorner, new LinearLayout.LayoutParams(dp(130), dp(40)));
        form.addView(overlayOptions, new LinearLayout.LayoutParams(-1, -2));
        testOmitDecoderLowLatency = new CheckBox(this);
        testOmitDecoderLowLatency.setText("下次手动连接：测试 HEVC 兼容模式");
        testOmitDecoderLowLatency.setTextColor(MUTED); testOmitDecoderLowLatency.setTextSize(13);
        testOmitDecoderLowLatency.setButtonTintList(ColorStateList.valueOf(ACCENT));
        form.addView(testOmitDecoderLowLatency, new LinearLayout.LayoutParams(-1, dp(36)));
        wifiExperiment = spinner(new String[]{"Wi-Fi 实验：关闭（默认）", "下次手动连接：Wi-Fi 对照组",
                "下次手动连接：请求 Wi-Fi 低延迟"});
        form.addView(wifiExperiment, new LinearLayout.LayoutParams(-1, dp(38)));

        history = new ConnectionHistory(readWorkingProfile(), this::persistSettings);
        restoreProfile = new Button(this);
        restoreProfile.setText("恢复上次成功配置");
        restoreProfile.setVisibility(history.working() == null ? View.GONE : View.VISIBLE);
        restoreProfile.setOnClickListener(v -> restoreWorkingProfile());
        form.addView(restoreProfile, new LinearLayout.LayoutParams(-1, dp(40)));
        connect = new Button(this); connect.setText("开始串流  →"); connect.setTextSize(16); connect.setAllCaps(false);
        connect.setTypeface(null, Typeface.BOLD); connect.setBackground(buttonBackground());
        connect.setTextColor(new ColorStateList(new int[][]{new int[]{android.R.attr.state_focused}, new int[]{}}, new int[]{BACKGROUND, TEXT}));
        form.addView(connect, margins(-1, dp(45), 0, 5, 0, 0)); connect.setOnClickListener(v -> connect(true));

        LinearLayout info = new LinearLayout(this); info.setOrientation(LinearLayout.VERTICAL); info.setPadding(dp(22), dp(20), dp(22), dp(20));
        info.setBackground(shape(PANEL, 0, 0));
        content.addView(info, margins(dp(240), -2, 30, 0, 0, 0));
        TextView infoTitle = text("为游戏准备", 19, TEXT); infoTitle.setTypeface(null, Typeface.BOLD); info.addView(infoTitle);
        info.addView(text("01  电脑启动推流端\n02  输入 IP 和配对口令\n03  电视切换游戏模式", 14, MUTED), margins(-1, -2, 0, 14, 0, 0));
        info.addView(text("手柄连接电脑\n推荐千兆有线，或稳定的 5 GHz Wi-Fi", 13, ACCENT), margins(-1, -2, 0, 18, 0, 0));
        info.addView(text("播放中\n确定 / 菜单：切换统计\n返回：断开连接", 13, MUTED), margins(-1, -2, 0, 18, 0, 0));
        error = text("仅用于可信局域网；画面和口令不加密。", 12, MUTED);
        setup.addView(error, margins(-1, -2, 0, 10, 0, 0));

        status = overlay("", 17); status.setVisibility(View.GONE);
        FrameLayout.LayoutParams statusParams = new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.START);
        statusParams.setMargins(dp(24), dp(24), dp(24), 0); root.addView(status, statusParams);
        stats = overlay("", 13); stats.setVisibility(View.GONE);
        FrameLayout.LayoutParams statsParams = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.START);
        statsParams.setMargins(dp(24), 0, dp(24), dp(24)); root.addView(stats, statsParams);
        pictureWarning = overlay("", 15);
        pictureWarning.setVisibility(View.GONE);
        FrameLayout.LayoutParams warningParams = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        warningParams.setMargins(dp(24), 0, dp(24), dp(24)); root.addView(pictureWarning, warningParams);
        setContentView(root);
        if (host.getText().length() > 0 && token.getText().length() > 0) connect.requestFocus(); else host.requestFocus();
        if (savedInstanceState == null) applyProvisioning(getIntent());
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent); setIntent(intent); pendingAutoStart = false; provisioningGeneration++; applyProvisioning(intent);
    }

    private void applyProvisioning(Intent intent) {
        if (intent == null || intent.getExtras() == null) return;
        boolean supplied = false;
        for (String key : Provisioning.KEYS) if (intent.hasExtra(key)) supplied = true;
        if (!supplied) return;
        provisioningGeneration++;
        try {
            if (intent.getData() != null || intent.getComponent() == null ||
                    !getPackageName().equals(intent.getComponent().getPackageName()) ||
                    !getClass().getName().equals(intent.getComponent().getClassName()))
                throw new IllegalArgumentException("电脑配置必须通过显式组件启动，不能携带 URI");
            HashMap<String, Object> values = new HashMap<>();
            for (String key : Provisioning.KEYS) if (intent.hasExtra(key)) values.put(key, intent.getExtras().get(key));
            Provisioning provision = Provisioning.validate(values);
            disconnect("正在切换电脑配置");
            host.setText(provision.host); port.setText(String.format(java.util.Locale.ROOT, "%d", provision.port)); token.setText(provision.token);
            resolution.setSelection(provision.width == 2560 ? 0 : 1); bitrate.setSelection(provision.bitrateIndex); audio.setChecked(provision.audio);
            statsEnabled.setChecked(provision.statsVisible); statsCorner.setSelection(Provisioning.cornerIndex(provision.statsCorner));
            error.setText("已接收电脑配置，可开始串流"); error.setTextColor(MUTED); connect.requestFocus();
            pendingAutoStart = provision.autostart;
            maybeAutoStart();
        } catch (RuntimeException ex) {
            pendingAutoStart = false;
            showError("未应用电脑配置: " + VideoDecoder.usefulMessage(ex));
        }
    }

    private void maybeAutoStart() {
        if (!pendingAutoStart || !foreground || session != null || closingSessions != 0 || !surface.getHolder().getSurface().isValid()) return;
        pendingAutoStart = false;
        int requestedGeneration = provisioningGeneration;
        handler.post(() -> { if (requestedGeneration == provisioningGeneration && foreground && !isFinishing()) connect(false); });
    }

    private ConnectionHistory.Profile readWorkingProfile() {
        // Legacy preferences still prefill the form, but may belong to a failed attempt.
        if (!preferences.getBoolean("verifiedProfile", false)) return null;
        try {
            int savedPort = Integer.parseInt(preferences.getString("port", "47990"));
            String address = preferences.getString("host", ""), secret = preferences.getString("token", "");
            if (savedPort < 1 || savedPort > 65535 || address.isEmpty() || secret.isEmpty()) return null;
            int savedResolution = preferences.getInt("resolution", 0) == 1 ? 1 : 0;
            int savedBitrate = Math.max(0, Math.min(3, preferences.getInt("bitrate", 0)));
            int savedCorner = Math.max(0, Provisioning.cornerIndex(preferences.getString("statsCorner", "top-left")));
            return new ConnectionHistory.Profile(address, savedPort, secret, savedResolution, savedBitrate,
                    preferences.getBoolean("audio", true), preferences.getBoolean("statsVisible", true),
                    Provisioning.STATS_CORNERS[savedCorner]);
        } catch (NumberFormatException invalid) { return null; }
    }

    private ConnectionHistory.Profile currentProfile(String address, int controlPort, String secret) {
        return new ConnectionHistory.Profile(address, controlPort, secret, resolution.getSelectedItemPosition(),
                bitrate.getSelectedItemPosition(), audio.isChecked(), statsEnabled.isChecked(),
                Provisioning.STATS_CORNERS[statsCorner.getSelectedItemPosition()]);
    }

    private void persistSettings(ConnectionHistory.Profile profile) {
        preferences.edit().putString("host", profile.address).putString("port", Integer.toString(profile.port))
                .putString("token", profile.secret).putInt("resolution", profile.resolution).putInt("bitrate", profile.bitrateIndex)
                .putBoolean("audio", profile.audio).putBoolean("statsVisible", profile.statsVisible)
                .putString("statsCorner", profile.statsCorner).putBoolean("verifiedProfile", true).apply();
    }

    private void restoreWorkingProfile() {
        ConnectionHistory.Profile profile = history.working();
        if (profile == null || session != null) return;
        // Restore only: this unambiguously never starts PC capture.
        pendingAutoStart = false;
        provisioningGeneration++;
        host.setText(profile.address); port.setText(Integer.toString(profile.port)); token.setText(profile.secret);
        resolution.setSelection(profile.resolution); bitrate.setSelection(profile.bitrateIndex); audio.setChecked(profile.audio);
        statsEnabled.setChecked(profile.statsVisible); statsCorner.setSelection(Provisioning.cornerIndex(profile.statsCorner));
        error.setText("已恢复上次成功配置，按开始串流连接"); error.setTextColor(MUTED); connect.requestFocus();
    }

    private void connect(boolean manual) {
        if (session != null) return;
        if (closingSessions != 0) { showError("正在停止上一会话，请稍后重试"); return; }
        String address = host.getText().toString().trim(), secret = token.getText().toString().trim();
        int controlPort;
        try { controlPort = Integer.parseInt(port.getText().toString()); }
        catch (NumberFormatException ex) { showError("请输入有效控制端口"); return; }
        if (address.isEmpty() || address.contains("://") || address.contains("/") || controlPort < 1 || controlPort > 65535 || secret.isEmpty()) {
            showError("请填写电脑 IP / 主机名、有效端口和配对口令"); return;
        }
        if (!surface.getHolder().getSurface().isValid()) { showError("显示表面尚未准备好，请重试"); return; }
        ConnectionHistory.Profile attempt = currentProfile(address, controlPort, secret);
        int width = attempt.resolution == 0 ? 2560 : 1920;
        int height = attempt.resolution == 0 ? 1440 : 1080;
        int[] rates = {30, 20, 40, 50};
        boolean omitDecoderLowLatency = manual && testOmitDecoderLowLatency.isChecked();
        int wifiArm = manual ? wifiExperiment.getSelectedItemPosition() : WifiLab.OFF;
        if (manual) {
            testOmitDecoderLowLatency.setChecked(false);
            wifiExperiment.setSelection(WifiLab.OFF);
        }
        StreamSession.Config config = new StreamSession.Config(address, controlPort, secret, width, height,
                rates[attempt.bitrateIndex], attempt.audio, omitDecoderLowLatency);
        InputMethodManager keyboard = (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
        keyboard.hideSoftInputFromWindow(host.getWindowToken(), 0);
        final int generation = ++connectionGeneration;
        history.connecting(attempt);
        session = new StreamSession(config, surface.getHolder().getSurface(), new StreamSession.Listener() {
            @Override public void preparingHost() {
                runOnUiThread(() -> {
                    if (generation != connectionGeneration || session == null) return;
                    status.setText(R.string.preparing_host_status);
                });
            }
            @Override public void connected(String description) {
                runOnUiThread(() -> {
                    if (generation != connectionGeneration || session == null) return;
                    if (foreground && wifiArm > WifiLab.OFF)
                        wifiLab = new WifiLab(MainActivity.this, handler, session, wifiArm);
                    if (history.accepted(attempt)) restoreProfile.setVisibility(View.VISIBLE);
                    if (startupBanner.accepted(generation))
                        status.setText(getString(R.string.waiting_for_picture_status, description));
                });
            }
            @Override public void firstFrameSubmitted() {
                runOnUiThread(() -> {
                    if (!startupBanner.submitted(generation)) return;
                    status.setText(R.string.picture_submitted_status);
                    hideStatus = () -> {
                        if (startupBanner.dismiss(generation)) status.setVisibility(View.GONE);
                    };
                    handler.postDelayed(hideStatus, 1500);
                });
            }
            @Override public void closed(String reason) {
                runOnUiThread(() -> {
                    history.abandoned(attempt);
                    if (generation != connectionGeneration) {
                        closingSessions = Math.max(0, closingSessions - 1); maybeAutoStart(); return;
                    }
                    session = null; restoreSetup(reason == null ? "已断开连接" : reason);
                });
            }
        });
        startupBanner.begin(generation);
        setupLayer.setVisibility(View.GONE); surface.requestFocus();
        status.setText("正在连接电脑并初始化 HEVC 硬解…\n返回键可取消"); status.setVisibility(View.VISIBLE);
        showStats = attempt.statsVisible;
        positionStats(); stats.setText("正在测量串流信息…"); stats.setVisibility(showStats ? View.VISIBLE : View.GONE);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        preferLowLatencyDisplay(true);
        handler.removeCallbacks(statsTick); handler.postDelayed(statsTick, 1000);
        handler.removeCallbacks(pictureTick); handler.postDelayed(pictureTick, 500);
        session.start();
    }

    private void disconnect(String message) {
        StreamSession active = session;
        if (active == null) return;
        history.canceled();
        connectionGeneration++; session = null; closingSessions++; active.close(); restoreSetup(message);
    }
    private void restoreSetup(String message) {
        endWifiLab("session_closed");
        startupBanner.reset();
        if (hideStatus != null) {
            handler.removeCallbacks(hideStatus);
            hideStatus = null;
        }
        handler.removeCallbacks(statsTick);
        setupLayer.setVisibility(View.VISIBLE); status.setVisibility(View.GONE); stats.setVisibility(View.GONE);
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        preferLowLatencyDisplay(false);
        handler.removeCallbacks(pictureTick); showPictureStall(VideoProgress.Stall.NONE);
        showError(message); connect.requestFocus();
    }
    private void showPictureStall(VideoProgress.Stall stall) {
        if (shownStall == stall) return;
        shownStall = stall;
        if (stall == VideoProgress.Stall.NONE) {
            pictureWarning.setVisibility(View.GONE);
            return;
        }
        int text = switch (stall) {
            case NO_VIDEO -> R.string.stall_no_video;
            case NO_ASSEMBLED_FRAME -> R.string.stall_no_frame;
            case NO_SURFACE_SUBMISSION -> R.string.stall_no_submission;
            case NONE -> throw new AssertionError();
        };
        pictureWarning.setText(text);
        pictureWarning.setVisibility(View.VISIBLE);
    }

    private void showError(String message) { error.setText(message); error.setTextColor(Color.rgb(244, 182, 133)); }

    private void preferLowLatencyDisplay(boolean streaming) {
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            // Public Android/HDMI ALLM hint; unsupported displays may ignore it. API 29
            // still relies on the user selecting the TV's game mode.
            getWindow().setPreferMinimalPostProcessing(streaming);
            android.view.Surface output = surface.getHolder().getSurface();
            if (output.isValid()) output.setFrameRate(streaming ? 60f : 0f,
                    android.view.Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
        }
    }

    @android.annotation.SuppressLint("RtlHardcoded") // Settings name physical screen corners, independent of text direction.
    private void positionStats() {
        int corner = statsCorner.getSelectedItemPosition();
        int gravity = (corner < 2 ? Gravity.TOP : Gravity.BOTTOM) | (corner % 2 == 0 ? Gravity.LEFT : Gravity.RIGHT);
        FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(-2, -2, gravity);
        params.setMargins(dp(24), dp(24), dp(24), dp(24)); stats.setLayoutParams(params);
        // Keep the startup banner away from an enabled upper-left overlay.
        FrameLayout.LayoutParams statusParams = (FrameLayout.LayoutParams) status.getLayoutParams();
        statusParams.gravity = Gravity.TOP | (showStats && corner == 0 ? Gravity.RIGHT : Gravity.LEFT);
        status.setLayoutParams(statusParams);
    }

    @Override public boolean onKeyDown(int keyCode, KeyEvent event) {
        if (session != null) {
            if (keyCode == KeyEvent.KEYCODE_BACK) { disconnect("已断开连接"); return true; }
            if (keyCode == KeyEvent.KEYCODE_DPAD_CENTER || keyCode == KeyEvent.KEYCODE_ENTER || keyCode == KeyEvent.KEYCODE_MENU || keyCode == KeyEvent.KEYCODE_INFO) {
                if (event.getRepeatCount() == 0) { showStats = !showStats; positionStats(); stats.setVisibility(showStats ? View.VISIBLE : View.GONE); }
                return true;
            }
            if (keyCode >= KeyEvent.KEYCODE_DPAD_UP && keyCode <= KeyEvent.KEYCODE_DPAD_RIGHT) return true;
        }
        return super.onKeyDown(keyCode, event);
    }
    @Override public void onBackPressed() { if (session != null) disconnect("已断开连接"); else super.onBackPressed(); }
    @Override protected void onResume() { super.onResume(); foreground = true; maybeAutoStart(); }
    private void endWifiLab(String reason) {
        if (wifiLab != null) { wifiLab.finish(reason); wifiLab = null; }
    }
    @Override protected void onPause() {
        foreground = false;
        endWifiLab("activity_paused");
        super.onPause();
    }
    @Override protected void onStop() { pendingAutoStart = false; provisioningGeneration++; disconnect("应用进入后台，已停止串流"); super.onStop(); }
    @Override protected void onDestroy() { disconnect("已停止串流"); handler.removeCallbacksAndMessages(null); super.onDestroy(); }
    @Override public void surfaceCreated(SurfaceHolder holder) { maybeAutoStart(); }
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) { }
    @Override public void surfaceDestroyed(SurfaceHolder holder) { disconnect("显示表面已释放，已停止串流"); }

    private int dp(float value) { return Math.round(value * getResources().getDisplayMetrics().density); }
    private TextView text(String value, float size, int color) {
        TextView view = new TextView(this); view.setText(value); view.setTextSize(size); view.setTextColor(color); view.setLineSpacing(dp(2), 1f); return view;
    }
    private TextView overlay(String value, float size) {
        TextView view = text(value, size, TEXT); view.setPadding(dp(16), dp(10), dp(16), dp(10)); view.setBackground(shape(0xdd101b29, 0, 0)); return view;
    }
    private EditText input(String hint, int inputType) {
        EditText view = new EditText(this); view.setSingleLine(); view.setTextSize(17); view.setTextColor(TEXT); view.setHintTextColor(MUTED);
        view.setInputType(inputType); view.setHint(hint); view.setPadding(dp(10), 0, dp(10), 0);
        StateListDrawable background = new StateListDrawable();
        background.addState(new int[]{android.R.attr.state_focused}, shape(PANEL, ACCENT, 2)); background.addState(new int[]{}, shape(PANEL, 0xff304354, 1));
        view.setBackground(background); return view;
    }
    private Spinner spinner(String[] values) {
        Spinner spinner = new Spinner(this);
        ArrayAdapter<String> adapter = new ArrayAdapter<>(this, android.R.layout.simple_spinner_item, values) {
            @Override public View getView(int position, View convertView, ViewGroup parent) {
                TextView view = (TextView) super.getView(position, convertView, parent); view.setTextColor(TEXT); view.setTextSize(14); return view;
            }
            @Override public View getDropDownView(int position, View convertView, ViewGroup parent) {
                TextView view = (TextView) super.getDropDownView(position, convertView, parent); view.setTextColor(TEXT); view.setBackgroundColor(PANEL); view.setTextSize(16); return view;
            }
        };
        adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item); spinner.setAdapter(adapter);
        StateListDrawable background = new StateListDrawable(); background.addState(new int[]{android.R.attr.state_focused}, shape(PANEL, ACCENT, 2)); background.addState(new int[]{}, shape(PANEL, 0xff304354, 1));
        spinner.setBackground(background); return spinner;
    }
    private LinearLayout column(LinearLayout parent, float weight) {
        LinearLayout view = new LinearLayout(this); view.setOrientation(LinearLayout.VERTICAL); parent.addView(view, new LinearLayout.LayoutParams(0, -2, weight)); return view;
    }
    private LinearLayout.LayoutParams margins(int width, int height, int left, int top, int right, int bottom) {
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(width, height); params.setMargins(dp(left), dp(top), dp(right), dp(bottom)); return params;
    }
    private GradientDrawable shape(int color, int stroke, int width) {
        GradientDrawable drawable = new GradientDrawable(); drawable.setColor(color); drawable.setCornerRadius(dp(8)); if (width > 0) drawable.setStroke(dp(width), stroke); return drawable;
    }
    private StateListDrawable buttonBackground() {
        StateListDrawable drawable = new StateListDrawable(); drawable.addState(new int[]{android.R.attr.state_focused}, shape(ACCENT, ACCENT, 2)); drawable.addState(new int[]{android.R.attr.state_pressed}, shape(ACCENT, 0, 0)); drawable.addState(new int[]{}, shape(0xff254d48, 0xff3b7e70, 1)); return drawable;
    }
}
