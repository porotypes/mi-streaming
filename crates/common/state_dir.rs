//! Mutable user state is separate from the immutable runtime/package root.
//! Both desktop and host compile this module so their path rules cannot drift.

use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

pub const ENV: &str = "MI_STREAM_STATE_DIR";

/// Preserve portable installs by default. A launcher may supply a stable,
/// absolute user directory while its runtime lives in a versioned cache.
pub fn resolve(runtime_root: &Path) -> io::Result<PathBuf> {
    resolve_value(runtime_root, std::env::var_os(ENV).as_deref())
}

#[allow(dead_code)] // Only the standalone host uses its working directory as the root.
pub fn current() -> io::Result<PathBuf> {
    resolve(&std::env::current_dir()?)
}

fn resolve_value(runtime_root: &Path, configured: Option<&OsStr>) -> io::Result<PathBuf> {
    match configured {
        Some(value) if Path::new(value).is_absolute() => Ok(PathBuf::from(value)),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "MI_STREAM_STATE_DIR must be a non-empty absolute directory path",
        )),
        None if runtime_root.is_absolute() => Ok(runtime_root.join(".mi-streaming")),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The runtime root must be an absolute directory path",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_state_stays_in_the_portable_runtime_root() {
        let root = std::env::temp_dir().join("mi-stream-runtime");
        assert_eq!(
            resolve_value(&root, None).unwrap(),
            root.join(".mi-streaming")
        );
    }

    #[test]
    fn explicit_state_is_stable_across_runtime_versions() {
        let base = std::env::temp_dir().join("MiStreaming 测试");
        let state = base.join("state");
        for version in ["hash-a", "hash-b"] {
            assert_eq!(
                resolve_value(&base.join(version), Some(state.as_os_str())).unwrap(),
                state,
            );
        }
    }

    #[test]
    fn invalid_override_never_silently_falls_back() {
        let root = std::env::temp_dir();
        for value in ["", ".", "state", "../state"] {
            assert_eq!(
                resolve_value(&root, Some(OsStr::new(value)))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput,
            );
        }
        assert!(resolve_value(Path::new("relative-root"), None).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_drive_relative_and_root_relative_overrides() {
        let root = Path::new(r"C:\runtime");
        for value in [r"C:state", r"\state"] {
            assert!(resolve_value(root, Some(OsStr::new(value))).is_err());
        }
        for value in [r"C:\Users\用户\Mi Streaming\state", r"\\server\share\state"] {
            assert_eq!(
                resolve_value(root, Some(OsStr::new(value))).unwrap(),
                Path::new(value)
            );
        }
    }
}
