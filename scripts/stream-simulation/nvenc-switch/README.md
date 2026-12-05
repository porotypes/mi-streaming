# Native NVENC rate-switch probe

This standalone test bypasses capture, FFmpeg's NVENC wrapper, UDP,
and the television. It does not alter Mi Streaming or require the
app to be running. Three fresh HEVC sessions receive the **same**
240 NV12 pictures at a nominal 1440p60. The probe records actual AU
boundaries, bytes, timestamps, and API durations, then the analyzer
parses NAL headers and decodes against the source to measure per-frame PSNR.

| Arm | Frame 107 (zero-based, off the 30-frame GOP boundary) |
| --- | --- |
| `steady` | Hold 30 Mbps |
| `rate-only` | 30→15 Mbps; `resetEncoder=0`, `forceIDR=0` |
| `forced` | Same bitrate change; `resetEncoder=1`, `forceIDR=1` |

P4, ultra-low-latency tuning, no B frames, 30-frame GOP, and a fixed
500,000-bit VBV in all arms; the VBV is not rescaled on the step. NV12 is
in precomputed SDR; the probe does not exercise DXGI or GPU color conversion.
It queries the card's HEVC dynamic-rate capability before encoding. It also
prints temporal SVC capability and max layer count for the later layered
experiment, but does not enable layers.

## Build and run

Use an NVIDIA driver with NVENC 13.0 support, CUDA 12.9 headers (or a
compatible CUDA toolkit), the NVIDIA Video Codec SDK 13.0's
`nvEncodeAPI.h` (also provided as a standalone header by
[nv-codec-headers n13.0.19.0](https://github.com/FFmpeg/nv-codec-headers/tree/n13.0.19.0)),
and FFmpeg/Python for preparation and analysis. The driver provides the
runtime libraries; no CUDA/NVENC import libraries are linked against.

From the repository root in an **x64** MSVC developer PowerShell, with
`NVENC_HEADERS` set to the folder containing `nvEncodeAPI.h`:

```powershell
cl /std:c++17 /O2 /EHsc /W4 "/I$env:CUDA_PATH\include" "/I$env:NVENC_HEADERS" /Fe:nvenc-switch.exe scripts/stream-simulation/nvenc-switch/probe.cpp
ffmpeg -f lavfi -i "testsrc2=size=2560x1440:rate=60" -frames:v 240 -pix_fmt nv12 -f rawvideo fixture.nv12
.\nvenc-switch.exe fixture.nv12 nvenc-run
py -3 scripts/stream-simulation/nvenc-switch/analyze.py fixture.nv12 nvenc-run > nvenc-result.json
```

On a Linux NVIDIA box, with the same fixture and headers:

```sh
c++ -std=c++17 -O2 -I /usr/local/cuda/include -I "$NVENC_HEADERS" scripts/stream-simulation/nvenc-switch/probe.cpp -ldl -o nvenc-switch
./nvenc-switch fixture.nv12 nvenc-run
python3 scripts/stream-simulation/nvenc-switch/analyze.py fixture.nv12 nvenc-run > nvenc-result.json
```

Allow ~1.4 GB of space; the raw fixture is 1,327,104,000 bytes. The
output directory must not already exist. Optional last argument selects
CUDA device ordinal (default 0). Keep the GPU/driver and fixture fixed;
run each comparison several times on an idle card. If an arm fails,
discard the partial run directory rather than comparing incomplete files.

Record actual driver version (`nvidia-smi`), GPU and output JSON. Compare
NAL types at frame 107, peak AU within the switch window, and the half-second
byte rates before and after. The analyzer rejects a forced arm that did not
emit an IDR; it reports, rather than assumes, whether the rate-only arm
emitted an IDR/other IRAP. Output seconds are nominal source timing: the
benchmark is not wall-clock paced. The CSV's API time excludes raw file
read, CUDA upload and output write, and is not streaming or display latency.
PSNR compares identical frame indices, not subjective playability. If
measured encoder rates are already below 15 Mbps before the step, repeat
with a more demanding fixture before claiming the downward step had an
effect. Do not use synthetic flags or software decoder results as a
substitute for the real NVIDIA test.

[NVIDIA reconfiguration reference](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html#reconfigure-api)

## Validation so far

Built the Linux probe against the actual NVENC/CUDA headers with warnings
as errors. A driver-call stub checked the three fresh-session paths,
both flag values, preserved VBV, frame-107 switch, 240 inputs per arm,
and end-of-stream cleanup. Separately, the analyzer decoded 240 1440p
libx265 pictures per arm against the same NV12 fixture; it accepted an
explicit IDR at 107 and correctly rejected a CRA there. These are
control-flow and analyzer checks only. Windows compilation and actual
NVENC encoding have not been run.

## Portable Windows test kit

When the Windows workflow succeeds, download its
`mi-streaming-nvenc-win64-probe` artifact, extract the whole folder,
and run `run-test.cmd` on the NVIDIA PC. This is an unsigned test utility
built from the commit recorded in `build.txt`, not an app update.
No SDK, Python, FFmpeg, or admin access is needed on the test PC.
Use a writable local folder and allow 2 GiB free on the temporary drive.
The probe checks the installed NVIDIA driver, generates only synthetic
frames, and leaves one local `nvenc-result-*.zip`. It does not capture the
desktop, configure the app or TV, or upload data. The ZIP includes
encoded synthetic pictures, frame traces, GPU/driver information,
probe output, fixture hash, and build provenance. It does not contain
the raw reference fixture.

For QA on a separate computer, build the same commit, regenerate with
`nvenc-switch --make-fixture fixture.nv12`, and compare its SHA-256 with
`fixture-sha256.txt` from the ZIP before running `analyze.py`. If the
hash differs, do not report PSNR. The default kit pattern emphasizes
moving detail to exercise rate control; it does not represent every game.

A second build route does not depend on GitHub Actions or MSVC. Using a
MinGW-w64 x64 cross-compiler and the pinned **Windows** SDK headers from
the workflow:

```sh
x86_64-w64-mingw32-g++ -std=c++17 -O2 -static -municode -D_WIN32_WINNT=0x0A00 \
  -I "$NVENC_HEADERS" -I "$WINDOWS_CUDA_HEADERS" \
  scripts/stream-simulation/nvenc-switch/probe.cpp -o nvenc-switch.exe
```

The probe's log and the build manifest distinguish this from the
MSVC/Actions build. Either binary still needs a real NVIDIA GPU for the
encoder experiment.

### Check the one-frame cost, not just the full-frame average

When the portable result contains `build.txt`, the analyzer requires
`fixture-sha256.txt` and refuses to calculate PSNR on a different reference.
A manually produced trace without a digest is marked unverified in the JSON.
The same encoded samples now report luma quality separately in the fixture's
top bars (2560×170 at 0,0) and moving texture (1400×820 at 440,300). On a
different fixture these are coordinates only, not automatic HUD detection.
For each region the report gives the switch frame, worst frame in the next
30-picture window (including the switch), and pooled PSNR. Pooled PSNR averages
relative error before converting to dB; it is approximate because the FFmpeg
per-frame scores are rounded. The report also compares the two 15 Mbps arms
on matching source frames (rate-only minus forced), instead of subtracting
the minimum scores of two potentially different frames. These are pixel
metrics, not an OCR or subjective-playability result.

The probe's fixed 500 kbit VBV and preset-derived strict-GOP setting are not
the app's default 1,000 kbit VBV at 30 Mbps and explicit strict GOP targeting.
The bench isolates the switch modes; it doesn't predict the production
encoder's largest IDR. No re-encode on the NVIDIA PC is needed for the
additional measurements.

Regression: `python3 scripts/stream-simulation/nvenc-switch/test-analyze.py`.

### Separate loss-recovery experiment

[Reference invalidation versus emergency IDR](reference-recovery.md) uses the
same standalone probe in explicit `--recovery` mode, without changing this
rate-switch experiment or anything shipped.
