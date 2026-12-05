# Mi Streaming

Mi Streaming 是面向 Windows 和 Android TV 的局域网串流工具，可将电脑桌面、游戏画面和系统声音传输到电视。手柄、键盘和鼠标直接连接电脑。

PC 端使用 Rust 提供独立桌面客户端，支持 AMD AMF 和 NVIDIA NVENC 硬件编码；电视端使用原生 Android 应用，通过 MediaCodec 硬件解码和 AudioTrack 播放音视频。

## 功能

- **HEVC 硬件编码**：支持 1440p60 和 1080p60，桌面端可选择 20、30、40、50 Mbps 视频码率。
- **系统声音串流**：通过 WASAPI 采集默认输出设备的声音，传输 48 kHz 双声道 PCM16 音频。
- **电视端自动配置**：通过 ADB 安装或更新接收端，传递连接参数并启动播放。
- **桌面控制台**：使用 React 和 shadcn/ui 管理电视连接、画质、声音与播放统计。
- **低延迟传输**：使用 UDP 分片、XOR 前向纠错、有界队列和发送限速，控制缓冲并处理丢包。
- **单文件运行**：Windows 单文件包包含桌面端、推流服务、电视 APK、FFmpeg、ADB 和 WebView2 Runtime。

## 运行要求

| 设备 | 要求 |
| --- | --- |
| 电脑 | Windows 10/11 x64，支持 HEVC 硬件编码的 AMD 或 NVIDIA 显卡及配套驱动 |
| 电视 | Android 10（API 29）及以上，支持目标分辨率和帧率的 HEVC 硬件解码 |
| 网络 | 电脑与电视位于同一可信局域网；建议电脑使用有线连接，电视使用有线或稳定的 5 GHz Wi-Fi |
| 自动安装 | 电视支持网络 ADB 调试，并授权电脑连接 |

运行单文件版无需另行安装 WebView2、VC++ 运行库、Rust、Node.js、JDK 或 Android SDK。硬件编码、解码能力和实际延迟取决于显卡、驱动、电视及网络环境。

## 快速开始

### 启动串流

1. 运行单文件包 `MiStreaming.exe`（可通过[源码构建](#从源码构建)生成）。首次启动会自动准备内置组件。
2. 在电视上开启网络 ADB 调试，记下电视的局域网 IP 地址。
3. 在桌面客户端填写电视 IP，确认电脑的局域网地址，并选择画质和声音设置。
4. 点击“开始串流”。首次连接时，在电视的授权弹窗中允许这台电脑；授权后如有需要，再次点击开始。

客户端会自动安装或更新电视接收端，传递电脑地址、配对口令和画质参数，然后启动播放。也可以通过“安装电视端”单独安装或更新 APK。

点击“停止串流”结束播放。关闭桌面窗口会停止它启动的推流服务和编码进程；最小化窗口可继续串流。电视应用退出或进入后台时会断开连接，电脑随之停止采集。

若电视提供标准「无线调试」（受支持的 Android TV 13+），先用同一 Windows 用户下的 ADB 完成配对。使用弹窗所显示的临时配对地址运行 `adb pair 电视IP:配对端口`，按终端提示输入配对码。然后把电视**无线调试主页面**「IP 地址和端口」的端口填到 Mi Streaming 的「电视 ADB 连接端口」，保存后检测连接。无线调试关闭重开后端口可能变化，应以当前主页面为准。旧版固定端口留空或填 5555；Mi Streaming 的串流端口（默认 47990）不用改。详见 [Android 无线调试文档](https://developer.android.com/tools/adb#wireless)。

### 手动安装电视端

如果电视不支持网络 ADB，可通过 U 盘安装 `mi-stream-tv-debug.apk`，打开接收端后手动填写电脑局域网 IP 和配对口令。

已配置 ADB 的环境也可以在仓库根目录执行以下命令，将示例 IP 替换为电视地址：

```powershell
adb connect 192.168.1.100:5555
adb install -r .\artifacts\mi-stream-tv-debug.apk
adb shell am start -n dev.mistream.tv/.MainActivity
```

APK 由构建脚本生成，位于 `artifacts/mi-stream-tv-debug.apk`。配对口令保存在下文所列状态目录中的 `token` 文件内。

### 播放统计

桌面设置中的“电视推流信息”可控制统计显示和四角位置，保存后在下一次串流生效。统计包含分辨率、画面提交帧率、网络往返延迟、解码与队列耗时、Surface 回报及视频分片丢包估计。

电脑接受连接后，电视会在首帧提交到显示画面之前保留「正在等待画面」提示，关闭统计也能看到；按返回键可取消。

播放时，遥控器确定键或菜单键可切换统计显示，返回键可停止播放。Surface 时间戳和解码耗时不能直接代表屏幕发光时间或端到端延迟。

## 配置

### 长时间串流时延后电脑睡眠

如果看电影时长时间不操作电脑，可在启动时选择延后 Windows 自动睡眠。默认关闭，不需要改系统电源计划。

```powershell
.\MiStreaming.exe --keep-awake-during-stream
# 从源码构建的版本也可用脚本启动
.\scripts\start-host.ps1 -KeepAwakeDuringStream
```

电脑接受串流且成功发出视频后才向 Windows 请求延后**系统空闲睡眠**，停止或断开后释放。待机监听、自检和合成测试图不生效；Windows 拒绝请求时仍会继续串流。该选项不会让显示器保持常亮、改变合盖或手动睡眠行为，也不会唤醒已经睡眠的电脑。部分使用 Modern Standby 的电脑在电池供电时仍可能按系统策略睡眠。

Windows 上可用 `powercfg /requests` 对比播放前、播放中和停止后，检查 `mi-stream-host.exe` 的 `SYSTEM` 请求。该命令只读取请求，不修改设置。参见 [Microsoft 的电源请求限制](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-powersetrequest)。

### 默认参数

| 项目 | 默认值 |
| --- | --- |
| 分辨率 / 帧率 | 2560 × 1440 / 60 fps |
| 视频格式 | HEVC Main，8-bit 4:2:0，SDR BT.709 |
| 视频码率 | 30 Mbps |
| 音频格式 | 48 kHz，双声道，PCM16 |
| 编码器 | 自动探测 AMD AMF / NVIDIA NVENC |
| UDP 发送限速 | 80 Mbps |
| 串流控制端口 | TCP 47990 |
| 本地桌面控制接口 | `127.0.0.1:47989` |

发送限速与视频码率是不同设置，限速预算还需容纳音频、纠错和协议开销。每次仅允许一台电视建立串流会话。

### 设置与配对口令

| 内容 | 位置 |
| --- | --- |
| 单文件版状态目录 | `%LOCALAPPDATA%\MiStreaming\state` |
| 单文件版组件缓存 | `%LOCALAPPDATA%\MiStreaming\packages` |
| 源码运行或目录包状态目录 | 运行根目录下的 `.mi-streaming` |
| 桌面设置 | 状态目录中的 `desktop.json` |
| 配对口令 | 状态目录中的 `token` |

配对口令在首次运行时自动生成，通过 ADB 配置电视时无需手动输入。替换或移动单文件 EXE 会保留已有设置。

可通过 `MI_STREAM_STATE_DIR` 指定状态目录的绝对路径，通过 `MI_STREAM_TOKEN` 环境变量或 `--token` 指定配对口令。使用桌面端自动配置电视时，自定义口令必须是 32 位十六进制字符串。

### 网络与防火墙

串流仅面向可信局域网，配对口令和音视频传输未加密，请勿将服务端口映射到公网。桌面控制接口仅监听本机回环地址，并使用独立的授权标记。

如果电视在更新单文件版或移动目录版后连不上，但原配对设置仍在，先用[只读检查](docs/desktop.md#电视连不上先查当前监听程序)确认防火墙规则是否还指向当前的 `mi-stream-host.exe`。ADB 检测成功不代表电视能连到电脑的串流控制端口。

以下命令仅适用于**源码构建**，脚本固定指向仓库的 `artifacts/mi-stream-host.exe`，不覆盖目录包或单文件包。对于标记为“专用”的家庭网络，可在仓库根目录使用管理员 PowerShell 执行：

```powershell
.\scripts\firewall.ps1
```

该脚本仅为指定程序开放本子网的 TCP 47990 入站连接；使用 `-Remove` 可撤销规则，无需关闭防火墙。

## 从源码构建

### 构建环境

- Windows 10/11 x64。
- Rust stable，使用 MSVC 工具链，并安装对应的 Visual C++ 构建工具和 Windows SDK。
- Node.js 22.12+ 与 npm。
- JDK 17 或 21，可使用 Android Studio 自带的 JBR。
- Android SDK Platform 35、Build Tools 35.0.0 和 Platform-Tools。
- WebView2 Runtime，用于运行源码构建的桌面客户端。

将 Rust、Node.js 等命令加入 `PATH`，按安装位置设置 `JAVA_HOME` 和 `ANDROID_HOME`。构建脚本也会尝试使用 Android Studio 的 JBR 和 `%LOCALAPPDATA%\Android\Sdk`。

### 构建与运行

在 PowerShell 中执行：

```powershell
git clone https://github.com/porotypes/mi-streaming.git
cd mi-streaming

.\scripts\setup-ffmpeg.ps1
.\scripts\setup-adb.ps1
.\scripts\build.ps1
.\scripts\start-host.ps1
```

`setup-ffmpeg.ps1` 下载固定版本的 FFmpeg 并验证 SHA256；`setup-adb.ps1` 从本地 Android SDK 准备 ADB。首次构建需要联网下载依赖。

`build.ps1` 构建并内嵌前端界面，执行 Rust 测试、Java 协议与音频测试和 Android lint，输出以下文件：

| 文件 | 用途 |
| --- | --- |
| `artifacts/mi-stream-desktop.exe` | Windows 桌面客户端 |
| `artifacts/mi-stream-host.exe` | 推流服务与诊断工具 |
| `artifacts/mi-stream-tv-debug.apk` | Android TV 接收端 |

### 打包

完成构建后，在仓库根目录执行：

```powershell
.\scripts\package.ps1
```

脚本生成 `artifacts/MiStreaming.exe`，包含运行所需组件。首次打包会下载并校验 WebView2 Runtime。

- `-Zip`：额外生成目录包 ZIP。
- `-DirectoryOnly`：仅生成目录包；运行该目录包需要已安装的 WebView2 Runtime。
- `-Force`：替换已有的 `artifacts/MiStreaming` 打包目录。

发布目录包前，可用 Python 3 核对 ZIP 内的组件、大小和 SHA-256，无需解压或启动其中的程序：

```powershell
python .\scripts\verify-package.py .\artifacts\MiStreaming-windows-x64.zip
```

检查失败返回非零退出码。此检查用于发现漏文件或内容损坏，不验证发布者身份，
也不适用于单文件 `MiStreaming.exe`。

构建脚本生成的 APK 使用 Android debug 签名。[给已安装的电视测试新包前，先核对签名](docs/validation.md#电视端测试包的覆盖安装检查)。正式分发请配置自己的发布签名，并遵循[第三方组件的许可要求](THIRD_PARTY.md)。

## 命令行与诊断

以下命令在完成构建后，从仓库根目录运行。

检查本机的采集与硬件编码能力，选择自动探测或与本机显卡匹配的后端：

```powershell
.\artifacts\mi-stream-host.exe doctor
.\artifacts\mi-stream-host.exe --encoder amf doctor
.\artifacts\mi-stream-host.exe --encoder nvenc doctor
```

`doctor` 会实际采集桌面并进行硬件编码。使用与本机显卡匹配的后端，结合电视端播放统计检查完整串流链路。 便携包请从[当前包的主机目录](docs/desktop.md#用当前-windows-包验证-nvidia-采集和编码)直接运行主机程序，不要将 `doctor` 传给桌面启动器。

### NVIDIA + Wi‑Fi 延迟排查

默认仍是 NVENC P4、30 帧 GOP；AMD 不受以下选项影响。固定同一游戏场景，
先录一段 1440p60 / 同一码率的默认基线，再单独测试 P1（最快预设，可能降低同码率画质）：

```powershell
.\artifacts\mi-stream-host.exe --encoder nvenc --nvenc-preset p1 doctor
$env:MI_STREAM_NVENC_PRESET = 'p1'
.\artifacts\MiStreaming.exe
# 退出本次串流程序后还原
Remove-Item Env:MI_STREAM_NVENC_PRESET
```

若主机编码已接近 60 fps，但丢帧后常长时间等画面恢复，可单独试
`MI_STREAM_NVENC_IDR_MS=250`（PowerShell：`$env:MI_STREAM_NVENC_IDR_MS = '250'`）。
以 60 fps 计，目标 GOP 从 30 帧缩至 15 帧。它是恢复速度选项，不会直接降低解码耗时；
更频繁的 IDR 可能加重 Wi‑Fi 突发或降低画质，若断续更多就移除此变量恢复默认。
若怀疑无线链路被关键帧突发打满，先单独试 `$env:MI_STREAM_NVENC_VBV_FRAMES = '1'`，
退出后用 `Remove-Item Env:MI_STREAM_NVENC_VBV_FRAMES` 还原默认 2。它只调整 NVENC 码率控制缓冲，
并非每帧硬上限；应比较关键帧大小、丢包和画质。也可单独对比 1080p60 / 20 Mbps。

另一个实验是让已经到手的关键帧先走：`--fresh-keyframe`（桌面进程可用环境变量
`MI_STREAM_FRESH_KEYFRAME=true`）允许已发送过慢的旧帧让位给队首新关键帧。
关闭实验时移除变量或参数。该选项默认关闭，不改变协议或编码参数。
参见[发送侧对照实验](docs/validation.md#拥塞时优先发送新关键帧)。

- 主机日志的 **encoder fps** 是 FFmpeg 完整访问单元速率，**send fps** 是主机发送完成速率。
  **send frame max** 是本机发完一帧所用的窗口最大时间（含限速、非网络单程时延）。
- 电视显示 **组帧 / 提交 fps**。主机编码快但发送慢，先查主机发送与拥塞丢帧；
  发送快但组帧慢，查 Wi‑Fi 和重组；组帧快但提交慢，比较组帧到解码输入与解码输入到提交。
- Surface 回报不是光子时间。不同设备的单调时钟不可直接相减；
  真实按键到画面延迟用同一台高速相机测，至少比较中位数和 P95。


指定编码器或显卡、显示器：

```powershell
.\scripts\start-host.ps1 -Encoder nvenc
.\scripts\start-host.ps1 -Adapter 0 -Monitor 0
```

如果只想检查 NVIDIA 驱动、编码器和所选编码 GPU，不用连接电视，也不用打开桌面采集。解压目录包后，在包含 `mi-stream-host.exe` 和 `tools` 的目录运行：

```powershell
$ffmpeg = (Resolve-Path .\tools\ffmpeg\bin\ffmpeg.exe).Path
.\mi-stream-host.exe --ffmpeg $ffmpeg --encoder nvenc --nvenc-gpu 0 --test-pattern doctor
```

这条命令用 FFmpeg 生成 1440p60 测试画面，验证 120 帧 HEVC，不读取桌面、不更改刷新率，也不处理以前留下的显示恢复记录。若失败，先检查包内 FFmpeg、驱动和 `--nvenc-gpu`。若通过而同一 FFmpeg、同一编码 GPU 的普通自检失败，再看桌面采集、显示预检和图像转换。普通自检会采集桌面，默认可能暂时改变刷新率；如果当前版本支持且需要保留当前刷新率，可加 `--display-refresh keep` 并使用一个新的绝对状态目录，避免处理旧恢复记录。两种输入的像素格式及处理路径不同，通过也不代表达到目标帧率或测过 Wi-Fi、电视和端到端延迟。

`--adapter` 指的是 DXGI 采集显卡，`--monitor` 是该适配器上的输出，`--nvenc-gpu` 则是 NVIDIA/CUDA 编码设备索引，数字不必相同。合成自检不使用 DXGI 采集索引。

运行无界面服务：

```powershell
.\scripts\start-host.ps1 -Headless
# 或直接指定服务参数
.\artifacts\mi-stream-host.exe --encoder auto --adapter 0 --monitor 0 --pace-mbps 80 serve
```

无界面服务使用 `Ctrl+C` 退出。`--no-browser` 可保留本地控制接口而不打开浏览器。


Wi‑Fi 连续丢两个 UDP 分片时，可在新版主机和电视端使用额外校验。默认关闭，不修改分辨率、目标码率或编码参数。

- `--keyframe-burst-fec`：仅保护多分片关键帧；桌面启动也可通过 `$env:MI_STREAM_KEYFRAME_BURST_FEC = 'true'` 启用。
- `--video-burst-fec`：同时保护普通帧；也可用 `$env:MI_STREAM_VIDEO_BURST_FEC = 'true'`。若两项都设置，使用此档。每个多分片视频帧最多多一个 1200 字节 UDP 包，60 fps 时上限 **0.576 Mbps**（不含 IP/UDP 及 Wi‑Fi 头）。

详见[协议及边界](docs/protocol.md)和[1440p60 对比](docs/validation.md#普通帧连续丢包主动校验-vs-限时补发)。


## 工作原理

```mermaid
flowchart LR
    D[Windows 桌面] --> V[FFmpeg / AMF 或 NVENC / HEVC]
    A[WASAPI 系统声音] --> H[Rust 串流服务]
    V --> H
    H -->|UDP 音视频 / XOR 纠错| R[Android TV 接收端]
    R --> M[MediaCodec / SurfaceView]
    R --> T[AudioTrack]
```

视频采用无 B 帧、短 GOP 的硬件编码，通过 NUT 管道按完整帧交给 Rust 服务，再以 HEVC Annex B 格式发送给电视。UDP 分片最大为 1200 字节，每个视频帧的 XOR 校验可恢复一个数据分片丢失；无法恢复的参考帧会触发等待关键帧的恢复流程。

采集、编码读取和网络发送使用独立的处理流程，音视频队列均有容量和时间限制。开始采集时，主机会尝试将显示器刷新率匹配到串流帧率的整数倍，并在正常停止后恢复原刷新率。

## 测试与贡献

欢迎通过 Issues 报告问题，或提交 Pull Request 改进代码与文档。反馈兼容性问题时，请提供操作系统、显卡和驱动、电视型号、Android 版本、串流配置以及复现步骤。分享日志前请移除配对口令和其他敏感信息。

Windows 上可先生成一份可审核的兼容性报告，无需管理员权限，也不会启动应用、采集桌面或连接电视：

```powershell
.\scripts\support-report.ps1 -Output .\mi-streaming-support.json
```

报告只包含 Windows 版本、显卡与驱动、常用画质设置、默认端口监听状态和
当前源码目录里的组件存在性；不会复制 IP、口令、路径或原始日志，也不会自动上传。
可在提交兼容性 Issue 前自行查看。目录包用户可用 `-PackageRoot` 指定解压目录，
`-StateDir` 可指定本地状态目录。监听状态只说明端口是否有人监听，不代表串流
服务正常，也不会探测自定义端口或防火墙。

在仓库根目录运行自动化检查：

```powershell
Push-Location desktop-ui
npm ci
npm run build
Pop-Location

cargo test --workspace --locked

Push-Location android
.\gradlew.bat :app:protocolTest :app:audioPlayerTest :app:decoderCountersTest :app:decoderRecoveryTest :app:assembleDebug :app:lintDebug
Pop-Location
```

真实收流检查需先启动主机，并在另一个终端将 `MI_STREAM_TOKEN` 设置为主机配对口令，再运行：

```powershell
python scripts/smoke-stream.py --seconds 10 --report artifacts/check.json --strict
python scripts/smoke-stream.py --seconds 10 --drop-every 1000 --report artifacts/fec.json --strict
```

该脚本使用 Python 标准库，检查配对、会话、心跳和音视频数据包；`--drop-every` 可模拟视频分片丢失。

无主机或电视时，从仓库根目录运行 `bash scripts/stream-simulation/run.sh`
（需要 Bash、Python 3.10+、带 libx265 的 FFmpeg 和 JDK 21）。
它通过本机 TCP/UDP 测试无丢包、单片丢包与抖动、同一帧丢两片三类工况，
再用同样的扰动重新验证 Android 的组帧逻辑。脚本输出目录路径，内含 JSON 和 JVM 回放结果；
不代表真实 Wi‑Fi、NVENC、MediaCodec 或显示延迟。

## 使用限制

- 支持 HEVC 8-bit SDR；不支持 HDR、AV1、互联网穿透、输入设备回传或自动重连。
- 采集范围为选定的整个显示器，画面按目标 16:9 分辨率缩放。AMD AMF 原生采集时，Windows 系统鼠标指针可能不出现在串流画面中。
- 音频采集默认输出设备，切换输出设备后需要重新连接；电脑本地声音不会自动静音。
- 音视频分别使用短缓冲队列，未提供统一的音视频主时钟或可调音画同步。
- Android 10 使用兼容的解码路径；Android 11 及以上可请求系统低延迟解码，实际效果取决于设备实现。
- 网络波动、电视解码能力和画面后处理都会影响延迟与流畅度。可从 1440p60 / 30 Mbps 开始，根据播放统计调整画质；电视端可关闭运动补偿、降噪等画面后处理。

## 项目结构与文档

| 路径 | 内容 |
| --- | --- |
| `crates/stream-host` | 采集、编码、音频、连接和串流服务 |
| `crates/stream-desktop` | Rust 桌面窗口与服务生命周期管理 |
| `crates/stream-protocol` | 数据包格式、分片、纠错与媒体解析 |
| `desktop-ui` | React / shadcn/ui 桌面界面 |
| `android` | Android TV 接收端 |
| `scripts` | 构建、打包、诊断与测试脚本 |

详细说明：[桌面客户端](docs/desktop.md)、[串流协议](docs/protocol.md)、[音频处理](docs/audio.md)、[Android 接收端](android/README.md)。

## 许可证

项目源码采用 [MIT License](LICENSE)。FFmpeg、WebView2、ADB 及其他第三方组件保留各自的许可证和分发要求，详见 [THIRD_PARTY.md](THIRD_PARTY.md)。
