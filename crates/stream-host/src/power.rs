//! Session-owned Windows idle-sleep request. No display or power-plan changes.
pub struct SessionPower {
    pending: bool,
    _request: Option<platform::Request>,
}

impl SessionPower {
    pub fn new(enabled: bool, test_pattern: bool) -> Self {
        Self {
            pending: enabled && !test_pattern,
            _request: None,
        }
    }

    fn take_request(&mut self, frames_sent: u64) -> bool {
        // Only a genuine session with at least one fully sent frame may defer idle sleep.
        // A denied request is not retried on every frame or control heartbeat.
        frames_sent > 0 && std::mem::take(&mut self.pending)
    }

    pub fn on_video_progress(&mut self, frames_sent: u64) {
        if !self.take_request(frames_sent) {
            return;
        }
        match platform::Request::acquire() {
            Ok(request) => self._request = Some(request),
            Err(error) => {
                eprintln!("Could not defer system idle sleep; continuing stream: {error:#}")
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use anyhow::{Context, Result};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::{
                Power::{
                    PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired,
                    PowerSetRequest,
                },
                SystemServices::POWER_REQUEST_CONTEXT_VERSION,
                Threading::{
                    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
                },
            },
        },
        core::PWSTR,
    };

    pub struct Request {
        handle: HANDLE,
        active: bool,
    }

    impl Request {
        pub fn acquire() -> Result<Self> {
            let mut reason: Vec<u16> = "Mi Streaming 正在向电视串流\0".encode_utf16().collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: PWSTR(reason.as_mut_ptr()),
                },
            };
            // Context and its null-terminated UTF-16 buffer are live throughout this call.
            let mut request = Self {
                handle: unsafe { PowerCreateRequest(&context) }.context("PowerCreateRequest")?,
                active: false,
            };
            // If setting fails, Drop still closes the handle but does not clear an unset request.
            unsafe { PowerSetRequest(request.handle, PowerRequestSystemRequired) }
                .context("PowerSetRequest")?;
            request.active = true;
            Ok(request)
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            // A user sleep or Modern Standby can already have revoked the power request.
            // Always close the handle, even if clearing no longer succeeds.
            unsafe {
                if self.active {
                    let _ = PowerClearRequest(self.handle, PowerRequestSystemRequired);
                }
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub struct Request;
    impl Request {
        pub fn acquire() -> anyhow::Result<Self> {
            anyhow::bail!("the session power request is only available on Windows")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SessionPower;

    #[test]
    fn power_request_is_opt_in_and_only_after_real_video_progress() {
        assert!(!SessionPower::new(false, false).take_request(1));
        assert!(!SessionPower::new(true, true).take_request(1));
        let mut active = SessionPower::new(true, false);
        assert!(!active.take_request(0));
        assert!(active.take_request(1));
        assert!(!active.take_request(2));
        assert!(SessionPower::new(true, false).take_request(1));
    }
}
