//! Local recordings with the built-in engine: capture, audio, encoding and the file all run in
//! this process through `telecine`, with no ffmpeg and no raw frames leaving the GPU.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use telecine::{AudioInput, Encoder, Picture, Recorder, RecorderBuilder, VideoCodec};

use crate::config::{AudioCodec, EncoderChoice, MinimizedBehavior, RateControl, VideoContainer, VideoSettings};
use crate::host::{AppHandle, Emitter, Manager};

use super::capture_session::{FrameMailbox, PopResult};
use super::encoder::LiveStreamParams;
use super::{placeholder, PlannedAudio, PlannedSource, RecordTarget, RecordingManager, WriterControl};

/// The hardware encoders, found once per run.
fn hardware_encoders() -> &'static [telecine::HardwareEncoder] {
    static FOUND: OnceLock<Vec<telecine::HardwareEncoder>> = OnceLock::new();
    FOUND.get_or_init(|| {
        let found = telecine::hardware_encoders();
        log::info!("built-in engine encoders: {found:?}");
        found
    })
}

/// The hardware encoders this machine has, as settings. Blocking on the first call.
pub fn hardware_encoder_choices() -> Vec<EncoderChoice> {
    hardware_encoders().iter().filter_map(|e| choice_for(e.codec, &e.name)).collect()
}

/// Whether this build has the CPU encoders: telecine builds them for x86_64 only.
pub const SOFTWARE_ENCODERS: bool = cfg!(target_arch = "x86_64");

/// The CPU encoder and its codec for a software choice, when this build has them.
/// AOM AV1 is an ffmpeg encoder; here it is SVT-AV1. The presets match the ffmpeg engine's.
pub fn software_encoder(choice: &EncoderChoice) -> Option<(VideoCodec, Encoder)> {
    #[cfg(target_arch = "x86_64")]
    {
        use telecine::Preset;
        match choice {
            EncoderChoice::X264Software => Some((VideoCodec::H264, Encoder::X264(Preset::Veryfast))),
            EncoderChoice::X265Software => Some((VideoCodec::Hevc, Encoder::X265(Preset::Veryfast))),
            EncoderChoice::SvtAv1 | EncoderChoice::AomAv1 => Some((VideoCodec::Av1, Encoder::SvtAv1(Preset::Veryfast))),
            _ => None,
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = choice;
        None
    }
}

/// The setting for a hardware encoder of `codec`, from its driver's name.
fn choice_for(codec: VideoCodec, name: &str) -> Option<EncoderChoice> {
    let name = name.to_ascii_lowercase();
    let vendor = if name.contains("nvidia") { 0 } else if name.contains("amd") { 1 } else { 2 };
    use EncoderChoice::*;
    let table = match codec {
        VideoCodec::H264 => [NvencH264, AmfH264, QsvH264],
        VideoCodec::Hevc => [NvencHevc, AmfHevc, QsvHevc],
        VideoCodec::Av1 => [NvencAv1, AmfAv1, QsvAv1],
        _ => return None,
    };
    Some(table[vendor].clone())
}

/// A recording the built-in engine can take on, minus its source and audio. Blocking: the first
/// call looks for the hardware encoders.
pub(crate) struct Plan {
    builder: RecorderBuilder,
    /// The encoder to show for the session.
    pub encoder: EncoderChoice,
    pub codec: VideoCodec,
}

impl Plan {
    /// Keeps the newest `seconds` for replay saves, in memory or in segment files under `dir`,
    /// written as `container`.
    pub fn replay(mut self, seconds: u32, dir: Option<&Path>, container: &VideoContainer) -> Self {
        self.builder = self.builder.replay_buffer(seconds).container(container_of(container));
        if let Some(dir) = dir {
            self.builder = self.builder.replay_on_disk(dir);
        }
        self
    }
}

pub(crate) fn container_of(container: &VideoContainer) -> telecine::Container {
    match container {
        VideoContainer::Mp4 => telecine::Container::Mp4,
        VideoContainer::Mkv => telecine::Container::Mkv,
        VideoContainer::Mov => telecine::Container::Mov,
        VideoContainer::Mp4Fragmented => telecine::Container::Mp4Fragmented,
        VideoContainer::MovFragmented => telecine::Container::MovFragmented,
    }
}

fn audio_codec_of(codec: AudioCodec) -> (telecine::AudioCodec, u32) {
    match codec {
        AudioCodec::Aac => (telecine::AudioCodec::Aac, 192),
        AudioCodec::Opus => (telecine::AudioCodec::Opus, 160),
        AudioCodec::Mp3 => (telecine::AudioCodec::Mp3, 192),
        AudioCodec::Flac => (telecine::AudioCodec::Flac, 0),
    }
}

/// The built-in engine's rate control for `video`, with ffmpeg's meaning.
pub(crate) fn rate_of(video: &VideoSettings) -> Result<telecine::RateControl, String> {
    let kbps = video.bitrate_kbps.max(100);
    let qp = video.quality.min(51) as u8;
    Ok(match video.rate_control {
        RateControl::Cbr => telecine::RateControl::Cbr { kbps },
        RateControl::Vbr => telecine::RateControl::Vbr { kbps, max_kbps: kbps * 3 / 2 },
        RateControl::VbrCq => telecine::RateControl::TargetQuality { cq: qp, kbps, max_kbps: kbps * 3 / 2 },
        RateControl::Cqp => telecine::RateControl::ConstantQp(qp),
        RateControl::Lossless => telecine::RateControl::Lossless,
    })
}

/// The stream's CBR buffer in milliseconds, at least one.
fn buffer_ms(secs: f32) -> u32 {
    (secs.max(0.0) * 1000.0).round().max(1.0) as u32
}

/// NVENC's settings beyond the rate. Eight frames of lookahead with temporal AQ
/// measured best: the worst frames gain 1-5 VMAF at the same size, for about half
/// a percent more encoder load. Deeper lookahead and slower presets gained no more.
pub fn tuning(lookahead: bool) -> telecine::Tuning {
    if lookahead {
        telecine::Tuning { lookahead: 8, temporal_aq: true, ..Default::default() }
    } else {
        telecine::Tuning::default()
    }
}

/// The encoder for `choice`: the CPU one it names, or the GPU's for its codec. Auto takes
/// the GPU's H.264 and, without one, x264.
pub(crate) fn pick_encoder(choice: &EncoderChoice) -> Result<(EncoderChoice, VideoCodec, Encoder), String> {
    use EncoderChoice::*;
    if let Some((codec, engine)) = software_encoder(choice) {
        return Ok((choice.clone(), codec, engine));
    }
    let (codec, name, picked) = match choice {
        Auto | X264Software => (VideoCodec::H264, "H.264", false),
        X265Software => (VideoCodec::Hevc, "HEVC", false),
        SvtAv1 | AomAv1 => (VideoCodec::Av1, "AV1", false),
        NvencH264 | AmfH264 | QsvH264 => (VideoCodec::H264, "H.264", true),
        NvencHevc | AmfHevc | QsvHevc => (VideoCodec::Hevc, "HEVC", true),
        NvencAv1 | AmfAv1 | QsvAv1 => (VideoCodec::Av1, "AV1", true),
    };
    let Some(found) = hardware_encoders().iter().find(|e| e.codec == codec) else {
        if *choice == Auto {
            if let Some((codec, engine)) = software_encoder(&X264Software) {
                return Ok((X264Software, codec, engine));
            }
        }
        return Err(match SOFTWARE_ENCODERS {
            true => format!("This PC has no hardware {name} encoder. Pick a software encoder or another codec in the recording settings."),
            false => format!("This PC has no hardware {name} encoder for the built-in engine. Pick another codec, or the ffmpeg engine in the recording settings."),
        });
    };
    let encoder = match choice_for(codec, &found.name) {
        Some(found) if !picked => found,
        _ => choice.clone(),
    };
    Ok((encoder, codec, Encoder::Hardware))
}

/// The built-in engine's settings for `video`, or why it can't record them.
pub(crate) fn plan(video: &VideoSettings) -> Result<Plan, String> {
    let (encoder, codec, engine) = pick_encoder(&video.encoder)?;
    let rate = rate_of(video)?;
    let (audio_codec, audio_kbps) = audio_codec_of(video.audio_codec);
    let mut builder = RecorderBuilder::replay_only(0)
        .container(container_of(&video.container))
        .encoder(engine)
        .tuning(tuning(video.encoder_lookahead))
        .codec(codec)
        .fps(video.fps.clamp(1, 240))
        .rate_control(rate)
        .keyframe_interval(2)
        .cursor(video.capture_cursor)
        .audio_codec(audio_codec);
    if audio_kbps > 0 {
        builder = builder.audio_bitrate_kbps(audio_kbps);
    }
    if let Some(height) = video.resolution.height() {
        builder = builder.max_height(height);
    }
    Ok(Plan { builder, encoder, codec })
}

/// The planned inputs that can be captured, as telecine sources.
fn resolve_sources(planned: Vec<PlannedAudio>) -> Vec<(telecine::AudioSource, PlannedAudio)> {
    let mut resolved = Vec::new();
    for p in planned {
        let source = match &p.source {
            PlannedSource::Game(pid) => Some(telecine::AudioSource::Process(*pid)),
            PlannedSource::Configured { source, exclude } => match source {
                crate::config::AudioSource::Application { exe, .. } => {
                    let pid = super::audio_capture::find_session_pid(exe);
                    if pid.is_none() {
                        log::warn!("{exe} has no active audio session (not running?), skipping it");
                    }
                    pid.map(telecine::AudioSource::Process)
                }
                crate::config::AudioSource::Microphone { device_id, .. } => {
                    Some(telecine::AudioSource::Microphone(Some(device_id.clone()).filter(|id| !id.is_empty())))
                }
                crate::config::AudioSource::SystemOutput { device_id, .. } => {
                    let default = device_id.is_empty()
                        || super::audio_capture::default_render_device_id().is_some_and(|d| &d == device_id);
                    Some(match (default, exclude) {
                        (true, Some(pid)) => telecine::AudioSource::SystemExcept(*pid),
                        (true, None) => telecine::AudioSource::System,
                        (false, _) => telecine::AudioSource::Playback(device_id.clone()),
                    })
                }
            },
        };
        if let Some(source) = source {
            resolved.push((source, p));
        }
    }
    resolved
}

/// The track layout ffmpeg records (see `push_audio_track_maps`), as telecine inputs.
fn audio_inputs(planned: Vec<PlannedAudio>) -> (Vec<AudioInput>, &'static str) {
    let mut resolved = resolve_sources(planned);
    if resolved.iter().any(|(_, p)| p.mix_only) {
        // Single-track mode: one weighted mixdown.
        if resolved.len() == 1 {
            let (source, _) = resolved.pop().unwrap();
            return (vec![AudioInput::new(source, "Audio")], "Audio");
        }
        let inputs = resolved.into_iter().map(|(source, p)| AudioInput::new(source, p.label).mix_only(p.weight)).collect();
        return (inputs, "Audio");
    }
    let mains = resolved.iter().filter(|(_, p)| p.main_mix).count();
    if resolved.len() >= 2 && mains >= 2 {
        // A mix track of the main sources first, then every source on its own.
        let inputs = resolved
            .into_iter()
            .map(|(source, p)| {
                let input = AudioInput::new(source, p.label);
                if p.main_mix { input.mixed(p.weight) } else { input }
            })
            .collect();
        return (inputs, "Mix");
    }
    // At most one main source: it goes first.
    resolved.sort_by_key(|(_, p)| !p.main_mix);
    (resolved.into_iter().map(|(source, p)| AudioInput::new(source, p.label)).collect(), "Mix")
}

/// The one track ffmpeg streams (see `encoder::spawn_live`): the main sources mixed, or all of
/// them when none is marked or in single-track mode.
fn stream_audio_inputs(planned: Vec<PlannedAudio>) -> (Vec<AudioInput>, &'static str) {
    let resolved = resolve_sources(planned);
    let single = resolved.iter().any(|(_, p)| p.mix_only);
    let mains = resolved.iter().filter(|(_, p)| p.main_mix).count();
    let mut mixed: Vec<_> = resolved.into_iter().filter(|(_, p)| single || mains == 0 || p.main_mix).collect();
    if mixed.len() == 1 {
        let (source, _) = mixed.pop().unwrap();
        return (vec![AudioInput::new(source, "Audio")], "Audio");
    }
    (mixed.into_iter().map(|(source, p)| AudioInput::new(source, p.label).mix_only(p.weight)).collect(), "Audio")
}

/// The monitor containing a virtual-screen point and its top-left corner.
fn monitor_at(x: i32, y: i32) -> Result<(isize, i32, i32), String> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONULL};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if monitor.is_invalid() || !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("no monitor contains that point".into());
        }
        Ok((monitor.0 as isize, info.rcMonitor.left, info.rcMonitor.top))
    }
}

/// Starts recording `target` with `builder`'s settings and these audio tracks. Blocking.
fn start(
    builder: RecorderBuilder,
    target: &RecordTarget,
    video: &VideoSettings,
    (inputs, mix_name): (Vec<AudioInput>, &'static str),
) -> Result<Recorder, String> {
    let builder = match target {
        RecordTarget::Window { hwnd, .. } => {
            let builder = builder.source(telecine::Source::Window(*hwnd as isize)).client_area(video.crop_titlebar);
            if video.exclude_overlay_windows { builder.secondary_windows(false) } else { builder }
        }
        RecordTarget::Monitor => builder.source(telecine::Source::PrimaryMonitor),
        RecordTarget::Area { x, y, w, h } => {
            let (monitor, left, top) = monitor_at(*x, *y)?;
            builder.source(telecine::Source::Monitor(monitor)).area((x - left).max(0) as u32, (y - top).max(0) as u32, *w, *h)
        }
    };
    log::info!("built-in engine audio: {:?}", inputs.iter().map(|i| (&i.name, &i.source, i.mix, i.own_track)).collect::<Vec<_>>());
    let recorder = builder.audio_tracks(inputs).mix_track_name(mix_name).start().map_err(|e| e.to_string())?;
    let info = recorder.info();
    log::info!("built-in engine recording {}x{} with {} on {}", info.width, info.height, info.encoder, info.adapter);
    Ok(recorder)
}

/// Starts a session's recorders: the file with the session's settings, the stream with its caps.
#[derive(Clone)]
pub(crate) struct Factory {
    builder: RecorderBuilder,
    target: RecordTarget,
    video: VideoSettings,
    audio: Vec<PlannedAudio>,
}

impl Factory {
    pub fn new(plan: Plan, target: RecordTarget, video: VideoSettings, audio: Vec<PlannedAudio>) -> Self {
        Self { builder: plan.builder, target, video, audio }
    }

    /// Recorders started from now on record the area at `screen`.
    pub fn move_area(&mut self, screen: (i32, i32)) {
        if let RecordTarget::Area { x, y, .. } = &mut self.target {
            (*x, *y) = screen;
        }
    }

    /// A recorder writing `path`. Blocking.
    pub fn file(&self, path: &Path) -> Result<Recorder, String> {
        start(self.builder.clone().file(path), &self.target, &self.video, audio_inputs(self.audio.clone()))
    }

    /// A recorder streaming with `live`'s caps. Blocking while it connects.
    pub fn stream(&self, live: &LiveStreamParams) -> Result<Recorder, String> {
        let (audio_codec, audio_kbps) = audio_codec_of(live.audio_codec);
        let mut builder = self
            .builder
            .clone()
            .stream(live.rtmp_url.clone())
            .rate_control(telecine::RateControl::Cbr { kbps: live.bitrate_kbps.max(100) })
            .tuning(telecine::Tuning { cbr_buffer_ms: buffer_ms(live.cbr_buffer_secs), ..tuning(self.video.encoder_lookahead) })
            .fps(live.max_fps)
            .keyframe_interval(live.keyframe_interval_secs.max(1))
            .audio_codec(audio_codec)
            .audio_sample_rate(if live.audio_sample_rate == 44_100 { 44_100 } else { 48_000 });
        if audio_kbps > 0 {
            builder = builder.audio_bitrate_kbps(audio_kbps);
        }
        if let Some(height) = live.resolution.height() {
            builder = builder.max_height(height);
        }
        start(builder, &self.target, &self.video, stream_audio_inputs(self.audio.clone()))
    }
}

/// Window state and settings the session thread reacts to.
pub(crate) struct Watch {
    pub window_hwnd: Option<u32>,
    pub alt_tab_privacy: bool,
    pub minimized_behavior: MinimizedBehavior,
    pub container: VideoContainer,
}

/// Follows the recorded window: pauses while it is minimized under the Pause setting, and
/// records the card the settings ask for while it is away.
struct WindowState {
    paused: bool,
    minimized: bool,
    /// Came back from minimized at the last poll.
    restored: bool,
    /// Freeze mode: recording the last real frame.
    frozen: bool,
    /// Freeze mode after a restore: stays frozen until the capture stops coming back black.
    thaw_by: Option<Instant>,
    card: Option<&'static str>,
    cover: Option<Picture>,
    width: u32,
    height: u32,
}

impl WindowState {
    fn new(recorder: &Recorder) -> Self {
        let (width, height) = (recorder.info().width, recorder.info().height);
        Self {
            paused: false,
            minimized: false,
            restored: false,
            frozen: false,
            thaw_by: None,
            card: None,
            cover: None,
            width,
            height,
        }
    }

    /// Reads the window; true when the pause, the card or the freeze changed. `recorder` shows
    /// whether a restored window still comes back black.
    fn poll(&mut self, watch: &Watch, manual_pause: bool, recorder: Option<&Recorder>) -> bool {
        let occlusion = placeholder::window_occlusion(watch.window_hwnd, watch.alt_tab_privacy);
        let minimized = occlusion == placeholder::Occlusion::Minimized;
        self.restored = self.minimized && !minimized;
        self.minimized = minimized;
        let paused = manual_pause
            || (occlusion == placeholder::Occlusion::Minimized && watch.minimized_behavior == MinimizedBehavior::Pause);
        let card = placeholder::card_for(occlusion, watch.minimized_behavior);
        let frozen = self.freeze(watch, recorder);
        if paused == self.paused && card == self.card && frozen == self.frozen {
            return false;
        }
        self.frozen = frozen;
        if card != self.card {
            let (width, height) = (self.width, self.height);
            self.cover = card.map(|text| Picture { width, height, pixels: placeholder::render(width, height, text) });
        }
        self.paused = paused;
        self.card = card;
        true
    }

    /// Freeze mode holds the last real frame while the window is minimized and, after a restore,
    /// until the frames stop coming back black or for a second at most, as the ffmpeg path does.
    fn freeze(&mut self, watch: &Watch, recorder: Option<&Recorder>) -> bool {
        const THAW: Duration = Duration::from_secs(1);
        if watch.minimized_behavior != MinimizedBehavior::Freeze {
            return false;
        }
        if self.minimized {
            self.thaw_by = None;
            return true;
        }
        if self.restored {
            self.thaw_by = Some(Instant::now() + THAW);
            return true;
        }
        let Some(by) = self.thaw_by else { return false };
        let black = recorder.and_then(|r| r.snapshot(160)).is_none_or(|shot| placeholder::is_mostly_black(&shot.pixels));
        if black && Instant::now() < by {
            return true;
        }
        self.thaw_by = None;
        false
    }

    /// Brings `recorder` in line; the cover is scaled to its size.
    fn apply(&self, recorder: &Recorder) {
        recorder.set_paused(self.paused);
        recorder.set_frozen(self.frozen);
        recorder.set_cover(self.cover.clone());
    }

    /// A window restored from exclusive-fullscreen minimize can keep a capture session at
    /// about 1 frame/sec, so give `recorder` a new one.
    fn mend(&self, recorder: &Recorder) {
        if !self.restored {
            return;
        }
        match recorder.restart_capture() {
            Ok(()) => log::info!("built-in engine: restarted window capture after restore from minimize"),
            Err(e) => log::warn!("built-in engine: restarting window capture failed: {e}"),
        }
    }
}

/// What a session starts with: the file and its path, the live stream, or both.
pub(crate) struct Outputs {
    pub file: Option<(Recorder, PathBuf)>,
    pub stream: Option<Recorder>,
}

impl Outputs {
    /// Starts the session's first outputs. On failure nothing is left running or on disk.
    pub fn start(factory: &Factory, path: Option<&Path>, live: Option<&LiveStreamParams>) -> Result<Self, String> {
        let file = match path {
            Some(path) => Some((factory.file(path)?, path.to_path_buf())),
            None => None,
        };
        let stream = match live.map(|live| factory.stream(live)).transpose() {
            Ok(stream) => stream,
            Err(e) => {
                if let Some((recorder, path)) = file {
                    let _ = recorder.stop();
                    let _ = std::fs::remove_file(path);
                }
                return Err(e);
            }
        };
        Ok(Self { file, stream })
    }
}

/// Finishes a file recorder off this thread and reports the file.
fn finish_in_background(app: &AppHandle, (recorder, path): (Recorder, PathBuf)) {
    let app = app.clone();
    std::thread::spawn(move || {
        let result = recorder.stop().map(|_| ()).map_err(|e| e.to_string());
        finish_file(&app, &path, result);
    });
}

fn stop_stream_in_background(recorder: Recorder) {
    std::thread::spawn(move || match recorder.stop() {
        Ok(stats) => log::info!("built-in engine stream stopped: {:?}", stats.stream),
        Err(e) => log::warn!("built-in engine stream stopped with an error: {e}"),
    });
}

/// Runs the session until the mailbox closes: the file and the stream as separate recorders,
/// switched on and off independently, with pause and cover cards, stats and thumbnails.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_session(
    app: AppHandle,
    mut factory: Factory,
    outputs: Outputs,
    mailbox: Arc<FrameMailbox>,
    manual_paused: Arc<AtomicBool>,
    control_rx: Receiver<WriterControl>,
    session_id: String,
    watch: Watch,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        const TICK: Duration = Duration::from_millis(100);
        const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(3);
        // No new bytes for this long while recording means the engine stopped.
        const STALL: Duration = Duration::from_secs(15);
        let Outputs { mut file, mut stream } = outputs;
        let Some(first) = file.as_ref().map(|(r, _)| r).or(stream.as_ref()) else { return };
        let mut window = WindowState::new(first);
        if let Some((_, path)) = &file {
            super::write_active_recording_marker(&app, path, &watch.container, true);
        }
        // Streams connect on their own thread; each request bumps the generation, so a
        // connection that was asked for and then switched off is dropped when it arrives.
        let (connected_tx, connected_rx) = std::sync::mpsc::channel::<(u64, Result<Recorder, String>)>();
        let mut stream_generation = 0u64;
        let mut last_stats = Instant::now();
        let mut last_bytes = 0u64;
        let mut last_sent = 0u64;
        let mut last_growth = Instant::now();
        let mut last_snapshot: Option<Instant> = None;
        let mut failure: Option<String> = None;
        loop {
            if matches!(mailbox.pop_timeout(TICK), PopResult::Closed) {
                break;
            }
            while let Ok(msg) = control_rx.try_recv() {
                match msg {
                    WriterControl::EnableLocal(path) => {
                        if let Some(old) = file.take() {
                            finish_in_background(&app, old);
                        }
                        match factory.file(&path) {
                            Ok(recorder) => {
                                window.apply(&recorder);
                                super::write_active_recording_marker(&app, &path, &watch.container, true);
                                file = Some((recorder, path));
                                last_bytes = 0;
                                last_growth = Instant::now();
                            }
                            Err(e) => {
                                log::error!("built-in engine: starting a new file failed: {e}");
                                crate::notify_error(&app, &format!("Recording failed to start: {e}"));
                            }
                        }
                    }
                    WriterControl::DisableLocal => {
                        if let Some(old) = file.take() {
                            finish_in_background(&app, old);
                        }
                    }
                    WriterControl::EnableLive(live) => {
                        stream_generation += 1;
                        if let Some(old) = stream.take() {
                            stop_stream_in_background(old);
                        }
                        let (factory, tx, generation) = (factory.clone(), connected_tx.clone(), stream_generation);
                        std::thread::spawn(move || {
                            let _ = tx.send((generation, factory.stream(&live)));
                        });
                    }
                    WriterControl::DisableLive => {
                        stream_generation += 1;
                        if let Some(old) = stream.take() {
                            stop_stream_in_background(old);
                        }
                    }
                    WriterControl::MoveArea { screen, offset } => {
                        for recorder in file.as_ref().map(|(r, _)| r).into_iter().chain(stream.as_ref()) {
                            recorder.move_area(offset.0, offset.1);
                        }
                        factory.move_area(screen);
                    }
                }
            }
            while let Ok((generation, connected)) = connected_rx.try_recv() {
                match connected {
                    Ok(recorder) if generation == stream_generation => {
                        window.apply(&recorder);
                        stream = Some(recorder);
                        last_sent = 0;
                    }
                    Ok(recorder) => stop_stream_in_background(recorder),
                    Err(e) if generation == stream_generation => {
                        log::error!("built-in engine: the stream failed to start: {e}");
                        failure = Some(format!("Streaming failed to start: {e}"));
                    }
                    Err(_) => {}
                }
            }

            let first = file.as_ref().map(|(r, _)| r).or(stream.as_ref());
            if window.poll(&watch, manual_paused.load(Ordering::Relaxed), first) {
                file.iter().map(|(r, _)| r).chain(stream.iter()).for_each(|r| window.apply(r));
            }
            file.iter().map(|(r, _)| r).chain(stream.iter()).for_each(|r| window.mend(r));

            if last_stats.elapsed() >= Duration::from_secs(1) {
                let secs = last_stats.elapsed().as_secs_f64();
                last_stats = Instant::now();
                let kbps = |now: u64, before: u64| now.saturating_sub(before) as f64 * 8.0 / 1000.0 / secs;
                if let Some((recorder, _)) = &file {
                    let bytes = recorder.bytes_written();
                    let _ = app.emit("recording-stats", serde_json::json!({ "bitrate_kbps": kbps(bytes, last_bytes), "total_bytes": bytes }));
                    if bytes != last_bytes || window.paused {
                        last_growth = Instant::now();
                    }
                    last_bytes = bytes;
                    if !recorder.is_running() || last_growth.elapsed() > STALL {
                        log::error!("built-in engine: the file recorder stopped writing");
                        failure = Some("Recording failed — the recorder stopped writing".into());
                    }
                }
                if let Some(recorder) = &stream {
                    let stats = recorder.stream_stats().unwrap_or_default();
                    let _ = app.emit("live-stats", serde_json::json!({ "bitrate_kbps": kbps(stats.bytes_sent, last_sent), "total_bytes": stats.bytes_sent }));
                    last_sent = stats.bytes_sent;
                    if !stats.live || !recorder.is_running() {
                        log::error!("built-in engine: the stream ended: {:?}", stats.error);
                        failure = Some("Streaming stopped unexpectedly".into());
                    }
                }
            }
            if failure.is_some() {
                break;
            }
            if last_snapshot.is_none_or(|t| t.elapsed() >= SNAPSHOT_INTERVAL) {
                last_snapshot = Some(Instant::now());
                let shown = file.as_ref().map(|(r, _)| r).or(stream.as_ref());
                if let Some(picture) = shown.and_then(|r| r.snapshot(640)) {
                    let app = app.clone();
                    std::thread::spawn(move || emit_thumbnail(&app, picture));
                }
            }
        }

        if let Some(recorder) = stream {
            match recorder.stop() {
                Ok(stats) => log::info!("built-in engine stream stopped: {:?}", stats.stream),
                Err(e) => log::error!("built-in engine stream stopped with an error: {e}"),
            }
        }
        if let Some((recorder, path)) = file {
            let result = recorder.stop();
            match &result {
                Ok(stats) => log::info!("built-in engine stopped: {stats:?}"),
                Err(e) => log::error!("built-in engine stopped with an error: {e}"),
            }
            finish_file(&app, &path, result.map(|_| ()).map_err(|e| e.to_string()));
        }
        if let Some(message) = failure {
            crate::notify_error(&app, &message);
            let app2 = app.clone();
            // Off-thread: stop_recording joins this thread.
            std::thread::spawn(move || {
                if app2.state::<Arc<RecordingManager>>().current_session().map(|s| s.id) == Some(session_id) {
                    let _ = super::stop_recording(&app2);
                }
            });
        }
    })
}

/// Reports a finished file like the ffmpeg finish watcher does.
fn finish_file(app: &AppHandle, path: &std::path::Path, result: Result<(), String>) {
    super::clear_active_recording_marker_if_matches(app, path);
    let name = super::relative_video_name(app, path);
    if let Err(e) = result {
        log::error!("built-in engine: finishing {} failed: {e}", path.display());
        if std::fs::metadata(path).map(|m| m.len() == 0).unwrap_or(false) {
            let _ = std::fs::remove_file(path);
        }
        if !path.exists() && !name.is_empty() {
            app.state::<Arc<crate::meta::MetaStore>>().remove(&name);
        }
        let _ = app.emit("video-saved", serde_json::json!({ "name": name }));
        return;
    }
    let _ = app.emit("video-saved", serde_json::json!({ "path": path.to_string_lossy(), "name": name }));
}

/// Starts a replay buffer of the newest `seconds` on `target`, kept in memory or in segment
/// files under `dir`. Returns the recorder, its encoder and the format clips save in. Blocking.
pub(crate) fn start_buffer(
    video: &VideoSettings,
    target: &RecordTarget,
    seconds: u32,
    dir: Option<&Path>,
    audio: Vec<PlannedAudio>,
) -> Result<(Recorder, EncoderChoice, VideoContainer), String> {
    let plan = plan(video)?;
    let container = video.container.compatible_with_av1(plan.codec == VideoCodec::Av1);
    let encoder = plan.encoder.clone();
    let recorder = start(plan.replay(seconds, dir, &container).builder, target, video, audio_inputs(audio))?;
    Ok((recorder, encoder, container))
}

/// Runs a replay buffer: pause and cover cards while the window is away, until `stop` is set.
/// Stops the buffer when the recorder fails or stops encoding.
pub(super) fn spawn_buffer_session(
    app: AppHandle,
    recorder: Arc<Recorder>,
    stop: Arc<AtomicBool>,
    paused_ms: Arc<AtomicU64>,
    watch: Watch,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        const TICK: Duration = Duration::from_millis(100);
        const STALL: Duration = Duration::from_secs(15);
        let mut window = WindowState::new(&recorder);
        let mut frames = recorder.frames_encoded();
        let mut last_growth = Instant::now();
        while !stop.load(Ordering::Acquire) {
            std::thread::sleep(TICK);
            if window.poll(&watch, false, Some(&recorder)) {
                window.apply(&recorder);
            }
            window.mend(&recorder);
            if window.paused {
                paused_ms.fetch_add(TICK.as_millis() as u64, Ordering::Relaxed);
            }
            let now = recorder.frames_encoded();
            if now != frames || window.paused {
                frames = now;
                last_growth = Instant::now();
            }
            let ended = !recorder.is_running();
            if ended || last_growth.elapsed() > STALL {
                log::error!("built-in replay buffer {}, stopping it", if ended { "failed" } else { "stopped encoding" });
                crate::notify_error(&app, "Replay buffer stopped unexpectedly (encoder error)");
                let app = app.clone();
                // Off-thread: stopping the buffer joins this thread.
                std::thread::spawn(move || {
                    let _ = super::replay_buffer::stop_replay_buffer(&app);
                });
                break;
            }
        }
    })
}

/// Stops a buffer's recorder, once a save still reading it lets go.
pub(super) fn stop_buffer(mut recorder: Arc<Recorder>) {
    for _ in 0..100 {
        match Arc::try_unwrap(recorder) {
            Ok(recorder) => {
                match recorder.stop() {
                    Ok(stats) => log::info!("built-in replay buffer stopped: {stats:?}"),
                    Err(e) => log::warn!("built-in replay buffer stopped with an error: {e}"),
                }
                return;
            }
            Err(shared) => recorder = shared,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    log::warn!("built-in replay buffer: a save still holds the recorder, it stops when the save ends");
}

/// Saves the replay buffer's newest `seconds` to `path`.
pub(super) fn save_buffer(recorder: &Recorder, path: &Path, seconds: u32) -> Result<(), String> {
    match recorder.save_replay(path, Some(seconds)) {
        Ok(length) => {
            log::info!("built-in replay buffer saved {:.1}s", length.as_secs_f64());
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(path);
            Err(save_error(e))
        }
    }
}

fn save_error(e: telecine::Error) -> String {
    if e.to_string().contains("nothing buffered") {
        "Not enough buffered footage yet".into()
    } else {
        format!("Saving the clip failed: {e}")
    }
}

/// Whether `dir` holds the segment files of a built-in replay buffer.
pub(super) fn has_segments(dir: &Path) -> bool {
    segment_files(dir).next().is_some()
}

fn segment_files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("tc_") && n.ends_with(".mp4"))
    })
}

/// Whether the built-in buffer in `dir` recorded AV1, from its first segment's sample entry.
pub(super) fn segments_are_av1(dir: &Path) -> bool {
    segment_files(dir).min().is_some_and(|first| file_is_av1(&first))
}

/// Whether the MP4 file at `path` holds AV1 video, from the sample entry near its start.
pub(super) fn file_is_av1(path: &Path) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(64 * 1024).read_to_end(&mut head));
    read.is_ok() && head.windows(4).any(|w| w == b"av01")
}

/// Saves the built-in buffer's segments left in `dir`, by a crash or a closed game, to `path`.
pub(super) fn save_segments(dir: &Path, path: &Path, container: &VideoContainer) -> Result<(), String> {
    match telecine::save_replay_segments(dir, path, None, container_of(container)) {
        Ok(length) => {
            log::info!("built-in replay segments saved {:.1}s", length.as_secs_f64());
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(path);
            Err(save_error(e))
        }
    }
}

/// Joins fragmented MP4 segment files into one clip at `path` without encoding again.
pub(super) fn join_segments(segments: &[PathBuf], path: &Path, container: &VideoContainer) -> Result<(), String> {
    match telecine::join(segments, path, container_of(container)) {
        Ok(length) => {
            log::info!("joined {} replay segments, {:.1}s", segments.len(), length.as_secs_f64());
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(path);
            Err(e.to_string())
        }
    }
}

/// The in-progress card's thumbnail, a ~320 px wide JPEG.
fn emit_thumbnail(app: &AppHandle, picture: Picture) {
    let rgb: Vec<u8> = picture.pixels.chunks_exact(4).flat_map(|px| [px[2], px[1], px[0]]).collect();
    let Some(img) = image::RgbImage::from_raw(picture.width, picture.height, rgb) else { return };
    let target_w = picture.width.clamp(1, 320);
    let target_h = ((picture.height as u64 * target_w as u64) / picture.width.max(1) as u64).max(1) as u32;
    let scaled = image::imageops::resize(&img, target_w, target_h, image::imageops::FilterType::Triangle);
    let mut jpeg = Vec::new();
    if scaled.write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).is_err() {
        return;
    }
    use base64::Engine;
    let data_url = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg));
    let _ = app.emit("recording-thumbnail", serde_json::json!({ "data_url": data_url }));
}

/// Finishes a built-in engine file left by a crash. `Ok(true)` if it was changed.
pub(crate) fn repair(path: &Path, container: &VideoContainer) -> Result<bool, String> {
    telecine::repair(path, container_of(container)).map(|r| r == telecine::Repair::Repaired).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Manager;

    /// Software choices plan their CPU encoder, without looking for the GPU's.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn plans_software_encoders_on_the_cpu() {
        let cases = [
            (EncoderChoice::X264Software, VideoCodec::H264),
            (EncoderChoice::X265Software, VideoCodec::Hevc),
            (EncoderChoice::SvtAv1, VideoCodec::Av1),
            (EncoderChoice::AomAv1, VideoCodec::Av1),
        ];
        for (software, codec) in cases {
            let (encoder, planned, engine) = pick_encoder(&software).unwrap();
            assert_eq!((encoder, planned), (software, codec));
            assert_ne!(engine, Encoder::Hardware);
        }
    }

    /// A session on the primary monitor with a pause, a second file and, given CAPCOVE_TEST_RTMP,
    /// a stream to a local server; checks the events, the files and the crash marker, never the
    /// picture.
    #[test]
    #[ignore = "records the primary monitor; needs CAPCOVE_TEST_DIR"]
    fn records_through_the_session() {
        let dir = PathBuf::from(std::env::var("CAPCOVE_TEST_DIR").unwrap());
        let paths = crate::host::Paths {
            config: dir.join("config"),
            cache: dir.join("cache"),
            log: dir.join("log"),
            resources: dir.clone(),
            isolated: true,
        };
        let rec = dir.join("rec");
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::create_dir_all(&rec).unwrap();
        let app = AppHandle::new(paths.clone());
        let store = Arc::new(crate::config::ConfigStore::load(paths.config.clone()));
        let mut settings = store.get();
        settings.video.recordings_dir = rec.to_string_lossy().into_owned();
        settings.video.recording_engine = crate::config::RecordingEngine::Builtin;
        settings.video.container = VideoContainer::Mp4;
        store.save(settings.clone()).unwrap();
        app.manage(store);
        app.manage(Arc::new(RecordingManager::default()));
        let events = app.subscribe();

        let (first, second) = (rec.join("first.mp4"), rec.join("second.mp4"));
        let plan = plan(&settings.video).unwrap();
        eprintln!("encoder {:?}", plan.encoder);
        let audio = super::super::plan_audio_sources(&settings.video.audio, None, false);
        let factory = Factory::new(plan, RecordTarget::Monitor, settings.video.clone(), audio);
        let outputs = Outputs::start(&factory, Some(&first), None).unwrap();
        let mailbox = FrameMailbox::new();
        let paused = Arc::new(AtomicBool::new(false));
        let (control, control_rx) = std::sync::mpsc::channel();
        let watch = Watch {
            window_hwnd: None,
            alt_tab_privacy: false,
            minimized_behavior: MinimizedBehavior::Branded,
            container: VideoContainer::Mp4,
        };
        let thread = spawn_session(app.clone(), factory, outputs, mailbox.clone(), paused.clone(), control_rx, "test".into(), watch);
        let rtmp = std::env::var("CAPCOVE_TEST_RTMP").ok();
        let marker = paths.config.join("active_recording.json");
        let wait = |secs: f64| std::thread::sleep(Duration::from_secs_f64(secs));
        wait(3.5);
        assert!(marker.exists());
        control.send(WriterControl::DisableLocal).unwrap();
        wait(0.5);
        control.send(WriterControl::EnableLocal(second.clone())).unwrap();
        if let Some(url) = &rtmp {
            control.send(WriterControl::EnableLive(Box::new(LiveStreamParams {
                rtmp_url: url.clone(),
                bitrate_kbps: 2500,
                resolution: crate::config::RecordingResolution::P720,
                max_fps: 30,
                keyframe_interval_secs: 2,
                audio_codec: AudioCodec::Aac,
                audio_sample_rate: 48_000,
                cbr_buffer_secs: 1.0,
            }))).unwrap();
        }
        wait(2.0);
        paused.store(true, Ordering::Relaxed);
        wait(1.0);
        paused.store(false, Ordering::Relaxed);
        wait(2.0);
        mailbox.close();
        thread.join().unwrap();

        let names: Vec<String> = events.try_iter().map(|e| e.name).collect();
        let count = |name: &str| names.iter().filter(|n| *n == name).count();
        eprintln!("stats {} live {} thumbnails {} saved {}", count("recording-stats"), count("live-stats"), count("recording-thumbnail"), count("video-saved"));
        assert!(count("recording-stats") >= 5 && count("recording-thumbnail") >= 2 && count("video-saved") == 2);
        if rtmp.is_some() {
            assert!(count("live-stats") >= 3);
        }
        assert!(!marker.exists());
        for (path, secs) in [(&first, 3.5), (&second, 4.0)] {
            let info = telecine::media::probe(path).unwrap();
            eprintln!("{}: {:?} {:?} {} audio", path.display(), info.duration, info.video.map(|v| (v.width, v.height)), info.audio.len());
            assert!((info.duration.as_secs_f64() - secs).abs() < 0.6);
        }
    }

    /// A replay buffer on the primary monitor, in memory and on disk: a save while it runs, and on
    /// disk a save from the segments it leaves. Checks lengths, never the picture.
    #[test]
    #[ignore = "records the primary monitor; needs CAPCOVE_TEST_DIR"]
    fn buffers_and_saves_clips() {
        let dir = PathBuf::from(std::env::var("CAPCOVE_TEST_DIR").unwrap());
        let video = VideoSettings { container: VideoContainer::Mp4, ..Default::default() };
        let seconds = |path: &Path| telecine::media::probe(path).unwrap().duration.as_secs_f64();
        for disk in [false, true] {
            let segments = dir.join("segments");
            let audio = super::super::plan_audio_sources(&video.audio, None, false);
            let (recorder, encoder, container) =
                start_buffer(&video, &RecordTarget::Monitor, 6, disk.then_some(segments.as_path()), audio).unwrap();
            eprintln!("disk {disk}: {encoder:?} {container:?}");
            let recorder = Arc::new(recorder);
            let early = dir.join("early.mp4");
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(save_buffer(&recorder, &early, 6), Err("Not enough buffered footage yet".into()));
            assert!(!early.exists());
            std::thread::sleep(Duration::from_secs(9));
            let clip = dir.join(format!("clip_{disk}.mp4"));
            save_buffer(&recorder, &clip, 6).unwrap();
            stop_buffer(recorder);
            eprintln!("clip {:.2}s", seconds(&clip));
            assert!((6.0..8.5).contains(&seconds(&clip)));
            if disk {
                assert!(has_segments(&segments) && !segments_are_av1(&segments));
                let left = dir.join("left.mkv");
                save_segments(&segments, &left, &VideoContainer::Mkv).unwrap();
                eprintln!("leftover {:.2}s", seconds(&left));
                assert!(seconds(&left) >= 6.0);
            }
        }
    }
}
