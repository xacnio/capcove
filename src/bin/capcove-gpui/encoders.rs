//! Hardware encoder availability, probed with a one-frame ffmpeg dry run.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const HARDWARE: [(&str, &str); 9] = [
    ("nvenc_h264", "h264_nvenc"),
    ("nvenc_hevc", "hevc_nvenc"),
    ("nvenc_av1", "av1_nvenc"),
    ("amf_h264", "h264_amf"),
    ("amf_hevc", "hevc_amf"),
    ("amf_av1", "av1_amf"),
    ("qsv_h264", "h264_qsv"),
    ("qsv_hevc", "hevc_qsv"),
    ("qsv_av1", "av1_qsv"),
];
const SOFTWARE: [&str; 4] = ["x264_software", "x265_software", "svt_av1", "aom_av1"];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn ffmpeg() -> Option<PathBuf> {
    let bundled = std::env::current_exe().ok()?.parent()?.join("ffmpeg.exe");
    if bundled.is_file() {
        return Some(bundled);
    }
    #[cfg(debug_assertions)]
    {
        let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/packaging/binaries/ffmpeg-x86_64-pc-windows-msvc.exe"));
        if dev.is_file() {
            return Some(dev);
        }
    }
    None
}

fn probe(ffmpeg: &PathBuf, codec: &str) -> bool {
    // Hardware encoders reject tiny frames, so probe with a realistic size.
    Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=640x360"])
        .args(["-frames:v", "1", "-c:v", codec, "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|status| status.success())
}

/// Encoder ids that work on this machine. Blocking on first call, cached afterwards.
pub fn available() -> &'static [&'static str] {
    static CACHE: OnceLock<Vec<&'static str>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let Some(ffmpeg) = ffmpeg() else { return Vec::new() };
        let hardware: Vec<&'static str> = std::thread::scope(|scope| {
            let probes: Vec<_> = HARDWARE
                .iter()
                .map(|&(id, codec)| (id, scope.spawn(|| probe(&ffmpeg, codec))))
                .collect();
            probes.into_iter().filter_map(|(id, probe)| matches!(probe.join(), Ok(true)).then_some(id)).collect()
        });
        hardware.into_iter().chain(SOFTWARE).collect()
    })
}
