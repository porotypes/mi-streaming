# Mi Streaming TV

原生 Java Android TV 客户端，最低 Android 10 / API 29。使用 `MediaCodec` 的 HEVC 硬件解码器直接输出至 `SurfaceView`；音频为 `AudioTrack` 播放 48 kHz / 双声道 / PCM16。手柄连接 PC，当前协议只传音视频。

## 构建与安装

需要 JDK 17 或更新、Android SDK platform 35 / build-tools 35.0.0、Gradle 8.11.1。Android Gradle Plugin 固定为 8.7.3。SDK 可通过 `ANDROID_HOME` 或未提交的 `local.properties` 中 `sdk.dir` 指定。

在 `android` 目录执行：

```powershell
.\gradlew.bat :app:protocolTest :app:audioPlayerTest :app:assembleDebug
adb connect <电视IP>:5555
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n dev.mistream.tv/.MainActivity
```

电视需先开启 ADB 调试；不支持网络 ADB 的固件可通过 U 盘安装 APK。debug APK 已签名，适合本地测试；正式分发应改用自己的 release 签名。

## 使用

1. PC 启动推流端，查看局域网 IP 与配对口令。
2. 电视输入 IP、端口（默认 47990）、口令；选择 1440p60 / 1080p60 和码率，点击开始串流。
3. 电脑端或电视连接页可设置是否显示推流信息、左上 / 右上 / 左下 / 右下角位置，电脑接受连接后才保存配置。连接失败或取消会保留上次成功设置；可以在电视连接页点“恢复上次成功配置”填回设置，再手动连接。播放时按确定 / 菜单 / 信息键临时切换统计面板；按返回键断开。进入后台和显示表面销毁会自动停止。

推荐从 1440p60、30 Mbps 开始；网络不稳可降至 20 Mbps 或 1080p60。将电视切到游戏模式，关闭插帧、运动补偿等后处理。画质、画面延迟与电视的解码器和后处理相关，需在小米 ES65 真机验证。

统计显示输出分辨率、目标与实际帧率、接收码率、网络往返 RTT、电视解码/队列延迟、视频分片丢包估计及 FEC 恢复等。RTT 使用控制连接心跳往返时间，不除以二冒充单向延迟；“电视解码/队列”从完整视频访问单元组装完成计时，到 `MediaCodec` 释放最新帧供显示为止。不包含 PC 捕获/编码、网络传输、实际显示扫描，也不等于端到端延迟。显示的 fps 为送交 Surface 渲染的频率。

丢包率为本会话累计、FEC 恢复前的已观察视频帧数据分片估计：每帧等待 250 ms 接收乱序数据，重复包不重复计数，校验包不计入分母，FEC 恢复不会补记为收到的数据包。整帧所有包（含校验包）均未收到时，协议不能获知该帧分片数量，因此不纳入百分比；视频断续指标另行反映不能解码的中断。音频包和无效包不混入视频丢包率。

## 延迟与稳定性策略

- 进入会话前检查硬解是否声明支持目标分辨率与帧率，不回退 CPU HEVC 软解。若固件声明不支持 1440p60，会提示尝试 1080p60。
- Android 10 没有 Android 11 引入的标准 `KEY_LOW_LATENCY`；在 API 30+ 且解码器声明支持对应特性时才设置它。API 29 使用实时优先级、立即释放输出与短队列。
- 视频最多并行组装 8 帧。35 ms 没有新分片或组装总时间达到 200 ms 时到期；持续收到新分片的大关键帧可正常完成，重复包不会延长等待。XOR FEC 可恢复每帧丢失的一个分片。无法恢复时，抛弃后续预测帧并等待下个关键帧。
- 解码输入队列最多 2 帧，超限后清空并等待关键帧。缺帧后完整关键帧可立即恢复，不再额外等 35 ms。输出等待解码器就绪，用电视本机时钟提交最新帧，使 SurfaceView 可在同一刷新周期丢弃旧画面；首帧不额外 flush。API 30+ 优先低延迟硬解，并请求最少显示后处理和匹配 60 fps。
- 音频重排最多 10 ms，正常顺序包立即交付；播放队列最多 6 个 5 ms 数据块，40 ms 过时包直接丢弃并刷新。AudioTrack 先请求 10 ms，欠载或启动写入停滞时每次增加 5 ms、最多到 40 ms；尊重固件最低值。统计面板显示实际缓冲容量，不是扬声器输出延迟。
- 不使用整流重传长队列；无数据 5 秒或心跳 7 秒超时后停止。不会自动重连并悄悄启动 PC 捕获。
- 会话口令、音视频是明文；仅用于可信局域网。连接信息保存在应用私有偏好中，禁用系统备份。

## 协议测试

`:app:protocolTest` 不依赖测试框架或模拟器，覆盖 Rust 跨语言报文、FEC 任意单片丢失、短尾包、校验包先到、重复包、序号回绕、失帧后关键帧恢复、音频重排、无效输入边界，以及失败或过期的连接回调不会覆盖上次成功配置。

`:app:audioPlayerTest` 使用 `android/audio-test` 的独立 AudioTrack 替身，验证缓冲请求、拥塞清理、过时包、欠载回退和固件最低缓冲；替身不打入 APK，测试不能替代真机音频验证。

也可以不启动 Gradle，直接用 JDK 执行（在 `android` 目录）：

```powershell
New-Item -ItemType Directory -Force app/build/protocol-test | Out-Null
javac -encoding UTF-8 -d app/build/protocol-test app/src/main/java/dev/mistream/tv/Wire.java app/src/main/java/dev/mistream/tv/VideoAssembler.java app/src/main/java/dev/mistream/tv/VideoPacketStats.java app/src/main/java/dev/mistream/tv/AudioJitter.java app/src/main/java/dev/mistream/tv/Provisioning.java app/src/main/java/dev/mistream/tv/ConnectionHistory.java app/src/test/java/dev/mistream/tv/ProtocolTest.java app/src/test/java/dev/mistream/tv/ConnectionHistoryTest.java
java -cp app/build/protocol-test dev.mistream.tv.ProtocolTest
```

## 电脑一键配置

PC 界面可通过 ADB 对 `dev.mistream.tv/.MainActivity` 发出显式组件启动，附带 `host`（数字 IP）、`port`（整数）、`token`（32 位十六进制字符串）、`width`、`height`、`bitrate_mbps`（20 / 30 / 40 / 50）、`audio`、`autostart`（两个布尔值）。这 8 个字段必须存在且类型正确，不接受 URI。可选字段 `statsVisible`（布尔值，默认 true）与 `statsCorner`（top-left / top-right / bottom-left / bottom-right，默认 top-left）控制统计叠层，省略时兼容旧版电脑端。无效字段不会覆盖已保存配置，也不会启动捕获。

有效配置先填入当前连接表单，电脑确认新的串流会话后才写入应用私有偏好；`autostart=false` 不会连接或覆盖上次成功配置。`autostart=true` 等待界面处于前台、显示表面有效和上一会话关闭后才连接。已有任务通过 `singleTask` / `onNewIntent` 更新配置；新配置先结束旧会话。此入口仅负责接收本机显式启动参数，PC 推流端仍需要验证会话口令。

协议细节见 [`../docs/protocol.md`](../docs/protocol.md)。
