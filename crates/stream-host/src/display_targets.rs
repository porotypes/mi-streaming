//! The Win32 GDI source name identifies a view; cloned monitors share it.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// Do not implement Debug or include monitor paths in support logs.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct TargetSet([u8; 32]);

impl TargetSet {
    fn from_paths(paths: impl IntoIterator<Item = Option<String>>) -> Option<Self> {
        let mut paths = paths
            .into_iter()
            .map(|path| {
                path.filter(|path| !path.is_empty())
                    .map(|path| path.to_ascii_lowercase())
            })
            .collect::<Option<Vec<_>>>()?;
        paths.sort_unstable();
        // Duplicate identities are ambiguous; don't grant a partial match.
        if paths.is_empty() || paths.windows(2).any(|pair| pair[0] == pair[1]) {
            return None;
        }
        // Keep the raw monitor paths out of disk state, not just log output.
        // Length-prefix every entry to distinguish different set partitions.
        let mut digest = Sha256::new();
        digest.update(b"mi-streaming display targets v1\0");
        for path in paths {
            digest.update((path.len() as u64).to_le_bytes());
            digest.update(path.as_bytes());
        }
        Some(Self(digest.finalize().into()))
    }
}

pub(super) fn bound_mode<T>(
    expected: Option<&TargetSet>,
    mode: impl FnOnce() -> Option<T>,
    sample_targets: impl FnOnce() -> Option<TargetSet>,
) -> Option<T> {
    let expected = expected?;
    let mode = mode()?;
    (sample_targets().as_ref() == Some(expected)).then_some(mode)
}

#[cfg(windows)]
pub(super) fn active(device: &str) -> Option<TargetSet> {
    use windows::Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
            DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
            QueryDisplayConfig,
        },
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    };

    fn terminated(value: &[u16]) -> Option<String> {
        let end = value.iter().position(|&unit| unit == 0)?;
        (end > 0).then_some(())?;
        String::from_utf16(&value[..end]).ok()
    }

    // Windows can grow either array between the size query and the read.
    for _ in 0..3 {
        let mut path_count = 0;
        let mut mode_count = 0;
        if unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        } != ERROR_SUCCESS
        {
            return None;
        }
        if path_count == 0 || mode_count == 0 {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != ERROR_SUCCESS {
            return None;
        }

        let mut matching = Vec::new();
        for path in paths.get(..path_count as usize)? {
            // SAFETY: each repr(C) packet owns the full writable buffer;
            // header.size advertises that full packet as required by Win32.
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            if unsafe {
                DisplayConfigGetDeviceInfo(&raw mut source as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER)
            } != 0
            {
                return None;
            }
            if !terminated(&source.viewGdiDeviceName)?.eq_ignore_ascii_case(device) {
                continue;
            }
            if !path.targetInfo.targetAvailable.as_bool() {
                return None;
            }
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if unsafe {
                DisplayConfigGetDeviceInfo(&raw mut target as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER)
            } != 0
            {
                return None;
            }
            matching.push(terminated(&target.monitorDevicePath));
        }
        return TargetSet::from_paths(matching);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(paths: &[&str]) -> Option<TargetSet> {
        TargetSet::from_paths(paths.iter().map(|&name| Some(name.to_owned())))
    }

    #[test]
    fn requires_the_complete_same_clone_set_regardless_of_enumeration_order() {
        let original = set(&["Monitor_A", "Monitor_B"]).unwrap();
        assert!(
            bound_mode(
                Some(&original),
                || Some(120),
                || set(&["monitor_b", "monitor_a"])
            )
            .is_some()
        );
        for changed in [
            &["monitor_a"][..],
            &["monitor_a", "monitor_b", "monitor_c"],
            &["monitor_a", "monitor_c"],
        ] {
            assert!(bound_mode(Some(&original), || Some(120), || set(changed)).is_none());
        }
        let single = set(&["monitor_a"]).unwrap();
        assert!(bound_mode(Some(&single), || Some(120), || set(&["monitor_b"])).is_none());
    }

    #[test]
    fn empty_partial_and_duplicate_topologies_are_unknown() {
        assert!(set(&[]).is_none());
        assert!(set(&[""]).is_none());
        assert!(TargetSet::from_paths([Some("a".into()), None]).is_none());
        assert!(set(&["Monitor_A", "monitor_a"]).is_none());
        let single = set(&["a"]).unwrap();
        assert!(bound_mode(Some(&single), || Some(120), || None).is_none());
    }

    #[test]
    fn legacy_or_externally_changed_mode_never_permits_a_write() {
        let decoded: Option<TargetSet> = serde_json::from_str("null").unwrap();
        assert!(
            bound_mode(
                decoded.as_ref(),
                || -> Option<u32> { panic!("unbound record queried mode") },
                || panic!("unbound record queried targets")
            )
            .is_none()
        );
        assert!(
            bound_mode(
                set(&["a"]).as_ref(),
                || None::<u32>,
                || panic!("externally changed mode should skip monitor query"),
            )
            .is_none()
        );
    }

    #[test]
    fn persisted_fingerprint_has_no_raw_paths_and_cannot_mix_distinct_sets() {
        let original = set(&["test-monitor-a", "test-monitor-b"]).unwrap();
        let encoded = serde_json::to_string(&original).unwrap();
        assert!(!encoded.contains("test-monitor"));
        let decoded: TargetSet = serde_json::from_str(&encoded).unwrap();
        assert!(decoded == original);
        assert!(set(&["a", "bc"]) != set(&["ab", "c"]));
    }

    #[test]
    fn last_check_rejects_a_same_mode_replacement_after_preflight() {
        let original = set(&["a"]).unwrap();
        assert!(bound_mode(Some(&original), || Some(144), || set(&["a"])).is_some());
        assert!(bound_mode(Some(&original), || Some(144), || set(&["b"])).is_none());
    }
}
