//! Keep network pacing away from the capture pipe. A blocked pipe can hold a
//! duplicated desktop surface inside FFmpeg and stall desktop presentation.
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};
use stream_protocol::Frame;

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
    fn replay_startup(
        drain_mbps: u32,
        isolated_stall_ms: u64,
        startup_bytes: usize,
        mode: stream_protocol::BurstFec,
    ) -> (Vec<u32>, u64, Duration, Duration) {
        let start = Instant::now();
        let q = VideoQueue::default();
        let mut p = crate::Pacer::new(80);
        p.deadline = start;
        let total_frames = 40;
        let at = |id: u32| start + Duration::from_nanos(u64::from(id) * 1_000_000_000 / 60);
        let mut produced = 0;
        let mut now = start;
        let mut push_due = |now: Instant| {
            while produced < total_frames && at(produced) <= now {
                let mut f = frame(produced, produced % 30 == 0);
                f.data.resize(
                    match produced {
                        0 => startup_bytes,
                        30 => 60_000,
                        _ => 50_000,
                    },
                    42,
                );
                q.push_at(f, at(produced));
                produced += 1;
            }
            (produced < total_frames).then(|| at(produced))
        };
        let mut sent = Vec::new();
        let mut startup_send = Duration::ZERO;
        let mut resume_send = Duration::ZERO;
        loop {
            let next = push_due(now);
            let pending = {
                // Do not use the condvar; the fake clock supplies the next arrival event.
                let mut state = q.state.lock().unwrap();
                VideoQueue::take_ready(&mut state, now)
            };
            let Some(f) = pending else {
                if let Some(next) = next {
                    now = next;
                    continue;
                }
                break;
            };
            let mut packet_n = 0;
            let begun = now;
            stream_protocol::write_packets_with_burst_fec(&f, true, mode, |packet| {
                now += p.reserve(packet.len(), now);
                if f.frame_id == 0 && packet_n == 80 {
                    now += Duration::from_millis(isolated_stall_ms);
                }
                // Model send() blocking until the link can drain this datagram.
                // This is not a claim about the actual Windows UDP buffer.
                now += Duration::from_secs_f64(
                    packet.len() as f64 / (f64::from(drain_mbps) * 125_000.0),
                );
                packet_n += 1;
                push_due(now);
                Ok(())
            })
            .unwrap();
            if f.frame_id == 0 {
                startup_send = now - begun;
            }
            if f.frame_id == 30 {
                resume_send = now - start;
            }
            sent.push(f.frame_id);
        }
        (sent, q.dropped(), startup_send, resume_send)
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
                let (sent, drops, startup, resume) =
                    replay_startup(drain, stall, startup_bytes, mode);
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
