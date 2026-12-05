mod audio;
mod audio_send;
mod capture_error;
mod config;
mod display;
mod encoder;
mod media_socket;
mod power;
mod session_slot;
#[path = "../../common/state_dir.rs"]
mod state_dir;
mod timing;
mod ui;
mod video_queue;

use anyhow::{Context, Result, bail};
use clap::Parser;
use config::{Cli, Commands, Start};
use serde_json::{Value, json};
use session_slot::SessionSlot;
use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use stream_protocol::{BurstFec, Frame, Kind, write_packets, write_packets_with_burst_fec};

fn random_u64() -> Result<u64> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("OS randomness: {e}"))?;
    Ok(u64::from_le_bytes(b))
}

fn pairing_token(cli: &Cli) -> Result<String> {
    if let Some(t) = &cli.token {
        anyhow::ensure!((16..=128).contains(&t.len()), "Token must be 16..128 bytes");
        return Ok(t.clone());
    }
    let p = state_dir::current()?.join("token");
    if p.exists() {
        let t = fs::read_to_string(&p)?;
        anyhow::ensure!(t.trim().len() >= 16, "Invalid saved token");
        return Ok(t.trim().into());
    }
    let t = format!("{:016x}{:016x}", random_u64()?, random_u64()?);
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(p, &t)?;
    Ok(t)
}

fn main() -> Result<()> {
    // The desktop binds the kill-on-close job before allowing any service work.
    if let Some(gate) = std::env::var_os("MI_STREAM_DESKTOP_GATE") {
        let gate = std::path::PathBuf::from(gate);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !gate.exists() {
            anyhow::ensure!(Instant::now() < deadline, "Desktop startup cancelled");
            thread::sleep(Duration::from_millis(25));
        }
    }
    let cli = Arc::new(Cli::parse());
    cli.validate_capture_options()?;
    // Reject an invalid override even for doctor or a caller-supplied token.
    state_dir::current()?;
    // The encoder-only control must not read or apply another run's display
    // recovery journal. Normal startup and desktop doctor still recover it.
    if cli.test_pattern && matches!(cli.command, Some(Commands::Doctor { .. })) {
        return encoder::doctor(&cli);
    }
    if let Err(error) = display::recover() {
        eprintln!("Display recovery still pending: {error:#}");
    }
    if let Some(Commands::Doctor { nvenc_timing }) = &cli.command {
        return if *nvenc_timing {
            encoder::doctor_nvenc_timing(&cli)
        } else {
            encoder::doctor(&cli)
        };
    }
    anyhow::ensure!(
        cli.ffmpeg.exists(),
        "FFmpeg missing: {}. Run scripts/setup-ffmpeg.ps1",
        cli.ffmpeg.display()
    );
    let token = Arc::new(pairing_token(&cli)?);
    let shutdown = Arc::new(AtomicBool::new(false));
    let signal = shutdown.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))?;
    let listener = TcpListener::bind((cli.bind, cli.port)).context("Bind control TCP port")?;
    listener.set_nonblocking(true)?;
    println!(
        "Mi Streaming 0.1 | TCP {}:{} | HEVC Main SDR | Ctrl+C to stop",
        cli.bind, cli.port
    );
    println!("Pairing token: {}", token);
    println!(
        "TV: enter PC LAN IPv4 + this token. Desktop/audio captured only during a paired session."
    );
    let active = Arc::new(SessionSlot::default());
    let _panel = if cli.command.is_none() {
        Some(ui::spawn(
            &cli,
            token.clone(),
            active.clone(),
            shutdown.clone(),
        )?)
    } else {
        None
    };
    let pending = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::new();
    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if pending.load(Ordering::Relaxed) >= 8 {
                    drop(stream);
                    continue;
                }
                pending.fetch_add(1, Ordering::Relaxed);
                let (cli, token, active, shutdown, pending) = (
                    cli.clone(),
                    token.clone(),
                    active.clone(),
                    shutdown.clone(),
                    pending.clone(),
                );
                workers.push(thread::spawn(move || {
                    let _worker = CountGuard(pending);
                    if let Err(e) = client(stream, peer, &cli, &token, active, shutdown) {
                        eprintln!("Session {peer}: {e:#}");
                    }
                }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25))
            }
            Err(e) => return Err(e.into()),
        }
        let mut i = 0;
        while i < workers.len() {
            if workers[i].is_finished() {
                let _ = workers.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
    }
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}
struct CountGuard(Arc<AtomicUsize>);
impl Drop for CountGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
struct Lines {
    stream: TcpStream,
    buffer: Vec<u8>,
}
enum Input {
    Line(Value),
    Tick,
    Closed,
}
impl Lines {
    fn new(stream: TcpStream) -> Result<Self> {
        // Accepted sockets can inherit the listener's nonblocking mode on Windows.
        // Restore blocking reads before applying SO_RCVTIMEO; otherwise an idle
        // control connection returns WouldBlock continuously and burns a CPU core.
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_millis(200)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
        })
    }
    fn read(&mut self) -> Result<Input> {
        loop {
            if let Some(i) = self.buffer.iter().position(|b| *b == b'\n') {
                if i > 4096 {
                    bail!("Control message too large");
                }
                let line: Vec<u8> = self.buffer.drain(..=i).collect();
                return Ok(Input::Line(serde_json::from_slice(&line)?));
            }
            anyhow::ensure!(self.buffer.len() <= 4096, "Control message too large");
            let mut b = [0u8; 512];
            match self.stream.read(&mut b) {
                Ok(0) => return Ok(Input::Closed),
                Ok(n) => {
                    self.buffer.extend_from_slice(&b[..n]);
                    anyhow::ensure!(self.buffer.len() <= 4608, "Control message too large");
                    if !self.buffer.contains(&b'\n') {
                        anyhow::ensure!(self.buffer.len() <= 4096, "Control message too large");
                        return Ok(Input::Tick);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(Input::Tick);
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    fn send(&mut self, v: Value) -> Result<()> {
        serde_json::to_writer(&mut self.stream, &v)?;
        self.stream.write_all(b"\n")?;
        Ok(())
    }
    fn error(&mut self, message: impl std::fmt::Display) {
        let _ = self.send(json!({"type":"error","message":message.to_string()}));
    }

    fn final_error(&mut self, message: impl std::fmt::Display) {
        // Write the complete terminal record before the TCP half-close. A
        // heartbeat may already be in flight; closing with unread input can
        // reset TCP before the peer consumes the reason.
        let mut payload = json!({"type":"error","message":message.to_string()})
            .to_string()
            .into_bytes();
        payload.push(b'\n');
        if self.stream.write_all(&payload).is_err()
            || self.stream.shutdown(Shutdown::Write).is_err()
        {
            return;
        }
        let until = Instant::now() + Duration::from_millis(40);
        let mut discard = [0u8; 512];
        while Instant::now() < until {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() || self.stream.set_read_timeout(Some(remaining)).is_err() {
                break;
            }
            match self.stream.read(&mut discard) {
                Ok(1..) => {}
                _ => break,
            }
        }
    }
}

fn client(
    stream: TcpStream,
    peer: SocketAddr,
    cli: &Cli,
    token: &str,
    active: Arc<SessionSlot>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    let mut lines = Lines::new(stream)?;
    let until = Instant::now() + Duration::from_secs(5);
    let value = loop {
        if Instant::now() > until || shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        match lines.read()? {
            Input::Line(v) => break v,
            Input::Closed => return Ok(()),
            Input::Tick => {}
        }
    };
    let start: Start = match serde_json::from_value(value) {
        Ok(s) => s,
        Err(_) => {
            lines.error("Invalid start request");
            return Ok(());
        }
    };
    if !config::token_matches(token, &start.token) {
        lines.error("Pairing token incorrect");
        return Ok(());
    }
    if let Err(e) = start.validate() {
        lines.error(e);
        return Ok(());
    }
    if cli.pace_mbps * 10 < start.bitrate_mbps * 11 + 20 {
        lines.error(
            "Requested bitrate exceeds UDP pacing budget; lower bitrate or raise --pace-mbps",
        );
        return Ok(());
    }
    let Some(session) = active.claim() else {
        lines.error("PC is already streaming to another TV");
        return Ok(());
    };
    let result = run_session(&mut lines, peer, cli, &start, shutdown, session.stop_flag());
    if let Err(e) = &result {
        lines.final_error(format!("{e:#}"));
    } else {
        let _ = lines.stream.shutdown(Shutdown::Both);
    }
    result
}

#[derive(PartialEq, Eq)]
enum SessionEnd {
    Normal,
    VideoWorkersEnded,
}

fn run_session(
    lines: &mut Lines,
    peer: SocketAddr,
    cli: &Cli,
    s: &Start,
    shutdown: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let cancelled = || shutdown.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed);
    if cancelled() {
        return Ok(());
    }
    let session_id = random_u64()?;
    let local = lines
        .stream
        .local_addr()
        .context("Read the PC control connection address")?;
    let udp = media_socket::connect(local, peer, s.udp_port)?;
    udp.set_write_timeout(Some(Duration::from_millis(20)))?;
    socket2::SockRef::from(&udp).set_send_buffer_size(256 * 1024)?;
    let udp = Arc::new(udp);
    let mut isolated_audio = if s.audio && cli.test_isolated_audio {
        Some(
            audio_send::IsolatedAudio::open(udp.local_addr()?, udp.peer_addr()?)
                .context("Configure experimental audio UDP socket")?,
        )
    } else {
        None
    };
    let audio_network_failed = Arc::new(AtomicBool::new(false));
    let audio_local_busy_drops = Arc::new(AtomicU64::new(0));
    let _display = display::RefreshGuard::acquire(cli, s.fps)?;
    let experimental = cli.reuse_encoder_on_start && !s.audio;
    let attempt = if experimental {
        encoder::spawn_reusing_probe(cli, s, &cancelled)
    } else {
        encoder::spawn(cli, s, &cancelled)
    };
    let (mut capture, mut input) = match attempt {
        Err(error) if error.is::<encoder::ProbeCancelled>() => return Ok(()),
        result => result?,
    };
    if cancelled() {
        return Ok(());
    }
    let started = json!({"type":"started","session_id":format!("{session_id:016x}"),"width":s.width,"height":s.height,"fps":s.fps,"bitrate_mbps":s.bitrate_mbps,"audio":s.audio,"audio_rate":48000,"audio_channels":2});
    if experimental {
        // Publish the session before allowing any prepared video onto UDP.
        lines.send(started.clone())?;
    }
    // Give the validated IDR directly to the pacer, so work scheduled on the
    // pipe reader cannot evict this picture before the sender claims it.
    let first = input.pending.next();
    let diagnostics = capture.diagnostics.clone();
    let epoch = Instant::now();
    let audio_handle = if s.audio {
        let socket = udp.clone();
        let network_failed = audio_network_failed.clone();
        let busy_drops = audio_local_busy_drops.clone();
        let mut id = 0u32;
        Some(
            audio::spawn_loopback(stop.clone(), epoch, move |pts, data| {
                let f = Frame {
                    kind: Kind::Audio,
                    session_id,
                    frame_id: id,
                    pts_us: pts,
                    keyframe: false,
                    data: data.to_vec(),
                };
                id = id.wrapping_add(1);
                write_packets(&f, false, |packet| {
                    let Some(isolated) = isolated_audio.as_mut() else {
                        return socket.send(packet).map(|_| ());
                    };
                    match isolated.send(packet) {
                        Ok(audio_send::Outcome::Sent) => Ok(()),
                        Ok(audio_send::Outcome::DroppedLocalBusy) => {
                            // Consumed this packet's sequence and timestamp; never retry.
                            busy_drops.fetch_add(1, Ordering::Relaxed);
                            Ok(())
                        }
                        Err(error) => {
                            network_failed.store(true, Ordering::Release);
                            Err(error)
                        }
                    }
                })
                .map_err(|e| e.to_string())
            })
            .map_err(|e| anyhow::anyhow!("System audio: {e}"))?,
        )
    } else {
        None
    };
    let last_frame = Arc::new(AtomicU64::new(0));
    let frames = Arc::new(AtomicU64::new(0));
    let encoded = Arc::new(AtomicU64::new(u64::from(first.is_some())));
    let max_send_us = Arc::new(AtomicU64::new(0));
    let preemptions = Arc::new(AtomicU64::new(0));
    let preemptions_out = preemptions.clone();
    let encoded_out = encoded.clone();
    let send_peak = max_send_us.clone();
    let bytes = Arc::new(AtomicU64::new(0));
    let queue = Arc::new(video_queue::VideoQueue::default());
    let capture_done = Arc::new(AtomicBool::new(false));
    let reader_done = capture_done.clone();
    let (alive, stop_video, capture_queue) = (last_frame.clone(), stop.clone(), queue.clone());
    // Drain FFmpeg continuously. UDP pacing must never retain a capture surface
    // by blocking the small OS stdout pipe behind a large keyframe.
    let video = thread::spawn(move || -> Result<()> {
        let result = (|| {
            let mut b = [0u8; 64 * 1024];
            let mut id = u32::from(experimental);
            let mut enqueue = |au: stream_protocol::AccessUnit| {
                capture_queue.push(Frame {
                    kind: Kind::Video,
                    session_id,
                    frame_id: id,
                    pts_us: epoch.elapsed().as_micros() as u64,
                    keyframe: au.keyframe,
                    data: au.data,
                });
                id = id.wrapping_add(1);
                encoded_out.fetch_add(1, Ordering::Relaxed);
                alive.store(epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
            };
            for au in input.pending {
                enqueue(au);
            }
            while !stop_video.load(Ordering::Relaxed) {
                let n = input.stdout.read(&mut b).context("Read encoded HEVC")?;
                if n == 0 {
                    bail!("Encoder exited");
                }
                for au in input.parser.push(&b[..n]).context("HEVC parser")? {
                    enqueue(au);
                }
            }
            Ok(())
        })();
        reader_done.store(true, Ordering::Release);
        capture_queue.close();
        result
    });
    let (frames_out, bytes_out, stop_send, send_queue, socket) = (
        frames.clone(),
        bytes.clone(),
        stop.clone(),
        queue.clone(),
        udp.clone(),
    );
    let pace = cli.pace_mbps;
    let burst_fec = if cli.video_burst_fec {
        BurstFec::Video
    } else if cli.keyframe_burst_fec {
        BurstFec::Keyframes
    } else {
        BurstFec::Off
    };
    let fresh_keyframe = cli.fresh_keyframe;
    let sender = thread::spawn(move || -> Result<()> {
        let mut pacer = Pacer::new(pace);
        let mut first = first.map(|au| Frame {
            kind: Kind::Video,
            session_id,
            frame_id: 0,
            pts_us: 0,
            keyframe: au.keyframe,
            data: au.data,
        });
        let mut next_keyframe = None;
        while let Some(f) = first
            .take()
            .or_else(|| next_keyframe.take())
            .or_else(|| send_queue.pop())
        {
            if stop_send.load(Ordering::Relaxed) {
                break;
            }
            let mut cancelled = false;
            let send_started = Instant::now();
            let outcome = write_packets_with_burst_fec(&f, true, burst_fec, |packet| {
                if stop_send.load(Ordering::Relaxed) {
                    cancelled = true;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "Session stopped",
                    ));
                }
                pacer.wait(packet.len());
                if fresh_keyframe && !(experimental && f.frame_id == 0) {
                    next_keyframe =
                        send_queue.claim_preempting_keyframe(send_started, Instant::now(), packet);
                    if next_keyframe.is_some() {
                        return Err(std::io::ErrorKind::Interrupted.into());
                    }
                }
                socket.send(packet).map(|_| ())
            });
            if cancelled {
                break;
            }
            if next_keyframe.is_some() {
                preemptions_out.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            outcome?;
            send_peak.fetch_max(send_started.elapsed().as_micros() as u64, Ordering::Relaxed);
            frames_out.fetch_add(1, Ordering::Relaxed);
            bytes_out.fetch_add(f.data.len() as u64, Ordering::Relaxed);
        }
        Ok(())
    });
    // Kept through teardown; never held by the idle listener or diagnostic commands.
    let mut session_power =
        power::SessionPower::new(cli.keep_awake_during_stream, cli.test_pattern);
    // From this point all exit paths converge on teardown, including TCP write errors.
    let result = (|| -> Result<SessionEnd> {
        if cancelled() {
            return Ok(SessionEnd::Normal);
        }
        if !experimental {
            lines.send(started)?;
        }
        println!(
            "Streaming to {peer}: {}x{}@{} {} Mbps audio={}",
            s.width, s.height, s.fps, s.bitrate_mbps, s.audio
        );
        let mut last_ping = Instant::now();
        let mut last_log = Instant::now();
        let mut previous = (0, 0, 0);
        loop {
            if shutdown.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                break;
            }
            match lines.read()? {
                Input::Closed => break,
                Input::Tick => {}
                Input::Line(v) => match v.get("type").and_then(Value::as_str) {
                    Some("ping") => {
                        last_ping = Instant::now();
                        lines.send(json!({"type":"pong"}))?;
                    }
                    Some("stop") => break,
                    _ => bail!("Unknown control message"),
                },
            }
            // Check Stop/closed control first. A sender finishing on queue
            // closure is not itself evidence of a network error.
            if cancelled() {
                break;
            }
            if capture_done.load(Ordering::Acquire) || video.is_finished() || sender.is_finished() {
                return Ok(SessionEnd::VideoWorkersEnded);
            }
            if audio_handle.as_ref().is_some_and(|a| a.is_finished()) {
                if audio_network_failed.load(Ordering::Acquire) {
                    bail!(
                        "Experimental audio network sender stopped; check the connection or disable --test-isolated-audio"
                    );
                }
                bail!("System audio capture stopped; check the default playback device");
            }
            if last_ping.elapsed() > Duration::from_secs(10) {
                bail!("TV heartbeat timed out");
            }
            if epoch.elapsed().as_millis() as u64 > last_frame.load(Ordering::Relaxed) + 8000 {
                bail!("Encoder produced no video for 8 seconds");
            }
            session_power.on_video_progress(frames.load(Ordering::Relaxed));
            if last_log.elapsed() > Duration::from_secs(2) {
                let f = frames.load(Ordering::Relaxed);
                let b = bytes.load(Ordering::Relaxed);
                let e = encoded.load(Ordering::Relaxed);
                let peak_ms = max_send_us.swap(0, Ordering::Relaxed) as f64 / 1000.0;
                let sec = last_log.elapsed().as_secs_f64();
                println!(
                    "send {:.1} fps | {:.1} Mbps encoded | {} congestion drops | encoder {:.1} fps | send frame max {:.1} ms | {} superseded in flight",
                    (f - previous.0) as f64 / sec,
                    (b - previous.1) as f64 * 8.0 / sec / 1e6,
                    queue.dropped(),
                    (e - previous.2) as f64 / sec,
                    peak_ms,
                    preemptions.load(Ordering::Relaxed)
                );
                previous = (f, b, e);
                last_log = Instant::now();
            }
        }
        Ok(SessionEnd::Normal)
    })();
    let unexpected_capture_end =
        matches!(result, Ok(SessionEnd::VideoWorkersEnded)) && capture_done.load(Ordering::Acquire);
    stop.store(true, Ordering::Relaxed);
    queue.close();
    if unexpected_capture_end {
        capture.give_stderr_time_to_finish();
    }
    drop(capture); // unblock encoder pipe before joining reader
    let capture_cause = diagnostics.lock().ok().and_then(|d| d.cause());
    let video_result = video
        .join()
        .map_err(|_| anyhow::anyhow!("Video worker panicked"))?;
    let sender_result = sender
        .join()
        .map_err(|_| anyhow::anyhow!("Video sender panicked"))?;
    if let Some(a) = audio_handle {
        match a.join() {
            Ok(Err(e)) => eprintln!("Audio stopped: {e}"),
            Err(_) => eprintln!("Audio worker panicked"),
            _ => {}
        }
    }
    if s.audio && cli.test_isolated_audio {
        eprintln!(
            "Experimental audio: {} isolated local UDP busy drops",
            audio_local_busy_drops.load(Ordering::Relaxed)
        );
    }
    println!("Session {peer} ended");
    if let Err(e) = &sender_result {
        eprintln!("Sender ended: {e:#}");
    }
    if let Err(e) = &video_result
        && !shutdown.load(Ordering::Relaxed)
    {
        eprintln!("Video ended: {e:#}");
    }
    if matches!(result?, SessionEnd::VideoWorkersEnded) && !shutdown.load(Ordering::Relaxed) {
        if sender_result.is_err() {
            bail!("Video network sender stopped");
        }
        if let Some(cause) = capture_cause {
            bail!("{}", cause.message());
        }
        bail!("Video pipeline stopped; check the PC log");
    }
    Ok(())
}

struct Pacer {
    deadline: Instant,
    bytes_per_second: f64,
}
impl Pacer {
    fn new(mbps: u32) -> Self {
        Self {
            deadline: Instant::now(),
            bytes_per_second: mbps as f64 * 125_000.0,
        }
    }
    fn wait(&mut self, bytes: usize) {
        let delay = self.reserve(bytes, Instant::now());
        if !delay.is_zero() {
            thread::sleep(delay);
        }
    }

    fn reserve(&mut self, bytes: usize, now: Instant) -> Duration {
        // Retain at most 1 ms of credit after a late scheduler wakeup. Resetting
        // to `now` on every oversleep used to charge that lateness again for
        // every packet burst, stretching large IDRs and building a frame queue.
        // The credit is bounded: an idle connection cannot burst an entire IDR.
        self.deadline = self.deadline.max(now - Duration::from_millis(1));
        let delay = self.deadline.saturating_duration_since(now);
        self.deadline += Duration::from_secs_f64(bytes as f64 / self.bytes_per_second);
        delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_error_survives_unread_control_heartbeats() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let (server, _) = listener.accept().unwrap();
        peer.write_all(b"{\"type\":\"ping\"}\n{\"type\":\"ping\"}\n")
            .unwrap();
        let reporter = thread::spawn(move || {
            Lines::new(server).unwrap().final_error("fixed diagnostic");
        });
        let mut message = String::new();
        peer.read_to_string(&mut message).unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        reporter.join().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(message.trim()).unwrap(),
            json!({"type": "error", "message": "fixed diagnostic"})
        );
    }

    #[test]
    fn pacing_preserves_small_oversleep_credit() {
        let mut p = Pacer::new(80);
        let start = p.deadline;
        assert_eq!(p.reserve(10_000, start), Duration::ZERO);
        // Waking 0.5 ms late must not move the entire transmission schedule.
        assert_eq!(
            p.reserve(10_000, start + Duration::from_micros(1500)),
            Duration::ZERO
        );
        assert_eq!(p.deadline.duration_since(start), Duration::from_millis(2));
        assert_eq!(
            p.reserve(1200, start + Duration::from_micros(1500)),
            Duration::from_micros(500)
        );
    }

    #[test]
    fn pacing_caps_credit_after_long_idle() {
        let mut p = Pacer::new(80);
        let now = p.deadline + Duration::from_secs(10);
        for _ in 0..10 {
            assert_eq!(p.reserve(1000, now), Duration::ZERO);
        }
        assert_eq!(p.reserve(1000, now), Duration::ZERO);
        assert_eq!(p.reserve(1000, now), Duration::from_micros(100));
    }
    #[test]
    fn idle_control_from_nonblocking_listener_waits_for_read_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let _tx = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let rx = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "loopback accept timed out");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("loopback accept failed: {error}"),
            }
        };
        // Linux may not inherit O_NONBLOCK on accept. Exercise the Windows
        // inherited-socket condition on every test platform as well.
        rx.set_nonblocking(true).unwrap();
        let mut lines = Lines::new(rx).unwrap();
        let started = Instant::now();
        assert!(matches!(lines.read().unwrap(), Input::Tick));
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(100) && elapsed <= Duration::from_secs(2),
            "idle read should wait for its 200 ms timeout, elapsed {elapsed:?}"
        );
    }

    #[test]
    fn control_handles_fragmentation_and_message_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut tx = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (rx, _) = listener.accept().unwrap();
        let mut lines = Lines::new(rx).unwrap();
        tx.write_all(b"{\"type\":").unwrap();
        assert!(matches!(lines.read().unwrap(), Input::Tick));
        tx.write_all(b"\"ping\"}\n").unwrap();
        assert!(matches!(lines.read().unwrap(), Input::Line(_)));
        tx.write_all(&vec![b'x'; 4100]).unwrap();
        let mut rejected = false;
        for _ in 0..10 {
            if lines.read().is_err() {
                rejected = true;
                break;
            }
        }
        assert!(rejected);
    }
}
