//! Default Windows render-endpoint WASAPI loopback capture.
//!
//! Shared-mode Windows conversion supplies interleaved PCM s16le at 48 kHz,
//! stereo, independently of the endpoint's mix rate and channel layout. The
//! callback receives complete 5 ms packets; at most one partial packet is held.

use std::sync::{Arc, atomic::AtomicBool};
use std::thread::JoinHandle;
use std::time::Instant;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
pub const PACKET_FRAMES: usize = 240;
pub const PACKET_BYTES: usize = PACKET_FRAMES * CHANNELS as usize * 2;

/// Starts capture on its own COM-initialized thread and waits for initialization.
///
/// Set `stop` to true and join the returned thread during session teardown. A
/// normal stop returns `Ok(())`; endpoint removal and callback failures return
/// `Err`. `on_packet` must return promptly (UDP send is suitable). Capture does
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

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::{atomic::Ordering, mpsc};
    use std::thread;
    use std::time::Duration;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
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

    fn context<T>(result: windows::core::Result<T>, operation: &str) -> Result<T, String> {
        result.map_err(|err| format!("WASAPI {operation}: {err}"))
    }

    pub fn spawn<F>(
        stop: Arc<AtomicBool>,
        stream_start: Instant,
        mut on_packet: F,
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
                let result = capture(&thread_stop, stream_start, &mut on_packet, &mut ready);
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
        on_packet: &mut F,
        ready: &mut Option<mpsc::SyncSender<Result<(), String>>>,
    ) -> Result<(), String>
    where
        F: FnMut(u64, &[u8]) -> Result<(), String>,
    {
        context(
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() },
            "initialize COM",
        )?;
        let _apartment = ComApartment;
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
        if let Some(sender) = ready.take() {
            sender
                .send(Ok(()))
                .map_err(|_| "Audio startup caller disconnected".to_string())?;
        }
        let mut packetizer = PcmPacketizer::new();
        let mut pcm = Vec::with_capacity(48_000 * 4 / 10);
        while !stop.load(Ordering::Acquire) {
            let wait = unsafe { WaitForSingleObject(event.0, 20) };
            if wait != WAIT_OBJECT_0 && wait != WAIT_TIMEOUT {
                return Err(format!(
                    "WASAPI event wait failed: {:?}",
                    windows::core::Error::from_thread()
                ));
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
                    return Err("WASAPI returned an invalid capture buffer".into());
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
                packetizer.push(
                    &pcm,
                    pts_us,
                    flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0,
                    on_packet,
                )?;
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
