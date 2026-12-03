//! Default Windows render-endpoint WASAPI loopback capture.
//!
//! Shared-mode Windows conversion supplies interleaved PCM s16le at 48 kHz,
//! stereo, independently of the endpoint's mix rate and channel layout. The
//! callback receives complete 5 ms packets; at most one partial packet is held.

use std::sync::{Arc, atomic::AtomicBool};
use std::thread::JoinHandle;
use std::time::Instant;
#[cfg(any(windows, test))]
use std::{sync::atomic::Ordering, time::Duration};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
pub const PACKET_FRAMES: usize = 240;
pub const PACKET_BYTES: usize = PACKET_FRAMES * CHANNELS as usize * 2;

/// Starts capture on its own COM-initialized thread and waits for initialization.
///
/// Set `stop` to true and join the returned thread during session teardown. A
/// normal stop returns `Ok(())`; an unrecoverable endpoint or callback failure
/// returns `Err`. `on_packet` must return promptly (UDP send is suitable). Capture does
/// not keep a growing audio queue when the network is slower than the source.
pub fn spawn_loopback<F>(
    stop: Arc<AtomicBool>,
    stream_start: Instant,
    on_packet: F,
) -> Result<JoinHandle<Result<(), String>>, String>
where
    F: FnMut(u64, &[u8]) -> Result<(), String> + Send + 'static,
{
    #[cfg(windows)]
    {
        win::spawn(stop, stream_start, on_packet)
    }
    #[cfg(not(windows))]
    {
        let _ = (stop, stream_start, on_packet);
        Err("System audio loopback capture requires Windows".into())
    }
}

/// Packetizes PCM without allocation or an unbounded producer queue.
#[cfg(any(windows, test))]
struct PcmPacketizer {
    partial: [u8; PACKET_BYTES],
    used: usize,
    next_pts_us: Option<u64>,
}

#[cfg(any(windows, test))]
impl PcmPacketizer {
    fn new() -> Self {
        Self {
            partial: [0; PACKET_BYTES],
            used: 0,
            next_pts_us: None,
        }
    }

    fn push<F>(
        &mut self,
        mut pcm: &[u8],
        first_sample_pts_us: u64,
        discontinuity: bool,
        emit: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(u64, &[u8]) -> Result<(), String>,
    {
        if !pcm.len().is_multiple_of(CHANNELS as usize * 2) {
            return Err("WASAPI returned a partial PCM sample frame".into());
        }
        // Loopback may stop delivering packets when the endpoint is silent.
        // Resume on the current time line instead of replaying stale partial PCM.
        let stale = self
            .next_pts_us
            .is_some_and(|pts| first_sample_pts_us > pts.saturating_add(100_000));
        if discontinuity || stale {
            self.used = 0;
            self.next_pts_us = None;
        }
        if pcm.is_empty() {
            return Ok(());
        }
        if self.next_pts_us.is_none() {
            self.next_pts_us = Some(first_sample_pts_us);
        }
        while !pcm.is_empty() {
            let take = pcm.len().min(PACKET_BYTES - self.used);
            self.partial[self.used..self.used + take].copy_from_slice(&pcm[..take]);
            self.used += take;
            pcm = &pcm[take..];
            if self.used == PACKET_BYTES {
                let pts = self.next_pts_us.unwrap();
                emit(pts, &self.partial)?;
                self.used = 0;
                self.next_pts_us = Some(pts.saturating_add(5_000));
            }
        }
        Ok(())
    }
}

#[cfg(any(windows, test))]
const REOPEN_DELAYS: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
];
#[cfg(any(windows, test))]
const STABLE_ENDPOINT: Duration = Duration::from_secs(2);

#[cfg(any(windows, test))]
struct AttemptFailure<E> {
    error: E,
    // None means the endpoint never reached Start, not that it was silent.
    active_for: Option<Duration>,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum FailureKind {
    Invalidated,
    MissingDefault,
    Fatal,
}

#[cfg(any(windows, test))]
fn recover_endpoint<E: std::fmt::Display>(
    stop: &AtomicBool,
    mut run_endpoint: impl FnMut() -> Result<(), AttemptFailure<E>>,
    classify: impl Fn(&E) -> FailureKind,
    mut wait: impl FnMut(Duration),
) -> Result<(), E> {
    let mut retries = 0;
    while !stop.load(Ordering::Acquire) {
        // When this returns an error, the old endpoint's RAII state is gone.
        let Err(failure) = run_endpoint() else {
            return Ok(());
        };
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let kind = classify(&failure.error);
        let recoverable = match failure.active_for {
            Some(active_for) => {
                // Brief opens followed by more invalidations share one budget.
                if active_for >= STABLE_ENDPOINT {
                    retries = 0;
                }
                kind == FailureKind::Invalidated
            }
            None => {
                retries > 0
                    && matches!(kind, FailureKind::Invalidated | FailureKind::MissingDefault)
            }
        };
        let Some(&delay) = REOPEN_DELAYS.get(retries).filter(|_| recoverable) else {
            return Err(failure.error);
        };
        retries += 1;
        eprintln!(
            "System audio: retrying default playback endpoint ({retries}/{}): {}",
            REOPEN_DELAYS.len(),
            failure.error
        );
        wait(delay);
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn wait_to_reopen(stop: &AtomicBool, delay: Duration) {
    let end = Instant::now() + delay;
    while !stop.load(Ordering::Acquire) {
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

#[cfg(any(windows, test))]
fn monotonic_audio<F>(mut emit: F) -> impl FnMut(u64, &[u8]) -> Result<(), String>
where
    F: FnMut(u64, &[u8]) -> Result<(), String>,
{
    let mut earliest = 0;
    move |pts, data| {
        // A newly opened endpoint may have accumulated samples whose estimated
        // timestamps precede the previous packet. Never move the session clock back.
        let pts = pts.max(earliest);
        emit(pts, data)?;
        earliest = pts.saturating_add(5_000);
        Ok(())
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use anyhow::Context;
    use std::sync::mpsc;
    use std::thread;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_NOT_FOUND, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
        IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
        WaitForSingleObject,
    };
    use windows::core::{PCWSTR, w};

    struct ComApartment;
    impl Drop for ComApartment {
        fn drop(&mut self) {
            // All COM objects on this dedicated thread have already been dropped.
            unsafe { CoUninitialize() };
        }
    }

    struct Event(HANDLE);
    impl Drop for Event {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    struct RunningClient(IAudioClient);
    impl Drop for RunningClient {
        fn drop(&mut self) {
            unsafe {
                let _ = self.0.Stop();
            }
        }
    }

    /// Register just this event-driven audio thread with MMCSS. Do not raise the
    /// whole host process (or change the user's global scheduling policy).
    struct AudioScheduling(HANDLE);
    impl AudioScheduling {
        fn register() -> Option<Self> {
            let mut task_index = 0;
            unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task_index) }
                .ok()
                .map(Self)
        }
    }
    impl Drop for AudioScheduling {
        fn drop(&mut self) {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(self.0);
            }
        }
    }

    fn context<T>(result: windows::core::Result<T>, operation: &str) -> anyhow::Result<T> {
        result.with_context(|| format!("WASAPI {operation}"))
    }

    fn classify(error: &anyhow::Error) -> FailureKind {
        match error
            .downcast_ref::<windows::core::Error>()
            .map(|error| error.code())
        {
            Some(code) if code == AUDCLNT_E_DEVICE_INVALIDATED => FailureKind::Invalidated,
            Some(code) if code == ERROR_NOT_FOUND.to_hresult() => FailureKind::MissingDefault,
            _ => FailureKind::Fatal,
        }
    }

    #[cfg(test)]
    #[test]
    fn attached_context_does_not_erase_hresult() {
        let invalidated = context::<()>(
            Err(windows::core::Error::from_hresult(
                AUDCLNT_E_DEVICE_INVALIDATED,
            )),
            "read packet size",
        )
        .unwrap_err();
        assert!(classify(&invalidated) == FailureKind::Invalidated);
        let not_found = context::<()>(
            Err(windows::core::Error::from_hresult(
                ERROR_NOT_FOUND.to_hresult(),
            )),
            "open default speaker endpoint",
        )
        .unwrap_err();
        assert!(classify(&not_found) == FailureKind::MissingDefault);
        let callback = anyhow::Error::msg("AUDCLNT_E_DEVICE_INVALIDATED");
        assert!(classify(&callback) == FailureKind::Fatal);
    }

    pub fn spawn<F>(
        stop: Arc<AtomicBool>,
        stream_start: Instant,
        on_packet: F,
    ) -> Result<JoinHandle<Result<(), String>>, String>
    where
        F: FnMut(u64, &[u8]) -> Result<(), String> + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread_stop = stop.clone();
        let handle = thread::Builder::new()
            .name("wasapi-loopback".into())
            .spawn(move || {
                let mut ready = Some(ready_tx);
                let result = capture(&thread_stop, stream_start, on_packet, &mut ready)
                    .map_err(|error| format!("{error:#}"));
                if let (Err(error), Some(sender)) = (&result, ready.take()) {
                    let _ = sender.send(Err(error.clone()));
                }
                result
            })
            .map_err(|err| format!("Start audio capture thread: {err}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(handle),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            Err(error) => {
                stop.store(true, Ordering::Release);
                Err(format!("Audio capture did not initialize: {error}"))
            }
        }
    }

    fn capture<F>(
        stop: &AtomicBool,
        stream_start: Instant,
        on_packet: F,
        ready: &mut Option<mpsc::SyncSender<Result<(), String>>>,
    ) -> anyhow::Result<()>
    where
        F: FnMut(u64, &[u8]) -> Result<(), String>,
    {
        context(
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() },
            "initialize COM",
        )?;
        let _apartment = ComApartment;
        let mut emit = monotonic_audio(on_packet);
        recover_endpoint(
            stop,
            || {
                let mut started_at = None;
                capture_endpoint(stop, stream_start, &mut emit, ready, &mut started_at).map_err(
                    |error| AttemptFailure {
                        error,
                        active_for: started_at.map(|instant: Instant| instant.elapsed()),
                    },
                )
            },
            classify,
            |delay| wait_to_reopen(stop, delay),
        )
    }

    fn capture_endpoint<F>(
        stop: &AtomicBool,
        stream_start: Instant,
        on_packet: &mut F,
        ready: &mut Option<mpsc::SyncSender<Result<(), String>>>,
        started_at: &mut Option<Instant>,
    ) -> anyhow::Result<()>
    where
        F: FnMut(u64, &[u8]) -> Result<(), String>,
    {
        let enumerator: IMMDeviceEnumerator = context(
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) },
            "create device enumerator",
        )?;
        let device = context(
            unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) },
            "open default speaker endpoint",
        )?;
        let client: IAudioClient = context(
            unsafe { device.Activate(CLSCTX_ALL, None) },
            "activate audio client",
        )?;
        let format = WAVEFORMATEX {
            wFormatTag: 1, // WAVE_FORMAT_PCM
            nChannels: CHANNELS,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(CHANNELS) * 2,
            nBlockAlign: CHANNELS * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        context(
            unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    // Shared event-driven capture uses the engine's minimum
                    // buffer. This does not change the engine's event period.
                    0,
                    0,
                    &format,
                    None,
                )
            },
            "initialize shared PCM16 48 kHz stereo loopback",
        )?;
        let event = Event(context(
            unsafe { CreateEventW(None, false, false, PCWSTR::null()) },
            "create event",
        )?);
        context(unsafe { client.SetEventHandle(event.0) }, "set event")?;
        let capture: IAudioCaptureClient =
            context(unsafe { client.GetService() }, "get capture client")?;
        // MMCSS may be disabled; capture still works with normal scheduling.
        let _scheduling = AudioScheduling::register();
        context(unsafe { client.Start() }, "start capture")?;
        let _running = RunningClient(client.clone());
        *started_at = Some(Instant::now());
        if let Some(sender) = ready.take() {
            sender
                .send(Ok(()))
                .map_err(|_| anyhow::anyhow!("Audio startup caller disconnected"))?;
        }
        let mut packetizer = PcmPacketizer::new();
        let mut pcm = Vec::with_capacity(48_000 * 4 / 10);
        while !stop.load(Ordering::Acquire) {
            let wait = unsafe { WaitForSingleObject(event.0, 20) };
            if wait != WAIT_OBJECT_0 && wait != WAIT_TIMEOUT {
                anyhow::bail!(
                    "WASAPI event wait failed: {:?}",
                    windows::core::Error::from_thread()
                );
            }
            // Timeouts while no application is playing are normal. Checking the
            // capture queue after a timeout also tolerates a missed event.
            while !stop.load(Ordering::Acquire)
                && context(unsafe { capture.GetNextPacketSize() }, "read packet size")? != 0
            {
                let mut ptr = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                context(
                    unsafe { capture.GetBuffer(&mut ptr, &mut frames, &mut flags, None, None) },
                    "acquire capture buffer",
                )?;
                if frames == 0 {
                    break;
                }
                // No callback or fallible work is performed while WASAPI owns
                // the acquired buffer. Always release it, including bad input.
                let invalid = frames > SAMPLE_RATE
                    || (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && ptr.is_null());
                if invalid {
                    let _ = unsafe { capture.ReleaseBuffer(frames) };
                    anyhow::bail!("WASAPI returned an invalid capture buffer");
                }
                let bytes = frames as usize * CHANNELS as usize * 2;
                pcm.resize(bytes, 0);
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    pcm.fill(0);
                } else {
                    // GetBuffer guarantees these bytes until ReleaseBuffer.
                    pcm.copy_from_slice(unsafe { std::slice::from_raw_parts(ptr, bytes) });
                }
                context(
                    unsafe { capture.ReleaseBuffer(frames) },
                    "release capture buffer",
                )?;
                let duration_us = u64::from(frames) * 1_000_000 / u64::from(SAMPLE_RATE);
                let pts_us = (stream_start.elapsed().as_micros().min(u64::MAX as u128) as u64)
                    .saturating_sub(duration_us);
                packetizer
                    .push(
                        &pcm,
                        pts_us,
                        flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0,
                        on_packet,
                    )
                    .map_err(anyhow::Error::msg)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_combines_engine_buffers_into_exact_five_ms_packets() {
        let mut packetizer = PcmPacketizer::new();
        let source: Vec<u8> = (0..PACKET_BYTES * 3).map(|i| (i % 251) as u8).collect();
        let mut packets = Vec::new();
        let mut emit = |pts, bytes: &[u8]| {
            packets.push((pts, bytes.to_vec()));
            Ok(())
        };
        packetizer
            .push(&source[..400], 20_000, false, &mut emit)
            .unwrap();
        packetizer
            .push(&source[400..], 22_083, false, &mut emit)
            .unwrap();
        assert_eq!(
            packets.iter().map(|p| p.0).collect::<Vec<_>>(),
            [20_000, 25_000, 30_000]
        );
        assert_eq!(
            packets.into_iter().flat_map(|p| p.1).collect::<Vec<_>>(),
            source
        );
        assert_eq!(packetizer.used, 0);
    }

    #[test]
    fn discontinuity_discards_partial_audio_and_reanchors_timestamp() {
        let mut packetizer = PcmPacketizer::new();
        let mut packets = Vec::new();
        let mut emit = |pts, bytes: &[u8]| {
            packets.push((pts, bytes.to_vec()));
            Ok(())
        };
        packetizer.push(&[11; 400], 0, false, &mut emit).unwrap();
        packetizer
            .push(&[22; PACKET_BYTES], 80_000, true, &mut emit)
            .unwrap();
        assert_eq!(packets, vec![(80_000, vec![22; PACKET_BYTES])]);
    }

    #[test]
    fn long_silence_discards_partial_audio() {
        let mut packetizer = PcmPacketizer::new();
        let mut packets = Vec::new();
        let mut emit = |pts, bytes: &[u8]| {
            packets.push((pts, bytes.to_vec()));
            Ok(())
        };
        packetizer.push(&[11; 400], 0, false, &mut emit).unwrap();
        packetizer
            .push(&[0; PACKET_BYTES], 1_000_000, false, &mut emit)
            .unwrap();
        assert_eq!(packets, vec![(1_000_000, vec![0; PACKET_BYTES])]);
    }

    #[test]
    fn rejects_truncated_samples_and_propagates_network_error() {
        let mut packetizer = PcmPacketizer::new();
        assert!(
            packetizer
                .push(&[1; 3], 0, false, &mut |_, _| Ok(()))
                .is_err()
        );
        let error = packetizer.push(&[0; PACKET_BYTES], 0, false, &mut |_, _| {
            Err("network closed".into())
        });
        assert_eq!(error.unwrap_err(), "network closed");
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum MockFailure {
        Invalidated,
        NotFound,
        SendFailed,
    }

    impl std::fmt::Display for MockFailure {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(formatter, "{self:?}")
        }
    }

    fn mock_classify(error: &MockFailure) -> FailureKind {
        match error {
            MockFailure::Invalidated => FailureKind::Invalidated,
            MockFailure::NotFound => FailureKind::MissingDefault,
            MockFailure::SendFailed => FailureKind::Fatal,
        }
    }

    fn failed(
        error: MockFailure,
        uptime_ms: Option<u64>,
    ) -> Result<(), AttemptFailure<MockFailure>> {
        Err(AttemptFailure {
            error,
            active_for: uptime_ms.map(Duration::from_millis),
        })
    }

    #[test]
    fn reopen_uses_one_budget_until_replacement_is_stable() {
        use MockFailure::*;
        let stop = AtomicBool::new(false);
        let mut delays = Vec::new();
        let mut results = [
            failed(Invalidated, Some(4000)),
            failed(NotFound, None),
            failed(Invalidated, Some(5)),
            failed(Invalidated, Some(4000)),
            failed(NotFound, None),
            failed(NotFound, None),
            failed(NotFound, None),
        ]
        .into_iter();
        let outcome = recover_endpoint(
            &stop,
            || results.next().unwrap(),
            mock_classify,
            |delay| delays.push(delay),
        );
        assert_eq!(outcome, Err(NotFound));
        assert_eq!(delays, REOPEN_DELAYS.repeat(2));
        assert!(results.next().is_none());
    }

    #[test]
    fn startup_and_packet_send_failures_are_not_retried() {
        use MockFailure::*;
        let stop = AtomicBool::new(false);
        for (error, uptime_ms) in [
            (Invalidated, None),
            (NotFound, None),
            (SendFailed, Some(5000)),
        ] {
            let outcome = recover_endpoint(
                &stop,
                || failed(error, uptime_ms),
                mock_classify,
                |_| panic!("unexpected recovery"),
            );
            assert_eq!(outcome, Err(error));
        }
        let mut results =
            [failed(Invalidated, Some(5000)), failed(SendFailed, Some(5))].into_iter();
        let mut delays = Vec::new();
        let outcome = recover_endpoint(
            &stop,
            || results.next().unwrap(),
            mock_classify,
            |delay| delays.push(delay),
        );
        assert_eq!(outcome, Err(SendFailed));
        assert_eq!(delays, [REOPEN_DELAYS[0]]);
    }

    #[test]
    fn canceling_a_retry_does_not_reopen_or_wait_out_the_full_delay() {
        use MockFailure::*;
        let stop = AtomicBool::new(false);
        let mut attempts = 0;
        let result = recover_endpoint(
            &stop,
            || {
                attempts += 1;
                failed(Invalidated, Some(200))
            },
            mock_classify,
            |_| stop.store(true, Ordering::Release),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(attempts, 1);
        let began = Instant::now();
        wait_to_reopen(&stop, Duration::from_secs(10));
        assert!(began.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn reopened_endpoint_discards_partial_pcm_and_preserves_send_clock() {
        use MockFailure::*;
        let stop = AtomicBool::new(false);
        let mut packets = Vec::new();
        let mut opens = 0;
        // Track drop before opening any replacement, like the WASAPI capture scope.
        struct Endpoint<'a>(&'a std::cell::Cell<usize>);
        impl Drop for Endpoint<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let releases = std::cell::Cell::new(0);
        {
            let mut emit = monotonic_audio(|pts, data: &[u8]| {
                packets.push((pts, data.to_vec()));
                Ok(())
            });
            recover_endpoint(
                &stop,
                || {
                    assert_eq!(opens, releases.get());
                    opens += 1;
                    let _endpoint = Endpoint(&releases);
                    let mut p = PcmPacketizer::new();
                    if opens == 1 {
                        p.push(&[11; PACKET_BYTES + 400], 10_000, false, &mut emit)
                            .unwrap();
                        failed(Invalidated, Some(10))
                    } else {
                        // Replacement might initially estimate a timestamp behind the old device.
                        p.push(&[22; PACKET_BYTES], 8_000, false, &mut emit)
                            .unwrap();
                        Ok(())
                    }
                },
                mock_classify,
                |_| {},
            )
            .unwrap();
        }
        assert_eq!(opens, 2);
        assert_eq!(releases.get(), 2);
        assert_eq!(
            packets,
            [
                (10_000, vec![11; PACKET_BYTES]),
                (15_000, vec![22; PACKET_BYTES])
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires an active Windows output endpoint; captures system audio for five seconds"]
    fn loopback_smoke_five_seconds() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Duration;
        let stop = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicU64::new(0));
        let nonzero = Arc::new(AtomicU64::new(0));
        let callback_count = count.clone();
        let callback_nonzero = nonzero.clone();
        let handle = spawn_loopback(stop.clone(), Instant::now(), move |_, bytes| {
            if bytes.len() != PACKET_BYTES {
                return Err(format!("Invalid audio packet size: {}", bytes.len()));
            }
            callback_count.fetch_add(1, Ordering::Relaxed);
            if bytes.iter().any(|byte| *byte != 0) {
                callback_nonzero.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        })
        .expect("initialize loopback");
        std::thread::sleep(Duration::from_secs(5));
        stop.store(true, Ordering::Release);
        handle
            .join()
            .expect("audio thread panicked")
            .expect("capture failed");
        eprintln!(
            "WASAPI 5 s smoke: {} valid 960-byte packets ({} non-silent); silence may yield no packets",
            count.load(Ordering::Relaxed),
            nonzero.load(Ordering::Relaxed),
        );
    }
}
