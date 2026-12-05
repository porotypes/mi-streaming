use crate::capture_error::CaptureDiagnostics;
use crate::config::{Cli, Encoder, Start};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    io::{BufRead, Read},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use stream_protocol::{AccessUnit, NutAccessUnitParser};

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

fn nvenc_desktop_filter(cli: &Cli, start: &Start) -> String {
    let (monitor, fps, w, h) = (cli.monitor, start.fps, start.width, start.height);
    let mut graph = format!(
        "ddagrab=output_idx={monitor}:framerate={fps}:draw_mouse=1:output_fmt=bgra:dup_frames=1,hwdownload,format=bgra,scale={w}:{h}:flags=bilinear:in_range=full:out_range=tv:out_color_matrix=bt709"
    );
    if cli.fit_desktop {
        graph.push_str(":force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1");
        // Center to the nearest even origin for 4:2:0. The outgoing raster
        // and encoder configuration stay unchanged, including on 16:9 capture.
        graph.push_str(&format!(
            ",format=nv12,pad={w}:{h}:trunc((ow-iw)/4)*2:trunc((oh-ih)/4)*2:black,format=nv12"
        ));
    } else {
        graph.push_str(",format=nv12");
    }
    graph
}

pub fn args(cli: &Cli, s: &Start, encoder: Encoder) -> Result<Vec<String>> {
    s.validate()?;
    cli.validate_capture_options()?;
    ensure!(
        !cli.fit_desktop || encoder == Encoder::Nvenc,
        "--fit-desktop cannot use an alternate encoder"
    );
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
            "-init_hw_device".into(),
            format!("d3d11va=cap:{}", cli.adapter),
            "-filter_hw_device".into(),
            "cap".into(),
            "-filter_complex".into(),
            nvenc_desktop_filter(cli, s),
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
            cli.nvenc_preset.as_str().into(),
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
            (rate / s.fps * cli.nvenc_vbv_frames).to_string(),
        ]),
        Encoder::Auto => unreachable!(),
    }
    let gop = match (encoder, cli.nvenc_idr_ms) {
        (Encoder::Nvenc, Some(ms)) => (s.fps * ms).div_ceil(1000),
        _ => 30,
    };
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
        gop.to_string(),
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
    let result = probe_encoder(cli, s, &|| false);
    record_probe(result.as_ref().copied());
    result
}

#[derive(Debug)]
pub struct ProbeCancelled;

impl std::fmt::Display for ProbeCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Encoder startup cancelled")
    }
}

impl std::error::Error for ProbeCancelled {}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<()> {
    if cancelled() {
        Err(ProbeCancelled.into())
    } else {
        Ok(())
    }
}

fn probe_encoder(cli: &Cli, s: &Start, cancelled: &dyn Fn() -> bool) -> Result<Encoder> {
    check_cancelled(cancelled)?;
    let result = select_encoder(cli.encoder, |encoder| {
        probe_one_cancelable(cli, s, encoder, 3, Duration::from_secs(2), cancelled)
    })
    .map_err(|error| {
        if error.is::<ProbeCancelled>() {
            return error;
        }
        let hint = if cli.test_pattern {
            "Check FFmpeg, GPU driver and --nvenc-gpu (for NVIDIA)."
        } else {
            "Check GPU driver, --adapter/--monitor and --nvenc-gpu."
        };
        anyhow::anyhow!("No working HEVC hardware encoder. {hint} {error:#}")
    });
    check_cancelled(cancelled)?;
    result
}

fn record_probe(result: std::result::Result<Encoder, &anyhow::Error>) {
    if let Ok(mut status) = STATUS.lock() {
        *status = match result {
            Ok(encoder) => EncoderStatus {
                selected: Some(encoder),
                error: None,
            },
            Err(error) if error.is::<ProbeCancelled>() => return,
            Err(error) => EncoderStatus {
                selected: None,
                error: Some(format!("{error:#}")),
            },
        }
    }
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
            Err(error) if error.is::<ProbeCancelled>() => return Err(error),
            Err(error) => errors.push(format!("{}: {error:#}", candidate.label())),
        }
    }
    bail!("{}", errors.join(" | "));
}

fn probe_one(
    cli: &Cli,
    s: &Start,
    encoder: Encoder,
    frames: usize,
    timeout: Duration,
) -> Result<()> {
    probe_one_cancelable(cli, s, encoder, frames, timeout, &|| false)
}

fn probe_one_cancelable(
    cli: &Cli,
    s: &Start,
    encoder: Encoder,
    frames: usize,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    let a = probe_args(cli, s, encoder, frames)?;
    let result = run_probe_cancelable(
        &cli.ffmpeg,
        a,
        timeout,
        16 * 1024 * 1024,
        16 * 1024,
        cancelled,
    )?;
    check_cancelled(cancelled)?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.errors).trim()
    );
    let valid = check_bitstream(&result.output, frames);
    check_cancelled(cancelled)?;
    valid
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
    run_probe_cancelable(ffmpeg, args, timeout, output_limit, error_limit, &|| false)
}

fn run_probe_cancelable(
    ffmpeg: &Path,
    args: Vec<String>,
    timeout: Duration,
    output_limit: usize,
    error_limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<ProbeOutput> {
    check_cancelled(cancelled)?;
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
    let wait_result = wait_for_probe(&mut child, timeout, cancelled);
    let output = output_reader.join();
    let errors = error_reader.join();
    let status = wait_result?;
    let output = output.map_err(|_| anyhow::anyhow!("Probe output reader failed"))??;
    let errors = errors.map_err(|_| anyhow::anyhow!("Probe error reader failed"))??;
    Ok(ProbeOutput {
        output,
        errors,
        status,
        elapsed: start.elapsed(),
    })
}

fn wait_for_probe(
    child: &mut Child,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    let wait_result = loop {
        if let Err(error) = check_cancelled(cancelled) {
            break Err(error);
        }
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
        stop_and_reap(child);
    }
    wait_result
}

fn stop_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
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
                contains_nal(frame, nal),
                "Probe frame missing repeated HEVC parameter set or access-unit delimiter (NAL {nal})"
            );
        }
    }
    Ok(())
}

fn contains_nal(frame: &AccessUnit, nal: u8) -> bool {
    frame
        .data
        .windows(5)
        .any(|w| w[..3] == [0, 0, 1] && (w[3] >> 1) & 63 == nal)
}

pub struct VideoInput {
    pub stdout: ChildStdout,
    pub parser: NutAccessUnitParser,
    pub pending: std::vec::IntoIter<AccessUnit>,
}

pub struct RunningEncoder {
    child: Child,
    log_thread: Option<thread::JoinHandle<()>>,
    pub stderr_tail: Arc<Mutex<String>>,
    pub diagnostics: Arc<Mutex<CaptureDiagnostics>>,
    watches_ddagrab: bool,
}

impl Drop for RunningEncoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.log_thread.take() {
            let _ = reader.join();
        }
    }
}

impl RunningEncoder {
    pub fn give_stderr_time_to_finish(&mut self) {
        if !self.watches_ddagrab {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(80);
        while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn launch(cli: &Cli, s: &Start, encoder: Encoder) -> Result<(Self, VideoInput)> {
        let child = command(&cli.ffmpeg)
            .args(args(cli, s, encoder)?)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Start FFmpeg; run scripts/setup-ffmpeg.ps1 first or specify --ffmpeg")?;
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let mut running = Self {
            child,
            log_thread: None,
            stderr_tail,
            diagnostics: Arc::new(Mutex::new(CaptureDiagnostics::new(
                encoder,
                cli.test_pattern,
            ))),
            watches_ddagrab: encoder == Encoder::Nvenc && !cli.test_pattern,
        };
        let stdout = running.child.stdout.take().context("FFmpeg stdout")?;
        let stderr = running.child.stderr.take().context("FFmpeg stderr")?;
        let tail = running.stderr_tail.clone();
        let diagnostics = running.diagnostics.clone();
        running.log_thread = Some(thread::spawn(move || {
            // Limit a diagnostic line even if FFmpeg never sends a newline.
            let mut reader = std::io::BufReader::new(stderr);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.by_ref().take(512).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let message = String::from_utf8_lossy(&line);
                        let message = message.trim_end();
                        if let Ok(mut diagnostic) = diagnostics.lock() {
                            diagnostic.observe(message);
                        }
                        eprintln!("FFmpeg: {message}");
                        if let Ok(mut t) = tail.lock() {
                            *t = message.to_owned();
                        }
                    }
                }
            }
        }));
        Ok((
            running,
            VideoInput {
                stdout,
                parser: NutAccessUnitParser::new(),
                pending: Vec::new().into_iter(),
            },
        ))
    }
}

pub fn spawn(
    cli: &Cli,
    s: &Start,
    cancelled: &dyn Fn() -> bool,
) -> Result<(RunningEncoder, VideoInput)> {
    let result = probe_encoder(cli, s, cancelled);
    check_cancelled(cancelled)?;
    record_probe(result.as_ref().copied());
    let encoder = result?;
    let running = RunningEncoder::launch(cli, s, encoder);
    check_cancelled(cancelled)?;
    eprintln!("Selected {} after hardware encode probe", encoder.label());
    running
}

fn read_ready(mut input: VideoInput) -> Result<VideoInput> {
    // At most one read beyond the first AU. Carry the parser's partial next
    // packet and every complete AU in that read rather than lose references.
    let mut remaining: usize = 8 * 1024 * 1024;
    let mut buffer = [0; 64 * 1024];
    while remaining > 0 {
        let limit = remaining.min(buffer.len());
        let n = input
            .stdout
            .read(&mut buffer[..limit])
            .context("Read startup HEVC")?;
        ensure!(n != 0, "Encoder exited before the first decodable picture");
        remaining -= n;
        let batch = input
            .parser
            .push(&buffer[..n])
            .context("Invalid startup HEVC/NUT")?;
        if let Some(first) = batch.first() {
            ensure!(
                first.keyframe
                    && [32, 33, 34, 35]
                        .into_iter()
                        .all(|nal| contains_nal(first, nal)),
                "First HEVC picture lacks random access, VPS/SPS/PPS, or AUD"
            );
            input.pending = batch.into_iter();
            return Ok(input);
        }
    }
    bail!("First decodable picture exceeded the startup byte budget")
}

fn prepare_live(
    cli: &Cli,
    s: &Start,
    encoder: Encoder,
    cancelled: &impl Fn() -> bool,
) -> Result<(RunningEncoder, VideoInput)> {
    check_cancelled(cancelled)?;
    let (mut running, input) = RunningEncoder::launch(cli, s, encoder)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let _ = tx.send(read_ready(input));
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let result = loop {
        if cancelled() {
            break Err(ProbeCancelled.into());
        }
        if Instant::now() >= deadline {
            break Err(anyhow::anyhow!(
                "Timed out waiting for the first decodable picture"
            ));
        }
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(result) => break result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(anyhow::anyhow!("Startup reader failed"));
            }
        }
    };
    let result = result.and_then(|ready| {
        check_cancelled(cancelled)?;
        ensure!(
            running.child.try_wait()?.is_none(),
            "Encoder exited during startup"
        );
        Ok(ready)
    });
    match result {
        Ok(ready) => {
            let _ = reader.join();
            Ok((running, ready))
        }
        Err(error) => {
            let stderr_tail = running.stderr_tail.clone();
            drop(running); // kill/reap first, waking the bounded stdout reader
            let _ = reader.join();
            let tail = stderr_tail.lock().unwrap();
            if tail.is_empty() {
                Err(error)
            } else {
                Err(error.context(tail.clone()))
            }
        }
    }
}

pub fn spawn_reusing_probe(
    cli: &Cli,
    s: &Start,
    cancelled: impl Fn() -> bool,
) -> Result<(RunningEncoder, VideoInput)> {
    let mut live = None;
    let result = select_encoder(cli.encoder, |encoder| {
        live = Some(prepare_live(cli, s, encoder, &cancelled)?);
        Ok(())
    });
    check_cancelled(&cancelled)?;
    record_probe(result.as_ref().copied());
    let encoder = result?;
    eprintln!(
        "Selected {} after validating the live encoder's first picture",
        encoder.label()
    );
    live.context("Missing prepared encoder")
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

fn check_ffmpeg_version(path: &Path, timeout: Duration) -> Result<()> {
    let mut child = command(path)
        .arg("-version")
        .stdin(Stdio::null())
        .spawn()
        .context("Cannot start FFmpeg version check")?;
    wait_for_version(&mut child, timeout)
}

fn wait_for_version(child: &mut Child, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let wait_result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                break Err(anyhow::anyhow!(
                    "FFmpeg version check timed out after {timeout:?}"
                ));
            }
            Err(error) => break Err(error).context("Wait for FFmpeg version check"),
        }
    };
    if wait_result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = wait_result?;
    ensure!(status.success(), "FFmpeg version check failed ({status})");
    Ok(())
}

pub fn doctor(cli: &Cli) -> Result<()> {
    check_ffmpeg_version(&cli.ffmpeg, Duration::from_secs(5))?;
    let source = if cli.test_pattern {
        "synthetic FFmpeg input (no desktop capture)"
    } else {
        "desktop capture"
    };
    println!(
        "\nTesting {} hardware HEVC encode with {source} (2560x1440@60)...",
        cli.encoder.label()
    );
    if cli.test_pattern {
        println!("Capture adapter/output and display refresh recovery are not used.");
    }
    let s = doctor_profile();
    let _display = if cli.test_pattern {
        None
    } else {
        Some(crate::display::RefreshGuard::acquire(cli, s.fps).context("Prepare capture display")?)
    };
    let selected = probe(cli, &s).context("Initial hardware encode check")?;
    probe_one(cli, &s, selected, 120, Duration::from_secs(10))
        .context("120-frame HEVC verification")?;
    println!(
        "{} passed with {source}: 120 HEVC frames, parameter sets and AUD verified. This does not measure Wi-Fi, TV playback or end-to-end latency.",
        selected.label()
    );
    if !cli.test_pattern && selected == Encoder::Nvenc {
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

    #[cfg(unix)]
    #[test]
    fn doctor_version_distinguishes_success_failure_and_timeout() {
        for code in [0, 19] {
            let mut child = Command::new("sh")
                .args(["-c", &format!("exit {code}")])
                .spawn()
                .unwrap();
            let result = wait_for_version(&mut child, Duration::from_secs(3));
            if code == 0 {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().to_string().contains("exit status: 19"));
            }
        }

        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let start = Instant::now();
        let error = wait_for_version(&mut child, Duration::from_millis(50)).unwrap_err();
        assert!(error.to_string().contains("version check timed out"));
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(
            child.try_wait().unwrap().is_some(),
            "timed-out child must be reaped"
        );
    }

    #[test]
    fn desktop_fit_is_explicit_nvenc_only_and_does_not_change_other_args() {
        for vendor in ["auto", "amf"] {
            let invalid = Cli::parse_from(["host", "--fit-desktop", "--encoder", vendor]);
            assert!(invalid.validate_capture_options().is_err());
        }
        assert!(Cli::try_parse_from(["host", "--fit-desktop", "--test-pattern"]).is_err());
        let ordinary = Cli::parse_from(["host", "--encoder", "nvenc"]);
        let fit = Cli::parse_from(["host", "--encoder", "nvenc", "--fit-desktop"]);
        for (w, h) in [(1280, 720), (1920, 1080), (2560, 1440)] {
            let s = Start {
                width: w,
                height: h,
                ..start()
            };
            let base = args(&ordinary, &s, Encoder::Nvenc).unwrap();
            let mut fitted = args(&fit, &s, Encoder::Nvenc).unwrap();
            let graph = fitted.iter().position(|x| x == "-filter_complex").unwrap() + 1;
            let expected = format!(
                "ddagrab=output_idx=0:framerate=60:draw_mouse=1:output_fmt=bgra:dup_frames=1,hwdownload,format=bgra,scale={w}:{h}:flags=bilinear:in_range=full:out_range=tv:out_color_matrix=bt709"
            );
            assert_eq!(base[graph], format!("{expected},format=nv12"));
            assert_eq!(
                fitted[graph],
                format!(
                    "{expected}:force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1,format=nv12,pad={w}:{h}:trunc((ow-iw)/4)*2:trunc((oh-ih)/4)*2:black,format=nv12"
                )
            );
            fitted[graph] = base[graph].clone();
            assert_eq!(base, fitted);
        }
        assert!(args(&fit, &start(), Encoder::Amf).is_err());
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
    fn synthetic_doctor_uses_selected_nvenc_gpu_without_a_capture_device() {
        let cli = Cli::parse_from([
            "host",
            "--encoder",
            "nvenc",
            "--nvenc-gpu",
            "1",
            "--adapter",
            "43",
            "--monitor",
            "29",
            "--test-pattern",
            "doctor",
        ]);
        let a = args(&cli, &start(), cli.encoder).unwrap();
        assert_eq!(option(&a, "-c:v"), "hevc_nvenc");
        assert_eq!(option(&a, "-gpu"), "1");
        assert!(option(&a, "-i").starts_with("testsrc2=size=2560x1440:rate=60,"));
        assert!(!a.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-init_hw_device" | "-filter_hw_device" | "-filter_complex"
            ) || arg.contains("ddagrab")
                || arg.contains("vsrc_amf")
        }));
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
    fn nvenc_speed_and_recovery_controls_leave_amf_unchanged() {
        let cli = Cli::parse_from(["host", "--nvenc-preset", "p1", "--nvenc-idr-ms", "250"]);
        let mut config = start();
        let nvenc = args(&cli, &config, Encoder::Nvenc).unwrap();
        assert_eq!(option(&nvenc, "-preset"), "p1");
        assert_eq!(option(&nvenc, "-g"), "15");
        config.fps = 30;
        let nvenc = args(&cli, &config, Encoder::Nvenc).unwrap();
        assert_eq!(option(&nvenc, "-g"), "8");
        let amf = args(&cli, &config, Encoder::Amf).unwrap();
        assert_eq!(option(&amf, "-g"), "30");
        assert!(!amf.iter().any(|arg| arg == "-preset"));
    }

    #[test]
    fn nvenc_one_frame_vbv_is_opt_in_and_leaves_amf_unchanged() {
        let cli = Cli::parse_from(["host", "--nvenc-vbv-frames", "1"]);
        let nvenc = args(&cli, &start(), Encoder::Nvenc).unwrap();
        assert_eq!(option(&nvenc, "-bufsize"), "500000");
        assert_eq!(option(&nvenc, "-b:v"), "30000000");
        let amf = args(&cli, &start(), Encoder::Amf).unwrap();
        assert_eq!(option(&amf, "-bufsize"), "3000000");
        assert!(Cli::try_parse_from(["host", "--nvenc-vbv-frames", "0"]).is_err());
        assert!(Cli::try_parse_from(["host", "--nvenc-vbv-frames", "3"]).is_err());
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
