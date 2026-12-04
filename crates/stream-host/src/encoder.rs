use crate::config::{Cli, Encoder, Start};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use stream_protocol::NutAccessUnitParser;

#[derive(Clone, Default, Serialize)]
pub struct EncoderStatus {
    pub selected: Option<Encoder>,
    pub error: Option<String>,
}
static STATUS: Mutex<EncoderStatus> = Mutex::new(EncoderStatus {
    selected: None,
    error: None,
});

/// Last actual hardware probe, not a claim based on a GPU name or FFmpeg's build flags.
pub fn status() -> EncoderStatus {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

pub fn args(cli: &Cli, s: &Start, encoder: Encoder) -> Result<Vec<String>> {
    s.validate()?;
    ensure!(
        encoder != Encoder::Auto,
        "Resolve auto encoder before constructing FFmpeg arguments"
    );
    // FFmpeg otherwise creates filter workers for every logical CPU, including
    // the NVENC path's software color conversion. Leave room for desktop/input.
    let mut a: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "warning",
        "-nostdin",
        "-filter_threads",
        "2",
        "-filter_complex_threads",
        "2",
        "-threads",
        "2",
    ]
    .map(String::from)
    .to_vec();
    if cli.test_pattern {
        a.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            // Pace after source generation, resetting the clock after encoder
            // initialization stalls rather than bursting old synthetic frames.
            format!(
                "testsrc2=size={}x{}:rate={},realtime=limit=0.05",
                s.width, s.height, s.fps
            ),
        ]);
    } else if encoder == Encoder::Amf {
        a.extend([
            "-init_hw_device".into(), format!("d3d11va=cap:{}", cli.adapter),
            "-init_hw_device".into(), "amf=amf@cap".into(),
            "-filter_hw_device".into(), "amf".into(), "-f".into(), "lavfi".into(), "-i".into(),
            format!("vsrc_amf=monitor_index={}:framerate={}:capture_mode=keep_framerate,vpp_amf=w={}:h={}:format=nv12:color_profile=bt709:in_color_range=full:out_color_range=studio:in_primaries=bt709:out_primaries=bt709:in_trc=iec61966-2-1:out_trc=bt709", cli.monitor, s.fps, s.width, s.height),
        ]);
    } else {
        // DDA uses the selected DXGI adapter. Convert BGRA explicitly to limited-range
        // BT.709 NV12 before NVENC so Android TV always receives Main 8-bit 4:2:0.
        // This path uses CPU conversion (not a zero-copy GPU scaling claim).
        // FFmpeg 9's scale_d3d11 currently lacks explicit color-space/range controls.
        a.extend([
            "-init_hw_device".into(), format!("d3d11va=cap:{}", cli.adapter),
            "-filter_hw_device".into(), "cap".into(), "-filter_complex".into(),
            format!("ddagrab=output_idx={}:framerate={}:draw_mouse=1:output_fmt=bgra:dup_frames=1,hwdownload,format=bgra,scale={}:{}:flags=bilinear:in_range=full:out_range=tv:out_color_matrix=bt709,format=nv12", cli.monitor, s.fps, s.width, s.height),
        ]);
    }
    let rate = s.bitrate_mbps * 1_000_000;
    a.extend(["-an".into(), "-c:v".into()]);
    match encoder {
        Encoder::Amf => a.extend([
            "hevc_amf".into(),
            "-usage".into(),
            "ultralowlatency".into(),
            "-latency".into(),
            "1".into(),
            "-quality".into(),
            "balanced".into(),
            "-max_au_size".into(),
            (rate / s.fps * 4).to_string(),
            "-enforce_hrd".into(),
            "1".into(),
            "-async_depth".into(),
            "1".into(),
            "-preanalysis".into(),
            "0".into(),
            "-preencode".into(),
            "0".into(),
            "-header_insertion_mode".into(),
            "gop".into(),
            "-gops_per_idr".into(),
            "1".into(),
            "-bufsize".into(),
            (rate / 10).to_string(),
            "-flags:v".into(),
            // AMF's FFmpeg wrapper otherwise keeps one frame before polling
            // output, even with ultralowlatency usage and async_depth=1.
            // LOW_DELAY removes that software delay; retain repeated headers.
            "-global_header+low_delay".into(),
        ]),
        Encoder::Nvenc => a.extend([
            "hevc_nvenc".into(),
            "-gpu".into(),
            cli.nvenc_gpu.to_string(),
            "-preset".into(),
            "p4".into(),
            "-tune".into(),
            "ull".into(),
            "-rc-lookahead".into(),
            "0".into(),
            "-zerolatency".into(),
            "1".into(),
            "-delay".into(),
            "0".into(),
            "-multipass".into(),
            "disabled".into(),
            "-forced-idr".into(),
            "1".into(),
            "-strict_gop".into(),
            "1".into(),
            // Disabling global headers causes NVENC to repeat VPS/SPS/PPS at IDRs.
            "-flags:v".into(),
            "-global_header".into(),
            "-bufsize".into(),
            (rate / s.fps * 2).to_string(),
        ]),
        Encoder::Auto => unreachable!(),
    }
    a.extend([
        "-profile:v".into(),
        "main".into(),
        "-rc".into(),
        "cbr".into(),
        "-b:v".into(),
        rate.to_string(),
        "-maxrate".into(),
        rate.to_string(),
        "-g".into(),
        "30".into(),
        "-bf".into(),
        "0".into(),
        "-color_range".into(),
        "tv".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-aud".into(),
        "1".into(),
        "-flush_packets".into(),
        "1".into(),
        // A length-delimited local pipe packet releases the AU immediately.
        // Raw HEVC would need the next frame's AUD to identify its end.
        // Use stable NUT v3; disabling syncpoints requires experimental v4.
        "-write_index".into(),
        "0".into(),
        "-f".into(),
        "nut".into(),
        "pipe:1".into(),
    ]);
    Ok(a)
}

/// Probe only after an authenticated session request or an explicit doctor action.
/// Both stdout and stderr are bounded, drained concurrently, and the child is reaped
/// after a timeout. A compiled-in encoder alone is not evidence of a usable driver.
pub fn probe(cli: &Cli, s: &Start) -> Result<Encoder> {
    let result = select_encoder(cli.encoder, |encoder| {
        probe_one(cli, s, encoder, 3, Duration::from_secs(2))
    });
    if let Ok(mut status) = STATUS.lock() {
        *status = match &result {
            Ok(encoder) => EncoderStatus {
                selected: Some(*encoder),
                error: None,
            },
            Err(error) => EncoderStatus {
                selected: None,
                error: Some(format!("{error:#}")),
            },
        };
    }
    result
}

fn select_encoder(
    requested: Encoder,
    mut test: impl FnMut(Encoder) -> Result<()>,
) -> Result<Encoder> {
    let candidates: &[Encoder] = match requested {
        Encoder::Auto => &[Encoder::Nvenc, Encoder::Amf],
        Encoder::Amf => &[Encoder::Amf],
        Encoder::Nvenc => &[Encoder::Nvenc],
    };
    let mut errors = Vec::new();
    for &candidate in candidates {
        match test(candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) => errors.push(format!("{}: {error:#}", candidate.label())),
        }
    }
    bail!(
        "No working HEVC hardware encoder. Check GPU driver, --adapter/--monitor and --nvenc-gpu. {}",
        errors.join(" | ")
    )
}

fn probe_one(
    cli: &Cli,
    s: &Start,
    encoder: Encoder,
    frames: usize,
    timeout: Duration,
) -> Result<()> {
    let a = probe_args(cli, s, encoder, frames)?;
    let result = run_probe(&cli.ffmpeg, a, timeout, 16 * 1024 * 1024, 16 * 1024)?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.errors).trim()
    );
    check_bitstream(&result.output, frames)
}

fn probe_args(cli: &Cli, s: &Start, encoder: Encoder, frames: usize) -> Result<Vec<String>> {
    let mut a = args(cli, s, encoder)?;
    let output_index = a.len() - 3;
    a.splice(
        output_index..output_index,
        ["-frames:v".into(), frames.to_string()],
    );
    Ok(a)
}

struct ProbeOutput {
    output: Vec<u8>,
    errors: Vec<u8>,
    status: std::process::ExitStatus,
    elapsed: Duration,
}

fn run_probe(
    ffmpeg: &Path,
    args: Vec<String>,
    timeout: Duration,
    output_limit: usize,
    error_limit: usize,
) -> Result<ProbeOutput> {
    let start = Instant::now();
    let mut child = command(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Start FFmpeg; run scripts/setup-ffmpeg.ps1 or specify --ffmpeg")?;
    let stdout = child.stdout.take().context("Probe stdout")?;
    let stderr = child.stderr.take().context("Probe stderr")?;
    let output_reader = thread::spawn(move || drain_bounded(stdout, output_limit));
    let error_reader = thread::spawn(move || drain_bounded(stderr, error_limit));
    let deadline = Instant::now() + timeout;
    let wait_result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                break Err(anyhow::anyhow!(
                    "Hardware probe timed out after {} seconds",
                    timeout.as_secs()
                ));
            }
            Err(error) => break Err(error.into()),
        }
    };
    if wait_result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let output = output_reader
        .join()
        .map_err(|_| anyhow::anyhow!("Probe output reader failed"))??;
    let errors = error_reader
        .join()
        .map_err(|_| anyhow::anyhow!("Probe error reader failed"))??;
    Ok(ProbeOutput {
        output,
        errors,
        status: wait_result?,
        elapsed: start.elapsed(),
    })
}

fn drain_bounded(mut reader: impl Read, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Ok(output);
        }
        let keep = n.min(limit.saturating_sub(output.len()));
        output.extend_from_slice(&chunk[..keep]);
    }
}

fn check_bitstream(output: &[u8], expected_frames: usize) -> Result<()> {
    let mut parser = NutAccessUnitParser::new();
    let mut frames = parser.push(output).context("Invalid probe HEVC/NUT")?;
    frames.extend(parser.finish().context("Incomplete probe HEVC/NUT")?);
    ensure!(
        frames.len() == expected_frames && frames.iter().any(|f| f.keyframe),
        "Probe did not produce {expected_frames} HEVC frames with an IDR"
    );
    for frame in &frames {
        for &nal in if frame.keyframe {
            &[32, 33, 34, 35][..]
        } else {
            &[35][..]
        } {
            ensure!(
                frame
                    .data
                    .windows(5)
                    .any(|w| w[..3] == [0, 0, 1] && (w[3] >> 1) & 63 == nal),
                "Probe frame missing repeated HEVC parameter set or access-unit delimiter (NAL {nal})"
            );
        }
    }
    Ok(())
}

pub fn spawn(cli: &Cli, s: &Start) -> Result<Child> {
    let encoder = probe(cli, s)?;
    eprintln!("Selected {} after hardware encode probe", encoder.label());
    command(&cli.ffmpeg)
        .args(args(cli, s, encoder)?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Start FFmpeg; run scripts/setup-ffmpeg.ps1 first or specify --ffmpeg")
}

pub fn command(path: &Path) -> Command {
    let mut c = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS. Capture/encode must
        // yield CPU time to DWM, the foreground game and input processing.
        c.creation_flags(0x08000000 | 0x00004000);
    }
    c
}

pub fn doctor(cli: &Cli) -> Result<()> {
    let status = command(&cli.ffmpeg)
        .arg("-version")
        .status()
        .context("Cannot run FFmpeg")?;
    ensure!(status.success(), "FFmpeg version command failed");
    println!(
        "\nTesting {} hardware capture + encode (2560x1440@60)...",
        cli.encoder.label()
    );
    let s = doctor_profile();
    let _display = crate::display::RefreshGuard::acquire(cli, s.fps)?;
    let selected = probe(cli, &s)?;
    probe_one(cli, &s, selected, 120, Duration::from_secs(10))?;
    println!(
        "{} capture + hardware encoder passed: 120 HEVC frames, parameter sets and AUD verified. TV decoder and end-to-end latency still require device testing.",
        selected.label()
    );
    if selected == Encoder::Nvenc {
        println!(
            "NVENC: Desktop Duplication capture + CPU BT.709/NV12 conversion + NVIDIA hardware HEVC encoding."
        );
    }
    Ok(())
}

fn doctor_profile() -> Start {
    Start {
        message_type: "start".into(),
        token: String::new(),
        udp_port: 47992,
        width: 2560,
        height: 1440,
        fps: 60,
        bitrate_mbps: 30,
        audio: false,
    }
}

fn enable_nvenc_timing(mut args: Vec<String>) -> Result<Vec<String>> {
    let graph_pos = args
        .iter()
        .position(|s| s == "-filter_complex")
        .context("NVENC capture graph")?
        + 1;
    let (source, processing) = args[graph_pos]
        .split_once(",hwdownload,")
        .context("NVENC readback")?;
    ensure!(
        processing.ends_with(",format=nv12"),
        "Unexpected NVENC conversion graph"
    );
    args[graph_pos] = format!(
        "{source},bench@mi_prep_start=action=start,hwdownload,{processing},bench@mi_prep_end=action=stop"
    );
    let level = args
        .iter()
        .position(|s| s == "-loglevel")
        .context("FFmpeg log level")?;
    args[level + 1] = "info".into();
    args.splice(0..0, ["-debug_ts".into(), "-nostats".into()]);
    Ok(args)
}

fn timing_ffmpeg_version(ffmpeg: &Path) -> Result<String> {
    let result = run_probe(
        ffmpeg,
        vec!["-version".into()],
        Duration::from_secs(5),
        4096,
        4096,
    )
    .context("Timing FFmpeg version check")?;
    ensure!(
        result.status.success(),
        "Timing FFmpeg version check failed ({})",
        result.status
    );
    let output = String::from_utf8_lossy(&result.output);
    let version = output
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("ffmpeg version "))
        .and_then(|version| version.split_ascii_whitespace().next())
        .context("FFmpeg version not found")?;
    let base = version.strip_prefix('n').unwrap_or(version);
    ensure!(
        (base == "9.0.2" || base.starts_with("9.0.2-") || base.starts_with("9.0.2+"))
            && version.len() <= 80
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._+".contains(&b)),
        "NVENC timing requires the bundled FFmpeg 9.0.2 binary"
    );
    Ok(version.into())
}

pub fn doctor_nvenc_timing(cli: &Cli) -> Result<()> {
    const FRAMES: usize = 300;
    const WARMUP: usize = 60;
    const OUTPUT_LIMIT: usize = 40 * 1024 * 1024;
    const TRACE_LIMIT: usize = 4 * 1024 * 1024;
    ensure!(
        cli.encoder == Encoder::Nvenc && !cli.test_pattern,
        "Use --encoder nvenc with desktop capture for --nvenc-timing"
    );
    let version = timing_ffmpeg_version(&cli.ffmpeg)?;
    let s = doctor_profile();
    let _display = crate::display::RefreshGuard::acquire(cli, s.fps)?;
    let uninstrumented = probe_args(cli, &s, Encoder::Nvenc, FRAMES)?;
    let preset = uninstrumented
        .windows(2)
        .find(|pair| pair[0] == "-preset")
        .map(|pair| pair[1].clone())
        .context("NVENC preset")?;
    let instrumented = enable_nvenc_timing(uninstrumented.clone())?;
    let run = |args, log_bytes, phase| -> Result<ProbeOutput> {
        let result = run_probe(
            &cli.ffmpeg,
            args,
            Duration::from_secs(15),
            OUTPUT_LIMIT,
            log_bytes,
        )
        .with_context(|| format!("{phase} NVENC timing run"))?;
        ensure!(
            result.status.success(),
            "{phase} NVENC run failed ({}); no timing conclusion for this run",
            result.status
        );
        ensure!(
            result.output.len() < OUTPUT_LIMIT,
            "{phase} NVENC video reached the size limit"
        );
        check_bitstream(&result.output, FRAMES)
            .with_context(|| format!("{phase} NVENC bitstream"))?;
        Ok(result)
    };
    let baseline_elapsed = run(uninstrumented, 16 * 1024, "Baseline")?.elapsed;
    let traced = run(instrumented, TRACE_LIMIT, "Instrumented")?;
    ensure!(
        traced.errors.len() < TRACE_LIMIT,
        "FFmpeg timing log reached its size limit"
    );
    let summaries = crate::timing::summarize(&traced.errors, FRAMES, WARMUP);
    let complete = summaries.mux_rows == FRAMES
        && summaries.prep_rows >= FRAMES
        && summaries.prepare_readback_scale.samples * 100 >= (FRAMES - WARMUP) * 95;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "schema": 1, "ffmpeg_version": version, "adapter": cli.adapter, "monitor": cli.monitor,
        "nvenc_gpu": cli.nvenc_gpu, "nvenc_preset": preset,
        "frames_per_run": FRAMES, "warmup_frames": WARMUP, "width": s.width,
            "height": s.height, "fps": s.fps, "bitrate_mbps": s.bitrate_mbps, "encoder": "nvenc",
            "baseline_run_ms": baseline_elapsed.as_secs_f64() * 1000.0,
            "instrumented_run_ms": traced.elapsed.as_secs_f64() * 1000.0,
            "trace_complete": complete, "trace": summaries
        }))?
    );
    ensure!(
        complete,
        "FFmpeg timing input incomplete or unsupported; do not infer a GPU bottleneck"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn start() -> Start {
        Start {
            message_type: "start".into(),
            token: String::new(),
            udp_port: 47992,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_mbps: 30,
            audio: false,
        }
    }
    fn option<'a>(args: &'a [String], name: &str) -> &'a str {
        &args[args.iter().position(|s| s == name).unwrap() + 1]
    }

    #[test]
    fn auto_falls_back_on_runtime_failure_and_explicit_never_changes_vendor() {
        let mut attempted = Vec::new();
        let result = select_encoder(Encoder::Auto, |e| {
            attempted.push(e);
            if e == Encoder::Nvenc {
                bail!("Driver missing");
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(result, Encoder::Amf);
        assert_eq!(attempted, [Encoder::Nvenc, Encoder::Amf]);
        attempted.clear();
        let result = select_encoder(Encoder::Nvenc, |e| {
            attempted.push(e);
            bail!("Driver missing")
        });
        assert!(result.unwrap_err().to_string().contains("Driver missing"));
        assert_eq!(attempted, [Encoder::Nvenc]);
    }

    #[test]
    fn timing_mode_changes_only_diagnostic_flags_and_tags_existing_nvenc_graph() {
        let cli = Cli::parse_from(["host", "--encoder", "nvenc", "doctor", "--nvenc-timing"]);
        let original = probe_args(&cli, &doctor_profile(), Encoder::Nvenc, 300).unwrap();
        let flagged = enable_nvenc_timing(original.clone()).unwrap();
        assert_eq!(&flagged[..2], ["-debug_ts", "-nostats"]);
        assert_eq!(option(&flagged, "-loglevel"), "info");
        assert_eq!(option(&flagged, "-frames:v"), "300");
        let mut restored = flagged[2..].to_vec();
        let graph_pos = restored
            .iter()
            .position(|s| s == "-filter_complex")
            .unwrap()
            + 1;
        restored[graph_pos] = restored[graph_pos]
            .replace(",bench@mi_prep_start=action=start", "")
            .replace(",bench@mi_prep_end=action=stop", "");
        let log_pos = restored.iter().position(|s| s == "-loglevel").unwrap() + 1;
        restored[log_pos] = "warning".into();
        assert_eq!(restored, original);
    }

    #[test]
    fn nvenc_is_low_buffer_hevc_main_with_tv_color_conversion() {
        let cli = Cli::parse_from([
            "host",
            "--encoder",
            "nvenc",
            "--adapter",
            "2",
            "--nvenc-gpu",
            "1",
            "--monitor",
            "3",
        ]);
        let a = args(&cli, &start(), cli.encoder).unwrap();
        assert_eq!(option(&a, "-init_hw_device"), "d3d11va=cap:2");
        assert_eq!(option(&a, "-gpu"), "1");
        let capture = option(&a, "-filter_complex");
        assert!(capture.contains("ddagrab=output_idx=3:framerate=60"));
        assert!(capture.contains("scale=2560:1440"));
        assert!(capture.contains("out_range=tv:out_color_matrix=bt709,format=nv12"));
        for (key, value) in [
            ("-c:v", "hevc_nvenc"),
            ("-profile:v", "main"),
            ("-tune", "ull"),
            ("-rc", "cbr"),
            ("-bf", "0"),
            ("-rc-lookahead", "0"),
            ("-delay", "0"),
            ("-zerolatency", "1"),
            ("-aud", "1"),
            ("-g", "30"),
            ("-flags:v", "-global_header"),
            ("-bufsize", "1000000"),
            ("-f", "nut"),
            ("-flush_packets", "1"),
            ("-write_index", "0"),
        ] {
            assert_eq!(option(&a, key), value, "{key}");
        }
        assert!(!a.iter().any(|s| s.contains("amf")));
    }

    #[test]
    fn amf_keeps_native_capture_and_vendor_settings() {
        let cli = Cli::parse_from(["host", "--encoder", "amf"]);
        let a = args(&cli, &start(), cli.encoder).unwrap();
        assert_eq!(option(&a, "-c:v"), "hevc_amf");
        assert!(option(&a, "-i").contains("vsrc_amf="));
        assert_eq!(option(&a, "-usage"), "ultralowlatency");
        assert_eq!(option(&a, "-latency"), "1");
        assert_eq!(option(&a, "-header_insertion_mode"), "gop");
        assert_eq!(option(&a, "-preencode"), "0");
        assert_eq!(option(&a, "-flags:v"), "-global_header+low_delay");
        assert_eq!(option(&a, "-f"), "lavfi"); // first -f configures capture
        assert_eq!(&a[a.len() - 3..], ["-f", "nut", "pipe:1"]);
        assert_eq!(option(&a, "-write_index"), "0");
        assert!(!a.iter().any(|s| s.contains("nvenc") || s == "-preset"));
        assert!(args(&cli, &start(), Encoder::Auto).is_err());
        let mut invalid = start();
        invalid.fps = 0;
        assert!(args(&cli, &invalid, Encoder::Amf).is_err());
    }

    #[test]
    fn advertised_encoder_without_video_is_not_usable() {
        assert!(check_bitstream(b"Encoder hevc_nvenc [NVIDIA NVENC]", 3).is_err());
        assert!(check_bitstream(&[], 3).is_err());
        assert!(check_bitstream(&[0, 0, 1, 64, 1, 2, 3], 3).is_err());
    }

    #[test]
    #[ignore = "requires an AMD AMF device; uses only a synthetic source"]
    fn amf_nut_synthetic_probe() {
        let mut cli = Cli::parse_from(["host", "--encoder", "amf", "--test-pattern"]);
        cli.ffmpeg =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/ffmpeg/bin/ffmpeg.exe");
        probe_one(&cli, &start(), Encoder::Amf, 120, Duration::from_secs(10)).unwrap();
    }

    #[test]
    fn probe_output_cap_still_drains_all_input() {
        let mut input = std::io::Cursor::new(vec![42; 50000]);
        assert_eq!(drain_bounded(&mut input, 50).unwrap().len(), 50);
        assert_eq!(input.position(), 50000);
    }
}
