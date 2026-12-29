pub mod audio_capture;
pub mod builtin;
pub mod capture_session;
pub mod encoder;
#[cfg(windows)]
pub mod game_detect;
pub mod hud;
pub mod nv12;
pub mod placeholder;
#[cfg(test)]
mod quality_bench;
pub mod replay_buffer;

use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use chrono::Local;
use serde::{Deserialize, Serialize};
use crate::host::{AppHandle, Emitter, Manager};

use crate::config::{AudioSource, ConfigStore, EncoderChoice};
use audio_capture::{AudioCaptureHandle, AudioFlow};
use capture_session::{CaptureHandle, FrameMailbox};
use encoder::AudioStreamSpec;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RecordTarget {
    Window { hwnd: u32, title: String, app: String },
    Monitor,
    Area { x: i32, y: i32, w: u32, h: u32 },
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingSession {
    pub id: String,
    pub target: RecordTarget,
    pub output_path: PathBuf,
    pub started_at: i64,
    pub fps: u32,
    /// Whether the session is also streamed live; refreshed on every read so toggles show at once.
    #[serde(default)]
    pub live: bool,
    /// Whether the local file is currently being written.
    #[serde(default = "default_true")]
    pub local: bool,
    /// Resolved encoder and effective bitrate/resolution the session started with, after per-game overrides.
    pub encoder: crate::config::EncoderChoice,
    pub bitrate_kbps: u32,
    pub resolution: crate::config::RecordingResolution,
    /// The live feed's own capped targets; `None` when `live` is false.
    #[serde(default)]
    pub live_bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub live_fps: Option<u32>,
    #[serde(default)]
    pub live_resolution: Option<crate::config::RecordingResolution>,
    /// Relative name of the local file being written; `None` when `local` is false. Differs from
    /// `output_path` after a local off/on cycle, which starts a new file.
    #[serde(default)]
    pub current_local_name: Option<String>,
    /// Same file as an absolute path, for playing the growing file.
    #[serde(default)]
    pub current_local_path: Option<PathBuf>,
}

/// Toggles for the writer thread; local file and live feed switch independently of the capture.
enum WriterControl {
    /// (Re)start the local file at a new path; each off/on cycle makes a separate file.
    EnableLocal(PathBuf),
    DisableLocal,
    /// (Re)start the live feed. The broadcast must already exist: creating one is async.
    EnableLive(Box<encoder::LiveStreamParams>),
    DisableLive,
    /// The area moved: its new screen position and its offset in the captured monitor.
    MoveArea { screen: (i32, i32), offset: (u32, u32) },
}

pub struct ActiveRecording {
    pub session: RecordingSession,
    capture_handle: Option<CaptureHandle>,
    mailbox: Arc<FrameMailbox>,
    writer_thread: Option<JoinHandle<()>>,
    audio_handles: Vec<RelayedAudioCapture>,
    /// User pause: the writer skips frames and audio callbacks drop bytes, keeping tracks in step.
    manual_paused: Arc<std::sync::atomic::AtomicBool>,
    /// Current live broadcast id; `None` once toggled off. Closed best-effort on stop/cancel.
    live_broadcast: Arc<Mutex<Option<String>>>,
    /// Whether the local file / live feed are active right now.
    local_active: Arc<std::sync::atomic::AtomicBool>,
    live_active: Arc<std::sync::atomic::AtomicBool>,
    /// Every local file this session produced; Discard deletes all of them.
    local_files: Arc<Mutex<Vec<PathBuf>>>,
    /// Tells the writer thread to (re)start/stop either output.
    control_tx: std::sync::mpsc::Sender<WriterControl>,
    /// Where a moved area starts in the captured monitor; read by the ffmpeg engine's capture.
    area_moved: Arc<std::sync::atomic::AtomicU64>,
    /// Context for building a new local path or live broadcast mid-session.
    target: RecordTarget,
    video: crate::config::VideoSettings,
    output_dir: PathBuf,
}

#[derive(Default)]
pub struct RecordingManager {
    pub active: Mutex<Option<ActiveRecording>>,
    /// Set from accepting a start until `active` is populated. The start path awaits a lot, so
    /// checking `active` alone would let two concurrent starts both run and leak the first session.
    starting: std::sync::atomic::AtomicBool,
    /// Detached teardown thread of the last stop. `prepare()` joins it so a new session doesn't
    /// contend for the same capture device or encoder.
    pending_teardown: Mutex<Option<JoinHandle<()>>>,
}

/// Releases `RecordingManager::starting` on drop, so a failed start never locks out new ones.
struct StartGuard(Arc<RecordingManager>);

impl Drop for StartGuard {
    fn drop(&mut self) {
        self.0.starting.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl RecordingManager {
    pub fn is_recording(&self) -> bool {
        self.active.lock().unwrap().is_some()
    }

    pub fn current_session(&self) -> Option<RecordingSession> {
        self.active.lock().unwrap().as_ref().map(|a| {
            let mut s = a.session.clone();
            s.live = a.live_active.load(std::sync::atomic::Ordering::Relaxed);
            s.local = a.local_active.load(std::sync::atomic::Ordering::Relaxed);
            s
        })
    }

    /// True if `path` is the file an in-progress recording is writing, so tools leave it alone.
    pub fn is_recording_path(&self, path: &std::path::Path) -> bool {
        self.active.lock().unwrap().as_ref().is_some_and(|a| {
            a.session.output_path == path || a.session.current_local_path.as_deref() == Some(path)
        })
    }

    /// Pauses/resumes the active recording. Returns false when nothing is recording.
    pub fn set_paused(&self, paused: bool) -> bool {
        match self.active.lock().unwrap().as_ref() {
            Some(a) => {
                a.manual_paused.store(paused, std::sync::atomic::Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .map(|a| a.manual_paused.load(std::sync::atomic::Ordering::Relaxed))
            .unwrap_or(false)
    }
}

/// Smallest frame writers wait for, since hardware encoders reject tiny surfaces.
pub(crate) const MIN_CAPTURE_W: u32 = 240;
pub(crate) const MIN_CAPTURE_H: u32 = 160;

/// Hardware encoders' real minimum. Writers accept a frame above this after `TINY_FRAME_GRACE`,
/// so a genuinely small window doesn't wait forever.
pub(crate) const HARD_MIN_CAPTURE_W: u32 = 96;
pub(crate) const HARD_MIN_CAPTURE_H: u32 = 96;
pub(crate) const TINY_FRAME_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// A collision-free destination path, nothing written. `prefix` goes before the timestamp;
/// `timestamp_from_filename` strips it again.
pub(crate) fn make_video_save_path(dir: &std::path::Path, ext: &str, prefix: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let now = Local::now();
    let stamp = format!("{prefix}{}", now.format("%Y-%m-%d_%H-%M-%S-%3f"));
    let mut path = dir.join(format!("{stamp}.{ext}"));
    let mut counter = 1;
    while path.exists() {
        path = dir.join(format!("{stamp}_{counter}.{ext}"));
        counter += 1;
    }
    Ok(path)
}

/// `path` relative to the recordings root, the key for video lookups; bare filename if outside it.
pub(crate) fn relative_video_name(app: &AppHandle, path: &std::path::Path) -> String {
    let recordings_dir = app.state::<Arc<ConfigStore>>().get().resolved_recordings_dir();
    path.strip_prefix(&recordings_dir)
        .ok()
        .and_then(|p| p.to_str())
        .map(|s| s.replace('\\', "/"))
        .or_else(|| path.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .unwrap_or_default()
}

pub(crate) async fn resolve_encoder(app: &AppHandle, choice: &EncoderChoice) -> EncoderChoice {
    match choice {
        EncoderChoice::Auto => encoder::resolve_auto(app, std::path::Path::new("ffmpeg")).await,
        other => other.clone(),
    }
}

/// Fills `{game}`, `{date}`, `{time}`, `{datetime}` in the live title; `{game}` defaults to "Capcove".
fn render_title_template(template: &str, game: Option<&str>) -> String {
    let now = Local::now();
    template
        .replace("{game}", game.unwrap_or("Capcove"))
        .replace("{date}", &now.format("%Y-%m-%d").to_string())
        .replace("{time}", &now.format("%H:%M").to_string())
        .replace("{datetime}", &now.format("%Y-%m-%d %H:%M").to_string())
}

/// The tighter of two resolution caps, so the live cap never upscales past the local one.
fn tighter_resolution(a: crate::config::RecordingResolution, b: crate::config::RecordingResolution) -> crate::config::RecordingResolution {
    match (a.height(), b.height()) {
        (None, None) => a,
        (None, Some(_)) => b,
        (Some(_), None) => a,
        (Some(ha), Some(hb)) => if ha <= hb { a } else { b },
    }
}

/// The live feed's encode: the session's settings under the YouTube caps. Only the feed is capped;
/// exceeding ingest limits makes a stream stutter, while the local file keeps its quality.
fn live_params(app: &AppHandle, video: &crate::config::VideoSettings, rtmp_url: String) -> encoder::LiveStreamParams {
    let cap = app.state::<Arc<ConfigStore>>().get().video.youtube_live.clone();
    encoder::LiveStreamParams {
        rtmp_url,
        bitrate_kbps: video.bitrate_kbps.min(cap.max_bitrate_kbps),
        resolution: tighter_resolution(video.resolution, cap.max_resolution),
        max_fps: video.fps.min(cap.max_fps),
        keyframe_interval_secs: cap.keyframe_interval_secs,
        audio_codec: cap.audio_codec,
        audio_sample_rate: cap.audio_sample_rate,
        cbr_buffer_secs: cap.cbr_buffer_secs,
    }
}

/// Creates a live broadcast for a starting recording. Returns `None` on failure (after notifying),
/// so the caller records locally only.
pub(crate) async fn try_start_live_broadcast(app: &AppHandle, game: Option<&str>) -> Option<crate::drive::youtube::LiveBroadcast> {
    let drive = app.state::<Arc<crate::drive::DriveClient>>();
    if !drive.is_connected() {
        crate::notify_error(app, "YouTube live needs a connected Google account (Settings → Google Drive)");
        return None;
    }

    let settings = app.state::<Arc<ConfigStore>>().get();
    let title = render_title_template(&settings.video.youtube_live.title_template, game);
    let privacy = settings.video.youtube_live.privacy.clone();
    let cid = settings.effective_google_client_id().to_string();
    let csec = settings.effective_google_client_secret().to_string();
    match drive.create_live_broadcast(&cid, &csec, &title, &privacy, settings.youtube_stream_id.as_deref()).await {
        Ok(live) => {
            log::info!("youtube live: broadcast {} created ('{title}', {privacy}, stream {})", live.broadcast_id, live.stream_id);
            // Remember the stream key so later sessions reuse it.
            if settings.youtube_stream_id.as_deref() != Some(live.stream_id.as_str()) {
                let store = app.state::<Arc<ConfigStore>>();
                let mut fresh = store.get();
                fresh.youtube_stream_id = Some(live.stream_id.clone());
                if let Err(e) = store.save(fresh) {
                    log::warn!("youtube live: failed to persist stream id: {e}");
                }
            }
            // Broadcasts deleted remotely leave dead links; drop their gallery entries.
            if !live.cleaned_up.is_empty() {
                let meta = app.state::<Arc<crate::meta::MetaStore>>();
                for id in &live.cleaned_up {
                    meta.remove(&format!("yt_{id}"));
                }
                let _ = app.emit("video-saved", serde_json::json!({ "name": "" }));
            }
            crate::toast::show(app, "info", crate::toast::ToastCategory::Stream, "Stream started",
                &format!("Streaming to YouTube ({privacy}): https://youtube.com/watch?v={}", live.broadcast_id));
            Some(live)
        }
        Err(e) => {
            log::warn!("youtube live: broadcast creation failed: {e}");
            crate::notify_error(app, "YouTube live could not start — recording locally only");
            None
        }
    }
}

/// Starts one audio source: a local TCP relay fed by its capture thread.
fn start_audio_source(
    source: &AudioSource,
    // While set, captured bytes are dropped in step with skipped video frames.
    capture_paused: Arc<std::sync::atomic::AtomicBool>,
    // Game pid when a dedicated Game track exists; default-endpoint system sources then exclude it.
    exclude_game_pid: Option<u32>,
) -> Result<(AudioStreamSpec, RelayedAudioCapture), String> {
    // Per-app sources use process loopback instead of a device.
    if let AudioSource::Application { exe, label, .. } = source {
        let pid = audio_capture::find_session_pid(exe)
            .ok_or_else(|| format!("{exe} has no active audio session (not running?)"))?;
        let label = if label.is_empty() { exe.clone() } else { label.clone() };
        let main_mix = source.in_main_mix();
        return start_relayed(label, main_mix, capture_paused, move |on_data| audio_capture::start_process_capture(pid, on_data));
    }

    let (device_id, flow, label) = match source {
        AudioSource::SystemOutput { device_id, label, .. } => (
            device_id.clone(),
            AudioFlow::Render,
            if label.is_empty() { "System Audio".to_string() } else { label.clone() },
        ),
        AudioSource::Microphone { device_id, label, .. } => (
            device_id.clone(),
            AudioFlow::Capture,
            if label.is_empty() { "Microphone".to_string() } else { label.clone() },
        ),
        AudioSource::Application { .. } => unreachable!("handled above"),
    };

    // Exclude-mode loopback only works on the default endpoint.
    if let (Some(game_pid), AudioFlow::Render) = (exclude_game_pid, flow) {
        let is_default = audio_capture::default_render_device_id()
            .map(|d| d == device_id)
            .unwrap_or(false);
        if is_default {
            return start_relayed(label, source.in_main_mix(), capture_paused, move |on_data| {
                audio_capture::start_process_exclude_capture(game_pid, on_data)
            });
        }
        log::info!("game track: System Audio uses a non-default device — exclude-mode unavailable, game audio may appear on both tracks");
    }

    start_relayed(label, source.in_main_mix(), capture_paused, move |on_data| audio_capture::start_capture(device_id, flow, on_data))
}

/// Where a planned audio input comes from.
#[derive(Debug, Clone)]
pub(crate) enum PlannedSource {
    /// The game's process tree, its own "Game" track.
    Game(u32),
    /// A configured source. `exclude` is the game pid that default-device system audio leaves out.
    Configured { source: AudioSource, exclude: Option<u32> },
}

/// One audio input of a recording before it starts, with its place in the track layout.
#[derive(Debug, Clone)]
pub(crate) struct PlannedAudio {
    pub source: PlannedSource,
    pub label: String,
    pub main_mix: bool,
    pub mix_only: bool,
    pub weight: f32,
}

/// The un-muted audio inputs and their track layout. `game_pid` adds a Game track and excludes
/// that process from default-device system audio.
pub(crate) fn plan_audio_sources(
    audio: &crate::config::AudioConfig,
    game_pid: Option<u32>,
    force_own_audio: bool,
) -> Vec<PlannedAudio> {
    let separate = audio.separate_tracks;
    let game_session = game_pid.is_some();
    // Game audio only: the Game track replaces System Audio in the mix. Separate tracks only demote
    // System Audio; single-track mode drops it to avoid doubling the game.
    let game_only = audio.game_audio_only && game_session;
    // Game track exists in separate mode and game-only single-track mode; `force_own_audio`
    // (an explicitly picked target) always wants it.
    let want_game_track = game_session && (separate || game_only || force_own_audio);
    log::info!(
        "audio setup: game_pid={game_pid:?} separate={separate} game_audio_only={} force_own_audio={force_own_audio} want_game_track={want_game_track}",
        audio.game_audio_only
    );
    // Harmless when it can't apply; see `start_audio_source`.
    let exclude = if separate { game_pid } else { None };

    // Input-vs-game weighting (single-track mode, game sessions only).
    let weight_for = |is_game_side: bool| -> f32 {
        match (game_session && !separate, audio.mix_priority) {
            (true, crate::config::MixPriority::Input) => if is_game_side { 0.45 } else { 1.0 },
            (true, crate::config::MixPriority::Game) => if is_game_side { 1.0 } else { 0.45 },
            _ => 1.0,
        }
    };

    let mut planned = Vec::new();
    if want_game_track {
        planned.push(PlannedAudio {
            source: PlannedSource::Game(game_pid.unwrap()),
            label: "Game".to_string(),
            main_mix: audio.game_track_main_mix,
            mix_only: !separate,
            weight: if separate { 1.0 } else { weight_for(true) },
        });
    }
    let sources = audio.sources.iter()
        .filter(|s| s.is_enabled())
        .filter(|s| match s {
            // Dropped only in game-only single-track mode.
            AudioSource::SystemOutput { .. } => !audio.system_muted && (separate || !game_only),
            AudioSource::Microphone { .. } => !audio.mic_muted,
            // Per-app tracks aren't covered by the quick mutes.
            AudioSource::Application { .. } => true,
        });
    for source in sources {
        let (label, default_label) = match source {
            AudioSource::SystemOutput { label, .. } => (label, "System Audio"),
            AudioSource::Microphone { label, .. } => (label, "Microphone"),
            AudioSource::Application { label, exe, .. } => (label, exe.as_str()),
        };
        let is_mic = matches!(source, AudioSource::Microphone { .. });
        // The Game track already takes System Audio's place in the mix.
        let demoted = separate && game_only && matches!(source, AudioSource::SystemOutput { .. });
        planned.push(PlannedAudio {
            source: PlannedSource::Configured { source: source.clone(), exclude },
            label: if label.is_empty() { default_label.to_string() } else { label.clone() },
            main_mix: source.in_main_mix() && !demoted,
            mix_only: !separate,
            // Without the game split, everything except the microphone is game side.
            weight: if separate { 1.0 } else { weight_for(!is_mic) },
        });
    }
    planned
}

/// Starts every un-muted audio source, logging and skipping failures. `game_pid` adds a Game
/// track and excludes that process from default-device system audio.
pub(crate) fn start_configured_audio_sources(
    audio: &crate::config::AudioConfig,
    capture_paused: Arc<std::sync::atomic::AtomicBool>,
    game_pid: Option<u32>,
    force_own_audio: bool,
) -> (Vec<AudioStreamSpec>, Vec<RelayedAudioCapture>) {
    let mut audio_specs = Vec::new();
    let mut audio_handles = Vec::new();
    for planned in plan_audio_sources(audio, game_pid, force_own_audio) {
        let started = match &planned.source {
            PlannedSource::Game(pid) => {
                let pid = *pid;
                start_relayed(planned.label.clone(), planned.main_mix, capture_paused.clone(), move |on_data| {
                    audio_capture::start_process_capture(pid, on_data)
                })
                .inspect(|_| log::info!("game audio track started for pid {pid}"))
            }
            PlannedSource::Configured { source, exclude } => {
                log::info!("starting audio source: {source:?}");
                start_audio_source(source, capture_paused.clone(), *exclude)
            }
        };
        match started {
            Ok((mut spec, handle)) => {
                spec.main_mix = planned.main_mix;
                spec.mix_only = planned.mix_only;
                spec.weight = planned.weight;
                audio_specs.push(spec);
                audio_handles.push(handle);
            }
            Err(e) => log::warn!("failed to start audio source {:?}: {e}", planned.source),
        }
    }
    log::info!("audio setup complete: {} track(s)", audio_specs.len());
    (audio_specs, audio_handles)
}

/// One ffmpeg client's audio feeder with its own thread and bounded queue, so a stalled
/// connection never blocks the others.
struct AudioRelayConn {
    tx: Option<std::sync::mpsc::SyncSender<Arc<[u8]>>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioRelayConn {
    fn spawn(mut stream: std::net::TcpStream) -> Self {
        // Audio chunks are small and frequent, so a deeper queue adds no real latency.
        let (tx, rx) = std::sync::mpsc::sync_channel::<Arc<[u8]>>(16);
        let thread = std::thread::spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if stream.write_all(&bytes).is_err() {
                    break;
                }
            }
            // Dropping `stream` closes the socket so ffmpeg sees EOF.
        });
        Self { tx: Some(tx), thread: Some(thread) }
    }

    /// Queues a chunk. Returns `false` once the connection thread has exited.
    fn send(&self, bytes: Arc<[u8]>) -> bool {
        match &self.tx {
            Some(tx) => !matches!(tx.try_send(bytes), Err(std::sync::mpsc::TrySendError::Disconnected(_))),
            None => false,
        }
    }

    fn disconnect(&mut self) {
        self.tx = None;
    }

    fn stop(mut self) {
        self.disconnect();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(crate) struct RelayedAudioCapture {
    capture: AudioCaptureHandle,
    relay_streams: Arc<Mutex<Vec<AudioRelayConn>>>,
}

impl RelayedAudioCapture {
    pub(crate) fn stop(self) {
        self.capture.stop();
        // Disconnect all before joining any so catch-up times don't serialize.
        let mut conns: Vec<AudioRelayConn> = std::mem::take(&mut *self.relay_streams.lock().unwrap());
        for conn in conns.iter_mut() {
            conn.disconnect();
        }
        for conn in conns {
            conn.stop();
        }
    }
}

/// Opens the TCP relay for this track, then starts capture. Chunks fan out to every client.
fn start_relayed(
    label: String,
    main_mix: bool,
    capture_paused: Arc<std::sync::atomic::AtomicBool>,
    start_fn: impl FnOnce(Box<dyn FnMut(&[u8]) + Send + 'static>) -> Result<(AudioCaptureHandle, audio_capture::AudioFormat), String>,
) -> Result<(AudioStreamSpec, RelayedAudioCapture), String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let relay_streams: Arc<Mutex<Vec<AudioRelayConn>>> = Arc::new(Mutex::new(Vec::new()));
    let relay_accept = relay_streams.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            relay_accept.lock().unwrap().push(AudioRelayConn::spawn(stream));
        }
    });

    let relay_write = relay_streams.clone();
    let (capture, fmt) = start_fn(Box::new(move |bytes: &[u8]| {
        if capture_paused.load(std::sync::atomic::Ordering::Relaxed) {
            return; // paused capture: video frames are skipped too
        }
        // Chunks before a connection exists are dropped, not queued; `retain` also prunes dead ones.
        let shared: Arc<[u8]> = Arc::from(bytes);
        let mut streams = relay_write.lock().unwrap();
        streams.retain(|s| s.send(shared.clone()));
    }))?;

    Ok((
        AudioStreamSpec { port, sample_rate: fmt.sample_rate, channels: fmt.channels, sample_fmt: fmt.ffmpeg_sample_fmt(), label, main_mix, mix_only: false, weight: 1.0 },
        RelayedAudioCapture { capture, relay_streams },
    ))
}

use encoder::JobFeeder;

/// Writer thread owning the local/live ffmpeg jobs: spawns them once frame size is known and
/// finishes them gracefully when the mailbox closes.
#[allow(clippy::too_many_arguments)]
fn spawn_writer_thread(
    app: AppHandle,
    mailbox: Arc<FrameMailbox>,
    fps: u32,
    encoder: EncoderChoice,
    bitrate_kbps: u32,
    rate_control: crate::config::RateControl,
    quality: u32,
    audio_specs: Vec<AudioStreamSpec>,
    audio_codec: crate::config::AudioCodec,
    resolution: crate::config::RecordingResolution,
    container: crate::config::VideoContainer,
    initial_live: Option<encoder::LiveStreamParams>,
    initial_local_path: Option<PathBuf>,
    // Recorded window, to tell "minimized" from "content unchanged".
    window_hwnd: Option<u32>,
    // Write an "Alt-tabbed" card while the window isn't foreground.
    alt_tab_privacy: bool,
    // What to write while the window is minimized.
    minimized_behavior: crate::config::MinimizedBehavior,
    // Set while paused so audio callbacks drop bytes in step.
    capture_paused: Arc<std::sync::atomic::AtomicBool>,
    // The user's pause toggle.
    manual_paused: Arc<std::sync::atomic::AtomicBool>,
    control_rx: std::sync::mpsc::Receiver<WriterControl>,
    session_id: String,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        use capture_session::PopResult;
        use std::sync::atomic::Ordering;
        let frame_interval = std::time::Duration::from_millis(1000 / fps.max(1) as u64);
        let mut local_job: Option<JobFeeder> = None;
        let mut live_job: Option<JobFeeder> = None;
        // Wanted but not spawned yet; taken once `dims` is known.
        let mut pending_local: Option<PathBuf> = initial_local_path;
        let mut pending_live: Option<encoder::LiveStreamParams> = initial_live;
        let mut dims: Option<(u32, u32)> = None;
        let mut last_frame: Option<Arc<[u8]>> = None; // most recent real frame
        let mut warned_tiny = false;
        let mut tiny_since: Option<std::time::Instant> = None;
        // Freeze mode: swallow the black frames right after a minimized window is restored.
        let mut was_minimized = false;
        let mut restore_grace: Option<std::time::Instant> = None;
        let mut cards: std::collections::HashMap<&'static str, Arc<[u8]>> = std::collections::HashMap::new();
        // Periodic snapshot for the in-progress card; `None` forces one on the first frame.
        let mut last_snapshot: Option<std::time::Instant> = None;
        const SNAPSHOT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);
        // Fail a start that never yields a frame instead of waiting silently.
        let started = std::time::Instant::now();
        const FIRST_FRAME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
        let mut aborted_no_frames = false;
        loop {
            // Apply on/off toggles before handling this tick's frame.
            while let Ok(msg) = control_rx.try_recv() {
                match msg {
                    WriterControl::EnableLocal(path) => pending_local = Some(path),
                    WriterControl::DisableLocal => {
                        // Off-thread: `.stop()` can block (see `EncodeJob::finish`) and would stall the other job.
                        if let Some(j) = local_job.take() {
                            std::thread::spawn(move || j.stop());
                        }
                        pending_local = None;
                    }
                    WriterControl::EnableLive(params) => pending_live = Some(*params),
                    WriterControl::DisableLive => {
                        if let Some(j) = live_job.take() {
                            std::thread::spawn(move || j.stop());
                        }
                        pending_live = None;
                    }
                    // The capture reads `area_moved` itself.
                    WriterControl::MoveArea { .. } => {}
                }
            }
            // No frame after the timeout and not minimized: the capture never delivered, so report it.
            if dims.is_none() && started.elapsed() > FIRST_FRAME_TIMEOUT
                && placeholder::window_occlusion(window_hwnd, false) != placeholder::Occlusion::Minimized
            {
                log::error!("no capture frames within {}s of starting — aborting the recording", FIRST_FRAME_TIMEOUT.as_secs());
                crate::notify_error(&app, "Recording failed to start — no frames were captured from the selected target");
                aborted_no_frames = true;
                break;
            }
            if let Some((w, h)) = dims {
                if let Some(path) = pending_local.take() {
                    match encoder::spawn_local(&app, w, h, fps, &encoder, bitrate_kbps, rate_control, quality, &audio_specs, &audio_codec, &resolution, &container, &path) {
                        Ok((new_job, rx)) => {
                            write_active_recording_marker(&app, &path, &container, false);
                            spawn_local_finish_watcher(app.clone(), rx, path, session_id.clone());
                            local_job = Some(JobFeeder::spawn(new_job, "local recording"));
                        }
                        Err(e) => {
                            log::error!("failed to start local recording: {e}");
                            crate::notify_error(&app, &format!("Recording failed to start: {e}"));
                        }
                    }
                }
                if let Some(params) = pending_live.take() {
                    match encoder::spawn_live(&app, w, h, fps, &encoder, &audio_specs, &params) {
                        Ok((new_job, rx)) => {
                            spawn_live_finish_watcher(app.clone(), rx, session_id.clone());
                            live_job = Some(JobFeeder::spawn(new_job, "live stream"));
                        }
                        Err(e) => {
                            log::error!("failed to start live stream: {e}");
                            crate::notify_error(&app, &format!("Streaming failed to start: {e}"));
                        }
                    }
                }
            }

            // Capture only delivers on change, so a timeout isn't minimization; repeat the last frame
            // to keep A/V in sync.
            match mailbox.pop_timeout(frame_interval) {
                PopResult::Closed => break,
                PopResult::Frame(msg) => {
                    // Encoder size locks in on the first frame, so skip splash-sized frames encoders would reject.
                    if dims.is_none() && (msg.width < MIN_CAPTURE_W || msg.height < MIN_CAPTURE_H) {
                        // Some windows never grow past this; after a grace period accept any size above the hard minimum.
                        let past_grace = tiny_since.is_some_and(|t| t.elapsed() >= TINY_FRAME_GRACE);
                        let above_hard_floor = msg.width >= HARD_MIN_CAPTURE_W && msg.height >= HARD_MIN_CAPTURE_H;
                        if !(past_grace && above_hard_floor) {
                            tiny_since.get_or_insert_with(std::time::Instant::now);
                            if !warned_tiny {
                                warned_tiny = true;
                                log::warn!("capture frames are {}x{} (below {MIN_CAPTURE_W}x{MIN_CAPTURE_H}) — waiting for a real-sized frame before starting the encoder", msg.width, msg.height);
                            }
                            continue;
                        }
                        log::info!("capture frames stayed {}x{} after the grace period — starting the encoder at that size", msg.width, msg.height);
                    }
                    if dims.is_none() {
                        // Even size passed via `-s`; frames and cards are fit to it.
                        dims = Some(encoder::even_dims(msg.width, msg.height));
                        let (w, h) = dims.unwrap();
                        mailbox.set_target((w, h));
                        log::info!("first capture frame {}x{} — starting encoder at {w}x{h}", msg.width, msg.height);
                        if let Some(path) = pending_local.take() {
                            match encoder::spawn_local(&app, w, h, fps, &encoder, bitrate_kbps, rate_control, quality, &audio_specs, &audio_codec, &resolution, &container, &path) {
                                Ok((new_job, rx)) => {
                                    write_active_recording_marker(&app, &path, &container, false);
                                    spawn_local_finish_watcher(app.clone(), rx, path, session_id.clone());
                                    local_job = Some(JobFeeder::spawn(new_job, "local recording"));
                                }
                                Err(e) => {
                                    log::error!("failed to start local recording: {e}");
                                    crate::notify_error(&app, &format!("Recording failed to start: {e}"));
                                }
                            }
                        }
                        if let Some(params) = pending_live.take() {
                            match encoder::spawn_live(&app, w, h, fps, &encoder, &audio_specs, &params) {
                                Ok((new_job, rx)) => {
                                    spawn_live_finish_watcher(app.clone(), rx, session_id.clone());
                                    live_job = Some(JobFeeder::spawn(new_job, "live stream"));
                                }
                                Err(e) => {
                                    log::error!("failed to start live stream: {e}");
                                    crate::notify_error(&app, &format!("Streaming failed to start: {e}"));
                                }
                            }
                        }
                    }
                    // Freeze mode after restore: frames stay black until the desktop recomposites, so keep the
                    // frozen picture (bounded by the grace window).
                    let in_grace = minimized_behavior == crate::config::MinimizedBehavior::Freeze
                        && (was_minimized || restore_grace.map(|u| std::time::Instant::now() < u).unwrap_or(false));
                    if in_grace && encoder::frame_is_black(&msg) {
                        // Swallow it; last_frame stays frozen.
                    } else {
                        restore_grace = None;
                        // Fit to the encoder's starting size; the window may have been resized since.
                        let (dw, dh) = dims.unwrap();
                        last_frame = Some(encoder::frame_to_nv12(msg, dw, dh));
                    }
                }
                PopResult::TimedOut => {}
            }

            let occlusion = placeholder::window_occlusion(window_hwnd, alt_tab_privacy);
            if minimized_behavior == crate::config::MinimizedBehavior::Freeze {
                if was_minimized && occlusion != placeholder::Occlusion::Minimized {
                    restore_grace = Some(std::time::Instant::now() + std::time::Duration::from_millis(1000));
                }
                was_minimized = occlusion == placeholder::Occlusion::Minimized;
            }
            let occlusion_paused = occlusion == placeholder::Occlusion::Minimized
                && minimized_behavior == crate::config::MinimizedBehavior::Pause;
            // Paused: skip video and have audio drop bytes so streams stay in lockstep.
            let paused = occlusion_paused || manual_paused.load(Ordering::Relaxed);
            capture_paused.store(paused, Ordering::Relaxed);
            if paused {
                continue;
            }

            let card_text = placeholder::card_for(occlusion, minimized_behavior);
            let bytes: Option<Arc<[u8]>> = match (card_text, dims) {
                (Some(text), Some((w, h))) => Some(
                    cards.entry(text).or_insert_with(|| encoder::card_nv12(w, h, text)).clone(),
                ),
                _ => last_frame.clone(),
            };

            // In-progress card snapshot, only while a local file exists; off-thread so encoding never delays frames.
            if local_job.is_some() {
                if let (Some(b), Some((w, h))) = (&bytes, dims) {
                    if last_snapshot.map(|t| t.elapsed() >= SNAPSHOT_INTERVAL).unwrap_or(true) {
                        last_snapshot = Some(std::time::Instant::now());
                        spawn_live_thumbnail_snapshot(app.clone(), b.clone(), w, h);
                    }
                }
            }

            // Separate feeders: one job falling behind never blocks the other or this loop.
            if let Some(bytes) = bytes {
                if let Some(j) = local_job.as_ref() {
                    if !j.send(bytes.clone()) {
                        local_job = None;
                    }
                }
                if let Some(j) = live_job.as_ref() {
                    if !j.send(bytes) {
                        live_job = None;
                    }
                }
            }
        }
        // Disconnect both first so their stops run concurrently.
        if let Some(j) = local_job.as_mut() {
            j.disconnect();
        }
        if let Some(j) = live_job.as_mut() {
            j.disconnect();
        }
        let local_stop = local_job.take().map(|j| std::thread::spawn(move || j.stop()));
        let live_stop = live_job.take().map(|j| std::thread::spawn(move || j.stop()));
        if let Some(t) = local_stop {
            let _ = t.join();
        }
        if let Some(t) = live_stop {
            let _ = t.join();
        }
        // Frameless abort: stop the session so the tray and HUD reset. Off-thread, since
        // stop_recording joins this thread.
        if aborted_no_frames {
            let app2 = app.clone();
            let sid = session_id.clone();
            std::thread::spawn(move || {
                if app2.state::<Arc<RecordingManager>>().current_session().map(|s| s.id) == Some(sid) {
                    let _ = stop_recording(&app2);
                }
            });
        }
    })
}

/// Thumbnail for the in-progress card from the frame in hand; the file isn't readable mid-mux.
fn spawn_live_thumbnail_snapshot(app: AppHandle, nv12: Arc<[u8]>, width: u32, height: u32) {
    std::thread::spawn(move || {
        let Some(jpeg) = nv12_to_jpeg(&nv12, width, height) else { return };
        use base64::Engine;
        let data_url = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg));
        let _ = app.emit("recording-thumbnail", serde_json::json!({ "data_url": data_url }));
    });
}

/// NV12 to a ~320px-wide JPEG, matching the cached thumbnails.
fn nv12_to_jpeg(nv12: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    // Sample at twice the thumbnail size, then filter down.
    let sample_w = width.clamp(1, 640);
    let sample_h = (((height as u64) * (sample_w as u64)) / (width as u64)).max(1) as u32;
    let rgb = nv12::to_rgb_scaled(nv12, width, height, sample_w, sample_h)?;
    let img = image::RgbImage::from_raw(sample_w, sample_h, rgb)?;
    let target_w = width.clamp(1, 320);
    let target_h = (((height as u64) * (target_w as u64)) / (width.max(1) as u64)).max(1) as u32;
    let scaled = image::imageops::resize(&img, target_w, target_h, image::imageops::FilterType::Triangle);
    let mut out = Vec::new();
    scaled.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg).ok()?;
    Some(out)
}

/// Stops the session only if it's still the one this job belonged to. The result tells a crash
/// from ffmpeg exiting during a stop the app started.
async fn stop_if_still_current(app: &AppHandle, session_id: &str) -> bool {
    let current = app.state::<Arc<RecordingManager>>().current_session();
    let still_current = current.map(|s| s.id) == Some(session_id.to_string());
    if still_current {
        log::warn!("ffmpeg exited unexpectedly while its session was still active — stopping the session");
        let app2 = app.clone();
        let _ = crate::host::async_runtime::spawn_blocking(move || stop_recording(&app2)).await;
    }
    still_current
}

/// Live variant: the session stays current after live is turned off, so this checks `session.live`.
async fn stop_if_live_still_expected(app: &AppHandle, session_id: &str) -> bool {
    let current = app.state::<Arc<RecordingManager>>().current_session();
    let live_still_expected = current.as_ref().is_some_and(|s| s.id == session_id && s.live);
    if live_still_expected {
        log::warn!("ffmpeg[live] exited unexpectedly while streaming was still active — stopping the session");
        let app2 = app.clone();
        let _ = crate::host::async_runtime::spawn_blocking(move || stop_recording(&app2)).await;
    }
    live_still_expected
}

/// One `-progress` report: windowed bitrate (`None` on the first) and cumulative file size.
struct ProgressReport {
    kbps: Option<f64>,
    total_bytes: u64,
}

/// Windowed bitrate from `-progress`; ffmpeg's own `bitrate=` is a slow cumulative average.
struct ProgressRateTracker {
    buf: String,
    cur_size: Option<u64>,
    cur_time_us: Option<i64>,
    prev_size: Option<u64>,
    prev_time_us: Option<i64>,
}

impl ProgressRateTracker {
    fn new() -> Self {
        Self { buf: String::new(), cur_size: None, cur_time_us: None, prev_size: None, prev_time_us: None }
    }

    /// Feeds a stdout chunk; returns the reports it completed.
    fn feed(&mut self, bytes: &[u8]) -> Vec<ProgressReport> {
        self.buf.push_str(&String::from_utf8_lossy(bytes));
        let mut out = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=pos).collect();
            let line = line.trim();
            if let Some(v) = line.strip_prefix("total_size=") {
                self.cur_size = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("out_time_us=") {
                self.cur_time_us = v.trim().parse().ok();
            } else if line.starts_with("progress=") {
                // End of this report's key=value block.
                if let Some(size) = self.cur_size {
                    let kbps = if let (Some(t_us), Some(psize), Some(pt_us)) =
                        (self.cur_time_us, self.prev_size, self.prev_time_us)
                    {
                        let dt_secs = (t_us - pt_us) as f64 / 1_000_000.0;
                        (dt_secs > 0.05).then(|| (size.saturating_sub(psize)) as f64 * 8.0 / 1000.0 / dt_secs)
                    } else {
                        None
                    };
                    out.push(ProgressReport { kbps, total_bytes: size });
                }
                self.prev_size = self.cur_size;
                self.prev_time_us = self.cur_time_us;
            }
        }
        out
    }
}

fn active_recording_marker_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("active_recording.json"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActiveRecordingMarker {
    path: PathBuf,
    container: crate::config::VideoContainer,
    /// Written by the built-in engine, which repairs its own files.
    #[serde(default)]
    builtin: bool,
}

/// Written when a local recording starts and removed when its encoder stops. One left at
/// startup means a crash mid-write; see `check_crash_recovery`.
fn write_active_recording_marker(app: &AppHandle, path: &std::path::Path, container: &crate::config::VideoContainer, builtin: bool) {
    let Some(marker_path) = active_recording_marker_path(app) else { return };
    let marker = ActiveRecordingMarker { path: path.to_path_buf(), container: container.clone(), builtin };
    let Ok(json) = serde_json::to_vec(&marker) else { return };
    if let Some(parent) = marker_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&marker_path, json);
}

/// Clears the marker only if it still points at `path`, so an old job can't remove a newer one's.
fn clear_active_recording_marker_if_matches(app: &AppHandle, path: &std::path::Path) {
    let Some(marker_path) = active_recording_marker_path(app) else { return };
    let Ok(bytes) = std::fs::read(&marker_path) else { return };
    let Ok(marker) = serde_json::from_slice::<ActiveRecordingMarker>(&bytes) else { return };
    if marker.path == path {
        let _ = std::fs::remove_file(&marker_path);
    }
}

/// Runs once at startup. Crash-safe containers are surfaced as-is; MP4/MOV have no index yet,
/// so an ffmpeg repair is attempted.
pub fn check_crash_recovery(app: &AppHandle) {
    let Some(marker_path) = active_recording_marker_path(app) else { return };
    let Ok(bytes) = std::fs::read(&marker_path) else { return }; // no marker = last shutdown was clean
    let _ = std::fs::remove_file(&marker_path); // never retry, regardless of the outcome below
    let Ok(marker) = serde_json::from_slice::<ActiveRecordingMarker>(&bytes) else { return };
    if !marker.path.exists() {
        return;
    }
    let app = app.clone();
    crate::host::async_runtime::spawn(async move {
        recover_interrupted_recording(&app, marker).await;
    });
}

/// Last crash-recovery outcome, so the UI can fetch it if it missed the event.
#[derive(Default)]
pub struct CrashRecoveryState(Mutex<Option<serde_json::Value>>);

impl CrashRecoveryState {
    pub fn take(&self) -> Option<serde_json::Value> {
        self.0.lock().unwrap().take()
    }
}

/// `outcome`: "durable", "repaired" or "failed". `path` is absolute so the UI can open it.
fn report_crash_recovery(app: &AppHandle, name: &str, path: &std::path::Path, outcome: &str) {
    let payload = serde_json::json!({ "name": name, "path": path.to_string_lossy(), "outcome": outcome });
    if let Some(state) = app.try_state::<Arc<CrashRecoveryState>>() {
        *state.0.lock().unwrap() = Some(payload.clone());
    }
    let _ = app.emit("crash-recovery", payload);
}

async fn recover_interrupted_recording(app: &AppHandle, marker: ActiveRecordingMarker) {
    use crate::config::VideoContainer;
    let name = relative_video_name(app, &marker.path);

    if marker.builtin {
        let (path, container) = (marker.path.clone(), marker.container.clone());
        let repaired = crate::host::async_runtime::spawn_blocking(move || builtin::repair(&path, &container)).await;
        let outcome = match repaired {
            Ok(Ok(_)) if matches!(marker.container, VideoContainer::Mp4 | VideoContainer::Mov) => "repaired",
            Ok(Ok(_)) => "durable",
            Ok(Err(e)) => {
                log::warn!("crash recovery: could not repair '{name}': {e}");
                "failed"
            }
            Err(e) => {
                log::warn!("crash recovery: repair task failed for '{name}': {e}");
                "failed"
            }
        };
        log::info!("crash recovery: built-in engine file '{name}' is {outcome}");
        let _ = app.emit("video-saved", serde_json::json!({ "name": name }));
        report_crash_recovery(app, &name, &marker.path, outcome);
        return;
    }

    if matches!(marker.container, VideoContainer::Mkv | VideoContainer::Mp4Fragmented | VideoContainer::MovFragmented) {
        log::info!("crash recovery: '{name}' is in a crash-safe container, nothing to repair");
        let _ = app.emit("video-saved", serde_json::json!({ "name": name }));
        report_crash_recovery(app, &name, &marker.path, "durable");
        return;
    }

    log::info!("crash recovery: attempting to repair '{name}' (plain {:?})", marker.container);
    let repaired_path = marker.path.with_extension(format!("recovered.{}", marker.container.extension()));
    let Ok(sidecar) = crate::integrity::ffmpeg_sidecar(app) else {
        report_crash_recovery(app, &name, &marker.path, "failed");
        return;
    };
    let result = sidecar
        .args([
            "-y", "-err_detect", "ignore_err",
            "-i", &marker.path.to_string_lossy(),
            "-map", "0", "-c", "copy",
            &repaired_path.to_string_lossy(),
        ])
        .output()
        .await;
    let repaired_ok = result.as_ref().map(|o| o.status.success()).unwrap_or(false)
        && std::fs::metadata(&repaired_path).map(|m| m.len() > 0).unwrap_or(false);

    if repaired_ok && std::fs::remove_file(&marker.path).is_ok() && std::fs::rename(&repaired_path, &marker.path).is_ok() {
        log::info!("crash recovery: repaired '{name}'");
        let _ = app.emit("video-saved", serde_json::json!({ "name": name }));
        report_crash_recovery(app, &name, &marker.path, "repaired");
        return;
    }
    let _ = std::fs::remove_file(&repaired_path);
    log::warn!("crash recovery: could not repair '{name}'");
    let _ = app.emit("video-saved", serde_json::json!({ "name": name }));
    report_crash_recovery(app, &name, &marker.path, "failed");
}

/// `finish()` only closes stdin; the event channel closing is the real "file complete" signal,
/// so this watcher decides when to show the file.
fn spawn_local_finish_watcher(app: AppHandle, mut rx: crate::host::async_runtime::Receiver<crate::host::process::CommandEvent>, output_path: PathBuf, session_id: String) {
    use crate::host::process::CommandEvent;
    crate::host::async_runtime::spawn(async move {
        log::info!("ffmpeg finish watcher started for {}", output_path.display());
        let mut exit_code = None;
        // Measured output rate for the live bitrate display.
        let mut tracker = ProgressRateTracker::new();
        while let Some(event) = rx.recv().await {
            match event {
                CommandEvent::Stderr(bytes) => log::warn!("ffmpeg[{}]: {}", output_path.display(), String::from_utf8_lossy(&bytes).trim_end()),
                CommandEvent::Stdout(bytes) => {
                    for report in tracker.feed(&bytes) {
                        let _ = app.emit("recording-stats", serde_json::json!({
                            "bitrate_kbps": report.kbps,
                            "total_bytes": report.total_bytes,
                        }));
                    }
                }
                CommandEvent::Error(e) => log::error!("ffmpeg[{}] error: {e}", output_path.display()),
                CommandEvent::Terminated(payload) => {
                    exit_code = payload.code;
                    log::info!("ffmpeg[{}] terminated, exit code {:?}", output_path.display(), payload.code);
                }
            }
        }
        log::info!("ffmpeg finish watcher: channel closed for {} (exit code {:?})", output_path.display(), exit_code);
        // The encoder stopped, so crash recovery has nothing left to do for this file.
        clear_active_recording_marker_if_matches(&app, &output_path);
        let file_name = relative_video_name(&app, &output_path);

        if exit_code != Some(0) {
            // Non-zero can also be a force-killed stop; only report it if the session is still active.
            if stop_if_still_current(&app, &session_id).await {
                crate::notify_error(&app, "Recording failed — the encoder exited with an error");
            }
            // Drop a zero-byte leftover and its metadata entry.
            if std::fs::metadata(&output_path).map(|m| m.len() == 0).unwrap_or(false) {
                let _ = std::fs::remove_file(&output_path);
            }
            if !output_path.exists() && !file_name.is_empty() {
                app.state::<Arc<crate::meta::MetaStore>>().remove(&file_name);
            }
            let _ = app.emit("video-saved", serde_json::json!({ "name": file_name }));
            return;
        }

        let _ = app.emit("video-saved", serde_json::json!({
            "path": output_path.to_string_lossy(),
            "name": file_name,
        }));
    });
}

/// Live counterpart of `spawn_local_finish_watcher`: surfaces unexpected exits and emits
/// `live-stats` (measured bitrate).
fn spawn_live_finish_watcher(app: AppHandle, mut rx: crate::host::async_runtime::Receiver<crate::host::process::CommandEvent>, session_id: String) {
    use crate::host::process::CommandEvent;
    crate::host::async_runtime::spawn(async move {
        let mut exit_code = None;
        let mut tracker = ProgressRateTracker::new();
        while let Some(event) = rx.recv().await {
            match event {
                CommandEvent::Stderr(bytes) => log::warn!("ffmpeg[live]: {}", String::from_utf8_lossy(&bytes).trim_end()),
                CommandEvent::Stdout(bytes) => {
                    for report in tracker.feed(&bytes) {
                        let _ = app.emit("live-stats", serde_json::json!({
                            "bitrate_kbps": report.kbps,
                            "total_bytes": report.total_bytes,
                        }));
                    }
                }
                CommandEvent::Error(e) => log::error!("ffmpeg[live] error: {e}"),
                CommandEvent::Terminated(payload) => {
                    exit_code = payload.code;
                    log::info!("ffmpeg[live] terminated, exit code {:?}", payload.code);
                }
            }
        }
        if exit_code != Some(0) {
            // Stopping only the stream keeps the session current too, so alarm only if live was expected.
            if stop_if_live_still_expected(&app, &session_id).await {
                crate::notify_error(&app, "Streaming stopped unexpectedly");
            }
        }
    });
}

type AudioTask = crate::host::async_runtime::JoinHandle<(Vec<AudioStreamSpec>, Vec<RelayedAudioCapture>)>;

/// What every recording start needs, from `prepare`.
struct Prepared {
    /// Effective settings, including per-game overrides.
    video: crate::config::VideoSettings,
    /// The resolved encoder, or the one the built-in engine shows.
    encoder: EncoderChoice,
    output_path: PathBuf,
    /// Set by the ffmpeg writer while paused; audio callbacks drop bytes while set.
    capture_paused: Arc<std::sync::atomic::AtomicBool>,
    /// The ffmpeg path's audio, already starting; `None` while the built-in engine is planned.
    audio_task: Option<AudioTask>,
    /// The built-in engine's settings when it records this.
    builtin: Option<builtin::Plan>,
    game_pid: Option<u32>,
    force_own_audio: bool,
    _start_guard: StartGuard,
}

impl Prepared {
    /// The audio inputs the built-in engine records.
    fn planned_audio(&self) -> Vec<PlannedAudio> {
        plan_audio_sources(&self.video.audio, self.game_pid, self.force_own_audio)
    }

    /// Switches to ffmpeg after the built-in engine failed to start.
    async fn fall_back_to_ffmpeg(&mut self, app: &AppHandle) -> Result<(), String> {
        self.builtin = None;
        if let Err(e) = crate::integrity::ffmpeg_sidecar(app) {
            return Err(format!("ffmpeg is unavailable — {e}"));
        }
        self.encoder = resolve_encoder(app, &self.video.encoder).await;
        self.audio_task = Some(spawn_audio_task(&self.video, &self.capture_paused, self.game_pid, self.force_own_audio));
        Ok(())
    }
}

/// Starts the ffmpeg path's audio sources on a blocking thread.
fn spawn_audio_task(
    video: &crate::config::VideoSettings,
    capture_paused: &Arc<std::sync::atomic::AtomicBool>,
    game_pid: Option<u32>,
    force_own_audio: bool,
) -> AudioTask {
    let paused_for_audio = capture_paused.clone();
    let audio_config = video.audio.clone();
    crate::host::async_runtime::spawn_blocking(move || {
        start_configured_audio_sources(&audio_config, paused_for_audio, game_pid, force_own_audio)
    })
}

/// Shared setup for every recording start: exclusion checks, settings, engine, encoder, output
/// path and audio. `folder_override` beats the game's default folder. `force_own_audio` makes the
/// `game_pid` track unconditional, for an explicitly picked window.
async fn prepare(app: &AppHandle, game_name: Option<&str>, game_pid: Option<u32>, folder_override: Option<&str>, force_own_audio: bool) -> Result<Prepared, String> {
    let manager = app.state::<Arc<RecordingManager>>().inner().clone();
    if manager.is_recording() {
        return Err("A recording is already in progress".into());
    }
    // Fallback if the startup check hasn't resolved; only reads the cached OS decision, never prompts.
    static BORDERLESS_REQUESTED: std::sync::Once = std::sync::Once::new();
    BORDERLESS_REQUESTED.call_once(|| {
        let _ = crate::host::async_runtime::spawn_blocking(|| crate::win_util::capability_status(crate::win_util::CapabilityKind::BorderlessCapture));
    });
    // Reserves the start slot atomically (see `RecordingManager::starting`); released when
    // `StartGuard` drops.
    if manager.starting.compare_exchange(
        false, true, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire,
    ).is_err() {
        return Err("A recording is already starting".into());
    }
    let start_guard = StartGuard(manager.clone());
    // Wait for a previous stop's detached teardown so the new session doesn't contend for the
    // capture device or encoder. The lock is its own statement so the guard isn't held across `.await`.
    let pending_teardown = manager.pending_teardown.lock().unwrap().take();
    if let Some(handle) = pending_teardown {
        let _ = crate::host::async_runtime::spawn_blocking(move || handle.join()).await;
    }
    // A running replay buffer keeps running; it has its own capture, encoder and audio.

    let store = app.state::<Arc<ConfigStore>>();
    let settings = store.get();
    let mut video = settings.video.clone();
    let mut folder_id = folder_override.map(str::to_string);
    if let Some(name) = game_name {
        if let Some(ov) = app.state::<Arc<crate::games_db::GamesDb>>().overrides_for(name) {
            log::info!("applying per-game capture overrides for '{name}'");
            ov.apply_to(&mut video);
            folder_id = folder_id.or(ov.folder_id);
        }
    }
    // A detected game gets its own subdirectory; a chosen folder nests inside it, or under the root
    // when there's no game.
    let mut dir = settings.resolved_recordings_dir();
    if let Some(name) = game_name {
        dir = dir.join(crate::drive::sanitize_filename(name));
        // Custom folder icon for the game; cheap after the first time.
        let icons = app.state::<Arc<crate::icon_cache::IconCache>>();
        match crate::games_db::best_icon_bytes(app, &icons, name) {
            Some(bytes) => {
                let _ = std::fs::create_dir_all(&dir);
                crate::folder_icon::ensure_folder_icon(&dir, &bytes);
            }
            None => log::info!("folder_icon: no icon available yet for '{name}' — leaving its folder icon as default"),
        }
    }
    if let Some(folder) = folder_id.as_deref().and_then(|id| settings.folder_by_id(id)) {
        dir = dir.join(&folder.name);
    }
    let output_path = make_video_save_path(&dir, video.container.extension(), "").map_err(|e| e.to_string())?;
    let capture_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let builtin = if video.recording_engine == crate::config::RecordingEngine::Builtin {
        let settings = video.clone();
        match crate::host::async_runtime::spawn_blocking(move || builtin::plan(&settings)).await {
            Ok(Ok(plan)) => Some(plan),
            Ok(Err(reason)) => {
                log::info!("built-in engine can't record this ({reason}), using ffmpeg");
                None
            }
            Err(e) => {
                log::warn!("built-in engine plan failed: {e}");
                None
            }
        }
    } else {
        None
    };
    let mut prepared = Prepared {
        encoder: builtin.as_ref().map_or_else(|| video.encoder.clone(), |plan| plan.encoder.clone()),
        video,
        output_path,
        capture_paused,
        audio_task: None,
        builtin,
        game_pid,
        force_own_audio,
        _start_guard: start_guard,
    };
    if prepared.builtin.is_none() {
        // Fail fast if ffmpeg can't run; otherwise capture starts but never writes, like a silent hang.
        prepared.fall_back_to_ffmpeg(app).await.inspect_err(|e| log::error!("cannot start recording — {e}"))?;
    }
    Ok(prepared)
}

/// Starts the built-in engine for `target` if it was planned: the file when `local_enabled`, and
/// the stream when `live` is given. `None` means record with ffmpeg: it wasn't planned, or it
/// failed to start and `prepared` was switched over.
async fn try_builtin(
    app: &AppHandle,
    prepared: &mut Prepared,
    target: &RecordTarget,
    local_enabled: bool,
    live: Option<&crate::drive::youtube::LiveBroadcast>,
) -> Result<Option<Engine>, String> {
    let Some(plan) = prepared.builtin.take() else { return Ok(None) };
    let factory = builtin::Factory::new(plan, target.clone(), prepared.video.clone(), prepared.planned_audio());
    let path = local_enabled.then(|| prepared.output_path.clone());
    let live = live.map(|l| live_params(app, &prepared.video, l.rtmp_url.clone()));
    let factory_copy = factory.clone();
    let started = crate::host::async_runtime::spawn_blocking(move || {
        builtin::Outputs::start(&factory_copy, path.as_deref(), live.as_ref())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    match started {
        Ok(outputs) => Ok(Some(Engine::Builtin(Box::new((factory, outputs))))),
        Err(e) => {
            log::warn!("built-in engine failed to start ({e}), falling back to ffmpeg");
            prepared.fall_back_to_ffmpeg(app).await?;
            Ok(None)
        }
    }
}

/// How a session records.
enum Engine {
    Ffmpeg {
        audio_specs: Vec<AudioStreamSpec>,
        audio_handles: Vec<RelayedAudioCapture>,
        mailbox: Arc<FrameMailbox>,
        capture_handle: CaptureHandle,
        capture_paused: Arc<std::sync::atomic::AtomicBool>,
    },
    /// Boxed: recorders are large.
    Builtin(Box<(builtin::Factory, builtin::Outputs)>),
}

#[allow(clippy::too_many_arguments)]
fn finish_starting(
    app: &AppHandle,
    target: RecordTarget,
    // Effective settings from `prepare`, including per-game overrides.
    video: crate::config::VideoSettings,
    encoder: EncoderChoice,
    output_path: PathBuf,
    engine: Engine,
    live: Option<crate::drive::youtube::LiveBroadcast>,
    // False for stream-only mode. `output_path` is still reserved (no file created) but never written.
    local_enabled: bool,
) -> RecordingSession {
    let window_hwnd = match &target {
        RecordTarget::Window { hwnd, .. } => Some(*hwnd),
        _ => None,
    };
    let fps = video.fps;
    let alt_tab_privacy = video.replay_buffer.alt_tab_privacy;
    let minimized_behavior = video.minimized_behavior;
    let manual_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let is_live = live.is_some();
    let (live_bid, live_title) = live.as_ref().map(|l| (l.broadcast_id.clone(), l.title.clone())).unzip();
    // Only the live feed is capped; exceeding ingest limits makes a stream stutter. The local file
    // keeps its configured quality.
    let live_params = live.map(|l| live_params(app, &video, l.rtmp_url));
    let session_id = uuid_v4();
    let (control_tx, control_rx) = std::sync::mpsc::channel();
    let initial_local_path = local_enabled.then(|| output_path.clone());
    let is_builtin = matches!(engine, Engine::Builtin(_));
    let (writer_thread, mailbox, capture_handle, audio_handles) = match engine {
        Engine::Ffmpeg { audio_specs, audio_handles, mailbox, capture_handle, capture_paused } => {
            let writer_thread = spawn_writer_thread(
                app.clone(), mailbox.clone(), fps, encoder.clone(), video.bitrate_kbps, video.rate_control, video.quality, audio_specs, video.audio_codec, video.resolution,
                video.container.clone(),
                live_params.clone(), initial_local_path, window_hwnd, alt_tab_privacy, minimized_behavior, capture_paused, manual_paused.clone(),
                control_rx, session_id.clone(),
            );
            (writer_thread, mailbox, Some(capture_handle), audio_handles)
        }
        Engine::Builtin(started) => {
            let (factory, outputs) = *started;
            // Never gets frames: closing it ends the session thread.
            let mailbox = FrameMailbox::new();
            let watch = builtin::Watch { window_hwnd, alt_tab_privacy, minimized_behavior, container: video.container.clone() };
            let writer_thread = builtin::spawn_session(
                app.clone(), factory, outputs, mailbox.clone(), manual_paused.clone(), control_rx, session_id.clone(), watch,
            );
            (writer_thread, mailbox, None, Vec::new())
        }
    };

    let session = RecordingSession {
        id: session_id,
        target: target.clone(),
        output_path: output_path.clone(),
        started_at: chrono::Utc::now().timestamp(),
        fps,
        live: is_live,
        local: local_enabled,
        encoder: encoder.clone(),
        bitrate_kbps: video.bitrate_kbps,
        resolution: video.resolution,
        live_bitrate_kbps: live_params.as_ref().map(|lp| lp.bitrate_kbps),
        live_fps: live_params.as_ref().map(|lp| lp.max_fps),
        live_resolution: live_params.as_ref().map(|lp| lp.resolution),
        current_local_name: local_enabled.then(|| relative_video_name(app, &output_path)).filter(|n| !n.is_empty()),
        current_local_path: local_enabled.then(|| output_path.clone()),
    };

    let manager = app.state::<Arc<RecordingManager>>();
    *manager.active.lock().unwrap() = Some(ActiveRecording {
        session: session.clone(),
        capture_handle,
        mailbox,
        writer_thread: Some(writer_thread),
        audio_handles,
        manual_paused,
        live_broadcast: Arc::new(Mutex::new(live_bid.clone())),
        local_active: Arc::new(std::sync::atomic::AtomicBool::new(local_enabled)),
        live_active: Arc::new(std::sync::atomic::AtomicBool::new(is_live)),
        local_files: Arc::new(Mutex::new(if local_enabled { vec![output_path.clone()] } else { Vec::new() })),
        control_tx,
        area_moved: Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX)),
        target,
        video,
        output_dir: output_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| output_path.clone()),
    });

    // Skipped in stream-only mode, where `output_path` is never written.
    if local_enabled {
        if let RecordTarget::Window { app: app_name, .. } = &session.target {
            let file_name = relative_video_name(app, &session.output_path);
            if !file_name.is_empty() {
                app.state::<Arc<crate::meta::MetaStore>>().set(
                    file_name,
                    crate::meta::VideoMeta {
                        // The window title is the same for every recording of an app; the filename/timestamp fallback
                        // is more useful.
                        title: None,
                        app: Some(app_name.clone()),
                        created: Some(session.started_at),
                        kind: None,
                        stream_info: None,
                        duration_secs: None,
                        youtube_video_id: None,
                        tags: Vec::new(),
                        favorite: false,
                    },
                );
            }
        }
    }

    // When streaming, a virtual live entry tracks the broadcast alongside the local file.
    if let Some(bid) = &live_bid {
        let entry_name = format!("yt_{bid}");
        let mut stats: Vec<String> = Vec::new();
        if let Some(lp) = &live_params {
            if let Some(h) = lp.resolution.height() {
                stats.push(format!("{h}p"));
            }
            stats.push(format!("{} FPS", lp.max_fps));
            stats.push(format!("{} Mbps", lp.bitrate_kbps / 1000));
        }
        let (title_val, app_val) = match &session.target {
            RecordTarget::Window { title, app, .. } => (title.clone(), Some(app.clone())),
            RecordTarget::Monitor => ("Desktop".to_string(), None),
            RecordTarget::Area { .. } => ("Screen Area".to_string(), None),
        };
        app.state::<Arc<crate::meta::MetaStore>>().set(
            entry_name.clone(),
            crate::meta::VideoMeta {
                title: live_title.clone().or(Some(title_val)),
                app: app_val,
                created: Some(session.started_at),
                kind: Some("youtube_live".to_string()),
                stream_info: Some(stats.join(" · ")),
                duration_secs: None,
                // A broadcast id doubles as the video id once live.
                youtube_video_id: Some(bid.clone()),
                tags: Vec::new(),
                favorite: false,
            },
        );
        let _ = app.emit("video-saved", serde_json::json!({ "name": entry_name }));
    }

    // Icon caching only applies to a captured window.
    if let RecordTarget::Window { hwnd, app: app_name, .. } = &session.target {
        let icon_cache = app.state::<Arc<crate::icon_cache::IconCache>>().inner().clone();
        #[cfg(windows)]
        let games = app.state::<Arc<crate::games_db::GamesDb>>().inner().clone();
        let (app_name, hwnd) = (app_name.clone(), *hwnd);
        std::thread::spawn(move || {
            icon_cache.cache_from_hwnd(&app_name, hwnd);
            // A plain window pick has no games-db entry, so register it as a custom game on first record.
            #[cfg(windows)]
            if let Some(exe) = crate::capture::pid_for_hwnd(hwnd).and_then(crate::capture::exe_for_pid) {
                if !games.is_known_exe(&exe) {
                    games.add_custom(&exe, &app_name);
                }
            }
        });
    }

    hud::show(app, &session);
    start_tray_status_loop(app, session.id.clone());

    log::info!(
        "recording started: id={} engine={} encoder={:?} fps={} -> {}",
        session.id, if is_builtin { "built-in" } else { "ffmpeg" }, session.encoder, session.fps, session.output_path.display()
    );
    let _ = app.emit("recording-started", &session);
    notify_recording_toast(app, "Recording started", &session.target);
    crate::sound::play(&app.state::<Arc<ConfigStore>>().get().sound_effects.recording_started);
    session
}

/// Window targets notify as a session of that app; monitor/area captures as plain recording.
fn notify_recording_toast(app: &AppHandle, title: &str, target: &RecordTarget) {
    match target {
        RecordTarget::Window { app: name, .. } => {
            crate::toast::show_for_game(app, "info", crate::toast::ToastCategory::Session, title, name, name);
        }
        _ => {
            crate::toast::show(app, "info", crate::toast::ToastCategory::Recording, title, "Recording the screen");
        }
    }
}

/// Sets the recording tray icon and ticks the elapsed-time row while this session is active.
fn start_tray_status_loop(app: &AppHandle, session_id: String) {
    crate::tray::set_tray_recording(app, true);
    crate::tray::refresh_tray_menu(app);
    let app = app.clone();
    crate::host::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let manager = app.state::<Arc<RecordingManager>>();
            let Some(current) = manager.current_session() else { break };
            if current.id != session_id {
                break;
            }
            crate::tray::refresh_tray_menu(&app);
        }
        crate::tray::set_tray_recording(&app, false);
        crate::tray::refresh_tray_menu(&app);
    });
}

/// Undoes `prepare()` after a failed capture start: audio needs an explicit `.stop()`, and a
/// pre-created broadcast would stay "upcoming" forever.
fn cleanup_failed_start(app: &AppHandle, audio_handles: Vec<RelayedAudioCapture>, live: Option<crate::drive::youtube::LiveBroadcast>) {
    for handle in audio_handles {
        handle.stop();
    }
    if let Some(l) = live {
        end_live_broadcast_detached(app, l.broadcast_id, false);
    }
}

pub async fn start_window_recording(
    app: &AppHandle,
    hwnd: u32,
    title: String,
    app_name: String,
) -> Result<RecordingSession, String> {
    start_window_recording_live(app, hwnd, title, app_name, None, None, true, false).await
}

/// `start_window_recording` with an optional broadcast and folder override. `local_enabled` is false
/// only in stream-only mode; `force_own_audio` is set only for an explicit window pick.
pub async fn start_window_recording_live(
    app: &AppHandle,
    hwnd: u32,
    title: String,
    app_name: String,
    live: Option<crate::drive::youtube::LiveBroadcast>,
    folder_override: Option<String>,
    local_enabled: bool,
    force_own_audio: bool,
) -> Result<RecordingSession, String> {
    // For UWP apps the window's owner isn't the audio process; this resolves the real one.
    let window_pid = crate::capture::audio_pid_for_hwnd(hwnd);
    log::info!("start_window_recording_live: hwnd={hwnd} app_name={app_name:?} resolved_pid={window_pid:?} force_own_audio={force_own_audio}");
    let mut prepared =
        prepare(app, Some(&app_name), window_pid, folder_override.as_deref(), force_own_audio).await?;
    let target = RecordTarget::Window { hwnd, title, app: app_name };
    if let Some(engine) = try_builtin(app, &mut prepared, &target, local_enabled, live.as_ref()).await? {
        return Ok(finish_starting(app, target, prepared.video, prepared.encoder, prepared.output_path, engine, live, local_enabled));
    }
    let Prepared { video, encoder, output_path, capture_paused, audio_task, _start_guard, .. } = prepared;
    let audio_task = audio_task.ok_or("audio didn't start")?;
    let mailbox = FrameMailbox::new();
    let mailbox2 = mailbox.clone();
    let (fps, capture_cursor, exclude_overlay_windows, crop_titlebar) =
        (video.fps, video.capture_cursor, video.exclude_overlay_windows, video.crop_titlebar);
    log::info!("starting window capture: hwnd={hwnd}");
    let video_task = crate::host::async_runtime::spawn_blocking(move || {
        capture_session::start_window_capture(hwnd, fps, capture_cursor, exclude_overlay_windows, crop_titlebar, mailbox2)
    });
    let (audio_result, video_result) = match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        async { tokio::join!(audio_task, video_task) },
    ).await {
        Ok(pair) => pair,
        Err(_) => {
            log::error!("recording start timed out — capture/audio didn't initialize within 15s");
            cleanup_failed_start(app, Vec::new(), live);
            return Err("Recording start timed out — the capture or audio device didn't respond".into());
        }
    };
    let (audio_specs, audio_handles) = audio_result.map_err(|e| e.to_string())?;
    let capture_handle = match video_result.map_err(|e| e.to_string()) {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => { log::error!("capture failed to start: {e}"); cleanup_failed_start(app, audio_handles, live); return Err(e); }
        Err(e) => { log::error!("capture start task failed: {e}"); cleanup_failed_start(app, audio_handles, live); return Err(e); }
    };
    Ok(finish_starting(
        app,
        target,
        video,
        encoder,
        output_path,
        Engine::Ffmpeg { audio_specs, audio_handles, mailbox, capture_handle, capture_paused },
        live,
        local_enabled,
    ))
}

/// Records the primary monitor.
pub async fn start_monitor_recording(app: &AppHandle) -> Result<RecordingSession, String> {
    start_monitor_recording_live(app, None, None, true).await
}

/// `start_monitor_recording` with an optional broadcast and folder override; `local_enabled`
/// false is stream-only mode.
pub async fn start_monitor_recording_live(app: &AppHandle, live: Option<crate::drive::youtube::LiveBroadcast>, folder_override: Option<String>, local_enabled: bool) -> Result<RecordingSession, String> {
    let mut prepared = prepare(app, None, None, folder_override.as_deref(), false).await?;
    if let Some(engine) = try_builtin(app, &mut prepared, &RecordTarget::Monitor, local_enabled, live.as_ref()).await? {
        return Ok(finish_starting(app, RecordTarget::Monitor, prepared.video, prepared.encoder, prepared.output_path, engine, live, local_enabled));
    }
    let Prepared { video, encoder, output_path, capture_paused, audio_task, _start_guard, .. } = prepared;
    let audio_task = audio_task.ok_or("audio didn't start")?;
    let mailbox = FrameMailbox::new();
    let mailbox2 = mailbox.clone();
    let (fps, capture_cursor) = (video.fps, video.capture_cursor);
    let video_task = crate::host::async_runtime::spawn_blocking(move || {
        capture_session::start_monitor_capture(None, fps, capture_cursor, None, None, mailbox2)
    });
    let (audio_result, video_result) = match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        async { tokio::join!(audio_task, video_task) },
    ).await {
        Ok(pair) => pair,
        Err(_) => {
            log::error!("recording start timed out — capture/audio didn't initialize within 15s");
            cleanup_failed_start(app, Vec::new(), live);
            return Err("Recording start timed out — the capture or audio device didn't respond".into());
        }
    };
    let (audio_specs, audio_handles) = audio_result.map_err(|e| e.to_string())?;
    let capture_handle = match video_result.map_err(|e| e.to_string()) {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => { log::error!("capture failed to start: {e}"); cleanup_failed_start(app, audio_handles, live); return Err(e); }
        Err(e) => { log::error!("capture start task failed: {e}"); cleanup_failed_start(app, audio_handles, live); return Err(e); }
    };
    Ok(finish_starting(
        app,
        RecordTarget::Monitor,
        video,
        encoder,
        output_path,
        Engine::Ffmpeg { audio_specs, audio_handles, mailbox, capture_handle, capture_paused },
        live,
        local_enabled,
    ))
}

/// Records a virtual-screen rectangle by capturing its monitor and cropping every frame.
pub async fn start_area_recording(app: &AppHandle, x: i32, y: i32, w: u32, h: u32) -> Result<RecordingSession, String> {
    start_area_recording_live(app, x, y, w, h, None).await
}

/// `start_area_recording` with an optional broadcast (see `start_monitor_recording_live`).
pub async fn start_area_recording_live(app: &AppHandle, x: i32, y: i32, w: u32, h: u32, live: Option<crate::drive::youtube::LiveBroadcast>) -> Result<RecordingSession, String> {
    let mut prepared = prepare(app, None, None, None, false).await?;
    let target = RecordTarget::Area { x, y, w, h };
    if let Some(engine) = try_builtin(app, &mut prepared, &target, true, live.as_ref()).await? {
        return Ok(finish_starting(app, target, prepared.video, prepared.encoder, prepared.output_path, engine, live, true));
    }
    let Prepared { video, encoder, output_path, capture_paused, audio_task, _start_guard, .. } = prepared;
    let audio_task = audio_task.ok_or("audio didn't start")?;
    let mailbox = FrameMailbox::new();
    let mailbox2 = mailbox.clone();
    let (fps, capture_cursor) = (video.fps, video.capture_cursor);
    let moved = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
    let moved2 = moved.clone();
    let video_task = crate::host::async_runtime::spawn_blocking(move || -> Result<CaptureHandle, String> {
        let (mon_index, mon_x, mon_y) = capture_session::monitor_index_and_origin_at(x, y)?;
        let crop = Some(((x - mon_x).max(0) as u32, (y - mon_y).max(0) as u32, w, h));
        capture_session::start_monitor_capture(Some(mon_index), fps, capture_cursor, crop, Some(moved2), mailbox2)
    });
    let (audio_result, video_result) = match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        async { tokio::join!(audio_task, video_task) },
    ).await {
        Ok(pair) => pair,
        Err(_) => {
            log::error!("recording start timed out — capture/audio didn't initialize within 15s");
            cleanup_failed_start(app, Vec::new(), live);
            return Err("Recording start timed out — the capture or audio device didn't respond".into());
        }
    };
    let (audio_specs, audio_handles) = audio_result.map_err(|e| e.to_string())?;
    let capture_handle = match video_result.map_err(|e| e.to_string()) {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => { log::error!("capture failed to start: {e}"); cleanup_failed_start(app, audio_handles, live); return Err(e); }
        Err(e) => { log::error!("capture start task failed: {e}"); cleanup_failed_start(app, audio_handles, live); return Err(e); }
    };
    let session = finish_starting(
        app,
        target,
        video,
        encoder,
        output_path,
        Engine::Ffmpeg { audio_specs, audio_handles, mailbox, capture_handle, capture_paused },
        live,
        true,
    );
    if let Some(active) = app.state::<Arc<RecordingManager>>().active.lock().unwrap().as_mut() {
        active.area_moved = moved;
    }
    Ok(session)
}

/// Moves a running area recording to `x`, `y` (physical screen px), kept on the
/// monitor it started on. Returns where it went, or `None` when no area is recording.
pub fn move_area(app: &AppHandle, x: i32, y: i32) -> Option<(i32, i32)> {
    let manager = app.state::<Arc<RecordingManager>>();
    let mut active = manager.active.lock().unwrap();
    let active = active.as_mut()?;
    let RecordTarget::Area { x: from_x, y: from_y, w, h } = active.target else { return None };
    let (left, top, right, bottom) = monitor_rect_at(from_x, from_y)?;
    let x = x.clamp(left, (right - w as i32).max(left));
    let y = y.clamp(top, (bottom - h as i32).max(top));
    if (x, y) == (from_x, from_y) {
        return Some((x, y));
    }
    let target = RecordTarget::Area { x, y, w, h };
    active.target = target.clone();
    active.session.target = target;
    let offset = ((x - left) as u32, (y - top) as u32);
    active.area_moved.store(capture_session::area_origin(offset.0, offset.1), std::sync::atomic::Ordering::Relaxed);
    let _ = active.control_tx.send(WriterControl::MoveArea { screen: (x, y), offset });
    Some((x, y))
}

/// The bounds of the monitor holding `(x, y)`, physical px.
fn monitor_rect_at(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut info).as_bool().then_some((
            info.rcMonitor.left,
            info.rcMonitor.top,
            info.rcMonitor.right,
            info.rcMonitor.bottom,
        ))
    }
}

/// Tears down capture, writer and audio on a detached thread so Stop returns at once. The handle
/// is kept so a following start can wait for it.
fn teardown_active(app: &AppHandle, active: ActiveRecording) {
    let manager = app.state::<Arc<RecordingManager>>().inner().clone();
    let session_id = active.session.id.clone();
    let handle = std::thread::spawn(move || {
        log::info!("teardown[{session_id}]: stopping capture");
        // `on_closed` doesn't fire on a manual stop; close the mailbox or the writer parks in `pop()`.
        if let Some(handle) = active.capture_handle {
            match handle.stop() {
                Ok(()) => log::info!("teardown[{session_id}]: capture stopped"),
                Err(e) => log::warn!("teardown[{session_id}]: capture.stop() failed: {e:?}"),
            }
        }
        active.mailbox.close();
        log::info!("teardown[{session_id}]: joining writer thread");
        if let Some(t) = active.writer_thread {
            let _ = t.join();
        }
        log::info!("teardown[{session_id}]: writer thread joined, stopping {} audio handle(s)", active.audio_handles.len());
        for handle in active.audio_handles {
            handle.stop();
        }
        log::info!("teardown[{session_id}]: done");
    });
    *manager.pending_teardown.lock().unwrap() = Some(handle);
}

pub fn stop_recording(app: &AppHandle) -> Result<PathBuf, String> {
    let manager = app.state::<Arc<RecordingManager>>();
    let active = manager.active.lock().unwrap().take().ok_or("No recording in progress")?;
    hud::hide(app);
    crate::tray::set_tray_recording(app, false);
    crate::tray::refresh_tray_menu(app);

    let output_path = active.session.output_path.clone();
    // Report "stopped" as soon as the slot is free; `video-saved` comes later from the finish watcher.
    let _ = app.emit("recording-stopped", &active.session);
    notify_recording_toast(app, "Recording stopped", &active.session.target);
    crate::sound::play(&app.state::<Arc<ConfigStore>>().get().sound_effects.recording_stopped);
    if let Some(bid) = active.live_broadcast.lock().unwrap().clone() {
        finalize_live_entry(app, &bid, active.session.started_at);
        end_live_broadcast_detached(app, bid, true);
    }
    teardown_active(app, active);
    Ok(output_path)
}

/// Stamps the session length onto the virtual live entry so it shows a duration without an API call.
fn finalize_live_entry(app: &AppHandle, broadcast_id: &str, started_at: i64) {
    let meta = app.state::<Arc<crate::meta::MetaStore>>();
    let key = format!("yt_{broadcast_id}");
    if let Some(mut m) = meta.get(&key) {
        m.duration_secs = Some((chrono::Utc::now().timestamp() - started_at).max(0) as u64);
        meta.set(key.clone(), m);
    }
    let _ = app.emit("video-saved", serde_json::json!({ "name": key }));
}

/// Best-effort close of the live broadcast; the feed dropping ends it anyway, this is faster.
fn end_live_broadcast_detached(app: &AppHandle, broadcast_id: String, notify_link: bool) {
    let app = app.clone();
    crate::host::async_runtime::spawn(async move {
        let settings = app.state::<Arc<ConfigStore>>().get();
        let cid = settings.effective_google_client_id().to_string();
        let csec = settings.effective_google_client_secret().to_string();
        let drive = app.state::<Arc<crate::drive::DriveClient>>();
        drive.end_live_broadcast(&cid, &csec, &broadcast_id).await;
        if notify_link {
            crate::toast::show(&app, "info", crate::toast::ToastCategory::Stream, "Stream ended",
                &format!("https://youtube.com/watch?v={broadcast_id}"));
        }
    });
}

/// Like `stop_recording` but discards; waits for teardown so the deleted files are complete.
/// Blocking, so call it from `spawn_blocking`.
pub fn cancel_recording(app: &AppHandle) -> Result<(), String> {
    let manager = app.state::<Arc<RecordingManager>>();
    let active = manager.active.lock().unwrap().take().ok_or("No recording in progress")?;
    hud::hide(app);
    crate::tray::set_tray_recording(app, false);
    crate::tray::refresh_tray_menu(app);

    let local_files = active.local_files.lock().unwrap().clone();
    let _ = app.emit("recording-stopped", &active.session);
    notify_recording_toast(app, "Recording discarded", &active.session.target);
    if let Some(bid) = active.live_broadcast.lock().unwrap().clone() {
        finalize_live_entry(app, &bid, active.session.started_at);
        end_live_broadcast_detached(app, bid, false);
    }

    // As in `teardown_active`, close the mailbox explicitly.
    if let Some(handle) = active.capture_handle {
        let _ = handle.stop();
    }
    active.mailbox.close();
    if let Some(t) = active.writer_thread {
        let _ = t.join();
    }
    for handle in active.audio_handles {
        handle.stop();
    }
    // Discard every file the local off/on cycles produced.
    let mut errors = Vec::new();
    for path in &local_files {
        if let Err(e) = std::fs::remove_file(path) {
            errors.push(format!("{}: {e}", path.display()));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Toggles the local file independently of the live feed; on starts a new file, and turning off
/// the only output is a Stop. Returns the new state.
pub async fn toggle_local_recording(app: &AppHandle) -> Result<bool, String> {
    let manager = app.state::<Arc<RecordingManager>>();

    let (local_on, live_on, output_dir, ext, target) = {
        let guard = manager.active.lock().unwrap();
        let active = guard.as_ref().ok_or("No recording in progress")?;
        (
            active.local_active.load(std::sync::atomic::Ordering::Relaxed),
            active.live_active.load(std::sync::atomic::Ordering::Relaxed),
            active.output_dir.clone(),
            active.video.container.extension().to_string(),
            active.target.clone(),
        )
    };

    if local_on {
        if !live_on {
            let app = app.clone();
            let result = crate::host::async_runtime::spawn_blocking(move || stop_recording(&app))
                .await
                .map_err(|e| e.to_string())?;
            result?;
            return Ok(false);
        }
        let mut guard = manager.active.lock().unwrap();
        let active = guard.as_mut().ok_or("No recording in progress")?;
        active.local_active.store(false, std::sync::atomic::Ordering::Relaxed);
        active.session.current_local_name = None;
        active.session.current_local_path = None;
        let _ = active.control_tx.send(WriterControl::DisableLocal);
        drop(guard);
        notify_recording_toast(app, "Recording stopped", &target);
    } else {
        let new_path = make_video_save_path(&output_dir, &ext, "").map_err(|e| e.to_string())?;
        if let RecordTarget::Window { app: app_name, .. } = &target {
            let file_name = relative_video_name(app, &new_path);
            if !file_name.is_empty() {
                app.state::<Arc<crate::meta::MetaStore>>().set(
                    file_name,
                    crate::meta::VideoMeta {
                        title: None, // see the other `prepare()` call site's comment
                        app: Some(app_name.clone()),
                        created: Some(chrono::Utc::now().timestamp()),
                        kind: None,
                        stream_info: None,
                        duration_secs: None,
                        youtube_video_id: None,
                        tags: Vec::new(),
                        favorite: false,
                    },
                );
            }
        }
        let mut guard = manager.active.lock().unwrap();
        let active = guard.as_mut().ok_or("No recording in progress")?;
        active.local_files.lock().unwrap().push(new_path.clone());
        active.local_active.store(true, std::sync::atomic::Ordering::Relaxed);
        active.session.current_local_name = Some(relative_video_name(app, &new_path)).filter(|n| !n.is_empty());
        active.session.current_local_path = Some(new_path.clone());
        let _ = active.control_tx.send(WriterControl::EnableLocal(new_path));
        drop(guard);
        notify_recording_toast(app, "Recording started", &target);
    }
    if let Some(s) = manager.current_session() {
        let _ = app.emit("recording-started", &s);
    }
    Ok(!local_on)
}

/// Toggles the live feed independently of the local file; on starts a new broadcast. Returns the new state.
pub async fn toggle_live_streaming(app: &AppHandle) -> Result<bool, String> {
    let manager = app.state::<Arc<RecordingManager>>();

    let (local_on, live_on, target, video, started_at) = {
        let guard = manager.active.lock().unwrap();
        let active = guard.as_ref().ok_or("No recording in progress")?;
        (
            active.local_active.load(std::sync::atomic::Ordering::Relaxed),
            active.live_active.load(std::sync::atomic::Ordering::Relaxed),
            active.target.clone(),
            active.video.clone(),
            active.session.started_at,
        )
    };

    if live_on {
        if !local_on {
            let app = app.clone();
            let result = crate::host::async_runtime::spawn_blocking(move || stop_recording(&app))
                .await
                .map_err(|e| e.to_string())?;
            result?;
            return Ok(false);
        }
        let bid = {
            let guard = manager.active.lock().unwrap();
            let active = guard.as_ref().ok_or("No recording in progress")?;
            let bid = active.live_broadcast.lock().unwrap().take();
            bid
        };
        if let Some(bid) = bid {
            finalize_live_entry(app, &bid, started_at);
            end_live_broadcast_detached(app, bid, true);
        }
        let mut guard = manager.active.lock().unwrap();
        let active = guard.as_mut().ok_or("No recording in progress")?;
        active.live_active.store(false, std::sync::atomic::Ordering::Relaxed);
        active.session.live_bitrate_kbps = None;
        active.session.live_fps = None;
        active.session.live_resolution = None;
        let _ = active.control_tx.send(WriterControl::DisableLive);
        drop(guard);
    } else {
        let game = match &target {
            RecordTarget::Window { app: app_name, .. } => Some(app_name.clone()),
            _ => None,
        };
        let broadcast = try_start_live_broadcast(app, game.as_deref())
            .await
            .ok_or("Could not start the live broadcast")?;

        let params = live_params(app, &video, broadcast.rtmp_url.clone());

        let entry_name = format!("yt_{}", broadcast.broadcast_id);
        let mut stats: Vec<String> = Vec::new();
        if let Some(h) = params.resolution.height() {
            stats.push(format!("{h}p"));
        }
        stats.push(format!("{} FPS", params.max_fps));
        stats.push(format!("{} Mbps", params.bitrate_kbps / 1000));
        let (title_val, app_val) = match &target {
            RecordTarget::Window { title, app: app_name, .. } => (title.clone(), Some(app_name.clone())),
            RecordTarget::Monitor => ("Desktop".to_string(), None),
            RecordTarget::Area { .. } => ("Screen Area".to_string(), None),
        };
        app.state::<Arc<crate::meta::MetaStore>>().set(
            entry_name.clone(),
            crate::meta::VideoMeta {
                title: Some(broadcast.title.clone()).filter(|t| !t.is_empty()).or(Some(title_val)),
                app: app_val,
                created: Some(chrono::Utc::now().timestamp()),
                kind: Some("youtube_live".to_string()),
                stream_info: Some(stats.join(" · ")),
                duration_secs: None,
                youtube_video_id: Some(broadcast.broadcast_id.clone()),
                tags: Vec::new(),
                favorite: false,
            },
        );
        let _ = app.emit("video-saved", serde_json::json!({ "name": entry_name }));

        let mut guard = manager.active.lock().unwrap();
        let active = guard.as_mut().ok_or("No recording in progress")?;
        *active.live_broadcast.lock().unwrap() = Some(broadcast.broadcast_id.clone());
        active.live_active.store(true, std::sync::atomic::Ordering::Relaxed);
        active.session.live_bitrate_kbps = Some(params.bitrate_kbps);
        active.session.live_fps = Some(params.max_fps);
        active.session.live_resolution = Some(params.resolution);
        let _ = active.control_tx.send(WriterControl::EnableLive(Box::new(params)));
        drop(guard);
    }
    if let Some(s) = manager.current_session() {
        let _ = app.emit("recording-started", &s);
    }
    Ok(!live_on)
}

pub(crate) fn uuid_v4() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let bytes: [u8; 16] = std::array::from_fn(|_| rng.gen());
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    )
}
