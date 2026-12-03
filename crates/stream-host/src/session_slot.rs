//! The host owns the lifetime of its one streaming session. The local panel
//! can ask that session to stop without knowing how the TV joined.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(crate) struct SessionSlot(Mutex<Option<Arc<AtomicBool>>>);

pub(crate) struct Session<'a> {
    slot: &'a SessionSlot,
    stop: Arc<AtomicBool>,
}

impl SessionSlot {
    pub(crate) fn claim(&self) -> Option<Session<'_>> {
        let mut active = self.0.lock().unwrap();
        if active.is_some() {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        *active = Some(stop.clone());
        Some(Session { slot: self, stop })
    }

    pub(crate) fn is_active(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    pub(crate) fn request_stop(&self) -> bool {
        // Hold the slot lock while signaling so the request cannot target a
        // subsequent claim. Only the worker releases the slot, after cleanup.
        let active = self.0.lock().unwrap();
        if let Some(stop) = &*active {
            stop.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

impl Session<'_> {
    pub(crate) fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        *self.slot.0.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_does_not_release_the_slot_or_cancel_the_next_client() {
        let slot = SessionSlot::default();
        assert!(!slot.is_active());
        assert!(!slot.request_stop());
        let first = slot.claim().unwrap();
        let old_stop = first.stop_flag();
        assert!(slot.request_stop());
        assert!(old_stop.load(Ordering::Relaxed));
        assert!(slot.is_active());
        assert!(slot.claim().is_none());
        drop(first);
        let second = slot.claim().unwrap();
        assert!(!second.stop_flag().load(Ordering::Relaxed));
        assert!(old_stop.load(Ordering::Relaxed));
        drop(second);
        assert!(!slot.is_active());
    }
}
