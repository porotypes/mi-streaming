# Mi Streaming

Windows AMD / NVIDIA 显卡 → Android TV 的局域网游戏画面与系统声音串流。手柄连接电脑。PC 提供 **Rust 独立桌面客户端 + shadcn/ui 黑白界面**，设置电视 IP 后自动安装/更新接收端、配置连接并启动。默认 **2560×1440 / 60 fps / HEVC Main / 30 Mbps / SDR BT.709**，可选择 1080p60、20–50 Mbps。

PC 由 Rust 管理桌面窗口、服务进程、连接、配对、分片、FEC、限速和 WASAPI 音频，独立 FFmpeg 9.0.2 进程使用 AMD AMF 或 NVIDIA NVENC 进行 HEVC 硬件编码。桌面窗口使用 Tao / Wry 与 Windows WebView2 承载本地 React、shadcn/ui 组件，不打开外部浏览器；视频编码和传输不经过 WebView。电视使用原生 Java、MediaCodec 硬解和 AudioTrack，最低 Android 10 / API 29。

## 直接使用

直接发送并双击 **`artifacts/MiStreaming.exe`**。单个 EXE 包含桌面端、推流服务、界面、ADB、FFmpeg、电视 APK 和完整 WebView2 Runtime；无需手动解压或另外安装 WebView2、VC++ 运行库、Rust、Node、JDK、Android SDK。运行电脑需要 Windows 10/11 x64 和兼容的 AMD / NVIDIA 显卡驱动。首次运行自动准备组件，之后复用本机缓存。

单文件版的配置保存在 `%LOCALAPPDATA%\MiStreaming\state`，组件缓存保存在 `%LOCALAPPDATA%\MiStreaming\packages`；更新或移动 EXE 不会清除设置。源码工作区也可以运行：

```powershell
.\scripts\start-host.ps1
```

在 PC 控制台填写电视 IP，确认电脑局域网地址，点击“开始串流”。程序自动连接 ADB、安装/更新 APK，并把电脑 IP、口令和画质选项传给电视，不需要遥控器输入这些信息。“安装电视端”可单独完成安装/更新，“停止串流”会关闭电视接收端。单文件版设置位于上述 `state/desktop.json`，目录版和源码运行仍默认使用 `.mi-streaming/desktop.json`。

**新电视必须先开启 ADB 调试，并在电视系统弹窗中允许本电脑。** 软件不能绕过系统授权。授权后，之后的安装和配置都可在 PC 完成。已安装的接收端也能独立打开，手动填写连接信息。若固件不允许网络 ADB，可通过 U 盘安装 APK，或使用以下命令：

```powershell
adb connect <电视IP>:5555
adb install -r artifacts/mi-stream-tv-debug.apk
adb shell am start -n dev.mistream.tv/.MainActivity
```

桌面设置中的“电视推流信息”可开启/关闭电视统计，并选择左上、右上、左下或右下角，保存后下次串流生效。统计包含实际分辨率、画面提交帧率、网络往返延迟、解码/队列耗时、Surface 回报和视频分片丢包估计。播放时遥控器确定键 / 菜单键仍可临时切换统计，返回键停止。电视应用进入后台会断开，PC 随之停止采集。关闭 PC 桌面窗口会结束本窗口启动的串流服务及编码进程；无界面服务使用 `Ctrl+C` 退出。Surface 回报使用系统提供的渲染时间戳，可能漏报；它与解码/队列时间都不代表面板发光或端到端延迟，无有效样本时不会显示成零延迟。

口令首次生成后保存在 `.mi-streaming/token`；控制台不展示口令，通过 ADB 自动配置。电视也保存连接信息供独立打开时使用。支持 `MI_STREAM_TOKEN` 环境变量或 `--token` 固定口令；PC 自动配置要求 32 位十六进制（默认即如此）。仅面向可信局域网，口令和音视频未加密，请勿映射到公网。

桌面端内部控制接口仅监听 `127.0.0.1:47989`，使用独立的随机本地授权标记、Host/Origin 检查，API 不向局域网开放。桌面 EXE 自动启动 `mi-stream-host.exe --no-browser` 并负责其生命周期。`mi-stream-host.exe serve` 或 `scripts/start-host.ps1 -Headless` 仅运行无 UI 推流服务；`mi-stream-host.exe --no-browser` 保留控制接口供调试。兼容的浏览器控制入口仍可通过直接运行 `mi-stream-host.exe` 使用，但桌面客户端不依赖浏览器标签页。桌面启动与退出行为见 [docs/desktop.md](docs/desktop.md)。

## 从源码构建

需要 Windows 10/11 x64、对应显卡驱动、WebView2 Runtime、Rust stable/MSVC 工具链、Node 22.12+、JDK 17/21、Android SDK Platform 35 和 Build Tools 35.0.0。Android Studio 自带 JBR 可使用。Gradle wrapper 固定 8.11.1，AGP 固定 8.7.3，Rust 依赖通过 Cargo.lock 固定，前端依赖通过 package-lock.json 固定。

```powershell
.\scripts\setup-ffmpeg.ps1
.\scripts\setup-adb.ps1
.\scripts\build.ps1
.\scripts\package.ps1 -Zip
.\artifacts\mi-stream-host.exe doctor
.\scripts\start-host.ps1
```

FFmpeg 下载脚本验证固定 SHA256，优先用已安装的 7-Zip 解压较小包，否则使用 ZIP。ADB 脚本优先复制本地 SDK 的工具和必要 DLL，也支持显式校验的离线包。首次 Gradle/Cargo/npm 构建需要网络。`build.ps1` 构建并内嵌 React 界面，运行 Rust 测试、Java 协议测试、Android lint，生成 `artifacts/mi-stream-desktop.exe`、`artifacts/mi-stream-host.exe` 和已签名 debug APK；正式分发应使用自己的 APK 签名。若 `artifacts/MiStreaming` 已存在，重新打包加 `-Force`。

默认 `--encoder auto` 探测可用的硬件编码路径，也可用 `--encoder amf` 或 `--encoder nvenc` 指定后端。`doctor` 检查所选后端并实际采集/编码 120 帧 1440p60。RTX 4070 Ti 使用 `nvenc` 路径；支持代码和参数检查不能替代该显卡上的驱动、采集和电视联调。多显卡/多屏使用 `--adapter N --monitor N`，例如：

```powershell
.\artifacts\mi-stream-host.exe --adapter 0 --monitor 0 doctor
.\artifacts\mi-stream-host.exe --encoder nvenc doctor
.\scripts\start-host.ps1 -Encoder nvenc
.\artifacts\mi-stream-host.exe --encoder auto --adapter 0 --monitor 0 --pace-mbps 80 serve
```

默认限速上限 80 Mbps，为常见百兆电视网口留出余量；与视频设定码率不同。服务端拒绝超过限速预算的会话。默认单电视会话，第二个已配对客户端收到占用提示。仅在验证口令后开始桌面和系统声音采集。

若 Windows 阻止入站连接，先在系统防火墙提示中允许此程序访问当前局域网。对于设置为“专用”的家庭网络，可在管理员 PowerShell 执行 `scripts/firewall.ps1`，规则仅允许本子网、该 EXE、TCP 47990；`-Remove` 撤销。不要关闭防火墙。公共网络配置下请通过系统界面对当前程序设置准确的授权。

## 桌面响应与显示刷新率

开始实际桌面采集前，按指定 DXGI 显卡/显示器匹配串流帧率的整数倍刷新率；例如 144 Hz 桌面与 60 fps 串流会优先匹配支持的 120 Hz，保留当前分辨率。已匹配的 60/120/180/240 Hz 不重复切换。仅使用系统枚举且通过测试的模式，不写入 Windows 的永久显示配置。正常停止或启动失败自动恢复原刷新率；意外强杀后的恢复记录在下次启动时处理，用户自行更改显示模式时不会覆盖该修改。

编码输出读取与 UDP 发送分线程，网络限速不阻塞 FFmpeg 输出管道。待发队列最多 3 帧、最长 50 ms（预留首次大关键帧的发送预算），新关键帧会替换尚未发送的旧引用链；拥塞后丢弃依赖帧直到新关键帧。发送限速保留最多 1 ms 的调度迟到补偿，减少反复睡眠超时累积，仍限制百兆网口上的突发。FFmpeg 使用较低 CPU 调度优先级，限制滤镜线程数，为桌面和前台程序保留响应空间。

## 低延迟和恢复策略

```mermaid
flowchart LR
    D[AMD AMF / Windows 桌面采集] --> V[缩放 / NV12 / BT.709]
    V --> H[HEVC AMF / NVENC 硬编]
    H --> R[Rust 分片 / XOR / UDP 限速]
    A[WASAPI 系统声音] --> R
    R --> U[电视 UDP 重排 / 有界组帧]
    U --> M[MediaCodec → Surface]
    U --> T[AudioTrack]
```

- 两种硬件后端都使用 HEVC Main、CBR、无 B 帧、短 GOP 和 AUD，兼容既有电视协议。AMD AMF 使用 ultralowlatency、low_delay、latency=1、关闭预分析、async_depth=1；同时消除 FFmpeg 包装层的一帧等待并启用 AMF 低延迟模式。向编码器提示平均帧预算 4 倍的目标大小并启用 HRD，实测并非严格上限。NVIDIA NVENC 使用低延迟调优并关闭 lookahead，保留 HEVC 8-bit SDR，未切换为 AV1。
- FFmpeg 到主机的本地管道使用带包长度的 NUT v3，完整帧到齐即可发送，消除原 Annex B 解析等待下一帧 AUD 的固定一帧等待（60 fps 约 16.7 ms）。电视收到的仍是原 MST1 / HEVC Annex B 协议；该等待削减不等于已测得端到端延迟。
- UDP 最大 1200 字节，避免常见 MTU 的 IP 分片。每个视频帧增加一份 XOR 校验，可恢复一个数据分片丢失；不做过时画面的重传。
- 组帧最多 8 帧，连续 35 ms 没有新分片或总计 200 ms 后过期，重复包不延长期限。未恢复的参考帧丢失后，丢弃依赖帧直到新关键帧。
- 解码输入只保留 2 帧，拥塞时等待关键帧重新同步；完整关键帧可立即越过缺帧恢复。输出等待解码器就绪，用电视本机时钟立即提交最新画面，让 SurfaceView 丢弃同一刷新周期内的旧画面。API 30+ 优先选择声明支持低延迟的硬解，并请求最少显示后处理；API 29 保持兼容。
- 音频为 48 kHz 双声道 PCM16，每 5 ms 一包（净载荷 1.536 Mbps），避免低算力电视音频编解码延迟。10 ms 重排窗口、最多 6 包、包龄上限 40 ms 的软件队列，过时声音直接刷新。AudioTrack 先请求 10 ms 缓冲，欠载或启动写入停滞时按 5 ms 回增，最多 40 ms；电视实际最低缓冲由固件决定。WASAPI 使用事件共享模式的最小缓冲请求，并为采集线程申请 MMCSS 音频调度。
- 连接使用随机会话 ID、配对口令、TCP 心跳和超时；分片校验长度、数量、标志位、会话 ID；会话结束停止编码进程和所有采集线程。

## 验证

```powershell
cargo test --workspace --locked
cargo test -p mi-stream-host loopback_smoke_five_seconds -- --ignored --nocapture
cd android
.\gradlew.bat :app:protocolTest :app:audioPlayerTest :app:assembleDebug :app:lintDebug
```

另提供无第三方 Python 依赖的真实收流检查。先启动主机，再在另一个终端运行（`MI_STREAM_TOKEN` 设置为主机口令）：

```powershell
python scripts/smoke-stream.py --seconds 10 --output artifacts/check.hevc --report artifacts/check.json --strict
python scripts/smoke-stream.py --seconds 10 --drop-every 1000 --report artifacts/fec.json --strict
tools/ffmpeg/bin/ffprobe.exe -v error -count_frames -show_streams artifacts/check.hevc
```

检查包括错误口令拒绝、会话占用、心跳、UDP 数据合法性、完整参数集、实际帧率和干净断开；`--drop-every` 模拟丢弃数据分片检验 FEC。`--audio-output artifacts/audio.wav` 可保存回环音频验证，默认不保存。Windows 没有播放声音时，WASAPI 可能没有音频包，这不代表错误。实测记录和适用范围见 [docs/validation.md](docs/validation.md)。

## 设备和限制

- “2K”在本项目中指 2560×1440；HEVC 8-bit 4:2:0 SDR。HDR、AV1、互联网穿透、手柄回传和自动重连未实现。
- Android 10 没有 API 30 引入的标准低延迟解码开关。客户端先检查设备声明的硬解分辨率/帧率，API 29 使用实时优先级与短队列；硬件和面板内部缓冲仍需真机测量。
- 建议先用 1440p60 / 30 Mbps，稳定后提高码率。PC 尽量有线；电视使用稳定的 5 GHz Wi-Fi 或有线，查看丢帧和 FEC 指标后选择。电视应在当前输入源下关闭运动补偿和时间降噪；若本地应用没有游戏模式选项，不要把 HDMI 游戏模式当作已应用到串流。百兆有线不适合高峰值无限制发送。
- 默认 AMF 原生采集未提供嵌入 Windows 硬件鼠标指针的选项，系统鼠标指针可能不出现；游戏内自行绘制的准星/鼠标正常。采集整个选定显示器，不是单独游戏窗口。当前缩放会匹配目标 16:9，建议 PC 也使用 16:9 SDR 桌面。
- 音频采集当前默认输出设备。更换输出设备后重新连接；不自动切换端点。PC 本地声音不会自动静音。电视音频与视频各自保持短缓冲，尚无统一的音视频主时钟和可调音画同步。
- 当前 PC 实际检测到 RX 7700 XT；未将用户描述的“9700xt”视为已验证型号。RTX 4070 Ti 的 NVENC 路径已加入，但本机没有该显卡，未完成 4070 Ti 真机测试。更换显卡或驱动后应先用对应 `--encoder` 运行 `doctor`，再检查电视实际解码和丢帧表现。

实现说明：[协议](docs/protocol.md)、[音频](docs/audio.md)、[Android 客户端](android/README.md)、[第三方依赖](THIRD_PARTY.md)。
