// This exercise never opens a desktop or a GPU: FFmpeg is intentionally absent.
#![cfg(windows)]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn synthetic_doctor_skips_journal_but_normal_doctor_still_attempts_recovery() {
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let tag = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mi-doctor-{}-{tag}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = Scratch(dir);
    let journal = dir.0.join("display-restore.json");
    // Invalid JSON is safe even if the ordinary command attempts recovery.
    let invalid = b"not a journal";
    fs::write(&journal, invalid).unwrap();

    for synthetic in [true, false] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mi-stream-host"));
        cmd.env_remove("MI_STREAM_DESKTOP_GATE")
            .env("MI_STREAM_STATE_DIR", &dir.0)
            .arg("--ffmpeg")
            .arg(dir.0.join("missing-ffmpeg.exe"));
        if synthetic {
            cmd.arg("--test-pattern");
        }
        let result = cmd.arg("doctor").output().unwrap();
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("FFmpeg"), "{stderr}");
        assert_eq!(
            stderr.contains("Display recovery still pending"),
            !synthetic,
            "{stderr}"
        );
        assert_eq!(fs::read(&journal).unwrap(), invalid);
        assert!(!dir.0.join("token").exists());
    }
}
