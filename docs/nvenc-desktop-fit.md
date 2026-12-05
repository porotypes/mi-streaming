# 实验：超宽屏和 16:10 桌面等比适配电视

默认仍按原方式铺满电视。用本 PR 构建的主机可手动开启比例适配：

```powershell
.\mi-stream-host.exe --encoder nvenc --fit-desktop serve
```

从便携包所在目录运行，使用已有主机和电视配对方式。只支持显式 NVENC 桌面采集，不对 Auto、AMF 或测试图悄悄生效。去掉 `--fit-desktop` 即回退。

开启后保留整张桌面，包括边角的图标或 HUD。源和目标比例不同才会有黑边；这不是裁切或拉满。在源为 3440×1440 时，1440p 输出仍是 2560×1440，内容为 2560×1072，上下各 184 像素。源为 2560×1600 时，同样的输出左右各 128 像素。编码器仍收到同分辨率的 NV12，电视仍按既有分辨率解码，不需要协议或电视端改动。开关不改变原有的 Windows 刷新率策略。

这借鉴了 [Sunshine 在 D3D11 输出纹理内居中放置内容](https://github.com/SunshineStream/Sunshine/blob/master/src/platform/windows/display_vram.cpp#L647-L672) 的做法，不复制其实现。Mi Streaming 的实验仍用现有 CPU 转换，不是零拷贝；也不依赖 [Android MediaCodec Surface 渲染忽略的像素比例信息](https://developer.android.com/reference/kotlin/android/media/MediaCodec)。

## 离线验证

```sh
python3 scripts/check-desktop-fit.py /path/to/ffmpeg-9.0.2 --timing
```

用合成 BGRA 检查圆形、四角标记、黑条的亮度和色度、色彩矩阵及固定输出尺寸，再用 PATH 中带 libx265 的 FFmpeg 和 ffprobe 做独立软件编解码。可加 `--no-hevc` 仅检查过滤器。耗时仅包括缩放、像素格式和填充，受 CPU、编译选项和调度影响。软件码流大小只说明此样本，不代表 NVENC、网络或延迟结果。真机需要另测 16:9 和非 16:9 的几何、色彩、处理耗时和掉帧；不要凭离线结果把它设成默认。
