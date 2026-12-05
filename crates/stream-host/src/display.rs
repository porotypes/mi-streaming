//! Session-scoped display cadence. Never persist a new Windows display default.
use crate::config::Cli;
#[cfg(any(windows, test))]
use crate::config::DisplayRefresh;
use anyhow::Result;
use serde::Serialize;

#[derive(Clone, Copy)]
pub struct CaptureSource {
    adapter: u32,
    monitor: u32,
    test_pattern: bool,
}

impl From<&Cli> for CaptureSource {
    fn from(cli: &Cli) -> Self {
        Self {
            adapter: cli.adapter,
            monitor: cli.monitor,
            test_pattern: cli.test_pattern,
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Serialize)]
struct DisplayMode {
    width: u32,
    height: u32,
    hz: Option<u32>,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DisplayReading {
    #[cfg(any(windows, test))]
    Active {
        device: String,
        mode: Option<DisplayMode>,
    },
    #[cfg(any(windows, test))]
    NotAttached,
    #[cfg(any(windows, test))]
    Unavailable,
    #[cfg(any(not(windows), test))]
    Unsupported,
    TestPattern,
}

#[derive(Serialize)]
pub struct CaptureDisplay {
    adapter: u32,
    monitor: u32,
    #[serde(flatten)]
    reading: DisplayReading,
}

impl CaptureSource {
    pub fn describe(self) -> CaptureDisplay {
        self.describe_with(read_display)
    }

    fn describe_with(self, query: impl FnOnce(Self) -> DisplayReading) -> CaptureDisplay {
        CaptureDisplay {
            adapter: self.adapter,
            monitor: self.monitor,
            reading: if self.test_pattern {
                DisplayReading::TestPattern
            } else {
                query(self)
            },
        }
    }
}

#[cfg(windows)]
fn read_display(source: CaptureSource) -> DisplayReading {
    platform::read_display(source)
}

#[cfg(not(windows))]
fn read_display(_source: CaptureSource) -> DisplayReading {
    DisplayReading::Unsupported
}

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

#[cfg(any(windows, test))]
#[path = "display_targets.rs"]
mod targets;

#[cfg(any(windows, test))]
#[derive(serde::Serialize, serde::Deserialize)]
struct RecoveryRecord<M> {
    pid: u32,
    device: String,
    // Old records decode but must not restore an unbound source.
    #[serde(default)]
    targets: Option<targets::TargetSet>,
    original: M,
    applied: M,
}

#[cfg(any(windows, test))]
fn recover_record<M: serde::de::DeserializeOwned>(
    path: &std::path::Path,
    owner_alive: impl FnOnce(u32) -> bool,
    restore: impl FnOnce(&RecoveryRecord<M>) -> Result<()>,
) -> Result<()> {
    use anyhow::Context;
    use std::{fs, io};
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let record: RecoveryRecord<M> =
        serde_json::from_slice(&bytes).context("Read display recovery record")?;
    if owner_alive(record.pid) {
        return Ok(());
    }
    restore(&record)?;
    fs::remove_file(path).context("Remove display recovery record")
}

#[cfg(windows)]
mod platform {
    use super::*;
    use anyhow::{Context, ensure};
    use serde::Deserialize;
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
                Dxgi::{CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIFactory1},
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

    type Journal = RecoveryRecord<Mode>;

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

    // Shared output selection for the passive UI and the session refresh guard.
    fn find_device(source: CaptureSource) -> Result<Option<String>> {
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.context("Create DXGI factory")?;
        let adapter = match unsafe { factory.EnumAdapters1(source.adapter) } {
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Ok(None),
            result => result.context("Select capture adapter")?,
        };
        let output = match unsafe { adapter.EnumOutputs(source.monitor) } {
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Ok(None),
            result => result.context("Select capture monitor")?,
        };
        let desc = unsafe { output.GetDesc() }.context("Read capture display name")?;
        if !desc.AttachedToDesktop.as_bool() {
            return Ok(None);
        }
        let end = desc
            .DeviceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.DeviceName.len());
        ensure!(end != 0, "Empty capture display name");
        Ok(Some(String::from_utf16_lossy(&desc.DeviceName[..end])))
    }

    fn device(cli: &Cli) -> Result<String> {
        find_device(cli.into())?
            .context("Capture adapter/output not found or not attached to the desktop")
    }

    pub(super) fn read_display(source: CaptureSource) -> DisplayReading {
        match find_device(source) {
            Ok(Some(device)) => {
                let mode = current(&device).ok().and_then(|mode| {
                    (mode.dmPelsWidth != 0 && mode.dmPelsHeight != 0).then_some(DisplayMode {
                        width: mode.dmPelsWidth,
                        height: mode.dmPelsHeight,
                        // Windows returns 0 or 1 when the hardware default is used.
                        hz: (mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency),
                    })
                });
                DisplayReading::Active { device, mode }
            }
            Ok(None) => DisplayReading::NotAttached,
            Err(_) => DisplayReading::Unavailable,
        }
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

    fn bound_mode(
        device: &str,
        expected: Mode,
        targets: Option<&targets::TargetSet>,
    ) -> Option<DEVMODEW> {
        targets::bound_mode(
            targets,
            || {
                current(device)
                    .ok()
                    .filter(|mode| Mode::of(mode) == expected)
            },
            || targets::active(device),
        )
    }

    fn restore(journal: &Journal) -> Result<()> {
        let binding = journal.targets.as_ref();
        let device = &journal.device;
        let Some(now) = bound_mode(device, journal.applied, binding) else {
            eprintln!("Skipping display restore: mode or monitor binding could not be verified");
            return Ok(());
        };
        let old = journal.original;
        let supported = modes(device).iter().any(|m| {
            let candidate = Mode::of(m);
            candidate.same_format(old) && candidate.hz == old.hz
        });
        if bound_mode(device, journal.applied, binding).is_none() {
            eprintln!("Skipping display restore: mode or monitor binding changed");
            return Ok(());
        }
        ensure!(
            supported,
            "Original display mode is no longer available; leaving recovery record"
        );
        let mut target = now;
        target.dmDisplayFrequency = old.hz;
        target.dmFields |= DM_DISPLAYFREQUENCY;
        let test = test_mode(device, &target);
        if bound_mode(device, journal.applied, binding).is_none() {
            eprintln!("Skipping display restore: mode or monitor binding changed during preflight");
            return Ok(());
        }
        ensure!(
            test == DISP_CHANGE_SUCCESSFUL,
            "Display rejected the original refresh mode (test code {})",
            test.0
        );
        apply_mode(device, &target)?;
        // The check and write are separate Win32 calls; we cannot lock hotplug.
        ensure!(
            bound_mode(device, old, binding).is_some(),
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
        recover_record(path, owner_alive, restore)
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
            if cli.display_refresh == DisplayRefresh::Keep {
                // A prior recovery is attempted at host startup. Do not let a
                // pending record prevent a session that requests no mode write.
                return Ok(guard);
            }
            recover_path(&guard.journal_path)?;
            ensure!(
                !guard.journal_path.try_exists()?,
                "Another streaming host still owns the display recovery record"
            );
            let device = device(cli)?;
            let Some(binding) = targets::active(&device) else {
                eprintln!("Keeping display refresh: active monitor binding could not be verified");
                return Ok(guard);
            };
            let Ok(original) = current(&device) else {
                eprintln!("Keeping display refresh: current mode could not be verified");
                return Ok(guard);
            };
            let before = Mode::of(&original);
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
                    if bound_mode(&device, before, Some(&binding)).is_none() {
                        eprintln!("Keeping display refresh: mode or monitor binding changed");
                        return Ok(false);
                    }
                    let test = test_mode(&device, mode);
                    if bound_mode(&device, before, Some(&binding)).is_none() {
                        eprintln!(
                            "Keeping display refresh: mode or monitor binding changed during preflight"
                        );
                        return Ok(false);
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
                targets: Some(binding),
                original: before,
                applied: Mode::of(&target),
            };
            publish_journal(&guard.journal_path, &journal)?;
            if bound_mode(&journal.device, before, journal.targets.as_ref()).is_none() {
                // We never attempted a write, so this record must not restore.
                fs::remove_file(&guard.journal_path)
                    .context("Remove unused display recovery record")?;
                eprintln!("Keeping display refresh: mode or monitor binding changed before apply");
                return Ok(guard);
            }
            // Install RAII before the mode switch: all subsequent error exits restore.
            guard.journal = Some(journal);
            let journal = guard.journal.as_ref().unwrap();
            apply_mode(&journal.device, &target)?;
            let confirmed = current(&journal.device);
            if targets::active(&journal.device).as_ref() != journal.targets.as_ref() {
                // Do not claim that a new topology inherited the applied mode.
                // Drop (or crash recovery) must verify the original binding again.
                eprintln!(
                    "Monitor binding changed during refresh apply; continuing at the current mode"
                );
                return Ok(guard);
            }
            ensure!(
                Mode::of(&confirmed?) == journal.applied,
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
            assert!(journal.targets.is_some());
            assert!(targets::active(&device).as_ref() == journal.targets.as_ref());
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
    fn passive_display_status_preserves_cli_selection_and_does_not_guess() {
        use clap::Parser;
        use serde_json::{json, to_value};

        let cli = Cli::parse_from([
            "host",
            "--adapter",
            "1",
            "--monitor",
            "2",
            "--nvenc-gpu",
            "4",
        ]);
        let source = CaptureSource::from(&cli);
        let device = r"\\.\DISPLAY3";
        let active = source.describe_with(|s| {
            assert_eq!((s.adapter, s.monitor), (1, 2));
            DisplayReading::Active {
                device: device.into(),
                mode: Some(DisplayMode {
                    width: 2560,
                    height: 1440,
                    hz: Some(144),
                }),
            }
        });
        assert_eq!(
            to_value(active).unwrap(),
            json!({
                "state": "active", "adapter": 1, "monitor": 2, "device": device,
                "mode": { "width": 2560, "height": 1440, "hz": 144 }
            })
        );
        for (reading, state) in [
            (DisplayReading::NotAttached, "not_attached"),
            (DisplayReading::Unavailable, "unavailable"),
            (DisplayReading::Unsupported, "unsupported"),
        ] {
            assert_eq!(
                to_value(source.describe_with(|_| reading)).unwrap(),
                json!({
                    "state": state, "adapter": 1, "monitor": 2
                })
            );
        }
    }

    #[test]
    fn synthetic_source_never_queries_windows_display() {
        use clap::Parser;

        let cli = Cli::parse_from(["host", "--test-pattern"]);
        let display = CaptureSource::from(&cli).describe_with(|_| panic!("unexpected enumeration"));
        assert!(matches!(display.reading, DisplayReading::TestPattern));
    }

    #[test]
    fn crash_recovery_leaves_live_record_and_retires_unbound_legacy_record() {
        use std::fs;

        let path = std::env::temp_dir().join(format!(
            "mi-stream-recovery-test-{}-{:016x}.json",
            std::process::id(),
            crate::random_u64().unwrap(),
        ));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let cleanup = Cleanup(path);
        let path = &cleanup.0;
        fs::write(
            path,
            br#"{"pid":123,"device":"source1","original":144,"applied":120}"#,
        )
        .unwrap();

        recover_record::<u32>(
            path,
            |pid| pid == 123,
            |_| panic!("live owner's recovery callback ran"),
        )
        .unwrap();
        assert!(path.exists());

        recover_record::<u32>(
            path,
            |_| false,
            |_| anyhow::bail!("simulated transient write failure"),
        )
        .unwrap_err();
        assert!(path.exists());

        recover_record::<u32>(
            path,
            |_| false,
            |record| {
                assert_eq!(record.applied, 120);
                assert!(
                    targets::bound_mode(
                        record.targets.as_ref(),
                        || -> Option<u32> { panic!("legacy record read mode") },
                        || panic!("legacy record queried monitor identity"),
                    )
                    .is_none()
                );
                Ok(())
            },
        )
        .unwrap();
        assert!(!path.exists());
    }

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
