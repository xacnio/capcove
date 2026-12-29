//! Cuts a range out of a recording and encodes it again: on the GPU with the built-in engine
//! when the settings pick it, else with ffmpeg.

use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::encoders;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone)]
pub struct Options {
    pub encoder: String,
    pub bitrate_kbps: u32,
    pub rate_control: String,
    pub quality: u32,
    pub audio_codec: String,
    /// `None` keeps the source's extension.
    pub container: Option<String>,
    /// Output height cap; `None` keeps the source size.
    pub height: Option<u32>,
    /// The built-in engine is picked in the settings.
    pub builtin: bool,
    /// The built-in engine's NVENC lookahead setting.
    pub lookahead: bool,
}

impl Options {
    /// The current recording quality settings.
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        let text = |key: &str, default: &str| settings.str(&["video", key]).unwrap_or(default).to_owned();
        let number = |key: &str, default: u64| settings.get(&["video", key]).and_then(|v| v.as_u64()).unwrap_or(default) as u32;
        Self {
            encoder: text("encoder", "auto"),
            bitrate_kbps: number("bitrate_kbps", 12000),
            rate_control: text("rate_control", "cbr"),
            quality: number("quality", 23),
            audio_codec: text("audio_codec", "aac"),
            container: None,
            height: None,
            builtin: uses_builtin(settings),
            lookahead: settings.get(&["video", "encoder_lookahead"]).and_then(|v| v.as_bool()).unwrap_or(true),
        }
    }
}

/// Whether the settings pick the built-in engine.
pub fn uses_builtin(settings: &crate::settings::Settings) -> bool {
    settings.str(&["video", "recording_engine"]) == Some("builtin")
}

pub fn is_av1(encoder: &str) -> bool {
    encoder.contains("av1")
}

/// `auto` picks NVENC, then AMF H.264, falling back to x264.
pub fn resolve_encoder(encoder: &str) -> String {
    if encoder != "auto" {
        return encoder.to_owned();
    }
    let available = encoders::available();
    ["nvenc_h264", "amf_h264"].into_iter().find(|id| available.contains(id)).unwrap_or("x264_software").to_owned()
}

fn encoder_args(encoder: &str, bitrate_kbps: u32, rate_control: &str, quality: u32) -> (&'static str, Vec<String>) {
    let s = |items: &[&str]| items.iter().map(|item| item.to_string()).collect::<Vec<_>>();
    let (codec, mut args) = match encoder {
        "nvenc_h264" => ("h264_nvenc", s(&["-preset", "p4"])),
        "nvenc_hevc" => ("hevc_nvenc", s(&["-preset", "p4", "-tune", "hq"])),
        "nvenc_av1" => ("av1_nvenc", s(&["-preset", "p4", "-tune", "hq"])),
        "amf_h264" => ("h264_amf", s(&["-usage", "transcoding"])),
        "amf_hevc" => ("hevc_amf", s(&["-usage", "transcoding"])),
        "amf_av1" => ("av1_amf", s(&["-usage", "transcoding"])),
        "qsv_h264" => ("h264_qsv", s(&["-preset", "medium"])),
        "qsv_hevc" => ("hevc_qsv", s(&["-preset", "medium"])),
        "qsv_av1" => ("av1_qsv", s(&["-preset", "medium"])),
        "x265_software" => ("libx265", s(&["-preset", "veryfast"])),
        "svt_av1" => ("libsvtav1", s(&["-preset", "10"])),
        "aom_av1" => ("libaom-av1", s(&["-usage", "realtime", "-cpu-used", "8", "-row-mt", "1"])),
        _ => ("libx264", s(&["-preset", "veryfast"])),
    };
    let b = format!("{bitrate_kbps}k");
    let max = format!("{}k", (bitrate_kbps as f32 * 1.5).round() as u32);
    let q = quality.to_string();
    let vendor = encoder.split('_').next().unwrap_or_default();
    let rc: Vec<&str> = match (vendor, rate_control) {
        ("nvenc", "vbr") => vec!["-rc", "vbr", "-b:v", &b, "-maxrate", &max],
        ("nvenc", "cqp") => vec!["-rc", "constqp", "-qp", &q],
        ("nvenc", "vbr_cq") => vec!["-rc", "vbr", "-cq", &q, "-b:v", &b, "-maxrate", &max],
        ("nvenc", "lossless") => vec!["-rc", "constqp", "-qp", "0"],
        ("nvenc", _) => vec!["-rc", "cbr", "-b:v", &b],
        ("amf", "vbr") => vec!["-rc", "vbr_peak", "-b:v", &b, "-maxrate", &max],
        ("amf", "cqp") => vec!["-rc", "cqp", "-qp_i", &q, "-qp_p", &q, "-qp_b", &q],
        ("amf", "vbr_cq") => vec!["-rc", "vbr_peak", "-qp_i", &q, "-qp_p", &q, "-b:v", &b, "-maxrate", &max],
        ("amf", "lossless") => vec!["-rc", "cqp", "-qp_i", "0", "-qp_p", "0", "-qp_b", "0"],
        ("amf", _) => vec!["-rc", "cbr", "-b:v", &b],
        ("qsv", "vbr") => vec!["-b:v", &b, "-maxrate", &max],
        ("qsv", "cqp") => vec!["-global_quality", &q],
        ("qsv", "vbr_cq") => vec!["-look_ahead", "1", "-global_quality", &q, "-b:v", &b, "-maxrate", &max],
        ("qsv", "lossless") => vec!["-global_quality", "1"],
        ("qsv", _) => vec!["-b:v", &b, "-maxrate", &b, "-minrate", &b],
        (_, "vbr") => vec!["-b:v", &b, "-maxrate", &max],
        (_, "cqp") => vec!["-crf", &q],
        (_, "vbr_cq") => vec!["-crf", &q, "-maxrate", &b, "-bufsize", &b],
        ("x265", "lossless") => vec!["-x265-params", "lossless=1"],
        ("svt" | "aom", "lossless") => vec!["-crf", "0"],
        (_, "lossless") => vec!["-qp", "0"],
        ("x265", _) => vec!["-b:v", &b, "-maxrate", &b, "-bufsize", &b, "-x265-params", "hrd=1:strict-cbr=1"],
        ("svt" | "aom", _) => vec!["-b:v", &b, "-maxrate", &b, "-bufsize", &b],
        (_, _) => vec!["-b:v", &b, "-maxrate", &b, "-bufsize", &b, "-x264-params", "nal-hrd=cbr:force-cfr=1"],
    };
    args.extend(rc.into_iter().map(str::to_owned));
    (codec, args)
}

fn audio_args(codec: &str) -> Vec<String> {
    let (name, bitrate) = match codec {
        "opus" => ("libopus", Some("160k")),
        "mp3" => ("libmp3lame", Some("192k")),
        "flac" => ("flac", None),
        _ => ("aac", Some("192k")),
    };
    let mut args = vec!["-c:a".to_owned(), name.to_owned()];
    if let Some(bitrate) = bitrate {
        args.extend(["-b:a".to_owned(), bitrate.to_owned()]);
    }
    if name != "aac" {
        args.extend(["-strict".to_owned(), "-2".to_owned()]);
    }
    args
}

/// `Clip_<timestamp>.<ext>` next to the source, never overwriting.
fn output_path(dir: &Path, ext: &str) -> PathBuf {
    let stamp = format!("Clip_{}", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S-%3f"));
    let mut path = dir.join(format!("{stamp}.{ext}"));
    let mut counter = 1;
    while path.exists() {
        path = dir.join(format!("{stamp}_{counter}.{ext}"));
        counter += 1;
    }
    path
}

/// The export on the built-in engine, or `None` when it needs ffmpeg: a software encoder
/// or a format other than MP4, MOV and MKV (Media Foundation misreads MPEG-TS).
fn export_builtin(
    source: &Path,
    output: &Path,
    start_ms: u64,
    end_ms: u64,
    options: &Options,
    encoder: &str,
    progress: &(impl Fn(f32) + Send + Sync),
) -> Option<Result<(), String>> {
    use capcove_engine::telecine::{self, AudioCodec, Encoder, RateControl, VideoCodec};
    let known = |path: &Path| {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "mkv")
    };
    if !known(source) || !known(output) {
        return None;
    }
    let (vendor, codec) = encoder.split_once('_')?;
    if !matches!(vendor, "nvenc" | "amf" | "qsv") {
        return None;
    }
    let codec = match codec {
        "h264" => VideoCodec::H264,
        "hevc" => VideoCodec::Hevc,
        "av1" => VideoCodec::Av1,
        _ => return None,
    };
    let kbps = options.bitrate_kbps.max(100);
    // Same meaning as the ffmpeg arguments above.
    let qp = options.quality.min(51) as u8;
    let rate = match options.rate_control.as_str() {
        "vbr" => RateControl::Vbr { kbps, max_kbps: kbps * 3 / 2 },
        "cqp" => RateControl::ConstantQp(qp),
        "vbr_cq" => RateControl::TargetQuality { cq: qp, kbps, max_kbps: kbps * 3 / 2 },
        "lossless" => RateControl::Lossless,
        _ => RateControl::Cbr { kbps },
    };
    let (audio, audio_kbps) = match options.audio_codec.as_str() {
        "opus" => (AudioCodec::Opus, 160),
        "mp3" => (AudioCodec::Mp3, 192),
        "flac" => (AudioCodec::Flac, 0),
        _ => (AudioCodec::Aac, 192),
    };
    let ms = |ms: u64| std::time::Duration::from_millis(ms);
    let mut export = telecine::Export::new(source, output)
        .range(ms(start_ms)..ms(end_ms))
        .encoder(Encoder::Hardware)
        .tuning(capcove_engine::recording::builtin::tuning(options.lookahead))
        .codec(codec)
        .rate(rate)
        .audio_codec(audio);
    if audio_kbps > 0 {
        export = export.audio_bitrate_kbps(audio_kbps);
    }
    if let Some(height) = options.height {
        export = export.max_height(height);
    }
    let result = export.run(|done| {
        progress(done as f32);
        true
    });
    Some(result.map(|stats| log::info!("built-in export: {stats:?}")).map_err(|e| e.to_string()))
}

/// Re-encodes `start_ms..end_ms` of `source` and returns the new file. `progress` gets 0..=1.
pub fn export(source: &Path, start_ms: u64, end_ms: u64, options: &Options, progress: impl Fn(f32) + Send + Sync) -> Result<PathBuf, String> {
    if end_ms <= start_ms {
        return Err("End must be after start".into());
    }
    let encoder = resolve_encoder(&options.encoder);
    let (codec, rate_args) = encoder_args(&encoder, options.bitrate_kbps, &options.rate_control, options.quality);
    let container = options.container.as_deref().map(|c| if c == "mov" && is_av1(&encoder) { "mp4" } else { c });
    let ext = container.unwrap_or_else(|| source.extension().and_then(|e| e.to_str()).unwrap_or("mp4"));
    let dir = source.parent().ok_or("Invalid source path")?;
    std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let output = output_path(dir, ext);

    if options.builtin {
        match export_builtin(source, &output, start_ms, end_ms, options, &encoder, &progress) {
            Some(Ok(())) => {
                progress(1.);
                return Ok(output);
            }
            // Media Foundation reads no MPEG-TS and HEVC only with its extension.
            Some(Err(e)) => {
                log::warn!("built-in export failed, using ffmpeg: {e}");
                let _ = std::fs::remove_file(&output);
                progress(0.);
            }
            None => {}
        }
    }
    let ffmpeg = encoders::ffmpeg().ok_or("ffmpeg was not found")?;

    let total_ms = end_ms - start_ms;
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-ss".into(),
        format!("{:.3}", start_ms as f64 / 1000.),
        "-i".into(),
        source.to_string_lossy().into_owned(),
        "-t".into(),
        format!("{:.3}", total_ms as f64 / 1000.),
        "-map".into(),
        "0".into(),
    ];
    if let Some(height) = options.height {
        args.extend(["-vf".into(), format!("scale=-2:min({height}\\,ih)")]);
    }
    args.extend(["-c:v".into(), codec.into()]);
    args.extend(rate_args);
    args.extend(["-pix_fmt".into(), "yuv420p".into()]);
    args.extend(audio_args(&options.audio_codec));
    if matches!(container, Some("mp4" | "mov")) {
        args.extend(["-movflags".into(), "+faststart".into()]);
    }
    args.extend(["-progress".into(), "pipe:1".into(), "-nostats".into()]);
    args.push(output.to_string_lossy().into_owned());

    let mut child = Command::new(ffmpeg)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let line = line.trim();
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<i64>().ok()) {
                progress(((us / 1000).max(0) as f32 / total_ms as f32).min(1.));
            }
        }
    }
    let status = child.wait().map_err(|err| err.to_string())?;
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        let _ = std::fs::remove_file(&output);
        let tail: String = errors.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ");
        return Err(format!("ffmpeg failed: {tail}"));
    }
    progress(1.);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(builtin: bool) -> Options {
        Options {
            encoder: "nvenc_h264".into(),
            bitrate_kbps: 8000,
            rate_control: "cbr".into(),
            quality: 23,
            audio_codec: "aac".into(),
            container: None,
            height: Some(720),
            builtin,
        }
    }

    /// Exports 2 s to 6 s of CAPCOVE_EXPORT_SRC on the built-in engine, and of the same file
    /// with a `.ts` name, which Media Foundation can't read, through the ffmpeg fallback.
    #[test]
    #[ignore = "needs CAPCOVE_EXPORT_SRC and CAPCOVE_EXPORT_TS"]
    fn exports_on_the_gpu_and_falls_back() {
        for var in ["CAPCOVE_EXPORT_SRC", "CAPCOVE_EXPORT_TS"] {
            let source = PathBuf::from(std::env::var(var).unwrap());
            let started = std::time::Instant::now();
            let output = export(&source, 2000, 6000, &options(true), |_| {}).unwrap();
            eprintln!("{var}: {} in {:.2}s", output.display(), started.elapsed().as_secs_f64());
            assert!(std::fs::metadata(&output).unwrap().len() > 0);
        }
    }
}

