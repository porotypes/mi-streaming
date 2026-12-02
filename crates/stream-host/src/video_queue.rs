//! Keep network pacing away from the capture pipe. A blocked pipe can hold a
//! duplicated desktop surface inside FFmpeg and stall desktop presentation.
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};
use stream_protocol::Frame;

const PREEMPT_AFTER: Duration = Duration::from_nanos(16_666_667);
const PREEMPT_MIN_DATA_PACKETS: u16 = 8;

// A startup IDR can take 40-50 ms on the 80 Mbps wire budget. Allow the
// following three frames to survive that burst; two caused a half-second GOP
// recovery on real hardware. The age cap is still half the previous budget.
const CAPACITY: usize = 3;
const MAX_AGE: Duration = Duration::from_millis(50);

#[derive(Default)]
struct State {
    frames: VecDeque<(Instant, Frame)>,
    waiting_for_keyframe: bool,
    closed: bool,
    dropped: u64,
}

#[derive(Default)]
pub struct VideoQueue {
    state: Mutex<State>,
    ready: Condvar,
}

impl VideoQueue {
    // Never waits for the network. After losing any reference frame, only an
    // IDR may restart the queue; sending arbitrary newest P frames is invalid.
    pub fn push(&self, frame: Frame) {
        self.push_at(frame, Instant::now());
    }

    fn push_at(&self, frame: Frame, now: Instant) {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return;
        }
        let stale = state
            .frames
            .front()
            .is_some_and(|(time, _)| now.duration_since(*time) > MAX_AGE);
        // A fresh IDR is independent of everything waiting in the queue. Send
        // it immediately instead of transmitting an obsolete reference chain.
        if state.frames.len() == CAPACITY || stale || (frame.keyframe && !state.frames.is_empty()) {
            state.dropped += state.frames.len() as u64;
            state.frames.clear();
            state.waiting_for_keyframe = true;
        }
        if state.waiting_for_keyframe && !frame.keyframe {
            state.dropped += 1;
            return;
        }
        state.waiting_for_keyframe = false;
        state.frames.push_back((now, frame));
        self.ready.notify_one();
    }

    pub fn pop(&self) -> Option<Frame> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(frame) = Self::take_ready(&mut state, Instant::now()) {
                return Some(frame);
            }
            if state.closed {
                return None;
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    /// Claim (not just observe) a fresh independent keyframe. This way later queue
    /// overflow cannot remove the replacement before the sender switches to it.
    pub fn claim_preempting_keyframe(
        &self,
        begun: Instant,
        now: Instant,
        packet: &[u8],
    ) -> Option<Frame> {
        if now.duration_since(begun) < PREEMPT_AFTER {
            return None;
        }
        // The production packetizer puts data index/count here. Finish near-complete
        // access units and parity to avoid sacrificing frames for tiny airtime savings.
        let index = u16::from_be_bytes([packet[20], packet[21]]);
        let count = u16::from_be_bytes([packet[22], packet[23]]);
        if count.saturating_sub(index) < PREEMPT_MIN_DATA_PACKETS {
            return None;
        }
        let mut state = self.state.lock().unwrap();
        if state.closed
            || !state.frames.front().is_some_and(|(at, f)| {
                f.keyframe && now >= *at && now.duration_since(*at) <= MAX_AGE
            })
        {
            return None;
        }
        state.frames.pop_front().map(|(_, f)| f)
    }

    fn take_ready(state: &mut State, now: Instant) -> Option<Frame> {
        let (time, frame) = state.frames.pop_front()?;
        if now.duration_since(time) <= MAX_AGE {
            return Some(frame);
        }
        state.dropped += 1 + state.frames.len() as u64;
        state.frames.clear();
        state.waiting_for_keyframe = true;
        None
    }

    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.frames.clear();
        self.ready.notify_all();
    }

    pub fn dropped(&self) -> u64 {
        self.state.lock().unwrap().dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stream_protocol::Kind;
    fn frame(id: u32, keyframe: bool) -> Frame {
        Frame {
            kind: Kind::Video,
            session_id: 1,
            frame_id: id,
            pts_us: 0,
            keyframe,
            data: vec![0],
        }
    }
    /// Fake clock, real queue lifetime/overflow rules, frame packetizer and Pacer.
    /// An 80 Mbps configured ceiling is independent of the modeled UDP drain.
    /// All emitted packets are "delivered"; no codec, radio or TV is simulated.
    struct Arrival {
        at: Duration,
        bytes: usize,
        key: bool,
    }
    struct Replay {
        sent: Vec<(u32, Duration)>,
        dropped: u64,
        first_idr_send: Duration,
        peak_send: Duration,
        peak_queue_wait: Duration,
        superseded: Vec<u32>,
        wire_bytes: usize,
    }
    fn replay_sender(
        trace: &[Arrival],
        drain_mbps: u32,
        isolated_stall: (u32, u64),
        mode: stream_protocol::BurstFec,
        fresh_keyframe: bool,
    ) -> Replay {
        let start = Instant::now();
        let q = VideoQueue::default();
        let mut p = crate::Pacer::new(80);
        p.deadline = start;
        let at = |id: usize| start + trace[id].at;
        let mut produced = 0;
        let mut now = start;
        let mut push_due = |now: Instant| {
            while produced < trace.len() && at(produced) <= now {
                let sample = &trace[produced];
                let mut f = frame(produced as u32, sample.key);
                f.data.resize(sample.bytes, 42);
                q.push_at(f, at(produced));
                produced += 1;
            }
            (produced < trace.len()).then(|| at(produced))
        };
        let mut result = Replay {
            sent: Vec::new(),
            dropped: 0,
            first_idr_send: Duration::ZERO,
            peak_send: Duration::ZERO,
            peak_queue_wait: Duration::ZERO,
            superseded: Vec::new(),
            wire_bytes: 0,
        };
        let mut next_keyframe = None;
        loop {
            let next = push_due(now);
            let pending = next_keyframe.take().or_else(|| {
                // Do not use the condvar; the fake clock supplies the next arrival event.
                let mut state = q.state.lock().unwrap();
                VideoQueue::take_ready(&mut state, now)
            });
            let Some(f) = pending else {
                if let Some(next) = next {
                    now = next;
                    continue;
                }
                break;
            };
            let mut packet_n = 0;
            let begun = now;
            let outcome = stream_protocol::write_packets_with_burst_fec(&f, true, mode, |packet| {
                now += p.reserve(packet.len(), now);
                push_due(now);
                if fresh_keyframe {
                    next_keyframe = q.claim_preempting_keyframe(begun, now, packet);
                    if next_keyframe.is_some() {
                        return Err(std::io::ErrorKind::Interrupted.into());
                    }
                }
                if f.frame_id == isolated_stall.0 && packet_n == 80 {
                    now += Duration::from_millis(isolated_stall.1);
                }
                // Model send() blocking until the link can drain this datagram.
                // This is not a claim about the actual Windows UDP buffer.
                now += Duration::from_secs_f64(
                    packet.len() as f64 / (f64::from(drain_mbps) * 125_000.0),
                );
                packet_n += 1;
                result.wire_bytes += packet.len();
                push_due(now);
                Ok(())
            });
            if next_keyframe.is_some() {
                result.superseded.push(f.frame_id);
                continue;
            }
            outcome.unwrap();
            let send = now - begun;
            if f.frame_id == 0 && f.keyframe {
                result.first_idr_send = send;
            }
            result.peak_send = result.peak_send.max(send);
            result.peak_queue_wait = result.peak_queue_wait.max(begun - at(f.frame_id as usize));
            result.sent.push((f.frame_id, now - start));
        }
        result.dropped = q.dropped();
        result
    }

    // Executed by measure-encoder-age.py after it writes timestamps and exact
    // access-unit sizes from the captured NUT stream. Dummy payload contents
    // are sufficient because packet bytes, parity count and pacing use lengths.
    #[test]
    #[ignore = "requires MI_STREAM_SENDER_TRACE pointing to a captured AU trace"]
    fn replay_recorded_sender_trace() {
        let file = std::env::var_os("MI_STREAM_SENDER_TRACE").expect("MI_STREAM_SENDER_TRACE");
        let input = std::fs::read_to_string(file).expect("read access-unit trace");
        let mut trace = Vec::<Arrival>::new();
        for line in input.lines() {
            let [time, bytes, key]: [&str; 3] = line
                .split(',')
                .collect::<Vec<_>>()
                .try_into()
                .expect("trace row: time_us,bytes,key");
            let at = Duration::from_micros(time.parse().expect("time_us integer"));
            let bytes: usize = bytes.parse().expect("byte count integer");
            assert!((1..=stream_protocol::MAX_FRAME_SIZE).contains(&bytes));
            assert!(at <= Duration::from_secs(600), "trace time out of range");
            assert!(trace.last().is_none_or(|previous| previous.at <= at));
            let key = match key {
                "1" => true,
                "0" => false,
                _ => panic!("invalid key flag"),
            };
            trace.push(Arrival { at, bytes, key });
            assert!(trace.len() <= 10_000, "trace too long");
        }
        assert!(trace.first().is_some_and(|f| f.key && f.at.is_zero()));
        let mut rows = Vec::new();
        for (drain, stall) in [(80, 0), (65, 0), (60, 0), (80, 20)] {
            for fec in [
                stream_protocol::BurstFec::Off,
                stream_protocol::BurstFec::Keyframes,
                stream_protocol::BurstFec::Video,
            ] {
                for fresh_keyframe in [false, true] {
                    let r = replay_sender(&trace, drain, (0, stall), fec, fresh_keyframe);
                    let max_gap = r
                        .sent
                        .windows(2)
                        .map(|ab| ab[1].1 - ab[0].1)
                        .max()
                        .unwrap_or_default();
                    let tail =
                        trace.last().unwrap().at.saturating_sub(
                            r.sent.last().map_or(Duration::ZERO, |(_, done)| *done),
                        );
                    rows.push(serde_json::json!({
                    "drain_mbps": drain, "isolated_startup_stall_ms": stall, "fec": format!("{fec:?}"),
                    "sent": r.sent.len(), "host_drops": r.dropped,
                    "fresh_keyframe": fresh_keyframe, "superseded_in_flight": r.superseded.len(),
                    "udp_bytes": r.wire_bytes,
                    "first_idr_send_us": r.first_idr_send.as_micros() as u64,
                    "peak_au_send_us": r.peak_send.as_micros() as u64,
                    "peak_queue_wait_us": r.peak_queue_wait.as_micros() as u64,
                    "max_completion_gap_us": max_gap.max(tail).as_micros() as u64,
                }));
                    assert_eq!(
                        r.sent.len() as u64 + r.dropped + r.superseded.len() as u64,
                        trace.len() as u64
                    );
                }
            }
        }
        println!("SENDER_REPLAY_JSON={}", serde_json::json!(rows));
    }

    #[test]
    fn paced_startup_idr_exposes_zero_loss_queue_cliff() {
        use stream_protocol::BurstFec::{Keyframes, Off, Video};
        let cases = [
            (80, 0, 485_144, true),
            (65, 0, 485_144, true),
            (60, 0, 485_144, false),
            (80, 20, 485_144, false),
            (60, 5, 400_000, true),
        ];
        for (drain, stall, startup_bytes, intact) in cases {
            for mode in [Off, Keyframes, Video] {
                let trace = (0..40)
                    .map(|id| Arrival {
                        at: Duration::from_nanos(id * 1_000_000_000 / 60),
                        bytes: match id {
                            0 => startup_bytes,
                            30 => 60_000,
                            _ => 50_000,
                        },
                        key: id % 30 == 0,
                    })
                    .collect::<Vec<_>>();
                let r = replay_sender(&trace, drain, (0, stall), mode, false);
                let sent = r.sent.iter().map(|&(id, _)| id).collect::<Vec<_>>();
                let drops = r.dropped;
                let startup = r.first_idr_send;
                let resume = r.sent.iter().find(|&&(id, _)| id == 30).unwrap().1;
                let ids: Vec<u32> = if intact {
                    (0..40).collect()
                } else {
                    std::iter::once(0).chain(30..40).collect()
                };
                eprintln!(
                    "drain={drain} stall={stall} bytes={startup_bytes} fec={mode:?} first_idr_us={} next_idr_complete_us={} sent={} host_drops={drops}",
                    startup.as_micros(),
                    resume.as_micros(),
                    sent.len()
                );
                assert_eq!(sent, ids, "drain={drain}, stall={stall}, FEC={mode:?}");
                assert_eq!(drops, if intact { 0 } else { 29 });
                assert!((50..=71).contains(&startup.as_millis()));
                assert!((500..520).contains(&resume.as_millis()));
            }
        }
    }

    #[test]
    fn ready_keyframe_bypasses_large_obsolete_au_without_touching_normal_stream() {
        use stream_protocol::BurstFec::{Keyframes, Off, Video};
        for mode in [Off, Keyframes, Video] {
            for (large, stall) in [(false, 0), (true, 0), (true, 30)] {
                // At 60 fps a large dependent AU just before a normal IDR can remain
                // in the sender after the IDR is already encoded. Same trace in A/B.
                let trace = (0..70)
                    .map(|id| Arrival {
                        at: Duration::from_nanos(id * 1_000_000_000 / 60),
                        bytes: match id {
                            0 | 30 | 60 => 60_000,
                            29 if large => 370_000,
                            _ => 50_000,
                        },
                        key: id % 30 == 0,
                    })
                    .collect::<Vec<_>>();
                let base = replay_sender(&trace, 80, (29, stall), mode, false);
                let fresh = replay_sender(&trace, 80, (29, stall), mode, true);
                let recovery = |r: &Replay| {
                    r.sent
                        .iter()
                        .find(|&&(id, _)| id == 30 || id == 60)
                        .copied()
                        .unwrap()
                };
                let (base_id, base_time) = recovery(&base);
                let (fresh_id, fresh_time) = recovery(&fresh);
                let saved = base_time - fresh_time;
                eprintln!(
                    "large={large} stall={stall} fec={mode:?} IDR_ready_us=500000 baseline_resume_id={base_id} fresh_resume_id={fresh_id} baseline_IDR_complete_us={} fresh_IDR_complete_us={} saved_us={} superseded={:?}",
                    base_time.as_micros(),
                    fresh_time.as_micros(),
                    saved.as_micros(),
                    fresh.superseded
                );
                for r in [&base, &fresh] {
                    assert_eq!(
                        r.sent.len() as u64 + r.dropped + r.superseded.len() as u64,
                        70
                    );
                }
                if large {
                    assert_eq!(fresh.superseded, [29]);
                    assert_eq!(fresh_id, 30);
                    assert_eq!(base_id, if stall == 0 { 30 } else { 60 });
                    assert!(saved > Duration::from_millis(if stall == 0 { 15 } else { 450 }));
                    if stall == 0 {
                        assert!(base.wire_bytes - fresh.wire_bytes > 150_000);
                    }
                    assert_eq!(fresh.sent.iter().filter(|&&(id, _)| id >= 30).count(), 40);
                } else {
                    assert_eq!(base.sent, fresh.sent);
                    assert_eq!(base.wire_bytes, fresh.wire_bytes);
                    assert!(fresh.superseded.is_empty());
                }
            }
        }
    }

    #[test]
    fn preemption_requires_current_key_and_substantial_data_remaining() {
        let q = VideoQueue::default();
        let now = Instant::now();
        let begun = now - PREEMPT_AFTER;
        let mut packet = [0; 24];
        packet[22..24].copy_from_slice(&32u16.to_be_bytes());
        q.push_at(frame(9, false), now);
        assert!(q.claim_preempting_keyframe(begun, now, &packet).is_none());
        q.push_at(frame(10, true), now);
        assert!(q.claim_preempting_keyframe(now, now, &packet).is_none());
        packet[20..22].copy_from_slice(&25u16.to_be_bytes());
        assert!(q.claim_preempting_keyframe(begun, now, &packet).is_none());
        packet[20..22].copy_from_slice(&32u16.to_be_bytes());
        assert!(q.claim_preempting_keyframe(begun, now, &packet).is_none());
        packet[20..22].copy_from_slice(&24u16.to_be_bytes());
        assert!(
            q.claim_preempting_keyframe(begun, now + MAX_AGE + Duration::from_millis(1), &packet)
                .is_none()
        );
        assert_eq!(
            q.claim_preempting_keyframe(begun, now, &packet)
                .unwrap()
                .frame_id,
            10
        );
        assert!(q.claim_preempting_keyframe(begun, now, &packet).is_none());
    }

    #[test]
    fn slow_network_never_blocks_capture_and_resumes_only_at_idr() {
        let q = VideoQueue::default();
        q.push(frame(0, true));
        for id in 1..1000 {
            q.push(frame(id, false));
        }
        assert_eq!(q.dropped(), 1000);
        q.push(frame(1000, true));
        q.push(frame(1001, false));
        assert_eq!(q.pop().unwrap().frame_id, 1000);
        assert_eq!(q.pop().unwrap().frame_id, 1001);
        q.close();
        assert!(q.pop().is_none());
    }
    #[test]
    fn stale_queue_drops_dependent_frames_even_below_capacity() {
        let q = VideoQueue::default();
        let start = Instant::now() - Duration::from_secs(1);
        q.push_at(frame(0, true), start);
        q.push_at(frame(1, false), start + MAX_AGE + Duration::from_millis(1));
        assert_eq!(q.dropped(), 2);
        q.push(frame(2, true));
        assert_eq!(q.pop().unwrap().frame_id, 2);
    }
    #[test]
    fn close_wakes_idle_sender() {
        let q = std::sync::Arc::new(VideoQueue::default());
        let worker_q = q.clone();
        let worker = std::thread::spawn(move || worker_q.pop());
        q.close();
        assert!(worker.join().unwrap().is_none());
    }

    #[test]
    fn fresh_idr_replaces_pending_reference_chain() {
        let q = VideoQueue::default();
        q.push(frame(0, false));
        q.push(frame(1, true));
        assert_eq!(q.dropped(), 1);
        assert_eq!(q.pop().unwrap().frame_id, 1);
    }

    #[test]
    fn sender_rejects_frames_that_expired_while_idle() {
        let q = VideoQueue::default();
        q.push_at(
            frame(0, true),
            Instant::now() - MAX_AGE - Duration::from_millis(1),
        );
        // Mark closed without clearing to exercise pop's expiry check.
        q.state.lock().unwrap().closed = true;
        assert!(q.pop().is_none());
        assert_eq!(q.dropped(), 1);
    }
}
