//! Encoder availability: the hardware encoders Windows offers, each tried on one frame, and
//! the software ones the built-in engine or ffmpeg brings.

use std::path::PathBuf;
use std::sync::OnceLock;

const HARDWARE: [&str; 9] = [
    "nvenc_h264", "nvenc_hevc", "nvenc_av1", "amf_h264", "amf_hevc", "amf_av1", "qsv_h264", "qsv_hevc", "qsv_av1",
];
const SOFTWARE: [&str; 4] = ["x264_software", "x265_software", "svt_av1", "aom_av1"];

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

/// Encoder ids that work on this machine. Blocking on first call, cached afterwards.
pub fn available() -> &'static [&'static str] {
    static CACHE: OnceLock<Vec<&'static str>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let found = capcove_engine::recording::builtin::hardware_encoder_choices();
        let hardware = found.into_iter().filter_map(|choice| {
            let id = serde_json::to_value(choice).ok()?;
            HARDWARE.into_iter().find(|known| id.as_str() == Some(known))
        });
        let has_ffmpeg = ffmpeg().is_some();
        let builtin = capcove_engine::recording::builtin::SOFTWARE_ENCODERS;
        // AOM AV1 comes only with ffmpeg.
        let software = SOFTWARE.into_iter().filter(move |&id| has_ffmpeg || (builtin && id != "aom_av1"));
        hardware.chain(software).collect()
    })
}
