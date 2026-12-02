# 实测记录

## 单 EXE 分发（2026-10-31）

交付入口 `artifacts/MiStreaming.exe`，约 450 MB（429 MiB），内置 593 个组件文件、完整 Microsoft WebView2 Fixed 156.0.4314.58 x64、FFmpeg、ADB 和电视 APK。自动释放内容约 1.05 GB，配置独立保存在用户状态目录；无需用户手工解压或另装 WebView2 / VC 运行库。`package.ps1 -Force` 后续默认输出单 EXE。

- 本机复制 EXE 到项目目录之外、含中文与空格的空目录，从另一工作目录启动；该目录只有 EXE。首次准备成功，再次运行复用缓存；目视确认桌面界面加载，进程路径确认实际使用内置 WebView2 而非系统安装版本。
- 隔离包运行 6 秒 1440p60 AMF 合成流：348 个完整帧，60.35 fps，视频间断及无效数据包均 0，正常断开。没有操作电视或重新测量光学延迟。
- 更换启动器 EXE 后，已保存的测试设置仍能读取；测试结束恢复原状态。点击关闭后 desktop/host/FFmpeg/WebView2 子进程均退出。
- Rust desktop/host 静态 CRT 后，普通和延迟 PE 导入均无 VCRUNTIME/MSVCP/CONCRT 外部依赖；WebView2 自身的完整微软运行时保留其原装 DLL。
- 工作区状态目录测试合计 57 项通过（3 项硬件测试默认忽略）。启动器 14 项小包检查涵盖首次准备、复用、EXE 与资源同尺寸损坏恢复、路径穿越/重复/链接拒绝、并发及 AppContainer 只读执行权限；另有 12 种 Windows 参数引用往返检查。复用时校验所有清单文件 SHA256，使用 Global 用户/版本互斥锁。

证据：`artifacts/single-file-validation.json`、`single-file-pe-audit.json`、`single-file-stream-smoke.json`、`single-file-persistence.json`、`single-launcher-tests/test-report.json`。本轮为同一台 Windows 的隔离目录验证，未声称已在全新虚拟机或另一台实体电脑上运行。显卡驱动与电视首次 ADB 授权仍由目标设备提供。

## 210 ms 后续优化：电视后处理与 AMF 隐藏等待（2026-10-31）

本节发生在下面约 210 ms 的光学测量之后。**改动后的按键到光子总延迟尚未重新拍摄，不将软件测量的改善直接从 210 ms 扣除。**

- 在授权电视的实际菜单确认“本地视频”原为标准模式，运动补偿打开、降噪中。通过菜单将运动补偿和降噪关闭；回读 `tv_picture_advance_video_mjc_effect`、`tv_picture_advance_video_dnr`、`tv_picture_advance_video_3d_dnr` 均由 2 变为 0。原设置与菜单证据保存在 `artifacts/latency-next/picture-settings-before.txt`、`picture-settings-after.txt`、`ui-advanced-before.xml`、`ui-low-latency-settings.xml`。恢复时在电视“设置 → 图像设置 → 高级设置”将运动补偿设为打开、降噪设为中即可。其他画质参数未改。
- AMF 增加 `-flags:v -global_header+low_delay` 与 `-latency 1`。FFmpeg 9.0.2 的 [AMF 包装层](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavcodec/amfenc.c#L552) 在未设 LOW_DELAY 时保留额外一帧；usage=ultralowlatency 和 async_depth=1 不代替此标志。分辨率、帧率、码率、balanced 质量预设和 VBV 保持不变。

`scripts/measure-encoder-age.py` 启动 QPC 条码测试图，实时仅收集 NUT 输出及每个读取块结束时的 QPC，事后用生产 Rust 解析器确定准确 AU 末字节，再离线解码条码。每组 600 帧全部通过 CRC、上下互补条码及源日志精确匹配。比较范围是**测试图 OnPaint 起点到完整编码包进入主机**，包括桌面合成、采集、转换、编码和管道读取；不含网络、电视或物理按键。

| 1440p60 / 30 Mbps，同一桌面 144 Hz；各 10 秒 | 稳定段中位数 | 稳定段 P95 |
| --- | ---: | ---: |
| 原配置 | 41.9 ms | 51.6 ms |
| 仅加入 low_delay | 35.6 ms | 61.9 ms |
| low_delay + latency=1 | 23.7 ms | 32.3 ms |

稳定段剔除每次首秒启动，组合相对原配置的中位数减少约 18.1 ms，P95 减少约 19.3 ms。顺序测试不是高负荷游戏基准；条码图案随时间变化，桌面为 144 Hz，而实际串流会匹配到 120 Hz，不能把该差值视作最终端到端收益。完整数据和逐帧依据：`artifacts/encoder-age-ab/report.json` 及同目录原始 NUT、接收块时间、源 CSV。

- 画质验证使用相同 1440p / 30 Mbps / 120 帧 testsrc2。原配置与最终组合的 HEVC 逐字节相同：7,806,923 字节，SHA256 `d9012ab512d377bb8274bac75db0a60075adc0b641675790a1607257f1194508`；PSNR 都是 41.557133 dB。该合成样本未以降画质换延迟，不将单一短样本推广成所有游戏的画质保证。证据 `artifacts/latency-next/amf-quality-comparison.json`、`amf-quality-bitstreams.json`。
- 新增 API 29 可用的 OnFrameRenderedListener 测量，按 PTS 匹配最多 256 条、5 秒记录，使用系统回调参数时间而非回调到达时刻；失步清理，异常和漏报不伪造零值。日志每 2 秒报告样本数及均值/最大值，叠层明确 Surface 回报不是光子，并将“实际 fps”改为“提交 fps”。此观测不参与播放节流。
- 本机 `OMX.MS.HEVC.Decoder` 能产生有效 Surface 回报；第一轮关闭后处理、仅 low_delay 的诊断中，组帧完成到回报的两秒窗口均值约 25–26 ms，其中提交到回报约 2–3 ms。原始日志为 `artifacts/latency-next/surface-low-delay.log`，SurfaceFlinger 交叉样本为 `surfaceflinger-low-delay.txt`。固件 fence 不等于面板首次发光，不能据此把剩余时间全部归为面板。
- 最终组合已构建并在电视播放：主机稳定约 60 fps；最后快照 RTT 4.4 ms、组帧完成到 Surface 回报均值 25.5 ms、提交到回报均值 2.2 ms。启动时主机丢弃 29 个依赖帧恢复至 IDR，电视累计断续 1、队列丢帧 2；后续观察窗口这些计数未继续增长，不能写成全程零丢帧。证据 `artifacts/latency-next/host-final.log`、`surface-final.log`、`final-tv.xml`、`final-tv-end.xml`。
- 本地视频模式菜单没有游戏模式项。只读检查本机设置 APK 后确认，其游戏模式广播的硬件条件不匹配当前 baymax 配置，因此没有盲发广播或修改私有系统属性；证据 `artifacts/latency-next/tv-game-mode-audit.json`。实际关闭的是菜单可验证的运动补偿和降噪。

## 手机慢动作：可见按键到电视光学变化（2026-10-31）

**典型约 210 ms；考虑逐帧判读与滚动快门，按约 190–230 ms 的粗测量级理解。** 参考起点是 Space 键帽开始可见下压，终点是电视上部区域达到约 20% 的黑白对比变化；包含按键行程、输入、测试程序绘图、串流以及电视实际显示。它不是键盘电气触发到光子的精密测量，也不是高负荷游戏的结果。没有单独分离出面板内部延迟。

用户第三段录像 `bf03e86f970aee86973c683b4d186209.mp4` 同时拍到了键盘和电视。文件为 720×1280 / 30 fps / 1540 帧；704 个录像帧的条码通过 CRC 并精确命中电脑 QPC 源日志，校准得到约 3.998 倍慢放，即每个导出帧对应真实约 8.33 ms，不能按 33.3 ms 计算。电视共检测到 93 次变化，但本次延迟统计只使用独立人工复核的前 10 次按键。

| 次数 | 按键开始下压区间（0 起始帧号） | 电视首个改变帧 | 逐帧时间区间约 ms |
| --- | --- | ---: | ---: |
| 1 | 19–20 | 45 | 200–217 |
| 2 | 51–52 | 77 | 200–217 |
| 3 | 74–75 | 99 | 192–208 |
| 4 | 92–93 | 118 | 200–217 |
| 5 | 109–110 | 134 | 192–208 |
| 6 | 125–126 | 152 | 208–225 |
| 7 | 142–143 | 167 | 192–208 |
| 8 | 158–159 | 184 | 200–217 |
| 9 | 174–175 | 199 | 192–208 |
| 10 | 190–191 | 216 | 200–217 |

电视改变发生在“首个改变帧的前一帧”到“首个改变帧”之间。表中边界由双方时间区间相减得到。区间中点的中位数约 208 ms、均值约 206 ms，各次中点约 200–217 ms；这些中点只是区间摘要，不具有小数毫秒精度。电视和键盘位于录像不同高度，手机滚动快门及曝光还可能带来约 1–2 个拍摄帧的不确定性；此系统误差不能靠对 10 次取平均消除。触底和电气触发不是同一时刻，因此不将按键行程强行扣成固定数值。

配置保持 2560×1440 / 60 fps / 30 Mbps / HEVC AMF，PC 串流期间 120 Hz，电视画质模式未改动。结果比叠层的约 20 多 ms 解码/队列时间大得多，因为后者只覆盖很短一段，不能相加/相减后就认定多出的时间全部属于面板。

证据：`artifacts/e2e-optical/report.json`、`artifacts/e2e-optical/example-press-1.jpg`、`artifacts/phone-analysis/third-report.json`、`artifacts/button-annotation/annotations.json` 及带帧号的键帽位移联系表。源日志为 `artifacts/e2e-source-3.csv`。所有测试结束后已停止串流并恢复 PC 144 Hz。

可复用工具：`scripts/latency-pattern.ps1` / `LatencyPattern.cs` 生成带 QPC 微秒条码的测试图，并支持 Space、Enter、XInput 按钮变色；`scripts/analyze-latency-video.py --video <录像> --source-log <CSV> --output <JSON>` 校准慢放倍率并提取电视变化。必须另行标注同镜头内的物理按键，不能仅凭电视时间戳求绝对延迟。`scripts/measure-screen-age.py` 的 ADB 截图法在本机取样区间约 0.5 秒，精度不足，**未用于上述最终结果**。前两段仅拍电视的录像也未用于绝对延迟统计。

## 帧边界、显示提交和自适应音频（2026-10-31）

- FFmpeg 到 Rust 的本地输出改为带长度的 NUT v3；最后一个包字节到达即交付完整 HEVC 帧，不再等下一帧 AUD。60 fps 下移除了约 16.7 ms 的固定管线等待。这是边界测试及代码路径确认的等待削减，**不是高速摄影测得的端到端改善量**。网络仍使用 MST1 / Annex B，无需改变分片协议。
- 保留 2560×1440 / 60 fps / 30 Mbps / AMF balanced；显式关闭 preencode。真实 AMF 合成样本验证 SPS/VPS 重排数为 0。尝试更小 VBV 的合成对照出现明显画质损失且关键帧峰值改善不一致，未采用；证据 `artifacts/amf-vbv-comparison.json`、`artifacts/amf-vbv-quality.json`。
- 主机待发队列从 4 帧 / 100 ms 收到 3 帧 / 50 ms；新 IDR 替换旧待发引用链。2 帧 / 35 ms 的实验在首次约 480 KB IDR 发送期间造成 29 帧恢复丢弃，已撤回。最终队列通过相同桌面及运动源测试。限速补偿最多 1 ms 的调度迟到，不采用忙等或提高全机调度优先级。
- Android 使用电视本机单调时钟向 SurfaceView 提交最新画面，避免将 PC 会话 PTS 当作绝对显示时间；去掉输入队列上的固定 2 ms 输出轮询等待，首帧不额外 flush，完整未来关键帧立即恢复。API 30+ 有低延迟硬解选择和最少显示后处理提示，本次 Android 10 不具备这些 API。

| 最终主机测试 | 完整视频帧 | 到达率 | 视频间断 / 无效包 | 其他 |
| --- | ---: | ---: | ---: | --- |
| 真实桌面 20 秒 | 1191 | 60.16 fps | 0 / 0 | 0 主机拥塞丢帧；最大 IDR 488181 字节 |
| 高运动合成源 20 秒 | 1188 | 60.10 fps | 0 / 0 | 30.20 Mbps 编码负载；FFprobe 确认 1188 个 1440p HEVC 帧 |
| 真实桌面、模拟丢包及音频 10 秒 | 591 | 60.32 fps | 0 / 0 | 丢弃 12 个分片，FEC 恢复 12 帧；2002 个 PCM 包，0 音频序号间断 |

证据依次为 `artifacts/latency-final-packets.json`、`artifacts/latency-motion-packets.json`、`artifacts/latency-final-fec-audio.json`；各次均验证错误口令和占用拒绝、心跳及正常断开。旧版 15 秒桌面基线为 892 帧 / 60.21 fps，见 `artifacts/latency-before-packets.json`；桌面内容不完全相同，不将帧大小或帧率差异解释为延迟收益。

- 最终 APK 已安装到授权电视 `192.168.31.183`。连续音频测试期间快照：58.3 fps、RTT 5.1 ms、解码/队列 24.2 ms、分片丢包 0.00%、视频断续 0、解码队列启动丢帧 2。此解码计时不包含本次移除的 PC 管线等待，且未证明面板显示延迟改善。证据 `artifacts/latency-audio-adaptive-tv.xml`。
- 音频初始尝试 10 ms，欠载或启动写入停滞时以 5 ms 增长至最多 40 ms；软件队列 6 包、包龄上限 40 ms。电视 AudioFlinger 报告混音周期 18 ms，因此固定 10–20 ms 会欠载；最终在约 2 秒内调节到 40 ms，启动恢复 12 次，之后余下的连续播放测试窗口无新增重置。证据 `artifacts/latency-audioflinger.txt`、`artifacts/latency-audio-adaptive.log`。这是避免小缓冲导致断音的兼容回退，不宣称本机声音延迟下降；尚未验证长时间游戏音画同步。
- 检查通过：Rust 工作区 49 项（3 项设备测试默认忽略，新增 AMF 合成设备测试已另跑 120 帧）；Java 协议 4856 项断言、独立 AudioTrack 替身 16 项检查；Android APK 构建、lint、Rust 格式检查通过。测试覆盖 NUT 任意分块/末字节即时交付/CRC及长度损坏、关键帧立即恢复及回绕、音频容量钳制和启动缓冲小于混音周期等边界。

## 刷新率、采集背压与信息叠层更新（2026-10-31）

- 当前设备 DXGI adapter 0 / output 0 为 `\\.\DISPLAY1`，2560×1440 / 144 Hz，兼容串流的模式为 60、120 Hz。实际串流前切换到 120 Hz，正常停止和关闭桌面窗口后恢复 144 Hz。独立设备测试也覆盖强杀持有刷新率守卫的测试子进程，再执行启动恢复入口，确认恢复 144 Hz；活动所有者不会被第二进程误恢复。
- 采集读取和 UDP 限速发送拆为独立线程，4 帧 / 100 ms 有界队列；拥塞后等待 IDR 恢复。FFmpeg 为 BelowNormal CPU 优先级，滤镜工作线程限制为 2。
- 20 秒实际桌面回环收流：1189 帧，60.01 fps，0 视频间断、0 无效包、0 FEC、最大关键帧组装 16 ms，断开正常。证据 `artifacts/cadence-packets.json`。该测试关闭音频，桌面内容不能替代高负荷游戏。
- 电视串流中 3 秒 CPU 采样：主机 0.0052 核、FFmpeg 0.1042 核（CPU 时间增量 / 墙钟，不是整机百分比）。证据 `artifacts/cadence-resources.json`。未进行外部高速摄影或物理鼠标到屏幕响应测量，不能将接收帧率当作输入延迟证明。
- 新 APK 已安装到授权电视 `192.168.31.183`。四角统计 XML 的实际边界依次为左上 `[48,48][576,421]`、右上 `[1344,48][1872,421]`、左下 `[48,659][576,1032]`、右下 `[1344,659][1872,1032]`；隐藏模式没有统计控件。对应截图/XML 为 `artifacts/tv-overlay-*`。每次配置均通过 PC API 保存、ADB 下发、重新开流验证。
- 电视快照约 57.6–59.6 fps，RTT 3.8–7.0 ms，视频分片累计丢包估计为 0.00%，视频断续为 0；启动时解码队列丢帧 2–3。统计注明丢包只计算已观察帧、FEC 之前的数据分片；RTT 与解码/队列耗时不是端到端显示延迟。
- 原生窗口已实测无默认 Windows 标题栏，自定义最大化、还原、设置页导航和串流中关闭有效。关闭后桌面、主机、FFmpeg 全退出，刷新率恢复记录清理。
- 最终桌面生命周期回归 `scripts/check-desktop.ps1 -Encoder amf` 通过，涵盖授权拒绝、正常退出、活动串流时桌面崩溃清理和启动门超时。10 秒运动合成源为 60.09 fps、585 帧、0 视频间断；合成源用 `realtime=limit=0.05` 消除编码初始化后的补发突发。证据 `artifacts/desktop-smoke.json` 及其 packet_test。
- 自定义最小化、标题栏双击最大化也已在最终简洁版界面实测。
- 前端生产构建通过，Rust 工作区 40 项通过，2 项设备测试默认忽略（刷新率设备测试另行通过）；Android 4837 项协议断言通过，APK 构建和 lint 无问题。


## 本机输入卡顿修复（2026-10-31）

症状：用户反馈不运行游戏，只要串流就出现严重的本机鼠标/键盘卡顿。

定位到控制连接忙循环：Windows 接收的 TCP 连接继承监听 socket 的非阻塞属性；原 `Lines::new` 仅设置读取超时，未切回阻塞模式。于是无控制消息时 `read` 立即返回 WouldBlock，整个会话持续空转。现已在配置超时前执行 `set_nonblocking(false)`。回归测试使用非阻塞监听器并显式模拟非阻塞连接，确认空闲读取确实等待约 200 ms。主机测试 15 通过，1 个既有设备音频测试忽略。

同机 RX 7700 XT / Ryzen 5 7500F、相同真实桌面 2560×1440 / 60 fps / 30 Mbps / AMF，前后各 15 秒，未降低画质或帧率：

| 指标 | 修复前 | 修复后 |
| --- | ---: | ---: |
| 主机每秒消耗 CPU 核心数（稳定采样） | 0.98–1.04 | 0.00–0.02 |
| FFmpeg 每秒消耗 CPU 核心数 | 0.11–0.14 | 0.08–0.15 |
| 完整接收视频帧 | 889 | 891 |
| 视频到达率 | 60.20 fps | 60.21 fps |
| 视频间断 / 无效数据包 | 0 / 0 | 0 / 0 |

证据：`artifacts/lag-baseline-resources.json`、`artifacts/lag-fixed-resources.json`、`artifacts/lag-baseline-packets.json`、`artifacts/lag-fixed-packets.json`。CPU 核心数按进程 CPU 时间增量 / 2 秒采样间隔估算，并非整机百分比；主机消耗下降约 99%。本轮为同机收流，确认空转已消除，但不能单独证明所有鼠标/键盘卡顿来源或端到端输入延迟都已消除；实际操作手感仍需用户复测。

## Rust 桌面版更新（2026-10-31）

- Windows 独立 EXE（Tao/Wry + WebView2）已构建。官方 shadcn/ui 组件、黑白双主题；按要求删除副标题、营销语和装饰小字。
- Rust 工作区测试：32 通过，1 个需声音设备的既有音频测试忽略。前端 TypeScript/Vite 构建通过。
- `scripts/check-desktop.ps1` 通过：从无关工作目录启动、未认证/跨来源退出请求拒绝、认证退出、活动串流时模拟桌面进程崩溃后主机与 FFmpeg 全部退出、启动门超时退出。证据 `artifacts/desktop-smoke.json`。
- 10 秒 1440p60 合成源收流：627 完整帧，21 个带参数集关键帧，0 视频间断、0 错误数据包；包含编码器启动突发，64.1 fps 到达率不代表面板刷新率。该测试关闭音频。
- 原生窗口中检测到已授权的 MiTV-MTEQ0，通过“开始串流”建立 2560×1440 / 60 fps / 30 Mbps / audio=true 会话；启动后主机日志持续约 60.0 fps。点击窗口关闭后，桌面、主机、FFmpeg 均退出。本轮未重新测量电视渲染帧率或端到端延迟。
- 自动编码选择在 RX 7700 XT 上实际回退至 AMD AMF；`doctor` 通过 120 帧实际桌面 HEVC 检查。显式 NVENC 参数被 FFmpeg 接受，本机缺少 NVIDIA 驱动而正确失败。
- RTX 4070 Ti 的 NVENC HEVC 支持已实现，但没有该显卡真机验证。NVIDIA 路径含 CPU BT.709/NV12 转换，不宣称零拷贝，也不宣称已测得该卡 2K60 稳定性或延迟。
- 发布依赖许可收集：84 个前端包、99 个 Rust 包，缺失通知为零。

以下章节保留 2026-10-30 浏览器版的历史实测，不等同于本轮新桌面包的测试结果。

验证日期：2026-10-30。这里区分 PC 编码/传输验证、电视硬解实测与尚未测量的体验指标，避免将接收帧率或解码耗时当成端到端延迟。

## 硬件与配置

| 项目 | 实际验证配置 |
| --- | --- |
| PC | Windows 11，AMD Radeon RX 7700 XT；驱动 32.0.31036.15 |
| 电视 | 小米 ES65，Android 10 / API 29 |
| 视频 | 2560×1440，60 fps，HEVC Main，8-bit 4:2:0，SDR BT.709 |
| 编码 | FFmpeg 9.0.2、AMF 原生采集和 GPU 缩放/转换、hevc_amf ultralowlatency，30 帧 GOP |
| 传输 | 自定义 UDP，1200 字节包，逐帧单份 XOR 校验，80 Mbps 突发限速；默认视频码率 30 Mbps |
| 音频 | WASAPI 默认播放端点回环，PCM16 / 48 kHz / 双声道，5 ms 分包 |

用户最初描述的“9700xt”未作为已确认型号。实测 PC 枚举得到 **RX 7700 XT**；其他 AMD 显卡/驱动组合应运行 `doctor` 验证。下表的 PC 收流使用同机回环，不能代表 Wi-Fi 链路的丢包、拥塞或电视显示延迟。

## PC 实际采集、编码与 UDP 收流

使用最终修正后的组帧策略：35 ms 没有**新**分片或总计 200 ms 后过期，最多 8 帧；重复分片不延长期限。两次测试均通过配对错误拒绝、第二客户端占用拒绝、心跳和停止后 2 秒内干净断开检查。

| 10 秒测试 | 正常收流 | 每 1000 个视频数据包主动丢弃 1 个 |
| --- | ---: | ---: |
| 完整视频帧 | 591 | 592 |
| 首尾完整帧间到达率 | 60.41 fps | 60.42 fps |
| 含 VPS/SPS/PPS 的关键帧 | 20 | 20 |
| 主动丢包 | 0 | 12 |
| XOR 恢复的帧 | 0 | 12 |
| 未恢复的视频间断 | 0 | 0 |
| 错误数据包、过期组帧 | 0、0 | 0、0 |
| 完整 PCM 音频包 | 2002 | 2002 |
| 音频序号间断 | 0 | 0 |
| 视频有效载荷平均速率 | 11.616 Mbps | 11.521 Mbps |
| 最大关键帧 | 485,144 字节 | 487,536 字节 |
| 最大关键帧组帧时间 | 62 ms | 79 ms |

完整 JSON：[正常收流](../artifacts/lan-smoke.json)、[主动丢包与 FEC](../artifacts/lan-fec-smoke.json)。桌面内容较静态，所以实际编码码率低于配置的 30 Mbps；以上数据不代表高速运动游戏、60 Mbps 档位或长时间压力测试。短测总帧数包括编码初始化，首尾帧到达率可能略高于 60，不能理解为面板刷新超过 60 Hz。

两份保存的裸 HEVC 均经 `ffprobe -count_frames` 检查并用 FFmpeg 完整软件解码，无错误：HEVC Main、2560×1440、yuv420p、60/1，分别解出 591 与 592 帧。编码器自动写入 level 5.2，已在本次电视上接受。

`max_au_size` 配合 HRD 是编码器的目标提示，实测首个关键帧仍超过平均帧预算的 4 倍，**不能作为严格帧大小上限**。原先从第一分片起固定 35 ms 过期会丢掉所有大关键帧，导致接收端无法开始解码；真实收流测试发现了这个问题，现已用有界的空闲期限修复。关键帧 62–79 ms 的组帧时间也说明，当前实现尚不能宣称稳定低于某个端到端毫秒数。

## 电视实际硬解

- 真机选择 `OMX.MS.HEVC.Decoder`，已实际播放 2560×1440 / 60 fps HEVC。
- 电视统计显示约 58.8 fps；AudioTrack 实际缓冲为 20 ms。
- 连续 30 秒观察期间，累计间断计数保持 3→3，累计解码输入队列丢弃保持 2→2。它们是启动阶段已有的累计值，不能表述为整个会话从未丢帧；这段稳定观察窗口内没有新增。
- 已通过电视返回键结束会话，PC 随后停止该会话采集。

另用运动测试画面进行了 **86 秒** 真机观察（23:11:29–23:12:55）：实际 HEVC 输出为 2560×1440，统计吞吐约 31.2–31.4 Mbps，瞬时帧率快照为 56.8–59.8 fps。累计视频间断保持 17→17，解码队列丢弃 0→0，FEC 0→0，音频间断/重置/无效包均保持 0。17 是这次会话启动阶段的已有累计值；本次稳定观察窗口没有新增。解码加队列耗时的若干快照为 15.7–40.8 ms，不是统计分位数，也不是端到端延迟。

SurfaceFlinger 同时确认该视频层 `activeBuffer=2560×1440`、`composition=DEVICE`；系统逻辑 `displayFrame` 为 1920×1080。这里确认了实际解码/提交的缓冲尺寸，不将系统逻辑坐标推断为电视面板的物理扫描分辨率。原始截图/证明位于源码工作区 `android/build/tv-moving-1440p60.png` 与 `android/build/tv-surface-proof.txt`，它们未作为个人运行状态打入便携包。

随后将电视解码器和 AudioTrack 初始化提前到请求 PC 开始媒体之前，减少启动时积压。最新 APK 再次经 PC 一键启动，在约 **38 秒** 的桌面画面观察中，累计视频间断为 **0→0**，解码队列丢弃为 2→2（启动已有值），音频间断/重置/无效包/FEC 均为 0；快照约 57.7–58.8 fps、11.3 Mbps，实际 HEVC 输出 2560×1440。这里保留此前运动画面记录，不把桌面复测替代为修复后重新完成了运动测试。

这证明目标电视可以运行本客户端并实际硬解本次 1440p60 流。当前记录未包含真实游戏高负荷长时间测试、外部高速摄影或输入到光子的延迟测量；电视面板扫描、系统合成与固件内部缓冲没有计入应用统计。

## 音频验证范围

测试时在 PC 默认播放端点循环播放无声 WAV，以激活通常会在完全空闲时停止提供包的 WASAPI 回环。接收 WAV 检查为 48 kHz / 双声道 / PCM16，共 480,480 个采样帧，10.01 秒；峰值为 1 个 PCM16 量化单位。详见 [音频格式记录](../artifacts/audio-smoke.json)。

这验证了实际 WASAPI 初始化、回环数据获取、5 ms 分包、UDP 传输和 PCM 格式。无声测试不验证听感、非静音音色、音画同步精度或电视扬声器的端到端声音延迟。电视实测确认 AudioTrack 已初始化；尚未建立统一音视频主时钟和同步校准。

## 自动检查与复现

Rust 协议库 17 个测试通过，覆盖跨语言头部样例、任意单分片丢失恢复、乱序/重复包、非法长度/标志、会话隔离、内存窗口、100 ms 持续推进的组帧、200 ms 总期限、重复包不续期，以及跨任意读取边界的 HEVC AUD/参数集解析。真实 AMF 采集的 120 帧文件另用 4093 字节读取块验证：120 个 AU、4 个关键帧、6,543,589 字节全部保留。

Android 当前构建的协议测试通过 4,818 项断言，Android lint 为 0 个问题；接收端已加入 ADB 下发配置的字段验证和受控自动连接入口。

PC React 网页已在实际浏览器中验证设置保存、Radix 画质菜单、ADB 连接、APK 安装/更新和一键启动电视串流。配置由 PC 下发，电视无需手动抄写配对口令。首次一键启动曾出现 AMF 进程没有视频输出、电视约 5 秒媒体超时退出的情况；运行硬件 `doctor` 后重试恢复，随后完成上述 38 秒稳定观察。尚未确认这个首次启动瞬态的全部触发条件，不能将本次验证表述为所有驱动环境均一次启动成功。

最新会话已通过本机控制 HTTP API 确认停止，停止后没有遗留该会话的 FFmpeg 采集进程。浏览器原生自动化没有完成停止按钮点击，所以此处不将“UI 停止按钮”列为单独通过的浏览器操作；停止 API 与此前的电视返回键路径已有实际验证。

在 PC 主机空闲、电视没有占用采集会话时，设置 `MI_STREAM_TOKEN` 为本机主机显示的口令，再运行：

```powershell
python scripts/smoke-stream.py --seconds 10 --output artifacts/check.hevc --audio-output artifacts/check.wav --report artifacts/check.json --strict
python scripts/smoke-stream.py --seconds 10 --drop-every 1000 --output artifacts/fec.hevc --report artifacts/fec.json --strict
tools/ffmpeg/bin/ffprobe.exe -v error -count_frames -show_streams artifacts/check.hevc
tools/ffmpeg/bin/ffmpeg.exe -hide_banner -loglevel error -i artifacts/check.hevc -f null -
```

测试器从环境变量或隐藏输入读取口令，不将口令写入 JSON。没有应用播放声音时，0 个音频包可能是正常端点静默状态；需要播放内容才能检验音频数据通路。AMF 原生桌面采集在本驱动上不支持并行打开两个采集实例，测试前应先结束电视当前串流。

Windows 运行包仅打包主机、内嵌网页、APK、FFmpeg、ADB 及许可/说明，不包含已保存口令、电视地址或抓取的画面/声音。ADB 来自本机已安装的 Android SDK Platform-Tools 37.0.0-14910828，已复制到 `tools/adb` 并验证能启动；随附必要 DLL、NOTICE 与 SHA256 清单。另收集 49 个前端生产依赖和 39 个 Rust registry 依赖的许可/版权声明；许可清单绑定对应 lockfile 的 SHA256，避免依赖更新后沿用旧清单。

便携目录已从自身工作目录独立启动复测（备用控制/UI 端口，未开始电视采集）：内嵌 HTML 与两个 JS/CSS 资源返回正常，带授权的状态接口正常，未授权请求为 401，错误 Origin/Host 为 403，随附 ADB 与 APK 均可用，电视地址初始为空，EXE/APK 与最终源构建哈希一致。测试进程已停止，其临时运行状态已移出分发目录后才重建 ZIP。检查结果见 [便携包记录](../artifacts/package-smoke.json)。

## NVIDIA GPU 路径：主机侧 A/B 验证

`scale_d3d11` 候选让桌面帧留在 D3D11 显存，转换成 NV12 后直接交给同一张显卡上的 NVENC；它只用于实验脚本，发布版仍使用显式 BT.709 限幅的 CPU 转换路径。

在 Windows 的 NVIDIA 物理桌面运行（所需工具：仓库固定版 FFmpeg、Rust、Python + `opencv-python` / `numpy`）。先关闭现有串流和其它 FFmpeg 进程，把鼠标移出色块：

```powershell
py scripts/measure-encoder-age.py --series nvenc --output artifacts/nvenc-ab --seconds 15 --adapter 0 --monitor 0 --nvenc-gpu 0
py scripts/measure-encoder-age.py --series nvenc --output artifacts/nvenc-ba --seconds 15 --adapter 0 --monitor 0 --nvenc-gpu 0 --groups nvenc-d3d11 nvenc-cpu
```

`--adapter` 是 DXGI 适配器索引，`--nvenc-gpu` 是 CPU 参考路径的 NVIDIA 编码索引，必须指向**同一张物理显卡**。多屏时 WinForms 的测试图编号不一定等于 DXGI 输出编号，必要时用 `--pattern-monitor` 指定。测试图应覆盖整个采集输出，并在 SDR 下跑。

- 看 `report.json` 中的实际 AU 帧率、有效条码计数和稳态 P95/P99，以及 `steady_fresh_cadence` 下每秒验证到的新源帧数和最长无新帧时间。DDA 补帧时，60 个 AU 不等于每秒采到 60 张新图。低条码覆盖率可能低估新源帧率；只比较场景、刷新率和覆盖率相当的组。本脚本不是 Wi‑Fi 或电视端到端测试。
- 分别检查实际色值和码流信令。`limited_bt709_swatches` 读取未经像素格式转换的首帧 YUV 值；`hevc_vui` 用 FFmpeg 把首个 AU 无损复制成 Annex B 后由 FFprobe 读取 HEVC SPS，检查限幅 BT.709、8 位 4:2:0、Main 和分辨率，不采信 NUT 容器的标签。FFprobe 默认使用同目录程序，也可用 `--ffprobe` 指定。
- FFmpeg 9 的 `scale_d3d11` 没有显式颜色矩阵／范围控制，固定版的 [NVENC HEVC 封装](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavcodec/nvenc.c#L1316-L1340)对直接输入的打包 RGB/BGRA 又固定写 BT.470BG 矩阵及限幅，不能只用 `-colorspace bt709` 代替转换。若任一颜色检查失败，保留 CPU 基线并在 `failed_groups` 记录原因；即使通过，还需验证驱动、全屏负载和多显卡回退。
- 可在无 GPU 的开发环境运行 `python scripts/test-measure-encoder-age.py`。软件测试包括“像素未变但 SPS 写错矩阵”及重复帧掩盖采集速率；不验证真实 D3D11 延时。

## 电视报告 5 fps 时，先区分掉在哪一段

固定原分辨率、帧率和码率，记录同一个时段的 PC 侧编码／发送速率与电视叠层的「组帧／入解／解出／提交」。同时记录电视叠层中的解码器名：

- **组帧就低**：先比 PC 编码与发送速率，再看分片恢复和视频断续。
- **组帧正常，入解低**：看输入队列满、等待解码器输入超时和等关键帧跳过；队列满计事件，不计被清掉的帧数。
- **入解正常，解出低**：观察是否频繁刷新解码器。若解出正常却只有少量提交，检查「丢旧画面」是否解释差值。同一轮取到多张画面时，已有策略仅提交最新一张。
- **提交正常，电视仍卡**：Surface 回报和手机高速摄影检查显示阶段。向 Surface 提交不是实际显示，也不是光子延迟。

电视的处理速率和恢复计数使用同一次刷新窗口，不需要修改协议或播放策略。

## 1440p60 连续丢包 A/B：关键帧条带校验

运行 `bash scripts/stream-simulation/run-burst-fec.sh`（Rust 2024、JDK、带 libx265 的 FFmpeg、Python）。两组共享同一份 1440p60 软件 HEVC 码流。使用生产 Rust 解析器和主机 UDP 打包器，以 80 Mbps 理想发送节奏加确定性抖动回放；电视端生产 Java 组帧器重建，另行验证诊断工具的分片组帧，并用 FFmpeg 解码。报告中的时间是从注入的首个丢包到接收端下一次组出可交付画面，不是电视显示或操作延时。

- 第 30 帧确认为 IDR，删相邻分片 0/1：普通校验要等下一 IDR，约 512.1 ms；加条带校验约 12.8 ms 即重建原 IDR。接收帧由 90/120 变为 120/120，连续性中断由 1 次变为 0 次。
- 第 33 帧非关键帧，删同样分片：两组都等约 462.1 ms，证明没有把按需关键帧或普通 P 帧抗丢包混入本次提升。同一条带丢两片、以及两片数据连同一个校验包丢失都仍可能中断。
- 无注入丢包的组帧时间 P95 在此回放中未增加；4 个多分片关键帧共多 4,800 UDP 字节（约 0.065%）。实际 Wi‑Fi 调度、CPU 开销、NVENC 和电视显示都未由这项回放验证。

## 普通帧连续丢包：主动校验 vs 限时补发

同一个 `run-burst-fec.sh` 同时生成 `repair-compare-report.json`。用上一节相同的 1440p60 码流，给真普通帧（第 33 帧）注入丢包：

| 策略 | 丢相邻 0/1 后到下一张可交付帧 | 接收帧数 |
| --- | ---: | ---: |
| 仅关键帧额外校验 | 462.1 ms | 93/120 |
| 全视频额外校验 | 7.3 ms | 120/120 |
| 模拟限时补发 1 片，5 ms RTT | 16.3 ms | 120/120 |
| 模拟限时补发 1 片，20 ms RTT | 31.3 ms | 120/120 |
| 模拟限时补发，35 ms RTT | 预算不足，跳过；462.1 ms | 93/120 |

补发只是**模型，未实现协议**；在标准校验已到、等候 4 ms 后仍有两个分片未到，且估计往返加 3 ms 余量能赶上现有 35 ms 空闲期限时，注入一个可用分片。模拟还覆盖了补发包丢失、重排导致的多余补发，以及两个同条带分片丢失：全视频额外校验修不了同条带双丢，20 ms 的模拟补发能修。没有试图从 TCP 心跳 RTT 推断真机的补发可用时间。

全视频保护相对仅关键帧保护在本样本多 139,200 UDP 字节（1.891%），无注入丢包时，模拟组帧 P95 未上升。优先提供可立即使用的全视频保护选项，不默认开启；真实 Wi‑Fi 若无码率余量，加校验可能适得其反。P 帧补发、按需 IDR、真机无线与 MediaCodec 测量仍独立验证。

## 主机零丢包发送反压回归

`cargo test -p mi-stream-host paced_startup_idr_exposes_zero_loss_queue_cliff -- --nocapture`

测试使用生产三帧／50 ms 队列、发送节奏和真实 UDP 打包函数，在 60 fps 虚拟时钟上加入受限发送器。主机配置始终是 80 Mbps；「实际排空」表示模拟中的串行阻塞，不是修改 Wi‑Fi 或测量路由器容量。测试用 485,144 字节历史 IDR 的尺寸生成假数据，所有发出的分片都交付，不涉及视频解码：

| 模拟条件 | 首 IDR 发完 | 主机丢帧 |
| --- | ---: | ---: |
| 485,144 字节，80 Mbps 排空 | 50.3–50.4 ms | 0 |
| 485,144 字节，65 Mbps 排空 | 61.9–62.1 ms | 0 |
| 485,144 字节，60 Mbps 排空 | 67.1–67.2 ms | 29 |
| 485,144 字节，80 Mbps 排空，中途暂停 20 ms | 70.3–70.4 ms | 29 |
| 400,000 字节，60 Mbps 排空，中途暂停 5 ms | 60.3–60.5 ms | 0 |

三种校验档（普通 XOR、仅关键帧加校验、全视频加校验）均得到相同的恢复边界；出现丢弃时，直到约 507–509 ms 发完第 30 帧 IDR 才恢复，未发送被断开的 P 帧链。校验只能修补传输中的丢包，不能恢复主机主动放弃的帧。这里不是对具体设备的吞吐门槛，也不是 5 fps 的诊断。真机应同时记录主机编码／发送帧率、每轮最慢帧发送和拥塞丢帧，避免用更大的队列掩盖反压。优先用实际关键帧峰值、画质和掉帧结果比较单帧／双帧 VBV，不把 VBV 当作严格帧大小上限。

### 一次采集，比较 NVENC 单帧和双帧 VBV

```powershell
py scripts/measure-encoder-age.py --series nvenc-vbv --seconds 15 --output artifacts/nvenc-vbv --replay-sender
```

同一 CPU 转色路径、P4、1440p60/HEVC/30 Mbps 和 30 帧 GOP，只改 `bufsize`。需要反向复测时加 `--groups nvenc-cpu-vbv1 nvenc-cpu` 并更换输出目录。报告记录首个 IDR 字节数、稳态 IDR／普通帧的 P95/P99 和峰值，以及验证到的源帧速率和画面变旧的最长间隔。固定源和配置时对比：不要拿单帧 VBV 的样片和双帧 VBV 的另一游戏场景直接比较。

每组输出 `*-sender.csv`：每个完整 AU 的真实主机可用时间（相对第一个 AU，微秒）、字节数及关键帧标志，保留同一次读取交付的突发。在上面的命令中，`--replay-sender` 自动把这份轨迹交给真实主机队列、打包和发送节奏的无丢包模型，扫不同有效排空速率和一次发送暂停。模拟只用原始字节数，不把合成负载字节当作 HEVC 解码结果。对照 `host_drops`、`peak_au_send_us` 和 `max_completion_gap_us` 查看较小缓冲是否能躲过突发反压。真实 Wi‑Fi、电视和游戏画质仍需单独验证；色块／VUI 仅是色彩检查，不衡量运动细节。保持生产默认双帧，不把设置当成硬帧大小上限。

### 不用 NVIDIA，先隔离电视端掉帧

[在原电视 APK 上回放固定 1440p60 HEVC](../scripts/stream-simulation/tv-control.md)。
可用固定 x265 样片做正对照，另用保存的故障码流对照，不需要修改 APK 或启动生产主机。

### 解码输入等待跨越组帧断点

`:app:decoderRecoveryTest` 在 JVM 上运行真实 Android 解码工作线程，使用独立的
MediaCodec 假实现精确控制输入缓冲返回顺序。旧输入等待期间发出组帧断点并送入
新关键帧，随后让旧等待返回负值；验证新关键帧及其后续帧仍进解码器、旧等待
不算超时。另验证同一代的真实等待超时仍会清队列、跳过依赖帧并在关键帧恢复。
这个测试不包含厂商固件、Surface 或真机延迟。

### 电视端测试包的覆盖安装检查

桌面端的自动启动会对 `dev.mistream.tv` 运行 `adb install -r`，不是只启动现有 APK。
默认 debug 签名来自构建环境。单独验证新包签名有效，不能说明电视能在保留旧设置的
情况下覆盖安装。

1. 优先在原先的签名环境构建。拿到电视当前版本对应的旧 APK 和候选新 APK；如果无法
   确定手头旧包就是电视当前版本，可通过已授权的 ADB 对正确设备执行
   `adb -s <设备序列号> shell pm path dev.mistream.tv`，再用
   `adb -s <设备序列号> pull <返回的APK路径>` 取已安装的 APK（路径不含 `package:` 前缀；
   如果有多个 split，取 base APK）。这两步不安装、不移除应用。
2. 用 Android SDK Build Tools 自带的 [apksigner](https://developer.android.com/tools/apksigner)
   分别验证两份 APK（Windows 上可用 `apksigner.bat`，不在 PATH 时使用完整路径）：

   ```powershell
   apksigner verify --print-certs .\installed-tv.apk
   apksigner verify --print-certs .\artifacts\mi-stream-tv-debug.apk
   ```

3. 两次验证都成功后，比对 `Signer #1 certificate SHA-256 digest`（签名证书指纹，
   不是 APK 文件哈希）。对于项目默认的单签名 debug 包，如果不一致，不要启动候选
   桌面包的自动安装；回原签名环境重建，也不要为了试装卸载现有电视应用或清空数据。
   如果拿不到旧包，则保留“覆盖兼容性未验证”的结论。指纹一致也仅说明签名这项检查
   通过，不代替设备上的覆盖安装和串流验证。

### 拥塞时优先发送新关键帧

等一帧完全发完再发送下一帧，会让已经可用的新关键帧排在旧帧的剩余分片后面。
`--fresh-keyframe` 为默认关闭的实验：旧帧发了一帧周期（约 16.7 ms）、还剩至少
八个**数据**分片，且队首有未过期的新关键帧时，原子取出该关键帧立刻切换。
没有新关键帧就继续发送；接近发完时也不打断。不会加大发送队列、改变编码或暂停音频，
也不能撤回已进入系统 UDP 缓冲的数据或打断一个阻塞中的 send。主机日志分别记录
`congestion drops` 和 `superseded in flight`。接收端沿用现有的完整新关键帧优先恢复机制。

对照使用真实主机队列、节流器和 UDP 分片，在虚拟时钟回放 60 fps、80 Mbps 发送上限、
80 Mbps 模拟出包能力。下面是普通 XOR 档；另两种 FEC 档的趋势相同。第 30 帧
在 500 ms 编码就绪，表内记录之后第一个成功发完的关键帧（不是电视到达或显示时间）。

| 场景 | 默认：关键帧完成 | 优先新关键帧：完成 |
| --- | --- | --- |
| 正常帧大小 | 30 号，506.3 ms | 30 号，506.3 ms，发出帧与字节数相同 |
| 第 29 帧 370 kB、无额外停顿 | 30 号，528.1 ms | 30 号，506.3 ms，快 21.7 ms |
| 同样大帧，中途注入 30 ms 发送停顿 | 60 号，1006.3 ms | 30 号，529.4 ms，快 476.9 ms |

最后一行是当前三帧队列刚好溢出、错过整组的构造案例，不是 Wi-Fi 平均收益或设备
实测。实验主动牺牲一帧，换更早恢复；正常情况下无预占，也未用于解释此前的 5 fps。
判断能否默认启用，应使用实测码流和弱 Wi-Fi 同时看画面冻结分布、接收丢帧与按键延迟。

```sh
cargo test -p mi-stream-host ready_keyframe_bypasses -- --nocapture
```

`measure-encoder-age.py --replay-sender` 的录制轨迹报告也会分别输出两种开关状态的
发完帧数、队内丢弃、发送中抢占、UDP 字节数和最长完成间隔。

### 等码量优先保住文字区域：离线概念验证

全屏降码率会同时牺牲关键信息和背景。先验证另一选择：维持 1440p60，把编码
精度优先用在窗口文字或游戏 HUD 区域。固定同一个合成场景和 13.3% 画面区域，
用 FFmpeg `addroi` 将 ROI 传给 libx265，开启 AQ（包括非零 strength），在不
改变分辨率、帧率、GOP 或编码预设的情况下把候选码流校准到同一总字节预算。
如果当前构建的 ROI 在同 CRF 下完全没有改变码流，脚本直接报错，而不是报告
“优化无收益”。[FFmpeg 的 libx265 实现](https://ffmpeg.org/doxygen/7.0/libx265_8c_source.html)
说明 AQ 是必要条件。

```sh
python3 scripts/stream-simulation/roi-quality.py --font /usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf \
  --output artifacts/roi-quality --ocr
```

需 FFmpeg（drawtext、addroi、libx265）和 ffprobe，`--ocr` 可选，需 Tesseract
及英语识别数据。默认 90 帧会临时保留约 475 MiB 无损源。报告包含内外区域的亮度
SSIM、整段 HEVC 总字节、逐帧 P95／峰值和首个关键帧字节，另可用统一字符错误率
评估五帧文字裁剪；请一并看无损参考样本的 OCR 错误率。画面是合成样片，不代表
游戏画质、实际无线吞吐、文字主观评分或编码延迟。

FFmpeg 7.1.5 / x265 4.1 / Tesseract 5.5，同一合成样片、两个预算：

| 对照预算（平均编码码率） | 候选总字节差 | 文字识别字符错误率 | 文字区／区外亮度 SSIM | 最大关键帧 |
| --- | --- | --- | --- | --- |
| CRF 38（约 5.04 Mbps） | −0.40% | 18.8% → 1.1% | 0.941 → 0.983／0.968 → 0.967 | 64.8 → 105.2 kB（+62%） |
| CRF 42（约 1.33 Mbps） | +0.31% | 40.1% → 5.9% | 0.911 → 0.959／0.961 → 0.956 | 40.7 → 52.8 kB（+30%） |

无损源相同五帧 OCR 错误率 1.4%；低于这个数不表示编码提高了真实画质。
平均流量相近并不能消除 Wi-Fi 突发。因此暂不进入生产路径：下一步需要能约束关键帧突发
的方案，再用实际窗口/HUD、画质和发送队列对照。当前固定版本的
[FFmpeg NVENC 包装层](https://github.com/FFmpeg/FFmpeg/blob/n9.0.2/libavcodec/nvenc.c)
没有消费通用 ROI side data，不能把这个 x265 实验当作可直接切给 NVENC 的参数。

### 静止降频，变化立即恢复：离线概念验证

保持 2560×1440 和每秒 60 次观察机会，仅跳过内容相同的帧，最多每 250 ms 送一次
静止画面，并每墙钟 500 ms 送一个可随机访问的关键帧。测试输入为 30 秒静止，
一次 6×6 光标变化和两秒连续运动；帧哈希验证了精确变化位置，随后用固定时间表
选择帧，**没有实现生产端重复画面检测**。输出 PTS 校验变化帧原位提交，
包括运动段全部 120 帧；不测设备捕获、光标元数据、视觉延时或处理器功耗。

```sh
python3 scripts/stream-simulation/idle-repeat.py artifacts/idle-repeat
```

FFmpeg 7.1.5 / x265 4.1，静止 30 秒：

| 方案 | 编码输出帧数 | HEVC 字节 | 按 MST1 分片估算 UDP 字节 | 最长关键帧间隔 |
| --- | ---: | ---: | ---: | ---: |
| 固定 60 fps | 1,800 | 10,837,370 | 13,432,730 | 500 ms |
| 跳过重复＋墙钟关键帧 | 120 | 7,082,518 | 7,473,718 | 500 ms |
| 跳过重复＋仅按 30 张图一组（反例） | 120 | 687,090 | 858,770 | 7,500 ms |

模拟 UDP 字节减少约 44%，包括每帧普通 XOR 包与 MST1 包头，不含 IP/无线层等。
帧数减少约 93% 不能等同于实机节能；也不能用普通 30 帧 GOP 换取更多省流量，
否则丢帧后可能多等数秒。墙钟间隔只是关键帧可用性的前置条件，不是真实丢包恢复
延时。真机方案还必须验证 Windows 捕获和光标变化不会被漏掉、能按墙钟送出关键帧，
并确保 8 秒主机和 5 秒电视的媒体看门狗正常。默认路径不变。

### 音频省带宽与单包恢复：5 ms Opus 离线实验

每个 5 ms 立体声数据包同时带当前 Opus 帧和上一帧的压缩副本。接收端只在截止
前使用副本，不延长模拟的 10 ms 重排预算；未恢复才调用 Opus PLC（丢包隐藏）。
不依赖 Opus 原生带内 FEC，也没有修改现有 PCM 协商、网络协议或电视音频代码。

```sh
python3 scripts/stream-simulation/opus-redundancy.py
```

需原生 libopus（必要时用 `--opus-lib` 指定共享库）。libopus 1.5.2 的
48 kHz 双声道、128 kbps 固定码率、restricted-lowdelay 对照，使用合成音调、噪声
起音和独立脉冲。编码器报告并由脉冲验证 120 样本，即 2.5 ms 编解码前视；
不是系统端到端延迟。模型按每包 40 字节头算，另为双帧计 4 字节长度字段，
不含 IP、UDP 或 Wi-Fi 封装：

| 方案 | 模拟 UDP 流量 | 三个孤立丢包的未恢复槽 | 连丢两个包的未恢复槽 |
| --- | ---: | ---: | ---: |
| 原始 PCM | 1.600 Mbps | 3 | 2 |
| Opus，不带副本 | 0.192 Mbps | 3 | 2 |
| Opus，每包带上一帧副本 | 0.326 Mbps | 0 | 1 |

三个孤立丢包及两个过期到达的试验中，恢复后的输出样本和**无丢包 Opus**
逐样本相同，不代表和原 PCM 无损一致（本样片对齐后的 SNR 为 25.19 dB）。
双包连丢只能救后一帧，下一包迟到时也可能来不及。真实应用还需确认 Native /
Android 编解码开销与音质、AudioTrack 断续、声音与画面的同步、协议兼容及
回退。当前测试仅模型出包期限，不声称 AudioTrack 已避免 flush。
