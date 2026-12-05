use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DisplayRefresh {
    Match,
    Keep,
}

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Low-buffer LAN HEVC game streaming for Windows + Android TV"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,
    /// FFmpeg 9+ with AMF and/or NVENC HEVC support
    #[arg(long, default_value = "tools/ffmpeg/bin/ffmpeg.exe", global = true)]
    pub ffmpeg: PathBuf,
    #[arg(long, default_value = "0.0.0.0", global = true)]
    pub bind: IpAddr,
    #[arg(long, default_value_t = 47990, global = true)]
    pub port: u16,
    /// Optional fixed pairing token (16+ characters); normally generated and saved locally
    #[arg(long, env = "MI_STREAM_TOKEN", global = true)]
    pub token: Option<String>,
    /// Hardware encoder; auto verifies a real encode before choosing NVENC or AMF
    #[arg(long, value_enum, default_value_t = Encoder::Auto, global = true)]
    pub encoder: Encoder,
    /// Experimental: keep the entire desktop proportional; requires --encoder nvenc
    #[arg(long, global = true, conflicts_with = "test_pattern")]
    pub fit_desktop: bool,
    /// Display output index on the capture GPU (0..8)
    #[arg(long, default_value_t = 0, global = true)]
    pub monitor: u32,
    /// GPU adapter index; use doctor to identify adapters/outputs
    #[arg(long, default_value_t = 0, global = true)]
    pub adapter: u32,
    /// Match desktop refresh to the stream cadence, or keep the current Windows mode
    #[arg(long, value_enum, default_value_t = DisplayRefresh::Match, global = true)]
    pub display_refresh: DisplayRefresh,
    /// NVIDIA encoding GPU index (NVENC order, separate from the DXGI capture adapter)
    #[arg(long, default_value_t = 0, global = true)]
    pub nvenc_gpu: u32,
    /// NVENC speed preset: p1 is fastest, p4 is the default quality/speed balance.
    #[arg(
        long,
        env = "MI_STREAM_NVENC_PRESET",
        value_enum,
        default_value = "p4",
        global = true
    )]
    pub nvenc_preset: NvencPreset,
    /// Target interval between NVENC IDRs in milliseconds; unset preserves the 30-frame GOP.
    #[arg(long, env = "MI_STREAM_NVENC_IDR_MS", global = true, value_parser=clap::value_parser!(u32).range(100..=2000))]
    pub nvenc_idr_ms: Option<u32>,
    /// NVENC VBV capacity in average frame sizes; 1 limits rate-control buffering
    /// on constrained links. This is not a hard per-frame byte limit.
    #[arg(long, env = "MI_STREAM_NVENC_VBV_FRAMES", global = true, default_value_t = 2, value_parser=clap::value_parser!(u32).range(1..=2))]
    pub nvenc_vbv_frames: u32,
    /// Add one parity packet per multi-fragment IDR to protect against adjacent fragment loss.
    #[arg(long, env = "MI_STREAM_KEYFRAME_BURST_FEC", global = true)]
    pub keyframe_burst_fec: bool,
    /// Protect multi-fragment P frames too; default off to preserve Wi-Fi headroom.
    #[arg(long, env = "MI_STREAM_VIDEO_BURST_FEC", global = true)]
    pub video_burst_fec: bool,
    /// Switch from delayed, incomplete video to a ready newer keyframe (experimental).
    #[arg(long, env = "MI_STREAM_FRESH_KEYFRAME", global = true)]
    pub fresh_keyframe: bool,
    /// UDP burst pacing ceiling; 80 fits typical 100 Mbps TV Ethernet
    #[arg(long, default_value_t = 80, global = true, value_parser=clap::value_parser!(u32).range(20..=900))]
    pub pace_mbps: u32,
    /// Lab only: separate nonblocking PCM sender; tolerate isolated local WouldBlock
    #[arg(long, global = true)]
    pub test_isolated_audio: bool,
    /// Synthetic test source instead of desktop, still uses hardware encoding
    #[arg(long, global = true)]
    pub test_pattern: bool,
    /// Request that Windows defer idle system sleep only while sending real video
    #[arg(long, global = true)]
    pub keep_awake_during_stream: bool,
    /// Experimental: reuse the validated encoder for audio-off sessions only
    #[arg(long, global = true)]
    pub reuse_encoder_on_start: bool,
    /// Local React control-panel HTTP port (loopback only)
    #[arg(long, default_value_t = 47989, global = true)]
    pub ui_port: u16,
    /// Keep the control panel available without opening the browser
    #[arg(long, global = true)]
    pub no_browser: bool,
}

impl Cli {
    pub fn validate_capture_options(&self) -> Result<()> {
        if self.fit_desktop && self.encoder != Encoder::Nvenc {
            bail!("--fit-desktop requires explicit --encoder nvenc");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Encoder {
    #[default]
    Auto,
    Amf,
    Nvenc,
}

impl Encoder {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动选择",
            Self::Amf => "AMD AMF",
            Self::Nvenc => "NVIDIA NVENC",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Amf => "amf",
            Self::Nvenc => "nvenc",
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum NvencPreset {
    P1,
    P4,
}

impl NvencPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::P1 => "p1",
            Self::P4 => "p4",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    Serve,
    Doctor {
        /// Compare short uninstrumented and instrumented NVIDIA desktop capture runs
        #[arg(long)]
        nvenc_timing: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    #[serde(rename = "type")]
    pub message_type: String,
    pub token: String,
    pub udp_port: u16,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    #[serde(default = "default_audio")]
    pub audio: bool,
}
fn default_audio() -> bool {
    true
}
impl Start {
    pub fn validate(&self) -> Result<()> {
        if self.message_type != "start" {
            bail!("Expected start message");
        }
        if self.udp_port < 1024 {
            bail!("UDP port must be >= 1024");
        }
        if ![(1280, 720), (1920, 1080), (2560, 1440)].contains(&(self.width, self.height)) {
            bail!("Supported resolutions: 1280x720, 1920x1080, 2560x1440");
        }
        if ![30, 60].contains(&self.fps) {
            bail!("Supported FPS: 30, 60");
        }
        if !(8..=60).contains(&self.bitrate_mbps) {
            bail!("Bitrate must be 8..60 Mbps");
        }
        Ok(())
    }
}

pub fn token_matches(expected: &str, supplied: &str) -> bool {
    let mut diff = expected.len() ^ supplied.len();
    for (i, b) in expected.bytes().enumerate() {
        diff |= (b ^ supplied.as_bytes().get(i).copied().unwrap_or(0)) as usize;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn isolated_audio_is_explicitly_opt_in() {
        assert!(!Cli::parse_from(["host", "serve"]).test_isolated_audio);
        assert!(Cli::parse_from(["host", "serve", "--test-isolated-audio"]).test_isolated_audio);
    }

    use super::*;
    #[test]
    fn start_validates_resource_limits() {
        let mut s: Start = serde_json::from_str(r#"{"type":"start","token":"x","udp_port":47992,"width":2560,"height":1440,"fps":60,"bitrate_mbps":30}"#).unwrap();
        assert!(s.validate().is_ok());
        s.width = 16384;
        assert!(s.validate().is_err());
        s.width = 2560;
        s.bitrate_mbps = 1000;
        assert!(s.validate().is_err());
    }
    #[test]
    fn system_idle_sleep_deferral_requires_explicit_flag() {
        assert!(!Cli::parse_from(["mi-stream-host"]).keep_awake_during_stream);
        assert!(
            Cli::parse_from(["mi-stream-host", "serve", "--keep-awake-during-stream"])
                .keep_awake_during_stream
        );
    }
    #[test]
    fn auth_rejects_prefix_and_non_ascii() {
        assert!(token_matches("0123456789abcdef", "0123456789abcdef"));
        assert!(!token_matches("0123456789abcdef", "0123456789abcde"));
        assert!(!token_matches("0123456789abcdef", "0123456789abcdef0"));
        assert!(!token_matches("0123456789abcdef", "电视"));
    }
}
