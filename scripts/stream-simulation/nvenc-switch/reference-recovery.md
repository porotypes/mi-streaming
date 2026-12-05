# 原生 NVENC：丢一个参考帧后，能否不用大关键帧？

这是与正式串流隔离的实验。借鉴 [Sunshine 的参考帧失效与回退策略](https://github.com/SunshineStream/Sunshine/blob/master/src/nvenc/nvenc_base.cpp#L799-L833)，通过 [NVIDIA 原生 API](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#reference-picture-invalidation) 按送入编码器的时间戳失效参考帧。测试编码器是否能选用较旧的安全参考帧，输出一个比强制 IDR 更小、又确实可以解码的 P 帧。不是 FFmpeg 命令行开关；不改生产编码、客户端、协议或默认设置。

## 实验矩阵

同一个 1440p60 NV12 合成样片、30 Mbps、固定码率、无 B 帧、保留每 30 帧周期 IDR。两组用相同的请求参考深度与编码配置，唯一有意差异是失效尝试或强制 IDR。时间是固定帧刻度，不是网络或玻璃到玻璃延迟。

| 场景 | 丢帧 → 反馈到达 | 保守失效跨度 | 请求 6 个参考槽时 |
| --- | --- | --- | --- |
| 较早 | 101 → 105 | 4 帧 | 若硬件支持，尝试失效 101–104 |
| 较晚 | 101 → 108 | 7 帧 | 无安全参考余量，直接真 IDR |
| 重复 | 101 → 105，恢复帧 105 也丢了 → 109 | 4 帧，再到 8 帧 | 首次尝试；第二次因累计跨度退回真 IDR |

推荐分别用 5、6、8 槽跑；8 槽让较晚一组成为条件可尝试，但重复仍需 IDR。这里是**保守规划**，不是 TV 的实际 DPB，也不保证驱动保留这么多有效参考。没有能力时、范围耗尽或任一失效调用失败时，当前实验帧强制真 IDR 并携带参数集。实验只在已编码、时间戳确认相符的区间调用失效；若驱动自行产生 I/IDR，不能计为 P 恢复。不支持多参考时，两个对照都明确使用一个参考槽，RFI 组标为不支持。支持多参考但不接受所请求的深度时，整次实验失败，不静默降配。

## 运行

用 [现有探针说明](README.md) 里的 NVENC/CUDA 头文件编译。旧的三组码率切换命令仍可照常运行。以下仅生成合成样片和本地结果，不采集桌面、不连接电视、不上传。NV12 样片约 1.24 GiB，另为码流和分析保留空间。支持 Linux 下载的 CUDA/NVENC 运行库及相应 Windows NVIDIA 驱动；需要一张有 HEVC 编码能力的实际 NVIDIA 卡。

```sh
./nvenc-switch --make-fixture fixture.nv12
./nvenc-switch --recovery fixture.nv12 rfi-6 6
python3 scripts/stream-simulation/nvenc-switch/analyze-recovery.py rfi-6
```

结果目录必须是新目录。可在末尾指定 CUDA 设备序号。没有 NVIDIA 环境时，运行以下软件对照：

```sh
cd scripts/stream-simulation/nvenc-switch
c++ -std=c++17 -Wall -Wextra -Werror test-recovery-plan.cpp -o /tmp/mi-rfi-plan
/tmp/mi-rfi-plan
python3 test-recovery.py
```

## 怎么看结果

分析器在一个持续的 FFmpeg 解码会话里跳过受影响的访问单元，保留之前正确的图像参考。它对每个编码组分别做一遍完整解码，只接受与该组完整解码逐图像 SHA-256 相同的恢复序列。返回空输出、失配、隐错或少帧不会判为通过。强制 IDR 对照必须通过。再比较恢复帧字节、跨恢复点三帧即约 50 ms 的峰值字节。只是按帧分组的编码载荷，不代表实际 UDP 突发。两组假设同一反馈到达时刻，因此**不**比较网络延迟或宣称 RFI 恢复更快。

只有硬件生成了真实 P 帧、持续解码全量匹配、两个窗口都更省，才值得做 TV 实验。Mi Streaming 目前在组帧丢失后只等真正的独立帧；客户端还会清空队列并刷新解码器参考。生产要先设计双方明确协商的恢复标记、不刷新合法参考、拒绝旧标记，并确保真 IDR 回退；不能把 P 帧谎报成关键帧。本实验不改变这些行为。

本地测试覆盖：原生探针用真正的 NVENC 13.0 / CUDA 12.9 头文件成功编译，替身验证准确时间戳、能力/深度/失败分支；软件码流能验证三组真 IDR 恢复，并否决未修复却自报成功的普通 P 帧。**未在 NVIDIA 硬件上编码，未得到 RFI 收益或 Wi-Fi 数据。**
