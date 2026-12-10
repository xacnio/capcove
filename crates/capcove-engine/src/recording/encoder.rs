//! FFmpeg process management: builds the encode command, spawns it and pipes NV12 frames to stdin.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use serde::Serialize;
use crate::host::AppHandle;
use crate::host::process::{CommandChild, CommandEvent};

use crate::config::EncoderChoice;

/// Caches `resolve_auto`'s result; encoder support doesn't change while the app runs.
#[derive(Default)]
pub struct AutoEncoderCache(Mutex<Option<EncoderChoice>>);

/// Caches the `list_available_encoders` probe, which is slow (one ffmpeg dry-run per hardware candidate).
#[derive(Default)]
pub struct EncoderListCache(Mutex<Option<Vec<EncoderInfo>>>);

#[derive(Debug, Clone, Serialize)]
pub struct EncoderInfo {
    pub kind: EncoderChoice,
    pub label: String,
    pub available: bool,
}

/// Returns the cached encoder list, probing once if it isn't warmed yet.
pub async fn cached_available_encoders(app: &AppHandle) -> Vec<EncoderInfo> {
    use crate::host::Manager;
    if let Some(cache) = app.try_state::<EncoderListCache>() {
        if let Some(cached) = cache.0.lock().unwrap().clone() {
            return cached;
        }
    }
    let list = list_available_encoders(app).await;
    if let Some(cache) = app.try_state::<EncoderListCache>() {
        *cache.0.lock().unwrap() = Some(list.clone());
    }
    list
}

/// All concrete (non-`Auto`) encoders in display order. Hardware ones are probed with a 1-frame
/// dry-run so "available" means the hardware works, not just that ffmpeg was built with it.
pub async fn list_available_encoders(app: &AppHandle) -> Vec<EncoderInfo> {
    let candidates = [
        (EncoderChoice::NvencH264, "NVIDIA NVENC (H.264)"),
        (EncoderChoice::NvencHevc, "NVIDIA NVENC (HEVC)"),
        (EncoderChoice::NvencAv1, "NVIDIA NVENC (AV1)"),
        (EncoderChoice::AmfH264, "AMD AMF (H.264)"),
        (EncoderChoice::AmfHevc, "AMD AMF (HEVC)"),
        (EncoderChoice::AmfAv1, "AMD AMF (AV1)"),
        (EncoderChoice::QsvH264, "Intel QSV (H.264)"),
        (EncoderChoice::QsvHevc, "Intel QSV (HEVC)"),
        (EncoderChoice::QsvAv1, "Intel QSV (AV1)"),
        (EncoderChoice::X264Software, "Software x264 (H.264)"),
        (EncoderChoice::X265Software, "Software x265 (HEVC)"),
        (EncoderChoice::SvtAv1, "Software SVT-AV1"),
        (EncoderChoice::AomAv1, "Software AOM AV1"),
    ];
    let mut out = Vec::with_capacity(candidates.len());
    for (kind, label) in candidates {
        // Software encoders always work.
        let available = matches!(
            kind,
            EncoderChoice::X264Software | EncoderChoice::X265Software | EncoderChoice::SvtAv1 | EncoderChoice::AomAv1
        ) || probe_encoder(app, Path::new("ffmpeg"), &kind).await;
        out.push(EncoderInfo { kind, label: label.into(), available });
    }
    out
}

/// Rotating-segment container for the disk replay buffer. Both keep the open segment readable
/// without a finalized index; the codec decides which one is legal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SegmentContainer {
    /// MPEG-TS, the default for H.264/HEVC.
    MpegTs,
    /// Fragmented MP4, for AV1, which MPEG-TS only carries as opaque private data.
    FragMp4,
}

impl SegmentContainer {
    pub fn ext(self) -> &'static str {
        match self {
            SegmentContainer::MpegTs => "ts",
            SegmentContainer::FragMp4 => "mp4",
        }
    }
}

/// AV1 needs fragmented MP4; everything else uses MPEG-TS.
pub fn segment_container_for(encoder: &EncoderChoice) -> SegmentContainer {
    match encoder {
        EncoderChoice::NvencAv1
        | EncoderChoice::AmfAv1
        | EncoderChoice::QsvAv1
        | EncoderChoice::SvtAv1
        | EncoderChoice::AomAv1 => SegmentContainer::FragMp4,
        _ => SegmentContainer::MpegTs,
    }
}

pub(crate) fn encoder_args(choice: &EncoderChoice, bitrate_kbps: u32, rate_control: crate::config::RateControl, quality: u32) -> (&'static str, Vec<String>) {
    let (codec, mut args): (&'static str, Vec<String>) = match choice {
        EncoderChoice::NvencH264 => ("h264_nvenc", vec!["-preset".into(), "p4".into()]),
        EncoderChoice::NvencHevc => ("hevc_nvenc", vec!["-preset".into(), "p4".into(), "-tune".into(), "hq".into()]),
        EncoderChoice::NvencAv1 => ("av1_nvenc", vec!["-preset".into(), "p4".into(), "-tune".into(), "hq".into()]),
        EncoderChoice::AmfH264 => ("h264_amf", vec!["-usage".into(), "transcoding".into()]),
        EncoderChoice::AmfHevc => ("hevc_amf", vec!["-usage".into(), "transcoding".into()]),
        EncoderChoice::AmfAv1 => ("av1_amf", vec!["-usage".into(), "transcoding".into()]),
        EncoderChoice::QsvH264 => ("h264_qsv", vec!["-preset".into(), "medium".into()]),
        EncoderChoice::QsvHevc => ("hevc_qsv", vec!["-preset".into(), "medium".into()]),
        EncoderChoice::QsvAv1 => ("av1_qsv", vec!["-preset".into(), "medium".into()]),
        EncoderChoice::X264Software => ("libx264", vec!["-preset".into(), "veryfast".into()]),
        EncoderChoice::X265Software => ("libx265", vec!["-preset".into(), "veryfast".into()]),
        // Fastest preset; slower ones can't keep up with a live 60fps feed.
        EncoderChoice::SvtAv1 => ("libsvtav1", vec!["-preset".into(), "10".into()]),
        EncoderChoice::AomAv1 => ("libaom-av1", vec!["-usage".into(), "realtime".into(), "-cpu-used".into(), "8".into(), "-row-mt".into(), "1".into()]),
        EncoderChoice::Auto => unreachable!("Auto must be resolved before encoder_args"),
    };
    args.append(&mut rate_control_args(choice, bitrate_kbps, rate_control, quality));
    (codec, args)
}

/// Rate-control flags for the local encode (file and replay segments); the live feed uses
/// `live_cbr_args` instead. `quality` is the QP/CRF for `Cqp`/`VbrCq`.
/// Only NVENC has an exact capped-quality mode; AMF approximates it with QP plus a bitrate cap,
/// and software encoders use capped CRF. Lossless is bit-exact only on x264/x265.
fn rate_control_args(choice: &EncoderChoice, bitrate_kbps: u32, rate_control: crate::config::RateControl, quality: u32) -> Vec<String> {
    use crate::config::RateControl;
    let b = format!("{bitrate_kbps}k");
    let vbr_max = format!("{}k", (bitrate_kbps as f32 * 1.5).round() as u32);
    let q = quality.to_string();
    match (choice, rate_control) {
        (EncoderChoice::NvencH264 | EncoderChoice::NvencHevc | EncoderChoice::NvencAv1, RateControl::Cbr) => {
            vec!["-rc".into(), "cbr".into(), "-b:v".into(), b]
        }
        (EncoderChoice::NvencH264 | EncoderChoice::NvencHevc | EncoderChoice::NvencAv1, RateControl::Vbr) => {
            vec!["-rc".into(), "vbr".into(), "-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::NvencH264 | EncoderChoice::NvencHevc | EncoderChoice::NvencAv1, RateControl::Cqp) => {
            vec!["-rc".into(), "constqp".into(), "-qp".into(), q]
        }
        (EncoderChoice::NvencH264 | EncoderChoice::NvencHevc | EncoderChoice::NvencAv1, RateControl::VbrCq) => {
            vec!["-rc".into(), "vbr".into(), "-cq".into(), q, "-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::NvencH264 | EncoderChoice::NvencHevc | EncoderChoice::NvencAv1, RateControl::Lossless) => {
            vec!["-rc".into(), "constqp".into(), "-qp".into(), "0".into()]
        }

        (EncoderChoice::AmfH264 | EncoderChoice::AmfHevc | EncoderChoice::AmfAv1, RateControl::Cbr) => {
            vec!["-rc".into(), "cbr".into(), "-b:v".into(), b]
        }
        (EncoderChoice::AmfH264 | EncoderChoice::AmfHevc | EncoderChoice::AmfAv1, RateControl::Vbr) => {
            // Peak-constrained VBR: `-b:v` is the average, `-maxrate` the ceiling.
            vec!["-rc".into(), "vbr_peak".into(), "-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::AmfH264 | EncoderChoice::AmfHevc | EncoderChoice::AmfAv1, RateControl::Cqp) => {
            vec!["-rc".into(), "cqp".into(), "-qp_i".into(), q.clone(), "-qp_p".into(), q.clone(), "-qp_b".into(), q]
        }
        (EncoderChoice::AmfH264 | EncoderChoice::AmfHevc | EncoderChoice::AmfAv1, RateControl::VbrCq) => {
            vec!["-rc".into(), "vbr_peak".into(), "-qp_i".into(), q.clone(), "-qp_p".into(), q, "-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::AmfH264 | EncoderChoice::AmfHevc | EncoderChoice::AmfAv1, RateControl::Lossless) => {
            vec!["-rc".into(), "cqp".into(), "-qp_i".into(), "0".into(), "-qp_p".into(), "0".into(), "-qp_b".into(), "0".into()]
        }

        (EncoderChoice::QsvH264 | EncoderChoice::QsvHevc | EncoderChoice::QsvAv1, RateControl::Cbr) => {
            vec!["-b:v".into(), b.clone(), "-maxrate".into(), b.clone(), "-minrate".into(), b]
        }
        (EncoderChoice::QsvH264 | EncoderChoice::QsvHevc | EncoderChoice::QsvAv1, RateControl::Vbr) => {
            vec!["-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::QsvH264 | EncoderChoice::QsvHevc | EncoderChoice::QsvAv1, RateControl::Cqp) => {
            vec!["-global_quality".into(), q]
        }
        (EncoderChoice::QsvH264 | EncoderChoice::QsvHevc | EncoderChoice::QsvAv1, RateControl::VbrCq) => {
            vec!["-look_ahead".into(), "1".into(), "-global_quality".into(), q, "-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::QsvH264 | EncoderChoice::QsvHevc | EncoderChoice::QsvAv1, RateControl::Lossless) => {
            vec!["-global_quality".into(), "1".into()]
        }

        (EncoderChoice::X264Software, RateControl::Cbr) => vec![
            "-b:v".into(), b.clone(), "-maxrate".into(), b.clone(), "-bufsize".into(), b,
            "-x264-params".into(), "nal-hrd=cbr:force-cfr=1".into(),
        ],
        (EncoderChoice::X264Software, RateControl::Vbr) => vec!["-b:v".into(), b, "-maxrate".into(), vbr_max],
        (EncoderChoice::X264Software, RateControl::Cqp) => vec!["-crf".into(), q],
        (EncoderChoice::X264Software, RateControl::VbrCq) => vec!["-crf".into(), q, "-maxrate".into(), b.clone(), "-bufsize".into(), b],
        (EncoderChoice::X264Software, RateControl::Lossless) => vec!["-qp".into(), "0".into()],

        (EncoderChoice::X265Software, RateControl::Cbr) => vec![
            "-b:v".into(), b.clone(), "-maxrate".into(), b.clone(), "-bufsize".into(), b,
            "-x265-params".into(), "hrd=1:strict-cbr=1".into(),
        ],
        (EncoderChoice::X265Software, RateControl::Vbr) => vec!["-b:v".into(), b, "-maxrate".into(), vbr_max],
        (EncoderChoice::X265Software, RateControl::Cqp) => vec!["-crf".into(), q],
        (EncoderChoice::X265Software, RateControl::VbrCq) => vec!["-crf".into(), q, "-maxrate".into(), b.clone(), "-bufsize".into(), b],
        (EncoderChoice::X265Software, RateControl::Lossless) => vec!["-x265-params".into(), "lossless=1".into()],

        (EncoderChoice::SvtAv1 | EncoderChoice::AomAv1, RateControl::Cbr) => {
            vec!["-b:v".into(), b.clone(), "-maxrate".into(), b.clone(), "-bufsize".into(), b]
        }
        (EncoderChoice::SvtAv1 | EncoderChoice::AomAv1, RateControl::Vbr) => {
            vec!["-b:v".into(), b, "-maxrate".into(), vbr_max]
        }
        (EncoderChoice::SvtAv1 | EncoderChoice::AomAv1, RateControl::Cqp) => vec!["-crf".into(), q],
        (EncoderChoice::SvtAv1 | EncoderChoice::AomAv1, RateControl::VbrCq) => {
            vec!["-crf".into(), q, "-maxrate".into(), b.clone(), "-bufsize".into(), b]
        }
        // Not bit-exact; the lowest CRF is the closest practical option.
        (EncoderChoice::SvtAv1 | EncoderChoice::AomAv1, RateControl::Lossless) => vec!["-crf".into(), "0".into()],

        (EncoderChoice::Auto, _) => unreachable!("Auto must be resolved before encoder_args"),
    }
}

/// Forces true CBR on the live feed; `-b:v` alone lets several encoders drift.
/// `buffer_secs` sets the VBV buffer size.
fn live_cbr_args(encoder: &EncoderChoice, bitrate_kbps: u32, buffer_secs: f32) -> Vec<String> {
    let b = format!("{bitrate_kbps}k");
    let bufsize_kbits = ((bitrate_kbps as f32 * buffer_secs).round() as u32).max(1);
    let buf = format!("{bufsize_kbits}k");
    match encoder {
        EncoderChoice::NvencH264 | EncoderChoice::NvencHevc | EncoderChoice::NvencAv1
        | EncoderChoice::AmfH264 | EncoderChoice::AmfHevc | EncoderChoice::AmfAv1 => {
            vec!["-bufsize".into(), buf]
        }
        EncoderChoice::SvtAv1 => vec!["-bufsize".into(), buf],
        EncoderChoice::X264Software => vec![
            "-maxrate".into(), b.clone(), "-bufsize".into(), buf,
            "-x264-params".into(), "nal-hrd=cbr:force-cfr=1".into(),
        ],
        EncoderChoice::X265Software => vec![
            "-maxrate".into(), b.clone(), "-bufsize".into(), buf,
            "-x265-params".into(), "hrd=1:strict-cbr=1".into(),
        ],
        _ => vec!["-maxrate".into(), b.clone(), "-minrate".into(), b, "-bufsize".into(), buf],
    }
}

/// Live-only encode settings; the local file keeps its own.
#[derive(Clone)]
pub struct LiveStreamParams {
    pub rtmp_url: String,
    /// Already capped for the live platform, not the local recording settings.
    pub bitrate_kbps: u32,
    pub resolution: crate::config::RecordingResolution,
    pub max_fps: u32,
    pub keyframe_interval_secs: u32,
    pub audio_codec: crate::config::AudioCodec,
    pub audio_sample_rate: u32,
    /// VBV buffer size in seconds of the target bitrate.
    pub cbr_buffer_secs: f32,
}

/// `Auto` order: NVENC H.264 > AMF H.264 > x264. QSV is skipped because it can pass the probe
/// yet stall on real captures; it can still be picked explicitly.
pub async fn resolve_auto(app: &AppHandle, ffmpeg_path: &Path) -> EncoderChoice {
    use crate::host::Manager;
    if let Some(cache) = app.try_state::<AutoEncoderCache>() {
        if let Some(cached) = cache.0.lock().unwrap().clone() {
            return cached;
        }
    }
    let mut resolved = EncoderChoice::X264Software;
    for candidate in [EncoderChoice::NvencH264, EncoderChoice::AmfH264] {
        if probe_encoder(app, ffmpeg_path, &candidate).await {
            resolved = candidate;
            break;
        }
    }
    if let Some(cache) = app.try_state::<AutoEncoderCache>() {
        *cache.0.lock().unwrap() = Some(resolved.clone());
    }
    resolved
}

async fn probe_encoder(app: &AppHandle, _ffmpeg_path: &Path, choice: &EncoderChoice) -> bool {
    let (codec, _) = encoder_args(choice, 1000, crate::config::RateControl::Cbr, 23);
    let Ok(cmd) = crate::integrity::ffmpeg_sidecar(app) else { return false };
    // Hardware encoders reject tiny frames (NVENC refuses 64x64), which would read as unavailable.
    let args = [
        "-hide_banner", "-loglevel", "error", "-y",
        "-f", "lavfi", "-i", "color=black:s=640x360",
        "-frames:v", "1", "-c:v", codec, "-f", "null", "-",
    ];
    let Ok(output) = cmd.args(args).output().await else { return false };
    let ok = output.status.success();
    if !ok {
        log::debug!("encoder probe {codec}: {}", String::from_utf8_lossy(&output.stderr).lines().next().unwrap_or(""));
    }
    ok
}

/// Frame size passed to ffmpeg via `-s`; `yuv420p` needs even dimensions. Every frame must be
/// fit to it (see `fit_frame_to_dims`) or a stride mismatch shears the image.
pub(crate) fn even_dims(width: u32, height: u32) -> (u32, u32) {
    (width - (width % 2), height - (height % 2))
}

/// Stretches a BGRA buffer to exactly `dst_w`x`dst_h`. The stdin pipe's `-s WxH` is fixed for the
/// process, so a resized source must be scaled back or every later frame decodes sheared.
/// The resize is channel-agnostic, so treating BGRA as RGBA is fine.
pub(crate) fn fit_frame_to_dims(bgra: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> std::borrow::Cow<'_, [u8]> {
    if src_w == dst_w && src_h == dst_h {
        return std::borrow::Cow::Borrowed(bgra);
    }
    let Some(src_img) = image::RgbaImage::from_raw(src_w, src_h, bgra.to_vec()) else {
        return std::borrow::Cow::Owned(vec![0u8; dst_w as usize * dst_h as usize * 4]);
    };
    let resized = image::imageops::resize(&src_img, dst_w, dst_h, image::imageops::FilterType::Triangle);
    std::borrow::Cow::Owned(resized.into_raw())
}

/// Tags the video as BT.709 limited range, matching what the frames are.
fn push_color_tags(args: &mut Vec<String>) {
    for (key, value) in [("-color_range", "tv"), ("-colorspace", "bt709"), ("-color_primaries", "bt709"), ("-color_trc", "bt709")] {
        args.push(key.into());
        args.push(value.into());
    }
}

/// A captured frame as NV12 at the encoder's size.
pub(crate) fn frame_to_nv12(msg: super::capture_session::FrameMsg, width: u32, height: u32) -> Arc<[u8]> {
    if msg.nv12 && (msg.width, msg.height) == (width, height) {
        return Arc::from(msg.pixels);
    }
    if msg.nv12 {
        // Converted for an older size; shouldn't happen, so blank it.
        return Arc::from(vec![16u8; super::nv12::frame_len(width, height)]);
    }
    let fitted = fit_frame_to_dims(&msg.pixels, msg.width, msg.height, width, height);
    Arc::from(super::nv12::from_bgra(&fitted, width, height))
}

/// Whether a captured frame is (near-)black.
pub(crate) fn frame_is_black(msg: &super::capture_session::FrameMsg) -> bool {
    if msg.nv12 {
        super::nv12::is_mostly_black(&msg.pixels, msg.width, msg.height)
    } else {
        super::placeholder::is_mostly_black(&msg.pixels)
    }
}

/// A placeholder card as NV12.
pub(crate) fn card_nv12(width: u32, height: u32, text: &str) -> Arc<[u8]> {
    Arc::from(super::nv12::from_bgra(&super::placeholder::render(width, height, text), width, height))
}

pub struct EncodeJob {
    pub child: CommandChild,
}

impl EncodeJob {
    /// Writes one NV12 frame to ffmpeg's stdin. Blocks, so call it from a writer thread.
    pub fn write_frame(&mut self, bgra: &[u8]) -> Result<(), String> {
        self.child.write(bgra).map_err(|e| e.to_string())
    }

    /// Closes stdin so ffmpeg finishes gracefully. Only the live job may be force-killed after a
    /// grace period; the local one waits so the file isn't corrupted.
    pub fn finish(self, allow_kill: bool) {
        let pid = self.child.pid();
        drop(self.child);
        if allow_kill {
            crate::win_util::wait_or_kill_process(pid, 15_000);
        }
    }
}

/// Runs one `EncodeJob` on its own thread behind a bounded channel. A stalled ffmpeg drops frames
/// instead of blocking the caller's pacing loop, which would shorten the encoded duration.
pub struct JobFeeder {
    tx: Option<std::sync::mpsc::SyncSender<Arc<[u8]>>>,
    thread: Option<JoinHandle<()>>,
}

impl JobFeeder {
    pub fn spawn(mut job: EncodeJob, kind: &'static str) -> Self {
        // Absorbs a brief hiccup without becoming a latency buffer.
        let (tx, rx) = std::sync::mpsc::sync_channel::<Arc<[u8]>>(2);
        // See `EncodeJob::finish`.
        let allow_kill = kind == "live stream";
        let thread = std::thread::spawn(move || {
            while let Ok(frame) = rx.recv() {
                if let Err(e) = job.write_frame(&frame) {
                    log::error!("failed to write frame to {kind}: {e}");
                    break;
                }
            }
            job.finish(allow_kill);
        });
        Self { tx: Some(tx), thread: Some(thread) }
    }

    /// Queues a frame. Returns `false` once the job thread has exited.
    pub fn send(&self, frame: Arc<[u8]>) -> bool {
        match &self.tx {
            Some(tx) => !matches!(tx.try_send(frame), Err(std::sync::mpsc::TrySendError::Disconnected(_))),
            None => false,
        }
    }

    /// Disconnects the channel without waiting, so stopping two jobs doesn't serialize their catch-up.
    pub fn disconnect(&mut self) {
        self.tx = None;
    }

    /// `disconnect()` plus a blocking join.
    pub fn stop(mut self) {
        self.disconnect();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Downscale filter for a resolution cap; `min(H, ih)` never upscales and `-2` keeps width even.
fn push_scale_args(args: &mut Vec<String>, resolution: &crate::config::RecordingResolution) {
    if let Some(h) = resolution.height() {
        args.push("-vf".into());
        args.push(format!("scale=-2:'min({h},ih)'"));
    }
}

/// Scale and `fps=` merged into one chain, since ffmpeg takes one `-vf` per output. `fps=`
/// conforms the real input timestamps to a constant rate.
fn scale_and_fps_filter(resolution: &crate::config::RecordingResolution, fps: u32) -> String {
    let mut parts = Vec::new();
    if let Some(h) = resolution.height() {
        parts.push(format!("scale=-2:'min({h},ih)'"));
    }
    parts.push(format!("fps={fps}"));
    parts.join(",")
}

/// Audio codec args. Non-AAC codecs get `-strict -2` since some builds mark opus/flac in mp4 experimental.
fn push_audio_codec_args(args: &mut Vec<String>, audio_count: usize, codec: &crate::config::AudioCodec) {
    if audio_count == 0 {
        return;
    }
    let (name, bitrate) = codec.ffmpeg_args();
    args.push("-c:a".into());
    args.push(name.into());
    if let Some(b) = bitrate {
        args.push("-b:a".into());
        args.push(b.into());
    }
    if !matches!(codec, crate::config::AudioCodec::Aac) {
        args.push("-strict".into());
        args.push("-2".into());
    }
}

/// One audio source as a local TCP relay input; ffmpeg's only stdin pipe carries the video.
pub struct AudioStreamSpec {
    pub port: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_fmt: &'static str, // "s16le" | "f32le"
    pub label: String,
    /// Part of the first ("Mix") track, which most players and platforms treat as the audio.
    pub main_mix: bool,
    /// Single-track mode: everything collapses into one weighted mixdown. Same on every spec of a session.
    pub mix_only: bool,
    /// `amix` weight in single-track mode (1.0 = untouched, ducked sources get less).
    pub weight: f32,
}

/// Weighted `amix` filter for the given 1-based input indices; `rebase` appends `asetpts=PTS-STARTPTS`.
fn amix_filter(audio: &[AudioStreamSpec], indices: &[usize], out: &str, rebase: bool) -> String {
    let inputs: String = indices.iter().map(|i| format!("[{}:a]", i + 1)).collect();
    let weighted = indices.iter().any(|&i| (audio[i].weight - 1.0).abs() > f32::EPSILON);
    let weights = if weighted {
        format!(
            ":weights={}",
            indices.iter().map(|&i| format!("{}", audio[i].weight)).collect::<Vec<_>>().join(" ")
        )
    } else {
        String::new()
    };
    let rebase = if rebase { ",asetpts=PTS-STARTPTS" } else { "" };
    format!("{inputs}amix=inputs={}:duration=longest:normalize=0{weights}{rebase}[{out}]", indices.len())
}

/// Maps audio inputs to output tracks: with 2+ mix sources, track 1 is their `amix`, then each
/// source verbatim. Returns the track count.
/// `rebase` zero-bases audio for the wallclock-stamped buffer paths, whose epoch timestamps
/// overflow MPEG-TS's 33 bits and break the save concat.
fn push_audio_track_maps(args: &mut Vec<String>, audio: &[AudioStreamSpec], rebase: bool) -> usize {
    if audio.is_empty() {
        return 0;
    }
    // Per-output zero-basing for a directly mapped track.
    let push_rebase = |args: &mut Vec<String>, out_a_idx: usize| {
        if rebase {
            args.push(format!("-filter:a:{out_a_idx}"));
            args.push("asetpts=PTS-STARTPTS".into());
        }
    };

    // Single-track mode: one weighted mixdown, nothing else.
    if audio.iter().any(|a| a.mix_only) {
        if audio.len() == 1 {
            args.push("-map".into());
            args.push("1:a".into());
            push_rebase(args, 0);
        } else {
            let all: Vec<usize> = (0..audio.len()).collect();
            args.push("-filter_complex".into());
            args.push(amix_filter(audio, &all, "amain", rebase));
            args.push("-map".into());
            args.push("[amain]".into());
        }
        args.push("-metadata:s:a:0".into());
        args.push("title=Audio".into());
        return 1;
    }

    let mains: Vec<usize> = audio.iter().enumerate().filter(|(_, a)| a.main_mix).map(|(i, _)| i).collect();

    if audio.len() >= 2 && mains.len() >= 2 {
        args.push("-filter_complex".into());
        args.push(amix_filter(audio, &mains, "amain", rebase));
        args.push("-map".into());
        args.push("[amain]".into());
        args.push("-metadata:s:a:0".into());
        args.push("title=Mix".into());
        for (i, a) in audio.iter().enumerate() {
            args.push("-map".into());
            args.push(format!("{}:a", i + 1));
            // The `amix` track sits at a:0.
            push_rebase(args, i + 1);
            args.push(format!("-metadata:s:a:{}", i + 1));
            args.push(format!("title={}", a.label));
        }
        return audio.len() + 1;
    }

    // Zero or one mix members: put it first, no filtering.
    let order: Vec<usize> = mains
        .iter()
        .copied()
        .chain((0..audio.len()).filter(|i| !mains.contains(i)))
        .collect();
    for (t, i) in order.iter().enumerate() {
        args.push("-map".into());
        args.push(format!("{}:a", i + 1));
        push_rebase(args, t);
        args.push(format!("-metadata:s:a:{t}"));
        args.push(format!("title={}", audio[*i].label));
    }
    audio.len()
}

/// Track titles in the same order as `push_audio_track_maps` (keep in sync). MPEG-TS drops
/// per-stream title tags, so the replay save reapplies these on the final concat.
pub fn audio_track_titles(audio: &[AudioStreamSpec]) -> Vec<String> {
    if audio.is_empty() {
        return Vec::new();
    }
    if audio.iter().any(|a| a.mix_only) {
        return vec!["Audio".to_string()];
    }
    let mains: Vec<usize> = audio.iter().enumerate().filter(|(_, a)| a.main_mix).map(|(i, _)| i).collect();
    if audio.len() >= 2 && mains.len() >= 2 {
        let mut titles = vec!["Mix".to_string()];
        titles.extend(audio.iter().map(|a| a.label.clone()));
        return titles;
    }
    let order: Vec<usize> = mains.iter().copied().chain((0..audio.len()).filter(|i| !mains.contains(i))).collect();
    order.iter().map(|&i| audio[i].label.clone()).collect()
}

/// Rawvideo-from-stdin plus TCP-relay audio inputs, shared by every encode process.
fn raw_input_args(even_w: u32, even_h: u32, fps: u32, audio: &[AudioStreamSpec]) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-f".into(), "rawvideo".into(),
        "-pix_fmt".into(), "nv12".into(),
        "-s".into(), format!("{even_w}x{even_h}"),
        "-r".into(), fps.to_string(),
        // The capture path converts to BT.709 limited range.
        "-color_range".into(), "tv".into(),
        "-colorspace".into(), "bt709".into(),
        "-color_primaries".into(), "bt709".into(),
        "-color_trc".into(), "bt709".into(),
        "-i".into(), "-".into(),
    ];
    for a in audio {
        args.push("-f".into());
        args.push(a.sample_fmt.into());
        args.push("-ar".into());
        args.push(a.sample_rate.to_string());
        args.push("-ac".into());
        args.push(a.channels.to_string());
        args.push("-i".into());
        args.push(format!("tcp://127.0.0.1:{}", a.port));
    }
    // Progress on stdout once a second, for the actual-bitrate stat.
    args.extend(["-progress".into(), "pipe:1".into(), "-stats_period".into(), "1".into(), "-nostats".into()]);
    args
}

/// Wallclock-stamped audio inputs for the replay buffer. With sample-counted audio a capture
/// stall makes segment A/V durations diverge, and the `-c copy` concat bakes that in.
fn push_wallclock_audio_inputs(args: &mut Vec<String>, audio: &[AudioStreamSpec]) {
    for a in audio {
        args.push("-use_wallclock_as_timestamps".into());
        args.push("1".into());
        args.push("-f".into());
        args.push(a.sample_fmt.into());
        args.push("-ar".into());
        args.push(a.sample_rate.to_string());
        args.push("-ac".into());
        args.push(a.channels.to_string());
        args.push("-i".into());
        args.push(format!("tcp://127.0.0.1:{}", a.port));
    }
}

fn spawn_ffmpeg(app: &AppHandle, args: Vec<String>) -> Result<(EncodeJob, crate::host::async_runtime::Receiver<CommandEvent>), String> {
    let cmd = crate::integrity::ffmpeg_sidecar(app).map_err(|e| e.to_string())?;
    let (rx, child) = cmd.args(args).spawn().map_err(|e| e.to_string())?;
    crate::win_util::disable_power_throttling(Some(child.pid()));
    Ok((EncodeJob { child }, rx))
}

/// Spawns ffmpeg for the local recording, one track per audio source. Independent of `spawn_live`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_local(
    app: &AppHandle,
    width: u32,
    height: u32,
    fps: u32,
    encoder: &EncoderChoice,
    bitrate_kbps: u32,
    rate_control: crate::config::RateControl,
    quality: u32,
    audio: &[AudioStreamSpec],
    audio_codec: &crate::config::AudioCodec,
    resolution: &crate::config::RecordingResolution,
    container: &crate::config::VideoContainer,
    output_path: &Path,
) -> Result<(EncodeJob, crate::host::async_runtime::Receiver<CommandEvent>), String> {
    let (even_w, even_h) = even_dims(width, height);
    let mut args = raw_input_args(even_w, even_h, fps, audio);

    let (codec, mut rate_args) = encoder_args(encoder, bitrate_kbps, rate_control, quality);
    args.push("-map".into());
    args.push("0:v".into());
    args.push("-c:v".into());
    args.push(codec.into());
    args.append(&mut rate_args);
    args.push("-pix_fmt".into());
    args.push("yuv420p".into());
    push_color_tags(&mut args);
    push_scale_args(&mut args, resolution);
    // A short GOP keeps a reader tailing the growing file near the live edge.
    args.push("-g".into());
    args.push((fps * 2).to_string());
    // Without immediate flushing the short GOP buys nothing.
    args.push("-flush_packets".into());
    args.push("1".into());

    let track_count = push_audio_track_maps(&mut args, audio, false);
    push_audio_codec_args(&mut args, track_count, audio_codec);

    if let Some(flags) = container.movflags() {
        args.push("-movflags".into());
        args.push(flags.into());
    }
    args.push(output_path.to_string_lossy().into_owned());

    spawn_ffmpeg(app, args)
}

/// Spawns ffmpeg for the live feed. FLV carries one audio track, so all sources are mixed down.
pub fn spawn_live(
    app: &AppHandle,
    width: u32,
    height: u32,
    fps: u32,
    encoder: &EncoderChoice,
    audio: &[AudioStreamSpec],
    params: &LiveStreamParams,
) -> Result<(EncodeJob, crate::host::async_runtime::Receiver<CommandEvent>), String> {
    let (even_w, even_h) = even_dims(width, height);
    let mut args = raw_input_args(even_w, even_h, fps, audio);

    args.push("-map".into());
    args.push("0:v".into());
    // Mix the main-mix sources (all of them in single-track mode or when none are marked);
    // normalize=0 keeps original loudness.
    let mix_only = audio.iter().any(|a| a.mix_only);
    let mut mix: Vec<usize> = if mix_only {
        (0..audio.len()).collect()
    } else {
        audio.iter().enumerate().filter(|(_, a)| a.main_mix).map(|(i, _)| i).collect()
    };
    if mix.is_empty() {
        mix = (0..audio.len()).collect();
    }
    if mix.len() > 1 {
        args.push("-filter_complex".into());
        args.push(amix_filter(audio, &mix, "aout", false));
        args.push("-map".into());
        args.push("[aout]".into());
    } else if mix.len() == 1 {
        args.push("-map".into());
        args.push(format!("{}:a", mix[0] + 1));
    }
    // Always CBR; streaming needs a steady feed whatever the local preference.
    let (live_codec, mut live_rate_args) = encoder_args(encoder, params.bitrate_kbps, crate::config::RateControl::Cbr, 23);
    args.push("-c:v".into());
    args.push(live_codec.into());
    args.append(&mut live_rate_args);
    args.append(&mut live_cbr_args(encoder, params.bitrate_kbps, params.cbr_buffer_secs));
    args.push("-pix_fmt".into());
    args.push("yuv420p".into());
    push_color_tags(&mut args);
    // One chain, since ffmpeg takes one `-vf` per output.
    args.push("-vf".into());
    args.push(scale_and_fps_filter(&params.resolution, params.max_fps));
    args.push("-g".into());
    args.push((fps * params.keyframe_interval_secs).to_string());
    if !audio.is_empty() {
        let (aname, abitrate) = params.audio_codec.ffmpeg_args();
        args.extend(["-c:a".into(), aname.into()]);
        if let Some(ab) = abitrate {
            args.extend(["-b:a".into(), ab.into()]);
        }
        args.extend(["-ar".into(), params.audio_sample_rate.to_string()]);
    }
    args.extend(["-f".into(), "flv".into(), params.rtmp_url.clone()]);

    spawn_ffmpeg(app, args)
}

/// Spawns ffmpeg for the memory replay buffer as fragmented MP4 on stdout. One keyframe-started
/// fragment per GOP lets the RAM ring keep the init segment and cut on fragment boundaries.
pub fn spawn_fmp4_stream(
    app: &AppHandle,
    width: u32,
    height: u32,
    fps: u32,
    encoder: &EncoderChoice,
    bitrate_kbps: u32,
    rate_control: crate::config::RateControl,
    quality: u32,
    audio: &[AudioStreamSpec],
    audio_codec: &crate::config::AudioCodec,
    resolution: &crate::config::RecordingResolution,
) -> Result<(EncodeJob, crate::host::async_runtime::Receiver<CommandEvent>), String> {
    let (codec, mut rate_args) = encoder_args(encoder, bitrate_kbps, rate_control, quality);
    let (even_w, even_h) = even_dims(width, height);

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-f".into(), "rawvideo".into(),
        "-pix_fmt".into(), "nv12".into(),
        "-s".into(), format!("{even_w}x{even_h}"),
        // No `-r`: it overrides `-use_wallclock_as_timestamps`. Real arrival timestamps keep a stalled
        // encoder from shortening the clip; the `fps=` filter then conforms them to a constant rate.
        "-use_wallclock_as_timestamps".into(), "1".into(),
        // The capture path converts to BT.709 limited range.
        "-color_range".into(), "tv".into(),
        "-colorspace".into(), "bt709".into(),
        "-color_primaries".into(), "bt709".into(),
        "-color_trc".into(), "bt709".into(),
        "-i".into(), "-".into(),
    ];
    push_wallclock_audio_inputs(&mut args, audio);

    args.push("-map".into());
    args.push("0:v".into());
    args.push("-c:v".into());
    args.push(codec.into());
    args.append(&mut rate_args);
    args.push("-pix_fmt".into());
    args.push("yuv420p".into());
    push_color_tags(&mut args);
    args.push("-vf".into());
    args.push(scale_and_fps_filter(resolution, fps));
    // Frequent keyframes bound the footage lost when cutting at an arbitrary point (~2s).
    args.push("-g".into());
    args.push((fps * 2).to_string());

    let track_count = push_audio_track_maps(&mut args, audio, true);
    push_audio_codec_args(&mut args, track_count, audio_codec);

    // `empty_moov` writes the init segment first, `frag_keyframe` starts a fragment per keyframe,
    // `default_base_moof` keeps fragments self-contained; together they make the muxer pipe-safe.
    args.extend([
        "-movflags".into(), "+frag_keyframe+empty_moov+default_base_moof".into(),
        "-f".into(), "mp4".into(), "pipe:1".into(),
    ]);

    spawn_ffmpeg(app, args)
}

pub fn spawn_segmented(
    app: &AppHandle,
    width: u32,
    height: u32,
    fps: u32,
    encoder: &EncoderChoice,
    bitrate_kbps: u32,
    rate_control: crate::config::RateControl,
    quality: u32,
    audio: &[AudioStreamSpec],
    audio_codec: &crate::config::AudioCodec,
    resolution: &crate::config::RecordingResolution,
    segment_seconds: u32,
    segment_dir: &Path,
) -> Result<(EncodeJob, crate::host::async_runtime::Receiver<CommandEvent>), String> {
    let (codec, mut rate_args) = encoder_args(encoder, bitrate_kbps, rate_control, quality);
    let (even_w, even_h) = even_dims(width, height);
    let container = segment_container_for(encoder);

    let pattern = segment_dir.join(format!("seg_%Y%m%d_%H%M%S.{}", container.ext()));
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-f".into(), "rawvideo".into(),
        "-pix_fmt".into(), "nv12".into(),
        "-s".into(), format!("{even_w}x{even_h}"),
        // No `-r`, see `spawn_fmp4_stream`.
        "-use_wallclock_as_timestamps".into(), "1".into(),
        // The capture path converts to BT.709 limited range.
        "-color_range".into(), "tv".into(),
        "-colorspace".into(), "bt709".into(),
        "-color_primaries".into(), "bt709".into(),
        "-color_trc".into(), "bt709".into(),
        "-i".into(), "-".into(),
    ];
    push_wallclock_audio_inputs(&mut args, audio);

    args.push("-map".into());
    args.push("0:v".into());
    args.push("-c:v".into());
    args.push(codec.into());
    args.append(&mut rate_args);
    args.push("-pix_fmt".into());
    args.push("yuv420p".into());
    push_color_tags(&mut args);
    args.push("-vf".into());
    args.push(scale_and_fps_filter(resolution, fps));
    // The segment muxer can only cut at a keyframe, so a long default GOP would overshoot 15s.
    args.push("-g".into());
    args.push((fps * 2).to_string());

    let track_count = push_audio_track_maps(&mut args, audio, true);
    push_audio_codec_args(&mut args, track_count, audio_codec);

    args.push("-f".into());
    args.push("segment".into());
    // Chosen per codec by `segment_container_for`: MPEG-TS can't carry AV1 in a decodable form.
    match container {
        SegmentContainer::MpegTs => {
            args.push("-segment_format".into());
            args.push("mpegts".into());
        }
        SegmentContainer::FragMp4 => {
            args.push("-segment_format".into());
            args.push("mp4".into());
            args.push("-segment_format_options".into());
            args.push("movflags=+frag_keyframe+empty_moov+default_base_moof".into());
        }
    }
    args.push("-segment_time".into());
    args.push(segment_seconds.to_string());
    args.push("-reset_timestamps".into());
    args.push("1".into());
    args.push("-strftime".into());
    args.push("1".into());
    args.push(pattern.to_string_lossy().into_owned());

    spawn_ffmpeg(app, args)
}
