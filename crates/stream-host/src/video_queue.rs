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
            if let Some((time, frame)) = state.frames.pop_front() {
                if time.elapsed() <= MAX_AGE {
                    return Some(frame);
                }
                state.dropped += 1 + state.frames.len() as u64;
                state.frames.clear();
                state.waiting_for_keyframe = true;
            }
            if state.closed {
                return None;
            }
            state = self.ready.wait(state).unwrap();
        }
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
