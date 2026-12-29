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

/// The setting for a hardware encoder of `codec`, from its driver's name.
fn choice_for(codec: VideoCodec, name: &str) -> EncoderChoice {
    let name = name.to_ascii_lowercase();
    let vendor = if name.contains("nvidia") { 0 } else if name.contains("amd") { 1 } else { 2 };
    use EncoderChoice::*;
    let table = match codec {
        VideoCodec::H264 => [NvencH264, AmfH264, QsvH264],
        VideoCodec::Hevc => [NvencHevc, AmfHevc, QsvHevc],
        VideoCodec::Av1 => [NvencAv1, AmfAv1, QsvAv1],
    };
    table[vendor].clone()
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

/// The built-in engine's settings for `video`, or why it can't record them. Without a `path`
/// nothing is written until a file or a replay buffer is asked for.
pub(crate) fn plan(video: &VideoSettings, path: Option<&Path>) -> Result<Plan, String> {
    use EncoderChoice::*;
    let (codec, encoder) = match &video.encoder {
        Auto => {
            let found = hardware_encoders().iter().find(|e| e.codec == VideoCodec::H264).ok_or("no hardware H.264 encoder")?;
            (VideoCodec::H264, choice_for(VideoCodec::H264, &found.name))
        }
        NvencH264 | AmfH264 | QsvH264 => (VideoCodec::H264, video.encoder.clone()),
        NvencHevc | AmfHevc | QsvHevc => (VideoCodec::Hevc, video.encoder.clone()),
        NvencAv1 | AmfAv1 | QsvAv1 => (VideoCodec::Av1, video.encoder.clone()),
        X264Software | X265Software | SvtAv1 | AomAv1 => return Err("software encoders record with ffmpeg".into()),
    };
    let kbps = video.bitrate_kbps.max(100);
    let qp = video.quality.min(51);
    let rate = match video.rate_control {
        RateControl::Cbr => telecine::RateControl::Cbr { kbps },
        RateControl::Vbr => telecine::RateControl::Vbr { kbps, max_kbps: kbps * 3 / 2 },
        RateControl::Cqp => telecine::RateControl::ConstantQp(qp as u8),
        // Quality 1-100 from a 0-51 quantizer, lower QP meaning higher quality.
        RateControl::VbrCq => telecine::RateControl::Quality((100 - qp * 99 / 51) as u8),
        RateControl::Lossless => return Err("lossless records with ffmpeg".into()),
    };
    let (audio_codec, audio_kbps) = match video.audio_codec {
        AudioCodec::Aac => (telecine::AudioCodec::Aac, 192),
        AudioCodec::Opus => (telecine::AudioCodec::Opus, 160),
        AudioCodec::Mp3 => (telecine::AudioCodec::Mp3, 192),
        AudioCodec::Flac => (telecine::AudioCodec::Flac, 0),
    };
    let builder = match path {
        Some(path) => Recorder::builder(path),
        None => RecorderBuilder::replay_only(0),
    };
    let mut builder = builder
        .container(container_of(&video.container))
        .encoder(Encoder::Hardware)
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

/// The track layout ffmpeg records (see `push_audio_track_maps`), as telecine inputs.
fn audio_inputs(planned: Vec<PlannedAudio>) -> (Vec<AudioInput>, &'static str) {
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

/// Starts recording `target` with the plan's settings. Blocking.
pub(crate) fn start(
    plan: Plan,
    target: &RecordTarget,
    video: &VideoSettings,
    audio: Vec<PlannedAudio>,
) -> Result<Recorder, String> {
    let mut builder = plan.builder;
    builder = match target {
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
    let (inputs, mix_name) = audio_inputs(audio);
    log::info!("built-in engine audio: {:?}", inputs.iter().map(|i| (&i.name, &i.source, i.mix, i.own_track)).collect::<Vec<_>>());
    let recorder = builder.audio_tracks(inputs).mix_track_name(mix_name).start().map_err(|e| e.to_string())?;
    let info = recorder.info();
    log::info!("built-in engine recording {}x{} with {} on {}", info.width, info.height, info.encoder, info.adapter);
    Ok(recorder)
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
    card: Option<&'static str>,
    width: u32,
    height: u32,
}

impl WindowState {
    fn new(recorder: &Recorder) -> Self {
        Self { paused: false, card: None, width: recorder.info().width, height: recorder.info().height }
    }

    fn update(&mut self, recorder: &Recorder, watch: &Watch, manual_pause: bool) {
        let occlusion = placeholder::window_occlusion(watch.window_hwnd, watch.alt_tab_privacy);
        let paused = manual_pause
            || (occlusion == placeholder::Occlusion::Minimized && watch.minimized_behavior == MinimizedBehavior::Pause);
        if paused != self.paused {
            self.paused = paused;
            recorder.set_paused(paused);
        }
        let card = placeholder::card_for(occlusion, watch.minimized_behavior);
        if card != self.card {
            self.card = card;
            let (width, height) = (self.width, self.height);
            recorder.set_cover(card.map(|text| Picture { width, height, pixels: placeholder::render(width, height, text) }));
        }
    }
}

/// Runs the session: pause and cover cards, file toggles, stats and thumbnails, until the
/// mailbox closes. Then it stops the recorder and reports the file.
pub(super) fn spawn_session(
    app: AppHandle,
    recorder: Recorder,
    mailbox: Arc<FrameMailbox>,
    manual_paused: Arc<AtomicBool>,
    control_rx: Receiver<WriterControl>,
    session_id: String,
    first_file: PathBuf,
    watch: Watch,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        const TICK: Duration = Duration::from_millis(100);
        const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(3);
        // No new bytes for this long while recording means the engine stopped.
        const STALL: Duration = Duration::from_secs(15);
        let mut window = WindowState::new(&recorder);
        let mut file = Some(first_file);
        if let Some(path) = &file {
            super::write_active_recording_marker(&app, path, &watch.container, true);
        }
        let mut last_stats = Instant::now();
        let mut last_bytes = 0u64;
        let mut last_growth = Instant::now();
        let mut last_snapshot: Option<Instant> = None;
        let mut stalled = false;
        loop {
            if matches!(mailbox.pop_timeout(TICK), PopResult::Closed) {
                break;
            }
            while let Ok(msg) = control_rx.try_recv() {
                match msg {
                    WriterControl::EnableLocal(path) => match recorder.start_file(&path) {
                        Ok(()) => {
                            super::write_active_recording_marker(&app, &path, &watch.container, true);
                            file = Some(path);
                            last_bytes = 0;
                            last_growth = Instant::now();
                        }
                        Err(e) => {
                            log::error!("built-in engine: starting a new file failed: {e}");
                            crate::notify_error(&app, &format!("Recording failed to start: {e}"));
                        }
                    },
                    WriterControl::DisableLocal => {
                        if let Some(path) = file.take() {
                            let result = recorder.stop_file().map(|_| ());
                            finish_file(&app, &path, result.map_err(|e| e.to_string()));
                        }
                    }
                    // Live sessions always record with ffmpeg.
                    WriterControl::EnableLive(_) | WriterControl::DisableLive => {}
                }
            }

            window.update(&recorder, &watch, manual_paused.load(Ordering::Relaxed));

            if file.is_some() && last_stats.elapsed() >= Duration::from_secs(1) {
                let bytes = recorder.bytes_written();
                let secs = last_stats.elapsed().as_secs_f64();
                let kbps = bytes.saturating_sub(last_bytes) as f64 * 8.0 / 1000.0 / secs;
                let _ = app.emit("recording-stats", serde_json::json!({ "bitrate_kbps": kbps, "total_bytes": bytes }));
                if bytes != last_bytes || window.paused {
                    last_growth = Instant::now();
                }
                last_bytes = bytes;
                last_stats = Instant::now();
                if last_growth.elapsed() > STALL {
                    log::error!("built-in engine: no output for {}s, stopping the session", STALL.as_secs());
                    stalled = true;
                    break;
                }
            }
            if file.is_some() && last_snapshot.is_none_or(|t| t.elapsed() >= SNAPSHOT_INTERVAL) {
                last_snapshot = Some(Instant::now());
                if let Some(picture) = recorder.snapshot(640) {
                    let app = app.clone();
                    std::thread::spawn(move || emit_thumbnail(&app, picture));
                }
            }
        }

        let result = recorder.stop();
        match &result {
            Ok(stats) => log::info!("built-in engine stopped: {stats:?}"),
            Err(e) => log::error!("built-in engine stopped with an error: {e}"),
        }
        if let Some(path) = file {
            finish_file(&app, &path, result.map(|_| ()).map_err(|e| e.to_string()));
        }
        if stalled {
            crate::notify_error(&app, "Recording failed — the recorder stopped writing");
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
    let plan = plan(video, None)?;
    let container = video.container.compatible_with_av1(plan.codec == VideoCodec::Av1);
    let encoder = plan.encoder.clone();
    let recorder = start(plan.replay(seconds, dir, &container), target, video, audio)?;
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
            window.update(&recorder, &watch, false);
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
    use std::io::Read;
    let Some(first) = segment_files(dir).min() else { return false };
    let mut head = Vec::new();
    let read = std::fs::File::open(first).and_then(|f| f.take(64 * 1024).read_to_end(&mut head));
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

    /// A session on the primary monitor with a pause and a second file; checks the events, the
    /// files and the crash marker, never the picture.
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
        let plan = plan(&settings.video, Some(&first)).unwrap();
        eprintln!("encoder {:?}", plan.encoder);
        let audio = super::super::plan_audio_sources(&settings.video.audio, None, false);
        let recorder = start(plan, &RecordTarget::Monitor, &settings.video, audio).unwrap();
        let mailbox = FrameMailbox::new();
        let paused = Arc::new(AtomicBool::new(false));
        let (control, control_rx) = std::sync::mpsc::channel();
        let watch = Watch {
            window_hwnd: None,
            alt_tab_privacy: false,
            minimized_behavior: MinimizedBehavior::Branded,
            container: VideoContainer::Mp4,
        };
        let thread = spawn_session(app.clone(), recorder, mailbox.clone(), paused.clone(), control_rx, "test".into(), first.clone(), watch);
        let marker = paths.config.join("active_recording.json");
        let wait = |secs: f64| std::thread::sleep(Duration::from_secs_f64(secs));
        wait(3.5);
        assert!(marker.exists());
        control.send(WriterControl::DisableLocal).unwrap();
        wait(0.5);
        control.send(WriterControl::EnableLocal(second.clone())).unwrap();
        wait(2.0);
        paused.store(true, Ordering::Relaxed);
        wait(1.0);
        paused.store(false, Ordering::Relaxed);
        wait(2.0);
        mailbox.close();
        thread.join().unwrap();

        let names: Vec<String> = events.try_iter().map(|e| e.name).collect();
        let count = |name: &str| names.iter().filter(|n| *n == name).count();
        eprintln!("stats {} thumbnails {} saved {}", count("recording-stats"), count("recording-thumbnail"), count("video-saved"));
        assert!(count("recording-stats") >= 5 && count("recording-thumbnail") >= 2 && count("video-saved") == 2);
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
        let mut video = VideoSettings::default();
        video.container = VideoContainer::Mp4;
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
