use crate::config::Encoder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureCause {
    DesktopDuplicationAccessLost,
}

impl CaptureCause {
    pub fn message(self) -> &'static str {
        match self {
            Self::DesktopDuplicationAccessLost => {
                "Windows 桌面采集已中断。请确认所选显示器仍连接、桌面已解锁，然后重新连接。"
            }
        }
    }
}

pub struct CaptureDiagnostics {
    watches_ddagrab: bool,
    cause: Option<CaptureCause>,
}
impl CaptureDiagnostics {
    pub fn new(encoder: Encoder, test_pattern: bool) -> Self {
        Self {
            watches_ddagrab: encoder == Encoder::Nvenc && !test_pattern,
            cause: None,
        }
    }

    pub fn observe(&mut self, line: &str) {
        if self.watches_ddagrab && is_duplication_access_lost(line) {
            self.cause = Some(CaptureCause::DesktopDuplicationAccessLost);
        }
    }

    pub fn cause(&self) -> Option<CaptureCause> {
        self.cause
    }
}

fn is_duplication_access_lost(line: &str) -> bool {
    // FFmpeg 9.0.2 vsrc_ddagrab.c logs "%lx" from its filter context.
    // Do not conflate driver errors, different HRESULTs or arbitrary hex in a path.
    let Some((context, message)) = line
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.split_once("] "))
    else {
        return false;
    };
    let Some((filter, address)) = context.split_once(" @ ") else {
        return false;
    };
    let parsed_ddagrab = filter
        .strip_prefix("Parsed_ddagrab_")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if filter != "ddagrab" && !parsed_ddagrab {
        return false;
    }
    let address = address.strip_prefix("0x").unwrap_or(address);
    if address.is_empty() || !address.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Some(hr) = message.strip_prefix("AcquireNextFrame failed: ") else {
        return false;
    };
    hr.eq_ignore_ascii_case("887a0026")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOSS: &str = "[Parsed_ddagrab_0 @ 000001A0FC20] AcquireNextFrame failed: 887a0026";

    #[test]
    fn exact_source_scoped_classification_is_sticky_per_child() {
        let mut log = CaptureDiagnostics::new(Encoder::Nvenc, false);
        log.observe(LOSS);
        log.observe("[fc#0 @ 0001] Error while filtering: Generic error in an external library");
        log.observe("Conversion failed!");
        assert_eq!(
            log.cause(),
            Some(CaptureCause::DesktopDuplicationAccessLost)
        );

        for (encoder, synthetic) in [
            (Encoder::Amf, false),
            (Encoder::Nvenc, true),
            (Encoder::Auto, false),
        ] {
            let mut log = CaptureDiagnostics::new(encoder, synthetic);
            log.observe(LOSS);
            assert_eq!(log.cause(), None);
        }
        assert_eq!(CaptureDiagnostics::new(Encoder::Nvenc, false).cause(), None);
    }

    #[test]
    fn only_the_known_filter_event_and_hresult_match() {
        assert!(is_duplication_access_lost(LOSS));
        assert!(is_duplication_access_lost(
            "[ddagrab @ 0x7fe29] AcquireNextFrame failed: 887A0026\r\n"
        ));
        for line in [
            "C:\\samples\\887a0026",
            "[hevc_nvenc @ 01] AcquireNextFrame failed: 887a0026",
            "[Parsed_ddagrab_fake @ 01] AcquireNextFrame failed: 887a0026",
            "[Parsed_ddagrab_0 @ unknown] AcquireNextFrame failed: 887a0026",
            "[Parsed_ddagrab_0 @ 01] AcquireNextFrame failed: 887a00261",
            "[Parsed_ddagrab_0 @ 01] AcquireNextFrame failed: 887a0027",
            "[Parsed_ddagrab_0 @ 01] AcquireNextFrame failed: 887a002b",
            "[ddagrab @ 01] DuplicateOutput failed: 887a0026",
            "[ddagrab @ 01] AcquireNextFrame failed: 887a0026 generic",
        ] {
            assert!(!is_duplication_access_lost(line), "{line}");
        }
    }
}
