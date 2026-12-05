# Windows 桌面客户端

用户入口为单文件 `MiStreaming.exe`，自动准备组件并运行其中的 `mi-stream-desktop.exe`。Rust 使用 Tao 创建无系统标题栏的 Windows 窗口、Wry / WebView2 渲染本地 shadcn/ui 界面，后台 Rust 主机负责电视连接、音视频采集和串流。界面渲染不在视频编码链路上。

顶栏由本地界面绘制，支持拖动、双击最大化/还原、最小化、关闭与边缘缩放。串流设置提供电视推流信息开关和四角位置选择，保存后下一次串流应用。

「串流概览」会显示当前配置的 Windows 输出、设备名、显示分辨率和刷新率（能读取时）。这与电视端的目标分辨率、帧率不同。查看本身不采集画面，也不会切换刷新率；开播时主机可能临时调整该输出的刷新率以匹配串流帧率，正常停止后恢复。AMD AMF 或编码器尚未确认时，这里显示的是 DXGI 配置，不是对实际采集屏幕的确认。使用 `--test-pattern` 时界面显示「测试画面」，不查询桌面显示输出。

## 启动与文件布局

分发时仅需复制 `MiStreaming.exe`。启动器将内嵌 ZIP 安全解包到 `%LOCALAPPDATA%\MiStreaming\packages\<包哈希>`，校验清单后启动其中的桌面端；界面运行时、FFmpeg、ADB 和电视 APK 都包含在 EXE 中。准备失败不会发布半成品缓存，已损坏的普通缓存隔离后重建；路径穿越、重复条目和重解析点被拒绝。已有组件经过校验后复用，不要求用户手工解压。

需要 Windows 10/11 x64 和匹配显卡的驱动。单文件版携带微软 Fixed Version WebView2，并使用静态 VC 运行库，不需要另行安装这两项；运行无需 Rust、Node 或 Android SDK。首次连接新电视仍需在电视端开启调试并允许这台电脑。

双击后若准备工作持续约半秒，启动器会提示正在校验 EXE、等待另一启动程序、校验缓存或解包。解包进度按字节显示，其余阶段不承诺剩余时间。缓慢文件读取期间，取消会在读完当前数据块后处理；最终写入完成标记和发布缓存时不再接受取消。快速启动和 `--prepare-only` / `--package-info` 不显示准备窗口。嵌入包和缓存中的每个清单文件仍使用 SHA-256 校验。

本地 `state/launcher.log` 记录交互启动的各阶段耗时。`desktop_process_start_ms` 只反映桌面进程启动调用，不代表界面已显示。运行 `scripts/test-launcher-progress.ps1` 可检查延迟提示、更新节流和分块哈希。真实 Windows 界面验证可用临时发布包测试冷启动、重复启动、同一版本双开等待、取消和同大小缓存损坏后重新准备；不要在日常使用的缓存上做破坏性测试。

状态使用 `%LOCALAPPDATA%\MiStreaming\state`，通过绝对路径环境变量 `MI_STREAM_STATE_DIR` 传给 desktop/host。口令、设置、服务就绪文件、日志和显示刷新率恢复记录都在该目录，WebView 数据也在其子目录。不同版本组件共享此状态，更新 EXE 保留设置；未设置此变量的目录版仍使用运行根目录 `.mi-streaming`。分发包不携带任何用户口令、电视地址或录制数据。

构建发布文件：先运行 `scripts/build.ps1`，再运行 `scripts/package.ps1 -Force`。后者默认生成 `artifacts/MiStreaming.exe`；`-DirectoryOnly` 仅生成旧式目录包，`-Zip` 可额外生成目录 ZIP。`scripts/setup-webview2.ps1` 固定并验证微软 x64 Runtime，首次构建时下载，最终 EXE 的首次启动不需要下载组件。

单 EXE 打包成功或脚本报错时，会尝试清理本次创建的临时目录，不清理最终 EXE 或清单。需要排查打包问题时可加 `-KeepSingleFileScratch`（直接运行 `package-single.ps1` 则用 `-KeepScratch`）。这不会清理历史打包目录或客户端运行缓存。

关闭桌面窗口会停止它启动的主机和编码子进程，电视随连接断开停止接收。最小化窗口继续串流。单独启动的 `mi-stream-host.exe serve` 是独立的无界面服务，使用 Ctrl+C 退出。若提示端口被占用，先退出已有主机再打开桌面端，避免同一端口同时运行两个实例。

设置电视 IPv4 后，可以在电脑地址字段下点「按电视地址检测」。它根据当前电脑通往该电视地址的路由建议一个本机 IPv4，不向电视发送探测数据，也不代表电视能回连或防火墙已放行。点「填入建议地址」只修改表单，保存后才写入配置；已有地址也可继续手动使用。没有建议时不会猜测一个地址。

每次桌面启动的服务日志单独保存在状态目录的 `desktop-host-*.log`；重复启动不会覆盖另一个实例的日志。日志可能包含本机配对口令，诊断报告或分发包不应直接附带这些日志。

## 用遥控器再次开播

从电脑自动安装和配置需要 ADB；通过 U 盘等方式手动安装并在电视输入
电脑 IP、端口和配对口令，也可以完成第一次连接。之后保持 Windows 客户端
打开，在电视端按「开始串流」即可直接连接。此方式不使用 ADB 或电脑端输入
的电视 IP，沿用**电视端**保存的画质和声音设置。电脑待命不等同于电视在线，
也不会因此自动开始采集。

在电视按返回键，或在电脑点「停止串流」，都能停止会话。电脑端停止的是本次
串流，不会强制关闭电视应用，也不依赖 ADB；等待主机完成清理后即可重新连接。

## 电视连不上，先查当前监听程序

电视通过 TCP 连接电脑的推流服务（默认 **47990**），与电脑连接电视的 ADB 方向相反。ADB 能装 APK、电视保留了配对口令，都不能证明这条连接可用。

Windows 的程序规则使用完整路径。单文件版组件目录会随安装包哈希变化，但配对状态继续保留；目录版如果搬了位置，也会出现路径变化。

| 运行方式 | 推流程序通常在哪里 |
| --- | --- |
| 源码构建 | 仓库的 `artifacts/mi-stream-host.exe`，也是 `scripts/firewall.ps1` 的目标 |
| ZIP / 目录包 | 解压目录的 `mi-stream-host.exe`，与桌面程序同级 |
| 单文件包 | `%LOCALAPPDATA%\MiStreaming\packages\<包哈希>\mi-stream-host.exe`，不是外层 `MiStreaming.exe` |

保持当前桌面端打开，在 Windows PowerShell 粘贴下方命令。若改过串流端口，先改第一行。它只读取指定 TCP 端口的监听进程，以及活动策略中名为 `Mi Streaming LAN Control` 的可选项目规则；没有网络探测或防火墙修改。

```powershell
$port = 47990
& {
    function Read-Entries($query) {
        try { & $query }
        catch {
            if ($_.CategoryInfo.Category -ne 'ObjectNotFound' -or
                $_.FullyQualifiedErrorId -notlike 'CmdletizationQuery_NotFound*') { throw }
        }
    }

    $listeners = @(Read-Entries {
        Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction Stop
    })
    if ($listeners.Count -eq 0) { "No local TCP listener on port $port."; return }

    $owners = @(foreach ($entry in $listeners) {
        $process = Get-Process -Id $entry.OwningProcess -ErrorAction SilentlyContinue
        [pscustomobject]@{
            ListenAddress = $entry.LocalAddress
            Port = $entry.LocalPort
            OwnerPid = $entry.OwningProcess
            Process = $process.ProcessName
            HostProgram = if ($process.ProcessName -ieq 'mi-stream-host') { $process.Path }
        }
    })
    $owners | Format-List
    if (-not ($owners | Where-Object HostProgram)) {
        'No readable mi-stream-host.exe path for this listener. Check the port and the running app.'
        return
    }

    $rules = @(Read-Entries {
        Get-NetFirewallRule -PolicyStore ActiveStore -DisplayName 'Mi Streaming LAN Control' -ErrorAction Stop
    })
    if ($rules.Count -eq 0) { 'Named Mi Streaming rule not found in ActiveStore.'; return }
    foreach ($rule in $rules) {
        $program = ($rule | Get-NetFirewallApplicationFilter -ErrorAction Stop).Program
        $ports = $rule | Get-NetFirewallPortFilter -ErrorAction Stop
        $scope = $rule | Get-NetFirewallAddressFilter -ErrorAction Stop
        [pscustomobject]@{
            RuleProgram = $program
            MatchingOwnerPid = ($owners | Where-Object { $_.HostProgram -and $_.HostProgram -ieq $program }).OwnerPid
            RuleLocalPort = $ports.LocalPort
            Protocol = $ports.Protocol
            Enabled = $rule.Enabled
            Direction = $rule.Direction
            Action = $rule.Action
            Profile = $rule.Profile
            RemoteAddress = $scope.RemoteAddress
        } | Format-List
    }
}
```

- **没有监听，或监听程序不是 `mi-stream-host`**：先核对电视填写的串流端口、桌面端是否仍在运行。只监听 `127.0.0.1` 或 `::1` 时，电视不能通过局域网使用这处监听。
- **有当前主机，但规则指向旧哈希目录或其他安装位置**：旧路径的程序规则不适用于当前主机。只在可信的专用网络上考虑 Windows 对当前 `mi-stream-host.exe` 的提示，或请管理员核对当前程序及 TCP 端口。不要关闭防火墙或向公网开放端口。
- **路径一致**：`MatchingOwnerPid` 只表示规则路径与监听进程匹配。还需核对 TCP（或编号 6）、正确的本地端口、启用、入站、允许、专用网络和本地子网设置。
- **没有同名规则或查询报错**：缺少这条可选规则不等于被拦；访问拒绝或查询不可用也不等于没有规则。匹配也不是通行保证，其他策略可覆盖它。参见 [Microsoft 的规则优先级说明](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules#rule-precedence-for-inbound-and-outbound-rules)。

输出含本机地址和程序完整路径，仅在本机查看；反馈给别人时先隐去这些值。

## 显卡后端

默认自动探测可用后端。需要指定 NVIDIA 时：

```powershell
.\mi-stream-desktop.exe --encoder nvenc
.\mi-stream-host.exe --encoder nvenc doctor
```

Windows 桌面采集在播放中若收到明确的 D3D11 Desktop Duplication `DXGI_ERROR_ACCESS_LOST`，电视会提示检查所选显示器是否仍连接、桌面是否解锁，然后重新连接。这种错误与 NVENC 编码错误或网络发送失败不同，也不能据此推断是哪个显示事件造成的。本次只改诊断，不自动重启采集、修改显示模式或切换显示器。运行时原始 FFmpeg 日志仍保留在电脑端。

AMD 使用 `--encoder amf`。多显卡/显示器可传入 `--adapter N --monitor N`；适配器编号的含义以所选后端为准，先用 `doctor` 验证实际采集路径。RTX 4070 Ti 使用 NVIDIA HEVC NVENC。电视仍接收 HEVC Main 8-bit SDR，不要求 AV1 解码。

## 电视端安装或覆盖失败

电脑端「开始串流」会在调用 ADB 前检查本地 APK、空闲状态和自动配置口令。
「安装电视端」无需自动开播口令，也不会启动串流。电视若拒绝覆盖安装，
应换用签名兼容且版本不低于已装版本的 APK；客户端不会自动卸载电视应用、
清除配置或强制降级。

## 保留 Windows 刷新率

默认会尝试让 Windows 显示器刷新率匹配串流帧率。若 Windows 只是在试验阶段拒绝候选模式，主机会保留当前刷新率并继续尝试采集。实际应用、确认或历史恢复出错时，仍会报错，不会假装切换成功。

如果需要对比刷新率对画面的影响，使用 `--display-refresh keep`，例如：

```powershell
.\MiStreaming.exe --display-refresh keep
.\mi-stream-host.exe --encoder nvenc --display-refresh keep doctor
.\scripts\start-host.ps1 -DisplayRefresh keep
```

这个参数不会改变电视请求的分辨率、帧率或码率，也不会为本次串流切换 Windows 刷新率。若上一次异常退出留有恢复记录，启动时仍会先尝试恢复之前的显示模式。对比时保持游戏场景、电视 1440p60、码率和网络不变，只切换本参数。

自动切换前，主机会核对 Windows 当前连接到该采集源的全部显示目标。正常停止和异常退出后的恢复也会核对同一组目标及当前显示模式。若换屏、增减复制屏，或 Windows 无法确认目标，主机会跳过不安全的自动切换或恢复，而不是查找另一个显示器再更改它；旧版未记录显示目标的恢复记录也不会触发改动。如果原刷新率没有恢复，可以在 Windows 显示设置里手动改回。查询和切换不是原子操作，请避免在切换瞬间热插拔。本地恢复记录只保留显示目标集合的摘要，不记录原始设备路径。

## 回归检查清单

以下是复现检查，不表示所有硬件已经通过。开发实测记录保留在源码仓库，不随发布包分发。

1. 从任意工作目录启动桌面 EXE，确认仅打开独立窗口，前端加载且能读取主机状态。
2. 保存电视 IP、目标分辨率、码率和声音开关，重启确认设置恢复；无效地址应显示错误。
3. 检测电视、安装/更新接收端并开始 1440p60 串流，确认电视实际硬解和音频输出。
4. 停止后确认状态恢复；重新开始后关闭窗口，确认主机和 FFmpeg 均退出，控制端口释放。
5. 分别运行 `--encoder amf doctor` 和有 NVIDIA 显卡机器上的 `--encoder nvenc doctor`；没有对应硬件时应清楚失败，不能报告支持已验证。
6. 在 RTX 4070 Ti 上完成真实游戏持续串流、电视丢帧/队列观察和稳定性测试，再记录性能结果。本机 AMD 测试不能代替此项。

自动验证桌面进程与服务的生命周期（临时打开应用，使用合成画面，不安装或操作电视）：

```powershell
.\scripts\check-desktop.ps1
.\scripts\check-desktop.ps1 -PackageRoot 'C:\Temp\MiStreaming' -Encoder nvenc
```

检查使用单独的随机空闲端口，覆盖主机授权接口、真实 1440p60 合成编码/数据包、授权停止、桌面进程异常终止后的主机和编码进程清理，以及未获得桌面启动许可时的超时退出。结果写入工作区 `artifacts/desktop-smoke.json`，不包含配对口令。该检查不替代界面按钮、布局和电视真机验证；便携包应移出源码工作区后单独检查，避免资源目录回退掩盖缺失文件。

可在 Linux 的 PowerShell 7 环境执行 `python3 scripts/check-single-file-scratch.py`，验证重复打包、失败与跳过清理的行为。测试用占位编译器，不生成可运行的 Windows EXE。

Linux 可单独回归遥控器直接连接和电脑端停止：

```sh
cargo build --locked -p mi-stream-host
python3 scripts/check-tv-direct.py target/debug/mi-stream-host
```

测试只绑定本机环回，使用 libx265 合成画面替代硬件编码。覆盖待命、配对失败不启动
编码、无 ADB/APK 的直接连接和停止，以及之后的重新连接。不操作实际电视。

## 用当前 Windows 包验证 NVIDIA 采集和编码

硬件自检要直接运行 **`mi-stream-host.exe`**，不要把 `doctor` 传给外层 `MiStreaming.exe` 或桌面程序。桌面入口等待控制台就绪；自检不会启动控制台，误用桌面入口可能在自检成功后仍提示服务退出或端口占用。

1. 先停掉串流。ZIP 版在解压目录找 `mi-stream-host.exe`；单文件版保持桌面程序打开，在任务管理器“详细信息”中对对应的 `mi-stream-host.exe` 选择“打开文件所在的位置”。用实际运行的目录，不要按时间猜缓存版本。拿到目录后关闭桌面程序。若用了多个实例，先只保留要检查的那一版。
2. 在主机程序所在目录打开 Windows PowerShell。仅单文件版保留下面设置状态目录的一行；ZIP 版用自己的目录状态。执行后关闭这个 PowerShell 窗口即可清除临时环境变量。

```powershell
# 仅单文件版：使用与该包相同的状态目录
$env:MI_STREAM_STATE_DIR = Join-Path $env:LOCALAPPDATA 'MiStreaming\state'
.\mi-stream-host.exe --encoder nvenc doctor
$LASTEXITCODE
```

`0` 加上 `120 HEVC frames` 表示该版本在这台机器完成了 2560×1440 / 60 fps 的本地采集和 NVENC 编码验证。显式选 NVIDIA 不会改试 AMD；双显卡或多屏时，`--adapter`、`--monitor` 选采集源，`--nvenc-gpu` 选编码卡，两种显卡编号不一定相同。

自检会临时捕获桌面来做编码验证，当前默认策略可能短暂调整本机刷新率。它不打开桌面控制台、不发起电视连接，也不保存录像或上传结果。非零退出码时，看输出是 **FFmpeg 版本检查**（5 秒超时）、**采集显示器准备**、**初始硬件编码检查**，还是 **120 帧码流验证**失败。自检通过也不代表 Wi-Fi、电视端解码或端到端延迟达标。
