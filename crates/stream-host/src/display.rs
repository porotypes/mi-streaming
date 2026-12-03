//! Session-scoped display cadence. Never persist a new Windows display default.
use crate::config::Cli;
#[cfg(any(windows, test))]
use crate::config::DisplayRefresh;
use anyhow::Result;

// EnumDisplaySettings reports integer Hz (59 commonly represents 59.94).
// Preserve those nominal 60/120 modes instead of switching on every session.
fn aligned(hz: u32, fps: u32) -> bool {
    fps > 0 && hz > 1 && (hz % fps == 0 || (hz + 1) % fps == 0)
}

fn preferred_rate(current: u32, fps: u32, supported: impl IntoIterator<Item = u32>) -> Option<u32> {
    if aligned(current, fps) {
        return Some(current);
    }
    let rates: Vec<_> = supported
        .into_iter()
        .filter(|&hz| aligned(hz, fps))
        .collect();
    // Keep local interaction fast. For example, 144 -> 120 rather than 60.
    rates
        .iter()
        .copied()
        .filter(|&hz| hz >= current)
        .min()
        .or_else(|| rates.into_iter().max())
}

// Neither keeping the rate nor a rejected optional candidate may publish a new
// journal. A Win32 error other than an unsupported candidate propagates.
#[cfg(any(windows, test))]
fn approved_refresh<T>(
    policy: DisplayRefresh,
    candidate: impl FnOnce() -> Option<T>,
    test: impl FnOnce(&T) -> Result<bool>,
) -> Result<Option<T>> {
    if policy == DisplayRefresh::Keep {
        return Ok(None);
    }
    match candidate() {
        Some(mode) if test(&mode)? => Ok(Some(mode)),
        _ => Ok(None),
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use anyhow::{Context, ensure};
    use serde::{Deserialize, Serialize};
    use std::{
        fs,
        io::Write,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
    };
    use windows::{
        Win32::{
            Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE},
            Graphics::{
                Dxgi::{CreateDXGIFactory1, IDXGIFactory1},
                Gdi::{
                    CDS_TEST, CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE,
                    DISP_CHANGE_BADMODE, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY,
                    ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW,
                },
            },
            Storage::FileSystem::MoveFileW,
            System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        core::PCWSTR,
    };

    fn journal_path() -> Result<PathBuf> {
        Ok(crate::state_dir::current()?.join("display-restore.json"))
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    struct Mode {
        width: u32,
        height: u32,
        bits: u32,
        flags: u32,
        orientation: u32,
        fixed_output: u32,
        x: i32,
        y: i32,
        hz: u32,
    }
    impl Mode {
        fn of(mode: &DEVMODEW) -> Self {
            // This DEVMODE came from a display driver, never a printer.
            let display = unsafe { mode.Anonymous1.Anonymous2 };
            Self {
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
                bits: mode.dmBitsPerPel,
                flags: unsafe { mode.Anonymous2.dmDisplayFlags },
                orientation: display.dmDisplayOrientation.0,
                fixed_output: display.dmDisplayFixedOutput.0,
                x: display.dmPosition.x,
                y: display.dmPosition.y,
                hz: mode.dmDisplayFrequency,
            }
        }
        fn same_format(self, other: Self) -> bool {
            self.width == other.width
                && self.height == other.height
                && self.bits == other.bits
                && self.flags == other.flags
                && self.orientation == other.orientation
        }
    }

    #[derive(Serialize, Deserialize)]
    struct Journal {
        pid: u32,
        device: String,
        original: Mode,
        applied: Mode,
    }

    fn publish_journal(path: &Path, journal: &Journal) -> Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let temporary = path.with_file_name(format!(
            "display-restore.json.{}.{:016x}.tmp",
            std::process::id(),
            crate::random_u64()?
        ));
        let result = (|| -> Result<()> {
            let bytes = serde_json::to_vec_pretty(journal)?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            let source: Vec<u16> = temporary.as_os_str().encode_wide().chain(Some(0)).collect();
            let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // Same-directory rename publishes only a complete, flushed record.
            // MoveFileW never replaces a live host's existing recovery record.
            // Unlike a hard link this also works on FAT/exFAT portable drives.
            unsafe { MoveFileW(PCWSTR(source.as_ptr()), PCWSTR(destination.as_ptr())) }.context(
                "Cannot reserve display recovery record; another streaming host may own it",
            )?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn wide(device: &str) -> Vec<u16> {
        device.encode_utf16().chain(Some(0)).collect()
    }

    fn read_mode(device: &str, index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        let name = wide(device);
        unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), index, &mut mode) }
            .as_bool()
            .then_some(mode)
    }

    fn current(device: &str) -> Result<DEVMODEW> {
        read_mode(device, ENUM_CURRENT_SETTINGS).context("Read selected display mode")
    }

    fn modes(device: &str) -> Vec<DEVMODEW> {
        (0..4096)
            .map_while(|i| read_mode(device, ENUM_DISPLAY_SETTINGS_MODE(i)))
            .collect()
    }

    fn device(cli: &Cli) -> Result<String> {
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.context("Create DXGI factory")?;
        let adapter =
            unsafe { factory.EnumAdapters1(cli.adapter) }.context("Select capture adapter")?;
        let output =
            unsafe { adapter.EnumOutputs(cli.monitor) }.context("Select capture monitor")?;
        let desc = unsafe { output.GetDesc() }.context("Read capture display name")?;
        ensure!(
            desc.AttachedToDesktop.as_bool(),
            "Capture monitor is not attached to the desktop"
        );
        let end = desc
            .DeviceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.DeviceName.len());
        Ok(String::from_utf16_lossy(&desc.DeviceName[..end]))
    }

    fn test_mode(device: &str, mode: &DEVMODEW) -> DISP_CHANGE {
        let name = wide(device);
        unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(mode), None, CDS_TEST, None) }
    }

    fn apply_mode(device: &str, mode: &DEVMODEW) -> Result<()> {
        let name = wide(device);
        // No CDS_UPDATEREGISTRY: user's persistent default stays intact.
        let result = unsafe {
            ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(mode), None, CDS_TYPE(0), None)
        };
        ensure!(
            result == DISP_CHANGE_SUCCESSFUL,
            "Cannot switch display refresh rate (code {})",
            result.0
        );
        Ok(())
    }

    fn owner_alive(pid: u32) -> bool {
        let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(handle) => handle,
            Err(error) => {
                return error.code()
                    != windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0);
            }
        };
        let mut code = 0;
        let result = unsafe { GetExitCodeProcess(handle, &mut code) };
        let _ = unsafe { CloseHandle(handle) };
        result.is_err() || code == STILL_ACTIVE.0 as u32
    }

    fn restore(journal: &Journal) -> Result<()> {
        let now = current(&journal.device)?;
        if Mode::of(&now) != journal.applied {
            eprintln!("Display mode changed externally; keeping the current mode");
            return Ok(());
        }
        let old = journal.original;
        ensure!(
            modes(&journal.device).iter().any(|m| {
                let candidate = Mode::of(m);
                candidate.same_format(old) && candidate.hz == old.hz
            }),
            "Original display mode is no longer available; leaving recovery record"
        );
        let mut target = now;
        target.dmDisplayFrequency = old.hz;
        target.dmFields |= DM_DISPLAYFREQUENCY;
        let test = test_mode(&journal.device, &target);
        ensure!(
            test == DISP_CHANGE_SUCCESSFUL,
            "Display rejected the original refresh mode (test code {})",
            test.0
        );
        apply_mode(&journal.device, &target)?;
        ensure!(
            Mode::of(&current(&journal.device)?) == old,
            "Display did not restore its original mode"
        );
        eprintln!("Restored {} to {} Hz", journal.device, old.hz);
        Ok(())
    }

    /// Recover after a killed host on the next launch. Never touch an active host's
    /// display or overwrite a display mode the user changed after the crash.
    pub fn recover() -> Result<()> {
        recover_path(&journal_path()?)
    }

    fn recover_path(path: &Path) -> Result<()> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let journal: Journal =
            serde_json::from_slice(&bytes).context("Read display recovery record")?;
        if owner_alive(journal.pid) {
            return Ok(());
        }
        restore(&journal)?;
        fs::remove_file(path).context("Remove display recovery record")
    }

    pub struct RefreshGuard {
        journal: Option<Journal>,
        journal_path: PathBuf,
    }
    impl RefreshGuard {
        pub fn acquire(cli: &Cli, fps: u32) -> Result<Self> {
            let mut guard = Self {
                journal: None,
                journal_path: journal_path()?,
            };
            if cli.test_pattern {
                return Ok(guard);
            }
            recover_path(&guard.journal_path)?;
            ensure!(
                !guard.journal_path.try_exists()?,
                "Another streaming host still owns the display recovery record"
            );
            let device = device(cli)?;
            let original = current(&device)?;
            let before = Mode::of(&original);
            if cli.display_refresh == DisplayRefresh::Keep {
                eprintln!(
                    "Keeping capture display {device} at {} Hz; stream target remains {fps} fps",
                    before.hz
                );
            }
            let Some(target) = approved_refresh(
                cli.display_refresh,
                || {
                    let supported: Vec<_> = modes(&device)
                        .into_iter()
                        .filter(|mode| Mode::of(mode).same_format(before))
                        .map(|mode| mode.dmDisplayFrequency)
                        .collect();
                    eprintln!(
                        "Capture display {device}: {}x{} at {} Hz; matching rates for {fps} fps: {:?}",
                        before.width,
                        before.height,
                        before.hz,
                        supported
                            .iter()
                            .filter(|&&hz| aligned(hz, fps))
                            .collect::<Vec<_>>()
                    );
                    let Some(hz) = preferred_rate(before.hz, fps, supported) else {
                        eprintln!(
                            "No supported display refresh multiple of {fps} fps; keeping {} Hz",
                            before.hz
                        );
                        return None;
                    };
                    if hz == before.hz {
                        return None;
                    }
                    let mut target = original;
                    target.dmDisplayFrequency = hz;
                    target.dmFields |= DM_DISPLAYFREQUENCY;
                    Some(target)
                },
                |mode| {
                    let test = test_mode(&device, mode);
                    if test == DISP_CHANGE_SUCCESSFUL || test == DISP_CHANGE_BADMODE {
                        ensure!(
                            Mode::of(&current(&device)?) == before,
                            "Capture display mode changed during refresh preflight"
                        );
                    }
                    if test == DISP_CHANGE_BADMODE {
                        eprintln!(
                            "Windows rejected the optional refresh mode during CDS_TEST; keeping {} Hz",
                            before.hz
                        );
                        return Ok(false);
                    }
                    ensure!(
                        test == DISP_CHANGE_SUCCESSFUL,
                        "Cannot test display refresh mode (code {})",
                        test.0
                    );
                    Ok(true)
                },
            )?
            else {
                return Ok(guard);
            };
            let journal = Journal {
                pid: std::process::id(),
                device,
                original: before,
                applied: Mode::of(&target),
            };
            publish_journal(&guard.journal_path, &journal)?;
            // Install RAII before the mode switch: all subsequent error exits restore.
            guard.journal = Some(journal);
            let journal = guard.journal.as_ref().unwrap();
            apply_mode(&journal.device, &target)?;
            ensure!(
                Mode::of(&current(&journal.device)?) == journal.applied,
                "Display refresh switch was not confirmed"
            );
            eprintln!(
                "Matched {} refresh: {} -> {} Hz for {fps} fps (restored on stop)",
                journal.device, before.hz, journal.applied.hz
            );
            Ok(guard)
        }
    }
    impl Drop for RefreshGuard {
        fn drop(&mut self) {
            if let Some(journal) = self.journal.take() {
                match restore(&journal) {
                    Ok(()) => {
                        let _ = fs::remove_file(&self.journal_path);
                    }
                    Err(error) => eprintln!("Display restore pending for next launch: {error:#}"),
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use clap::Parser;
        use std::os::windows::process::CommandExt;
        use std::{
            path::PathBuf,
            process::{Child, Command},
            thread,
            time::{Duration, Instant},
        };

        struct CrashChild {
            child: Child,
            ready: PathBuf,
        }
        impl Drop for CrashChild {
            fn drop(&mut self) {
                // Handles refer only to the subprocess created by this test.
                let _ = self.child.kill();
                let _ = self.child.wait();
                if let Err(error) = recover() {
                    eprintln!("Test cleanup display recovery: {error:#}");
                }
                let _ = fs::remove_file(&self.ready);
            }
        }

        #[test]
        #[ignore = "Temporarily switches the actual desktop refresh rate"]
        fn actual_display_refresh_round_trip() {
            let cli = Cli::parse_from(["host"]);
            if let Some(ready) = std::env::var_os("MI_STREAM_REFRESH_CRASH_CHILD") {
                let guard = RefreshGuard::acquire(&cli, 60).unwrap();
                assert!(
                    guard.journal.is_some(),
                    "Crash test requires a mismatched initial refresh rate"
                );
                fs::write(ready, b"ready").unwrap();
                // Parent kills this process, so RefreshGuard::drop cannot run.
                // If parent fails, the bounded fallback still restores the mode.
                thread::sleep(Duration::from_secs(30));
                drop(guard);
                return;
            }
            let device = device(&cli).unwrap();
            let original = Mode::of(&current(&device).unwrap());
            {
                let _guard = RefreshGuard::acquire(&cli, 60).unwrap();
                let applied = Mode::of(&current(&device).unwrap());
                assert!(original.same_format(applied));
                assert!(aligned(applied.hz, 60));
            }
            assert_eq!(Mode::of(&current(&device).unwrap()), original);
            assert!(!journal_path().unwrap().exists());

            // On an already aligned desktop the guard deliberately makes no
            // change, so no crash recovery record is needed or can be tested.
            if aligned(original.hz, 60) {
                return;
            }
            let ready = std::env::temp_dir().join(format!(
                "mi-stream-refresh-{}-{:016x}.ready",
                std::process::id(),
                crate::random_u64().unwrap()
            ));
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "display::platform::tests::actual_display_refresh_round_trip",
                    "--ignored",
                    "--nocapture",
                ])
                .env("MI_STREAM_REFRESH_CRASH_CHILD", &ready)
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .spawn()
                .unwrap();
            let mut crash = CrashChild { child, ready };
            let deadline = Instant::now() + Duration::from_secs(10);
            while !crash.ready.exists() {
                assert!(
                    crash.child.try_wait().unwrap().is_none(),
                    "Crash helper exited before ready"
                );
                assert!(
                    Instant::now() < deadline,
                    "Crash helper readiness timed out"
                );
                thread::sleep(Duration::from_millis(20));
            }
            let applied = Mode::of(&current(&device).unwrap());
            let journal: Journal =
                serde_json::from_slice(&fs::read(journal_path().unwrap()).unwrap()).unwrap();
            assert_eq!(journal.pid, crash.child.id());
            assert_ne!(applied.hz, original.hz);
            recover().unwrap(); // A second process must leave the active owner alone.
            assert_eq!(Mode::of(&current(&device).unwrap()), applied);
            assert!(journal_path().unwrap().exists());
            crash.child.kill().unwrap();
            crash.child.wait().unwrap();
            assert!(
                journal_path().unwrap().exists(),
                "Killed process must not run guard cleanup"
            );
            recover().unwrap(); // Same recovery entry point used on the next host launch.
            assert_eq!(Mode::of(&current(&device).unwrap()), original);
            assert!(!journal_path().unwrap().exists());
            eprintln!(
                "Killed-child recovery passed: {} -> {} -> {} Hz",
                original.hz, applied.hz, original.hz
            );
        }
    }
}

#[cfg(windows)]
pub use platform::{RefreshGuard, recover};

#[cfg(not(windows))]
pub struct RefreshGuard;
#[cfg(not(windows))]
impl RefreshGuard {
    pub fn acquire(_cli: &Cli, _fps: u32) -> Result<Self> {
        Ok(Self)
    }
}
#[cfg(not(windows))]
pub fn recover() -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_aligned_rates_and_nominal_ntsc_rates() {
        for hz in [59, 60, 119, 120, 180, 240] {
            assert_eq!(preferred_rate(hz, 60, [60, 120, 240]), Some(hz));
        }
        assert!(!aligned(144, 60));
        assert!(!aligned(165, 60));
        assert!(!aligned(1, 60));
    }
    #[test]
    fn matches_cadence_while_preserving_fast_local_interaction() {
        assert_eq!(preferred_rate(144, 60, [60, 120, 144]), Some(120));
        assert_eq!(preferred_rate(144, 60, [60, 120, 144, 240]), Some(240));
        assert_eq!(preferred_rate(165, 60, [60, 144, 165]), Some(60));
        assert_eq!(preferred_rate(144, 60, [144, 165]), None);
        assert_eq!(preferred_rate(144, 30, [30, 60, 90, 120]), Some(120));
        assert_eq!(preferred_rate(144, 0, [60, 120]), None);
    }

    #[test]
    fn cli_refresh_defaults_to_match_and_keep_is_available_to_doctor() {
        use clap::Parser;
        assert_eq!(
            Cli::parse_from(["host"]).display_refresh,
            DisplayRefresh::Match
        );
        assert_eq!(
            Cli::parse_from(["host", "doctor", "--display-refresh", "keep"]).display_refresh,
            DisplayRefresh::Keep
        );
        assert!(Cli::try_parse_from(["host", "--display-refresh", "60"]).is_err());
    }

    #[test]
    fn keep_and_missing_candidate_do_not_call_display_test() {
        let keep = approved_refresh(
            DisplayRefresh::Keep,
            || -> Option<u32> { panic!("enumerated while keeping") },
            |_| panic!("tested while keeping"),
        )
        .unwrap();
        assert_eq!(keep, None);
        let missing = approved_refresh(
            DisplayRefresh::Match,
            || None::<u32>,
            |_| panic!("no candidate to test"),
        )
        .unwrap();
        assert_eq!(missing, None);
    }

    #[test]
    fn only_a_typed_unsupported_mode_should_allow_fallback() {
        for accepted in [false, true] {
            let mode = approved_refresh(
                DisplayRefresh::Match,
                || Some(120),
                |frequency| {
                    assert_eq!(*frequency, 120);
                    Ok(accepted)
                },
            )
            .unwrap();
            assert_eq!(mode, accepted.then_some(120));
        }
        let unexpected = approved_refresh(
            DisplayRefresh::Match,
            || Some(120),
            |_| anyhow::bail!("unexpected CDS_TEST failure"),
        );
        assert_eq!(
            unexpected.unwrap_err().to_string(),
            "unexpected CDS_TEST failure"
        );
    }
}
