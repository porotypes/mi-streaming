# Windows 桌面客户端

用户入口为单文件 `MiStreaming.exe`，自动准备组件并运行其中的 `mi-stream-desktop.exe`。Rust 使用 Tao 创建无系统标题栏的 Windows 窗口、Wry / WebView2 渲染本地 shadcn/ui 界面，后台 Rust 主机负责电视连接、音视频采集和串流。界面渲染不在视频编码链路上。

顶栏由本地界面绘制，支持拖动、双击最大化/还原、最小化、关闭与边缘缩放。串流设置提供电视推流信息开关和四角位置选择，保存后下一次串流应用。

## 启动与文件布局

分发时仅需复制 `MiStreaming.exe`。启动器将内嵌 ZIP 安全解包到 `%LOCALAPPDATA%\MiStreaming\packages\<包哈希>`，校验清单后启动其中的桌面端；界面运行时、FFmpeg、ADB 和电视 APK 都包含在 EXE 中。准备失败不会发布半成品缓存，已损坏的普通缓存隔离后重建；路径穿越、重复条目和重解析点被拒绝。已有组件经过校验后复用，不要求用户手工解压。

需要 Windows 10/11 x64 和匹配显卡的驱动。单文件版携带微软 Fixed Version WebView2，并使用静态 VC 运行库，不需要另行安装这两项；运行无需 Rust、Node 或 Android SDK。首次连接新电视仍需在电视端开启调试并允许这台电脑。

状态使用 `%LOCALAPPDATA%\MiStreaming\state`，通过绝对路径环境变量 `MI_STREAM_STATE_DIR` 传给 desktop/host。口令、设置、服务就绪文件、日志和显示刷新率恢复记录都在该目录，WebView 数据也在其子目录。不同版本组件共享此状态，更新 EXE 保留设置；未设置此变量的目录版仍使用运行根目录 `.mi-streaming`。分发包不携带任何用户口令、电视地址或录制数据。

构建发布文件：先运行 `scripts/build.ps1`，再运行 `scripts/package.ps1 -Force`。后者默认生成 `artifacts/MiStreaming.exe`；`-DirectoryOnly` 仅生成旧式目录包，`-Zip` 可额外生成目录 ZIP。`scripts/setup-webview2.ps1` 固定并验证微软 x64 Runtime，首次构建时下载，最终 EXE 的首次启动不需要下载组件。

关闭桌面窗口会停止它启动的主机和编码子进程，电视随连接断开停止接收。最小化窗口继续串流。单独启动的 `mi-stream-host.exe serve` 是独立的无界面服务，使用 Ctrl+C 退出。若提示端口被占用，先退出已有主机再打开桌面端，避免同一端口同时运行两个实例。

每次桌面启动的服务日志单独保存在状态目录的 `desktop-host-*.log`；重复启动不会覆盖另一个实例的日志。日志可能包含本机配对口令，诊断报告或分发包不应直接附带这些日志。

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

AMD 使用 `--encoder amf`。多显卡/显示器可传入 `--adapter N --monitor N`；适配器编号的含义以所选后端为准，先用 `doctor` 验证实际采集路径。RTX 4070 Ti 使用 NVIDIA HEVC NVENC。电视仍接收 HEVC Main 8-bit SDR，不要求 AV1 解码。

## 回归检查清单

以下是复现检查，不表示所有硬件已经通过。已完成的实测及范围见 [validation.md](validation.md)。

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
