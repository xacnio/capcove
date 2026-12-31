//! Replay buffer: continuously encodes into rotating fixed-length segment
//! files, with old segments pruned in the background. "Save replay"
//! concatenates the closed segments in the window with no re-encode.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use chrono::Local;
use serde::Serialize;
use crate::host::{AppHandle, Emitter, Manager};

use crate::config::{ConfigStore, EncoderChoice, RecordingEngine, ReplayBufferStorage, ReplayBufferTarget, VideoContainer};
use crate::recording::capture_session::{self, CaptureHandle, FrameMailbox};
use crate::recording::encoder::AudioStreamSpec;
use crate::recording::{encoder, resolve_encoder, start_configured_audio_sources, RelayedAudioCapture};

const SEGMENT_SECONDS: u32 = 15;
/// Sanity cap on one MP4 box's declared size in `MemRing::push_stream`; a real `mdat` is far smaller.
/// A corrupt size would otherwise make the parser wait forever and grow `parse_buf` without bound.
const MAX_BOX_SIZE: usize = 256 * 1024 * 1024;
/// Extra age margin past buffer_minutes before a segment is cleaned up, covering the 15s segment granularity.
const CLEANUP_MARGIN_SECONDS: u64 = SEGMENT_SECONDS as u64 * 2;
/// How long a `MinimizedBehavior::Pause` stretch lasts before the encoder is torn down.
/// Encoders timestamp input by wall clock, so a running one would leave the pause as an empty span
/// in the segment. Kept short since the time before teardown remains as a gap.
const PAUSE_TEARDOWN_AFTER: Duration = Duration::from_millis(800);

/// Recreates the window capture (same mailbox) to restart a stale WGC session
/// after the window returns from minimize (see `spawn_segment_writer`).
type CaptureRestart = Box<dyn Fn() -> Result<CaptureHandle, String> + Send>;

struct ActiveReplayBuffer {
    engine: BufferEngine,
    segment_dir: PathBuf,
    buffer_minutes: u32,
    storage: ReplayBufferStorage,
    started_at: SystemTime,
    /// Time spent paused, which buffers nothing and so doesn't count as footage.
    paused_ms: Arc<AtomicU64>,
    /// The target this buffer captures, after overrides.
    target: ReplayBufferTarget,
    /// Resolved encoder (never `Auto`) and bitrate/resolution/fps after per-game overrides.
    encoder: EncoderChoice,
    bitrate_kbps: u32,
    resolution: crate::config::RecordingResolution,
    fps: u32,
}

enum BufferEngine {
    Ffmpeg(FfmpegBuffer),
    Builtin(BuiltinBuffer),
}

struct FfmpegBuffer {
    /// Shared so the writer can swap in a fresh capture on restore, while stop
    /// paths still take and stop whatever's current.
    capture: Arc<Mutex<Option<CaptureHandle>>>,
    mailbox: Arc<FrameMailbox>,
    writer_thread: Option<JoinHandle<()>>,
    cleanup_stop: Arc<AtomicBool>,
    cleanup_thread: Option<JoinHandle<()>>,
    audio_handles: Vec<RelayedAudioCapture>,
    /// False while a `Pause` has the encoder torn down; every segment is then closed,
    /// so saving must not drop the newest one as still being written.
    encoder_open: Arc<AtomicBool>,
    /// Memory storage mode only: the in-RAM ring holding the encoded stream.
    mem_ring: Option<Arc<Mutex<MemRing>>>,
}

/// A buffer the built-in engine records; see `builtin::spawn_buffer_session`.
struct BuiltinBuffer {
    recorder: Arc<telecine::Recorder>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    /// The format clips save in, fixed when the buffer started.
    container: VideoContainer,
}

impl BufferEngine {
    /// Stops capture and encoding. Buffered footage on disk stays in the segment directory.
    fn shut_down(self) {
        match self {
            BufferEngine::Ffmpeg(f) => {
                // Close the mailbox (unparks + exits the writer, so it can't restart the
                // capture mid-teardown), then stop whatever it left in the shared cell.
                f.mailbox.close();
                if let Some(t) = f.writer_thread {
                    let _ = t.join();
                }
                if let Some(handle) = f.capture.lock().unwrap().take() {
                    let _ = handle.stop();
                }
                f.cleanup_stop.store(true, Ordering::Relaxed);
                if let Some(t) = f.cleanup_thread {
                    let _ = t.join();
                }
                for handle in f.audio_handles {
                    handle.stop();
                }
            }
            BufferEngine::Builtin(b) => {
                b.stop.store(true, Ordering::Release);
                let _ = b.thread.join();
                super::builtin::stop_buffer(b.recorder);
            }
        }
    }
}

/// In-RAM ring of the encoded fragmented-MP4 stream (memory storage mode).
/// The `ftyp`+`moov` init is kept once; each `moof`+`mdat` fragment (one GOP) is stamped on arrival
/// and evicted once outside the window. A snapshot is init plus in-window fragments, a self-contained fMP4.
pub struct MemRing {
    /// Oldest first; the last is being fed. Each encoder run emits its own `ftyp`+`moov` on a fresh
    /// timeline, so a pause restart (see `PAUSE_TEARDOWN_AFTER`) opens a new generation.
    generations: std::collections::VecDeque<MemGeneration>,
    total_bytes: usize,
    max_age: Duration,
    // Top-level box splitter state; ffmpeg stdout arrives in arbitrary, non-box-aligned chunks.
    parse_buf: Vec<u8>,
    pending_moof: Option<Vec<u8>>,
    init_done: bool,
}

/// Per generation: its init segment plus the in-window fragments.
type MemSnapshot = Vec<(Vec<u8>, Vec<Arc<Vec<u8>>>)>;

/// One encoder run's output.
struct MemGeneration {
    init: Vec<u8>,
    // `Arc` so a save can snapshot fragments by refcount (see `snapshot_refs`) instead of copying bytes.
    fragments: std::collections::VecDeque<(std::time::Instant, Arc<Vec<u8>>)>,
}

impl MemRing {
    fn new(max_age: Duration) -> Self {
        Self {
            generations: std::collections::VecDeque::from([MemGeneration {
                init: Vec::new(),
                fragments: std::collections::VecDeque::new(),
            }]),
            total_bytes: 0,
            max_age,
            parse_buf: Vec::new(),
            pending_moof: None,
            init_done: false,
        }
    }

    /// Opens a generation for the encoder replacing the one just torn down,
    /// dropping any half-parsed box left over from it.
    fn start_generation(&mut self) {
        self.parse_buf.clear();
        self.pending_moof = None;
        self.init_done = false;
        // Torn down before its first fragment: reuse it instead of stacking empties.
        if self.generations.back().is_some_and(|g| g.fragments.is_empty()) {
            self.generations.pop_back();
        }
        self.generations.push_back(MemGeneration {
            init: Vec::new(),
            fragments: std::collections::VecDeque::new(),
        });
    }

    /// Splits raw ffmpeg stdout into MP4 boxes: `ftyp`/`moov` build the init segment, each `moof`+`mdat`
    /// pair becomes one age-stamped fragment. Incomplete trailing boxes stay buffered.
    fn push_stream(&mut self, chunk: &[u8]) {
        self.parse_buf.extend_from_slice(chunk);
        let mut off = 0;
        loop {
            // Parse the header first so the `parse_buf` borrow ends before `self` is mutated.
            let (typ, size) = {
                let buf = &self.parse_buf[off..];
                if buf.len() < 8 {
                    break;
                }
                let mut size = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                let mut hdr = 8usize;
                if size == 1 {
                    if buf.len() < 16 {
                        break;
                    }
                    size = u64::from_be_bytes(buf[8..16].try_into().unwrap()) as usize;
                    hdr = 16;
                }
                // Size 0 never appears in ffmpeg's fragmented output; a size below the header or above
                // `MAX_BOX_SIZE` is corruption, so drop the buffer and resync.
                if size < hdr || size > MAX_BOX_SIZE {
                    self.parse_buf.clear();
                    self.pending_moof = None;
                    return;
                }
                if buf.len() < size {
                    break;
                }
                ([buf[4], buf[5], buf[6], buf[7]], size)
            };
            let box_bytes = self.parse_buf[off..off + size].to_vec();
            off += size;
            let init_done = self.init_done;
            let Some(current) = self.generations.back_mut() else { continue };
            match &typ {
                b"ftyp" | b"moov" => {
                    if !init_done {
                        current.init.extend_from_slice(&box_bytes);
                    }
                    if &typ == b"moov" {
                        self.init_done = true;
                    }
                }
                b"moof" => self.pending_moof = Some(box_bytes),
                b"mdat" => {
                    if let Some(mut frag) = self.pending_moof.take() {
                        frag.extend_from_slice(&box_bytes);
                        self.total_bytes += frag.len();
                        current.fragments.push_back((std::time::Instant::now(), Arc::new(frag)));
                    }
                }
                // styp/sidx/mfra/free etc.: not needed for the ring.
                _ => {}
            }
        }
        if off > 0 {
            self.parse_buf.drain(..off);
        }
        // Oldest first across generations; a fully expired one is dropped whole, except the one being fed.
        while let Some(gen) = self.generations.front_mut() {
            while let Some((t, f)) = gen.fragments.front() {
                if t.elapsed() > self.max_age {
                    self.total_bytes -= f.len();
                    gen.fragments.pop_front();
                } else {
                    break;
                }
            }
            if gen.fragments.is_empty() && self.generations.len() > 1 {
                self.generations.pop_front();
            } else {
                break;
            }
        }
    }

    /// Snapshot of everything within `window`: one self-contained fMP4 (init + fragments) per generation
    /// with footage, in play order. Fragments are `Arc` clones, so the caller holds the lock briefly and
    /// writes to disk after releasing it, without a second copy in RAM or blocking the stdout reader.
    fn snapshot_refs(&self, window: Duration) -> MemSnapshot {
        self.generations
            .iter()
            .filter_map(|gen| {
                let frags: Vec<Arc<Vec<u8>>> = gen.fragments.iter()
                    .filter(|(t, _)| t.elapsed() <= window)
                    .map(|(_, f)| f.clone())
                    .collect();
                // A lone fragment is one GOP with nothing to cut to; one with no init (a trailing flush) can't be read.
                (frags.len() >= 2 && !gen.init.is_empty()).then(|| (gen.init.clone(), frags))
            })
            .collect()
    }

    /// Ages every fragment by a paused stretch's length, so the pause doesn't push footage out of the window.
    fn shift_ages(&mut self, by: Duration) {
        for gen in &mut self.generations {
            for (t, _) in gen.fragments.iter_mut() {
                if let Some(shifted) = t.checked_add(by) {
                    *t = shifted;
                }
            }
        }
    }

    /// Fragments within `window`, so a save can tell enough footage from a buffer that just started.
    fn fragment_count(&self, window: Duration) -> usize {
        self.generations
            .iter()
            .map(|gen| gen.fragments.iter().filter(|(t, _)| t.elapsed() <= window).count())
            .sum()
    }
}

#[derive(Default)]
pub struct ReplayBufferManager {
    active: Mutex<Option<ActiveReplayBuffer>>,
    /// Held from an accepted start until `active` is set. The start awaits a lot before then, so checking
    /// `active` alone lets two concurrent starts both run and leak the first buffer's threads.
    /// Same as `recording::RecordingManager::starting`.
    starting: std::sync::atomic::AtomicBool,
}

/// Releases `ReplayBufferManager::starting` on drop, including an early `?` return.
struct BufferStartGuard(Arc<ReplayBufferManager>);

impl Drop for BufferStartGuard {
    fn drop(&mut self) {
        self.0.starting.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplayBufferStatus {
    pub running: bool,
    pub buffered_seconds: u64,
    /// Cap for `buffered_seconds` (buffer length), so the UI's local tick stops at the same ceiling.
    pub max_seconds: Option<u64>,
    /// Buffer start as a Unix timestamp, so the UI can tick `now - started_at` (capped at `max_seconds`) itself.
    pub started_at: Option<u64>,
    /// Game or app name when the buffer targets a window via game detection.
    pub app: Option<String>,
    /// The buffer's encoder/bitrate/resolution/fps after overrides; `None` when not running.
    pub encoder: Option<EncoderChoice>,
    pub bitrate_kbps: Option<u32>,
    pub resolution: Option<crate::config::RecordingResolution>,
    pub fps: Option<u32>,
}

impl ReplayBufferManager {
    pub fn is_running(&self) -> bool {
        self.active.lock().unwrap().is_some()
    }

    pub fn current_target(&self) -> Option<ReplayBufferTarget> {
        self.active.lock().unwrap().as_ref().map(|a| a.target.clone())
    }

    pub fn status(&self) -> ReplayBufferStatus {
        match self.active.lock().unwrap().as_ref() {
            Some(a) => {
                // Paused stretches buffer nothing, so they don't count toward the clip length.
                let paused = Duration::from_millis(a.paused_ms.load(Ordering::Relaxed));
                let elapsed = a.started_at.elapsed().unwrap_or_default().saturating_sub(paused).as_secs();
                let app = match &a.target {
                    ReplayBufferTarget::SpecificWindow { app, .. } => Some(app.clone()),
                    ReplayBufferTarget::PrimaryMonitor => None,
                };
                let max_seconds = a.buffer_minutes as u64 * 60;
                let started_at = a.started_at.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).ok();
                ReplayBufferStatus {
                    running: true,
                    buffered_seconds: elapsed.min(max_seconds),
                    max_seconds: Some(max_seconds),
                    started_at,
                    app,
                    encoder: Some(a.encoder.clone()),
                    bitrate_kbps: Some(a.bitrate_kbps),
                    resolution: Some(a.resolution),
                    fps: Some(a.fps),
                }
            }
            None => ReplayBufferStatus { running: false, buffered_seconds: 0, max_seconds: None, started_at: None, app: None, encoder: None, bitrate_kbps: None, resolution: None, fps: None },
        }
    }
}

fn segment_dir_for(app: &AppHandle) -> PathBuf {
    app.path().temp_dir().unwrap_or_else(|_| std::env::temp_dir()).join("dev.xacnio.capcove").join("replay_segments")
}

fn spawn_segment_writer(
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
    segment_dir: PathBuf,
    // Buffered window when targeting one; tells a minimized window from unchanging content.
    window_hwnd: Option<u32>,
    // Privacy toggle: write an "Alt-tabbed" card while the window isn't foreground.
    alt_tab_privacy: bool,
    // What to write while the window is minimized (card / black / pause).
    minimized_behavior: crate::config::MinimizedBehavior,
    // Flipped while paused so the audio callbacks drop their bytes in step.
    capture_paused: Arc<AtomicBool>,
    // Cleared while a pause has the encoder torn down; running total of paused time.
    encoder_open: Arc<AtomicBool>,
    paused_ms: Arc<AtomicU64>,
    // Memory storage mode: the ring collecting the encoder's stdout. `None` = disk segments.
    mem_ring: Option<Arc<Mutex<MemRing>>>,
    // Shared capture handle and a way to recreate it on restore; `None` for monitor captures.
    capture: Arc<Mutex<Option<CaptureHandle>>>,
    restart_capture: Option<CaptureRestart>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        use crate::recording::capture_session::PopResult;
        use crate::recording::placeholder;
        let frame_interval = std::time::Duration::from_millis(1000 / fps.max(1) as u64);
        // A `JobFeeder`, not the raw `EncodeJob`: a blocking write would break this loop's real-time
        // pacing and speed up playback (see `JobFeeder`).
        let mut job: Option<encoder::JobFeeder> = None;
        let mut dims: Option<(u32, u32)> = None;
        let mut last_frame: Option<Arc<[u8]>> = None; // most recent real frame
        let mut warned_tiny = false;
        let mut tiny_since: Option<std::time::Instant> = None;
        // Freeze mode: swallows post-restore black frames.
        let mut was_minimized = false;
        let mut restore_grace: Option<std::time::Instant> = None;
        // When the current paused stretch started; `None` while running.
        let mut paused_since: Option<std::time::Instant> = None;
        let mut cards: std::collections::HashMap<&'static str, Arc<[u8]>> = std::collections::HashMap::new();
        loop {
            // Capture only delivers frames on content change, so a timeout
            // means "repeat the last frame"; cards key off the window's real state.
            match mailbox.pop_timeout(frame_interval) {
                PopResult::Closed => break,
                PopResult::Frame(msg) => {
                    // Don't size the first encoder from a launcher-splash frame, but accept a small stable window
                    // after a grace period (see `spawn_writer_thread`). A restart already knows the size.
                    if job.is_none() && dims.is_none()
                        && (msg.width < crate::recording::MIN_CAPTURE_W || msg.height < crate::recording::MIN_CAPTURE_H)
                    {
                        let past_grace = tiny_since.is_some_and(|t| t.elapsed() >= crate::recording::TINY_FRAME_GRACE);
                        let above_hard_floor = msg.width >= crate::recording::HARD_MIN_CAPTURE_W && msg.height >= crate::recording::HARD_MIN_CAPTURE_H;
                        if !(past_grace && above_hard_floor) {
                            tiny_since.get_or_insert_with(std::time::Instant::now);
                            if !warned_tiny {
                                warned_tiny = true;
                                log::warn!("buffer capture frames are {}x{} — waiting for a real-sized frame before starting the encoder", msg.width, msg.height);
                            }
                            continue;
                        }
                        log::info!("buffer capture frames stayed {}x{} after the grace period — starting the encoder at that size", msg.width, msg.height);
                    }
                    // Never spawn while paused: a minimized window can push a stale frame, which would churn
                    // encoders against the teardown below. Clears on the first unpaused tick.
                    if job.is_none() && paused_since.is_none() {
                        // A restart keeps the original size, since segments are joined with `-c copy` at save time.
                        let (w, h) = dims.unwrap_or_else(|| encoder::even_dims(msg.width, msg.height));
                        // New ring generation for the fresh `moov`. Opened here, not at teardown, so the old encoder's
                        // final flush lands in its own generation.
                        if dims.is_some() {
                            if let Some(ring) = &mem_ring {
                                ring.lock().unwrap().start_generation();
                            }
                        }
                        let spawned = match &mem_ring {
                            Some(_) => encoder::spawn_fmp4_stream(&app, w, h, fps, &encoder, bitrate_kbps, rate_control, quality, &audio_specs, &audio_codec, &resolution),
                            None => encoder::spawn_segmented(&app, w, h, fps, &encoder, bitrate_kbps, rate_control, quality, &audio_specs, &audio_codec, &resolution, SEGMENT_SECONDS, &segment_dir),
                        };
                        match spawned {
                            Ok((new_job, rx)) => {
                                spawn_buffer_ffmpeg_watcher(app.clone(), rx, mem_ring.clone());
                                job = Some(encoder::JobFeeder::spawn(new_job, "replay buffer"));
                                encoder_open.store(true, Ordering::Relaxed);
                                // Even size given to ffmpeg via `-s`; see `encoder::fit_frame_to_dims`.
                                dims = Some((w, h));
                                mailbox.set_target((w, h));
                            }
                            Err(e) => {
                                log::error!("failed to start replay buffer encoder: {e}");
                                break;
                            }
                        }
                    }
                    // Freeze mode: hold the frozen picture through the black
                    // frames delivered right after a restore.
                    let in_grace = minimized_behavior == crate::config::MinimizedBehavior::Freeze
                        && (was_minimized || restore_grace.map(|u| std::time::Instant::now() < u).unwrap_or(false));
                    if in_grace && encoder::frame_is_black(&msg) {
                        // swallow it; last_frame stays frozen
                    } else if let Some((dw, dh)) = dims {
                        restore_grace = None;
                        // Scaled/cropped to the encoder's starting size; the window may have been resized
                        // (see `encoder::fit_frame_to_dims`).
                        last_frame = Some(encoder::frame_to_nv12(msg, dw, dh));
                    }
                }
                PopResult::TimedOut => {}
            }

            let occlusion = placeholder::window_occlusion(window_hwnd, alt_tab_privacy);
            let restored = was_minimized && occlusion != placeholder::Occlusion::Minimized;
            if restored && minimized_behavior == crate::config::MinimizedBehavior::Freeze {
                restore_grace = Some(std::time::Instant::now() + std::time::Duration::from_millis(1000));
            }
            // A window restored from exclusive-fullscreen minimize can keep a stale WGC session at about
            // 1 frame/sec, so restart the capture.
            if restored {
                if let Some(restart) = &restart_capture {
                    let old = capture.lock().unwrap().take();
                    if let Some(h) = old {
                        let _ = h.stop();
                    }
                    match restart() {
                        Ok(h) => {
                            *capture.lock().unwrap() = Some(h);
                            log::info!("replay buffer: restarted window capture after restore from minimize");
                        }
                        Err(e) => log::warn!("replay buffer: capture restart after restore failed: {e}"),
                    }
                }
            }
            was_minimized = occlusion == placeholder::Occlusion::Minimized;
            let paused = occlusion == placeholder::Occlusion::Minimized
                && minimized_behavior == crate::config::MinimizedBehavior::Pause;
            capture_paused.store(paused, Ordering::Relaxed);
            if paused {
                // Skip video; the audio callbacks drop their bytes off the same
                // flag, so all tracks stay in lockstep.
                let since = *paused_since.get_or_insert_with(std::time::Instant::now);
                paused_ms.fetch_add(frame_interval.as_millis() as u64, Ordering::Relaxed);
                if job.is_some() && since.elapsed() >= PAUSE_TEARDOWN_AFTER {
                    if let Some(j) = job.take() {
                        log::info!("replay buffer: paused (window minimized) — closing the current segment");
                        // Off-thread: `stop()` waits for ffmpeg to exit. The flag clears only after, so a save
                        // in between still treats the last segment as open.
                        let open = encoder_open.clone();
                        std::thread::spawn(move || {
                            j.stop();
                            open.store(false, Ordering::Relaxed);
                        });
                    }
                }
                continue;
            }
            // Resumed: cleanup prunes by mtime and the ring evicts by arrival time,
            // so cancel the paused span out of both, since it buffered nothing.
            if let Some(since) = paused_since.take() {
                let paused_for = since.elapsed();
                if paused_for >= PAUSE_TEARDOWN_AFTER {
                    match &mem_ring {
                        Some(ring) => ring.lock().unwrap().shift_ages(paused_for),
                        // Off-thread: mtime writes shouldn't stall this loop's pacing.
                        None => {
                            let dir = segment_dir.clone();
                            std::thread::spawn(move || shift_segment_ages(&dir, paused_for));
                        }
                    }
                }
            }
            let card_text = placeholder::card_for(occlusion, minimized_behavior);
            let bytes: Option<Arc<[u8]>> = match (card_text, dims) {
                (Some(text), Some((w, h))) => Some(
                    cards.entry(text).or_insert_with(|| encoder::card_nv12(w, h, text)).clone(),
                ),
                _ => last_frame.clone(),
            };

            if let (Some(j), Some(bytes)) = (job.as_ref(), bytes) {
                if !j.send(bytes) {
                    log::error!("replay buffer encoder feeder exited (write error or ffmpeg quit)");
                    break;
                }
            }
        }
        if let Some(j) = job.take() {
            j.stop();
        }
    })
}

/// Drains the buffer encoder's events: feeds the memory ring in memory mode, and stops the buffer
/// if ffmpeg dies so it isn't left running while encoding nothing.
fn spawn_buffer_ffmpeg_watcher(
    app: AppHandle,
    mut rx: crate::host::async_runtime::Receiver<crate::host::process::CommandEvent>,
    ring: Option<Arc<Mutex<MemRing>>>,
) {
    use crate::host::process::CommandEvent;
    crate::host::async_runtime::spawn(async move {
        let mut exit_code = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                CommandEvent::Stdout(chunk) => {
                    if let Some(r) = &ring {
                        r.lock().unwrap().push_stream(&chunk);
                    }
                }
                CommandEvent::Stderr(bytes) => log::debug!("buffer ffmpeg: {}", String::from_utf8_lossy(&bytes).trim_end()),
                CommandEvent::Terminated(p) => exit_code = p.code,
                _ => {}
            }
        }
        if exit_code != Some(0) {
            let manager = app.state::<Arc<ReplayBufferManager>>();
            if manager.is_running() {
                log::warn!("replay buffer encoder exited with an error (code {exit_code:?}) — stopping the buffer");
                crate::notify_error(&app, "Replay buffer stopped unexpectedly (encoder error)");
                let app2 = app.clone();
                let _ = crate::host::async_runtime::spawn_blocking(move || stop_replay_buffer(&app2)).await;
            }
        }
    });
}

/// Stamps every segment `by` later than it is, so `spawn_cleanup_thread` (which
/// expires by mtime) measures the window in recorded rather than wall-clock time.
fn shift_segment_ages(segment_dir: &std::path::Path, by: Duration) {
    let Ok(entries) = std::fs::read_dir(segment_dir) else { return };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        crate::set_mtime(&entry.path(), modified + by);
    }
}

fn spawn_cleanup_thread(segment_dir: PathBuf, buffer_minutes: u32, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let max_age = Duration::from_secs(buffer_minutes as u64 * 60 + CLEANUP_MARGIN_SECONDS);
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(30));
            let Ok(entries) = std::fs::read_dir(&segment_dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                // Only segments expire; the game name and track titles next to them must stay.
                if !matches!(path.extension().and_then(|x| x.to_str()), Some("ts") | Some("mp4")) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                let Ok(modified) = meta.modified() else { continue };
                if modified.elapsed().unwrap_or_default() > max_age {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    })
}

pub async fn start_replay_buffer(app: &AppHandle) -> Result<(), String> {
    start_replay_buffer_with_target(app, None).await
}

/// Like `start_replay_buffer`, but `override_target` wins over `replay_buffer.target`.
/// Game detection uses it without touching saved settings.
pub async fn start_replay_buffer_with_target(app: &AppHandle, override_target: Option<ReplayBufferTarget>) -> Result<(), String> {
    let manager = app.state::<Arc<ReplayBufferManager>>().inner().clone();
    if manager.is_running() {
        return Ok(()); // already running
    }
    // Reserve the start slot (see `ReplayBufferManager::starting`); released when `BufferStartGuard` drops.
    if manager.starting.compare_exchange(
        false, true, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire,
    ).is_err() {
        return Ok(());
    }
    let _start_guard = BufferStartGuard(manager.clone());
    // A running recording is fine; the buffer has its own capture, encoder and audio.

    let store = app.state::<Arc<ConfigStore>>();
    let settings = store.get();
    let mut video = settings.video.clone();
    let mut rb = video.replay_buffer.clone();
    if let Some(target) = override_target {
        rb.target = target;
    }
    // Game-targeted buffer: apply that game's per-game capture overrides,
    // remembering its buffer-only override (applied last, below).
    let mut per_game_buffer_video = None;
    if let ReplayBufferTarget::SpecificWindow { app: game_app, .. } = &rb.target {
        if let Some(ov) = app.state::<Arc<crate::games_db::GamesDb>>().overrides_for(game_app) {
            log::info!("applying per-game capture overrides for '{game_app}'");
            ov.apply_to(&mut video);
            per_game_buffer_video = Some(ov.replay_buffer_video.clone());
        }
    }
    // Buffer-only overrides win over the recording ones, for the buffer's encode only:
    // first the global buffer override, then this game's own.
    if rb.use_custom_video {
        rb.video_override.apply_to(&mut video);
    }
    if let Some(ov) = per_game_buffer_video {
        ov.apply_to(&mut video);
    }
    let segment_dir = segment_dir_for(app);
    let _ = std::fs::remove_dir_all(&segment_dir);
    std::fs::create_dir_all(&segment_dir).map_err(|e| e.to_string())?;
    // Saved with the segments so saves without live state (pending clip, crash recovery, restart)
    // still use the right game subfolder.
    if let ReplayBufferTarget::SpecificWindow { app: game_app, .. } = &rb.target {
        write_buffer_game_name(&segment_dir, game_app);
    }

    if video.recording_engine == RecordingEngine::Builtin {
        match start_builtin_buffer(app, &video, &rb, &segment_dir).await {
            Ok(active) => {
                *manager.active.lock().unwrap() = Some(active);
                announce_started(app, &rb);
                return Ok(());
            }
            Err(e) => {
                log::error!("built-in engine couldn't start the replay buffer: {e}");
                let _ = telecine::clear_replay_segments(&segment_dir);
                return Err(e);
            }
        }
    }

    let encoder = resolve_encoder(app, &video.encoder).await;

    // Memory mode streams fragmented MP4, which carries every offered codec and audio format.
    let storage = rb.storage;
    let mem_ring = (storage == ReplayBufferStorage::Memory).then(|| {
        Arc::new(Mutex::new(MemRing::new(Duration::from_secs(
            rb.buffer_minutes as u64 * 60 + CLEANUP_MARGIN_SECONDS,
        ))))
    });

    let mailbox = FrameMailbox::new();
    let capture_handle = match &rb.target {
        ReplayBufferTarget::PrimaryMonitor => capture_session::start_monitor_capture(None, video.fps, video.capture_cursor, None, None, mailbox.clone())?,
        ReplayBufferTarget::SpecificWindow { hwnd, .. } => capture_session::start_window_capture(*hwnd, video.fps, video.capture_cursor, video.exclude_overlay_windows, video.crop_titlebar, mailbox.clone())?,
    };
    let capture = Arc::new(Mutex::new(Some(capture_handle)));
    // Window targets can minimize, so give the writer a way to re-capture on
    // restore; monitor targets can't, so `None`.
    let restart_capture: Option<CaptureRestart> = match &rb.target {
        ReplayBufferTarget::SpecificWindow { hwnd, .. } => {
            let (hwnd, fps, cursor, exclude, crop, mb) =
                (*hwnd, video.fps, video.capture_cursor, video.exclude_overlay_windows, video.crop_titlebar, mailbox.clone());
            Some(Box::new(move || capture_session::start_window_capture(hwnd, fps, cursor, exclude, crop, mb.clone())))
        }
        ReplayBufferTarget::PrimaryMonitor => None,
    };
    let window_hwnd = match &rb.target {
        ReplayBufferTarget::SpecificWindow { hwnd, .. } => Some(*hwnd),
        ReplayBufferTarget::PrimaryMonitor => None,
    };

    // Audio tracks, same setup as full recordings, including the smart
    // game-track split. The pause flag keeps them in step with the video.
    let capture_paused = Arc::new(AtomicBool::new(false));
    let encoder_open = Arc::new(AtomicBool::new(false));
    let paused_ms = Arc::new(AtomicU64::new(0));
    let paused_for_audio = capture_paused.clone();
    let audio_config = video.audio.clone();
    let game_pid = window_hwnd.and_then(crate::capture::audio_pid_for_hwnd);
    let (audio_specs, audio_handles) = crate::host::async_runtime::spawn_blocking(move || {
        start_configured_audio_sources(&audio_config, paused_for_audio, game_pid, false)
    })
    .await
    .map_err(|e| e.to_string())?;

    // Saved alongside for when ffmpeg joins the segments, including MPEG-TS ones from older
    // versions, which carry no track titles.
    write_audio_track_titles(&segment_dir, &encoder::audio_track_titles(&audio_specs));

    let writer_thread = spawn_segment_writer(app.clone(), mailbox.clone(), video.fps, encoder.clone(), video.bitrate_kbps, video.rate_control, video.quality, audio_specs, video.audio_codec, video.resolution, segment_dir.clone(), window_hwnd, rb.alt_tab_privacy, video.minimized_behavior, capture_paused, encoder_open.clone(), paused_ms.clone(), mem_ring.clone(), capture.clone(), restart_capture);

    // Disk mode rotates segment files that need age-based cleanup; the
    // memory ring evicts old chunks itself as data arrives.
    let cleanup_stop = Arc::new(AtomicBool::new(false));
    let cleanup_thread = (storage == ReplayBufferStorage::Disk)
        .then(|| spawn_cleanup_thread(segment_dir.clone(), rb.buffer_minutes, cleanup_stop.clone()));

    *manager.active.lock().unwrap() = Some(ActiveReplayBuffer {
        engine: BufferEngine::Ffmpeg(FfmpegBuffer {
            capture,
            mailbox,
            writer_thread: Some(writer_thread),
            cleanup_stop,
            cleanup_thread,
            audio_handles,
            encoder_open,
            mem_ring,
        }),
        segment_dir,
        buffer_minutes: rb.buffer_minutes,
        storage,
        started_at: SystemTime::now(),
        paused_ms,
        target: rb.target.clone(),
        encoder: encoder.clone(),
        bitrate_kbps: video.bitrate_kbps,
        resolution: video.resolution,
        fps: video.fps,
    });
    announce_started(app, &rb);
    Ok(())
}

/// Starts the buffer on the built-in engine, or says why it can't.
async fn start_builtin_buffer(
    app: &AppHandle,
    video: &crate::config::VideoSettings,
    rb: &crate::config::ReplayBufferSettings,
    segment_dir: &std::path::Path,
) -> Result<ActiveReplayBuffer, String> {
    let (target, window_hwnd) = match &rb.target {
        ReplayBufferTarget::SpecificWindow { hwnd, title, app: name } => (
            super::RecordTarget::Window { hwnd: *hwnd, title: title.clone(), app: name.clone() },
            Some(*hwnd),
        ),
        ReplayBufferTarget::PrimaryMonitor => (super::RecordTarget::Monitor, None),
    };
    let seconds = rb.buffer_minutes.max(1) * 60;
    let dir = (rb.storage == ReplayBufferStorage::Disk).then(|| segment_dir.to_path_buf());
    let video_for_start = video.clone();
    let audio = super::plan_audio_sources(&video.audio, window_hwnd.and_then(crate::capture::audio_pid_for_hwnd), false);
    let (recorder, encoder, container) = crate::host::async_runtime::spawn_blocking(move || {
        super::builtin::start_buffer(&video_for_start, &target, seconds, dir.as_deref(), audio)
    })
    .await
    .map_err(|e| e.to_string())??;
    let recorder = Arc::new(recorder);
    let stop = Arc::new(AtomicBool::new(false));
    let paused_ms = Arc::new(AtomicU64::new(0));
    let watch = super::builtin::Watch {
        window_hwnd,
        alt_tab_privacy: rb.alt_tab_privacy,
        minimized_behavior: video.minimized_behavior,
        container: container.clone(),
    };
    let thread = super::builtin::spawn_buffer_session(app.clone(), recorder.clone(), stop.clone(), paused_ms.clone(), watch);
    Ok(ActiveReplayBuffer {
        engine: BufferEngine::Builtin(BuiltinBuffer { recorder, stop, thread, container }),
        segment_dir: segment_dir.to_path_buf(),
        buffer_minutes: rb.buffer_minutes,
        storage: rb.storage,
        started_at: SystemTime::now(),
        paused_ms,
        target: rb.target.clone(),
        encoder,
        bitrate_kbps: video.bitrate_kbps,
        resolution: video.resolution,
        fps: video.fps,
    })
}

fn announce_started(app: &AppHandle, rb: &crate::config::ReplayBufferSettings) {
    log::info!(
        "replay buffer started ({}min window, {} storage)",
        rb.buffer_minutes,
        if rb.storage == ReplayBufferStorage::Memory { "memory" } else { "disk" }
    );
    notify_buffer_toast(app, "Instant Replay started", &rb.target);
    super::hud::set_buffer(app, true);
    #[cfg(windows)]
    crate::tray::set_tray_buffering(app, true);
    crate::sound::play(&app.state::<Arc<ConfigStore>>().get().sound_effects.buffer_started);
}

/// Same shape as `notify_recording_toast` in mod.rs: a game buffer gets its icon and name,
/// a monitor one a plain screen body.
fn notify_buffer_toast(app: &AppHandle, title: &str, target: &ReplayBufferTarget) {
    match target {
        ReplayBufferTarget::SpecificWindow { app: name, .. } => {
            crate::toast::show_for_game(app, "info", crate::toast::ToastCategory::Buffer, title, name, name);
        }
        ReplayBufferTarget::PrimaryMonitor => {
            crate::toast::show(app, "info", crate::toast::ToastCategory::Buffer, title, "Buffering the screen");
        }
    }
}

pub fn stop_replay_buffer(app: &AppHandle) -> Result<(), String> {
    let manager = app.state::<Arc<ReplayBufferManager>>();
    let Some(active) = manager.active.lock().unwrap().take() else { return Ok(()) };
    notify_buffer_toast(app, "Instant Replay stopped", &active.target);
    super::hud::set_buffer(app, false);
    #[cfg(windows)]
    crate::tray::set_tray_buffering(app, false);
    crate::sound::play(&app.state::<Arc<ConfigStore>>().get().sound_effects.buffer_stopped);

    active.engine.shut_down();
    let _ = std::fs::remove_dir_all(&active.segment_dir);
    Ok(())
}

/// Like `stop_replay_buffer`, for Clips mode when the game closes with `confirm_save_on_close` on.
/// Stages the segment directory aside instead of deleting it, so the UI can ask whether to keep it.
/// Disk mode only, like `stage_replay_buffer_crash_recovery`.
pub fn stop_replay_buffer_for_pending_save(app: &AppHandle) {
    let manager = app.state::<Arc<ReplayBufferManager>>();
    let Some(active) = manager.active.lock().unwrap().take() else { return };
    let game = match &active.target {
        ReplayBufferTarget::SpecificWindow { app: name, .. } => Some(name.clone()),
        ReplayBufferTarget::PrimaryMonitor => None,
    };
    // No stop toast here: the save/discard prompt already says so, and teardown can take seconds.
    // Only the fallback paths below show it.
    super::hud::set_buffer(app, false);
    #[cfg(windows)]
    crate::tray::set_tray_buffering(app, false);
    crate::sound::play(&app.state::<Arc<ConfigStore>>().get().sound_effects.buffer_stopped);

    active.engine.shut_down();

    if active.storage == ReplayBufferStorage::Memory {
        let _ = std::fs::remove_dir_all(&active.segment_dir);
        notify_buffer_toast(app, "Instant Replay stopped", &active.target);
        crate::notify(app, "Capcove", "Auto clipping stopped (game closed)");
        return;
    }
    let staging = replay_pending_staging_dir(app);
    let _ = std::fs::remove_dir_all(&staging); // clear any previous, never-resolved prompt
    if let Some(parent) = staging.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // ffmpeg can hold its file handles briefly after the threads join, failing an immediate
    // rename with access denied, so retry for a moment.
    let mut staged = false;
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        if std::fs::rename(&active.segment_dir, &staging).is_ok() {
            staged = true;
            break;
        }
    }
    if !staged {
        log::warn!("pending clip: couldn't stage segments aside after retrying (still locked, or a different filesystem?) — discarding instead");
        let _ = std::fs::remove_dir_all(&active.segment_dir);
        notify_buffer_toast(app, "Instant Replay stopped", &active.target);
        crate::notify(app, "Capcove", "Auto clipping stopped (game closed)");
        return;
    }
    log::info!("pending clip: staged replay buffer segments for a save/discard prompt (game: {game:?})");
    report_pending_clip(app, game);
}

fn replay_pending_staging_dir(app: &AppHandle) -> PathBuf {
    app.path().temp_dir().unwrap_or_else(|_| std::env::temp_dir()).join("dev.xacnio.capcove").join("replay_segments_pending")
}

#[derive(Default)]
pub struct PendingClipState(Mutex<Option<serde_json::Value>>);

impl PendingClipState {
    pub fn take(&self) -> Option<serde_json::Value> {
        self.0.lock().unwrap().take()
    }
}

fn report_pending_clip(app: &AppHandle, game: Option<String>) {
    let payload = serde_json::json!({ "game": game });
    if let Some(state) = app.try_state::<Arc<PendingClipState>>() {
        *state.0.lock().unwrap() = Some(payload.clone());
    }
    let _ = app.emit("replay-buffer-pending-clip", payload);
}

/// Keeps the clip pending after the game closed. Disk mode only, like `recover_replay_buffer_crash`.
pub async fn confirm_pending_clip(app: &AppHandle) -> Result<PathBuf, String> {
    let staging = replay_pending_staging_dir(app);
    if super::builtin::has_segments(&staging) {
        let path = save_builtin_segments(app, &staging).await;
        if let Ok(path) = &path {
            crate::toast::show(app, "info", crate::toast::ToastCategory::Clip, "Clip saved", &file_name_of(path));
            crate::sound::play(&app.state::<Arc<ConfigStore>>().get().sound_effects.clip_saved);
        }
        return path;
    }
    let mut entries = list_segment_files(&staging)?;
    if entries.is_empty() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("Not enough buffered footage to save".into());
    }
    // `EncodeJob::finish` doesn't wait for ffmpeg to finalize, so the newest segment can have a wrong
    // duration and play at the wrong speed once joined. Drop it unless it's the only footage,
    // as `recover_replay_buffer_crash` does.
    if entries.len() > 1 {
        entries.pop();
    }

    let store = app.state::<Arc<ConfigStore>>();
    let settings = store.get();
    let game = read_buffer_game_name(&staging);
    let dir = resolve_clip_dir(app, &settings, game.as_deref());
    let mut container = settings.video.container.clone();
    if settings.video.replay_buffer.use_custom_video {
        if let Some(c) = &settings.video.replay_buffer.video_override.container {
            container = c.clone();
        }
    }
    // MOV can't hold AV1, so fall back to MP4 to avoid an empty output.
    let adjusted = container.compatible_with_av1(segments_are_av1(&entries));
    if adjusted != container {
        log::warn!("MOV can't carry AV1; saving replay clip as {} instead", adjusted.extension());
        container = adjusted;
    }
    let output_path = crate::recording::make_video_save_path(&dir, container.extension(), "Clip_").map_err(|e| e.to_string())?;

    join_staged_segments(app, entries, &staging, container, &output_path).await?;

    let file_name = output_path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    // Keyed like the gallery lists it: with the game folder.
    let name = super::relative_video_name(app, &output_path);
    crate::set_mtime(&output_path, SystemTime::now());
    app.state::<Arc<crate::meta::MetaStore>>().set(name.clone(), crate::meta::VideoMeta {
        created: Some(chrono::Utc::now().timestamp()),
        kind: Some("clip".to_string()),
        stream_info: None,
        app: game,
        ..Default::default()
    });
    let _ = app.emit("video-saved", serde_json::json!({
        "path": output_path.to_string_lossy(),
        "name": name,
    }));
    crate::toast::show(app, "info", crate::toast::ToastCategory::Clip, "Clip saved", file_name);
    crate::sound::play(&settings.sound_effects.clip_saved);
    log::info!("pending clip: saved as {file_name}");
    Ok(output_path)
}

/// Saves a built-in buffer's segments left in `staging` as a clip, then deletes them.
async fn save_builtin_segments(app: &AppHandle, staging: &std::path::Path) -> Result<PathBuf, String> {
    let settings = app.state::<Arc<ConfigStore>>().get();
    let game = read_buffer_game_name(staging);
    let dir = resolve_clip_dir(app, &settings, game.as_deref());
    let mut container = settings.video.container.clone();
    if settings.video.replay_buffer.use_custom_video {
        if let Some(c) = &settings.video.replay_buffer.video_override.container {
            container = c.clone();
        }
    }
    let container = container.compatible_with_av1(super::builtin::segments_are_av1(staging));
    let output_path = crate::recording::make_video_save_path(&dir, container.extension(), "Clip_").map_err(|e| e.to_string())?;
    let (from, to) = (staging.to_path_buf(), output_path.clone());
    let saved = crate::host::async_runtime::spawn_blocking(move || super::builtin::save_segments(&from, &to, &container))
        .await
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(staging);
    saved?;
    let file_name = file_name_of(&output_path);
    let name = super::relative_video_name(app, &output_path);
    crate::set_mtime(&output_path, SystemTime::now());
    app.state::<Arc<crate::meta::MetaStore>>().set(name.clone(), crate::meta::VideoMeta {
        created: Some(chrono::Utc::now().timestamp()),
        kind: Some("clip".to_string()),
        stream_info: None,
        app: game,
        ..Default::default()
    });
    let _ = app.emit("video-saved", serde_json::json!({
        "path": output_path.to_string_lossy(),
        "name": name,
    }));
    log::info!("saved the built-in buffer's leftover segments as {file_name}");
    Ok(output_path)
}

fn file_name_of(path: &std::path::Path) -> String {
    path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string()
}

/// The user chose not to keep the clip that was pending after the game closed.
pub fn discard_pending_clip(app: &AppHandle) -> Result<(), String> {
    let staging = replay_pending_staging_dir(app);
    std::fs::remove_dir_all(&staging).map_err(|e| e.to_string()).or_else(|e| {
        if staging.exists() { Err(e) } else { Ok(()) }
    })
}

/// Joins disk-mode segments into a clip at `output_path`. Fragmented MP4 segments are joined
/// in-process; MPEG-TS ones left by older versions, or segments the join refuses, go through ffmpeg.
/// `dir` holds the segments' audio track titles.
fn join_segment_files(
    app: &AppHandle,
    segments: &[PathBuf],
    dir: &std::path::Path,
    container: &VideoContainer,
    output_path: &std::path::Path,
) -> Result<(), String> {
    let from_ts = segments.iter().any(|p| p.extension().and_then(|x| x.to_str()) == Some("ts"));
    if !from_ts {
        match super::builtin::join_segments(segments, output_path, container) {
            Ok(()) => return Ok(()),
            Err(e) => log::warn!("joining replay segments failed, trying ffmpeg: {e}"),
        }
    }
    let list_path = dir.join("concat_list.txt");
    let list_body = segments
        .iter()
        .map(|p| format!("file '{}'", p.to_string_lossy().replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&list_path, list_body).map_err(|e| e.to_string())?;
    let mut args: Vec<String> = vec![
        "-y".into(), "-f".into(), "concat".into(), "-safe".into(), "0".into(),
        "-i".into(), list_path.to_string_lossy().into_owned(),
        // -map 0 keeps every stream; default selection drops all but one audio track.
        "-map".into(), "0".into(), "-c".into(), "copy".into(),
    ];
    // MPEG-TS carries ADTS AAC, which MP4/MKV need converted.
    if from_ts {
        args.push("-bsf:a".into());
        args.push("aac_adtstoasc".into());
    }
    push_audio_title_metadata(&mut args, &read_audio_track_titles(dir));
    if let Some(flags) = clip_movflags(container, from_ts) {
        args.push("-movflags".into());
        args.push(flags.into());
    }
    args.push(output_path.to_string_lossy().into_owned());
    let sidecar = crate::integrity::ffmpeg_sidecar(app).map_err(|e| e.to_string())?;
    let output = crate::host::async_runtime::block_on(sidecar.args(args).output()).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&list_path);
    let output = output?;
    check_clip_output(output.status.success(), &output.stderr, "concat", output_path)
}

/// `join_segment_files` for segments staged after a crash or a closed game, which it deletes.
async fn join_staged_segments(
    app: &AppHandle,
    segments: Vec<PathBuf>,
    staging: &std::path::Path,
    container: VideoContainer,
    output_path: &std::path::Path,
) -> Result<(), String> {
    let (app2, dir, path) = (app.clone(), staging.to_path_buf(), output_path.to_path_buf());
    let joined = crate::host::async_runtime::spawn_blocking(move || join_segment_files(&app2, &segments, &dir, &container, &path))
        .await
        .map_err(|e| e.to_string());
    let _ = std::fs::remove_dir_all(staging);
    joined?
}

/// Output flags for a clip joined from segments. A fragmented MP4 writes its header before
/// `aac_adtstoasc` yields the AAC config, so clips from MPEG-TS segments are written as plain files.
fn clip_movflags(container: &crate::config::VideoContainer, from_ts: bool) -> Option<&'static str> {
    use crate::config::VideoContainer;
    match container {
        VideoContainer::Mp4Fragmented | VideoContainer::MovFragmented if from_ts => Some("+faststart"),
        other => other.movflags(),
    }
}

const AUDIO_TRACK_TITLES_FILE: &str = "audio_tracks.json";

/// Saves the buffer's audio track titles next to its segments. Best-effort: on failure tracks stay untitled.
fn write_audio_track_titles(segment_dir: &std::path::Path, titles: &[String]) {
    if titles.is_empty() {
        return;
    }
    if let Ok(json) = serde_json::to_vec(titles) {
        let _ = std::fs::write(segment_dir.join(AUDIO_TRACK_TITLES_FILE), json);
    }
}

/// Reads titles written by `write_audio_track_titles`. Missing or corrupt means untitled tracks.
fn read_audio_track_titles(dir: &std::path::Path) -> Vec<String> {
    std::fs::read(dir.join(AUDIO_TRACK_TITLES_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Appends `-metadata:s:a:N title=...` per track to a concat command. As output options they
/// apply whatever the input segments carry.
fn push_audio_title_metadata(args: &mut Vec<String>, titles: &[String]) {
    for (i, title) in titles.iter().enumerate() {
        args.push(format!("-metadata:s:a:{i}"));
        args.push(format!("title={title}"));
    }
}

const GAME_NAME_FILE: &str = "game.txt";

/// Saves the buffer's target game name next to its segments, like `write_audio_track_titles`.
/// Desktop buffers write nothing.
fn write_buffer_game_name(segment_dir: &std::path::Path, game_app: &str) {
    let _ = std::fs::write(segment_dir.join(GAME_NAME_FILE), game_app);
}

/// Reads the name written by `write_buffer_game_name`. Missing means the recordings root.
fn read_buffer_game_name(dir: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(dir.join(GAME_NAME_FILE))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Folder a buffer clip saves into: the recordings root, or the target game's subfolder
/// (with its folder override), like `recording::prepare`. Every save path goes through here.
fn resolve_clip_dir(app: &AppHandle, settings: &crate::config::Settings, game: Option<&str>) -> PathBuf {
    let mut dir = settings.resolved_recordings_dir();
    let Some(name) = game else { return dir };
    dir = dir.join(crate::drive::sanitize_filename(name));
    let icons = app.state::<Arc<crate::icon_cache::IconCache>>();
    if let Some(bytes) = crate::games_db::best_icon_bytes(app, &icons, name) {
        let _ = std::fs::create_dir_all(&dir);
        crate::folder_icon::ensure_folder_icon(&dir, &bytes);
    }
    if let Some(ov) = app.state::<Arc<crate::games_db::GamesDb>>().overrides_for(name) {
        if let Some(folder) = ov.folder_id.as_deref().and_then(|id| settings.folder_by_id(id)) {
            dir = dir.join(&folder.name);
        }
    }
    dir
}

/// Whether disk segments are AV1, from the first one's sample entry. MPEG-TS segments, left by
/// older versions, were never AV1. Works in crash recovery, where no encoder state exists.
fn segments_are_av1(segments: &[PathBuf]) -> bool {
    segments.first().is_some_and(|p| p.extension().and_then(|x| x.to_str()) == Some("mp4") && super::builtin::file_is_av1(p))
}

/// Verdict on a save's ffmpeg run. `-y` creates the output up front, so a failed or empty run
/// leaves a 0-byte file the gallery would list. Delete it either way.
fn check_clip_output(success: bool, stderr: &[u8], step: &str, output_path: &std::path::Path) -> Result<(), String> {
    let empty = std::fs::metadata(output_path).map(|m| m.len() == 0).unwrap_or(true);
    if success && !empty {
        return Ok(());
    }
    let _ = std::fs::remove_file(output_path);
    if !success {
        return Err(format!("ffmpeg {step} failed: {}", String::from_utf8_lossy(stderr)));
    }
    log::error!("ffmpeg {step} reported success but wrote an empty clip");
    Err("Saving the clip produced an empty file".into())
}

/// Disk-mode segment files on disk, oldest first. Includes the newest, still-open one; the caller drops it.
fn list_segment_files(segment_dir: &std::path::Path) -> Result<Vec<PathBuf>, String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(segment_dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        // Segments are fragmented MP4; older versions wrote MPEG-TS for H.264/HEVC,
        // which crash recovery and pending clips still read.
        .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("ts") | Some("mp4")))
        .collect();
    entries.sort();
    Ok(entries)
}

/// Writes the buffered window, or its newest `seconds`, out as a clip. Disk mode
/// concatenates the closed segment files (the still-open newest one is excluded).
/// Memory mode remuxes the in-RAM fMP4 ring from a temp file. Neither re-encodes.
pub fn save_replay(app: &AppHandle, seconds: Option<u32>) -> Result<PathBuf, String> {
    let manager = app.state::<Arc<ReplayBufferManager>>();
    let buffered = manager.status().buffered_seconds;
    let (segment_dir, buffer_minutes, is_av1, engine) = {
        let guard = manager.active.lock().unwrap();
        let active = guard.as_ref().ok_or("Replay buffer is not running")?;
        // Both storage modes carry AV1, so this keys only off the encoder.
        let is_av1 = active.encoder.is_av1();
        let engine = match &active.engine {
            BufferEngine::Ffmpeg(f) => SaveFrom::Ffmpeg(f.mem_ring.clone(), f.encoder_open.clone()),
            BufferEngine::Builtin(b) => SaveFrom::Builtin(b.recorder.clone(), b.container.clone()),
        };
        (active.segment_dir.clone(), active.buffer_minutes, is_av1, engine)
    };
    let window_secs = seconds.map_or(buffer_minutes.max(1) * 60, |s| s.clamp(1, buffer_minutes.max(1) * 60));
    // Share of what is buffered the clip takes, for the progress estimate.
    let share = (window_secs as f64 / buffered.max(1) as f64).min(1.0);

    let store = app.state::<Arc<ConfigStore>>();
    let settings = store.get();
    // Per-game container override, when the buffer targets a known game.
    let mut container = settings.video.container.clone();
    let mut per_game_buffer_container = None;
    let game = match manager.current_target() {
        Some(ReplayBufferTarget::SpecificWindow { app: game_app, .. }) => Some(game_app),
        _ => None,
    };
    if let Some(game_app) = &game {
        if let Some(ov) = app.state::<Arc<crate::games_db::GamesDb>>().overrides_for(game_app) {
            if let Some(c) = &ov.container {
                container = c.clone();
            }
            per_game_buffer_container = ov.replay_buffer_video.container;
        }
    }
    let dir = resolve_clip_dir(app, &settings, game.as_deref());
    let progress = crate::toast::Progress::start(
        app, crate::toast::ToastCategory::Clip, "Saving clip…", game.as_deref().unwrap_or_default(), game.as_deref(),
    );
    let (mem_ring, encoder_open) = match engine {
        SaveFrom::Ffmpeg(mem_ring, encoder_open) => (mem_ring, encoder_open),
        SaveFrom::Builtin(recorder, container) => {
            let output_path = crate::recording::make_video_save_path(&dir, container.extension(), "Clip_").map_err(|e| e.to_string())?;
            // MP4 and MOV are written once fragmented, then again with the index in front.
            let passes = if matches!(container, VideoContainer::Mp4 | VideoContainer::Mov) { 2 } else { 1 };
            let written = [output_path.clone(), remux_temp(&output_path)];
            let expected = (recorder.replay_bytes() as f64 * share) as u64 * passes;
            with_progress(&progress, &written, expected, || super::builtin::save_buffer(&recorder, &output_path, window_secs))?;
            drop(recorder);
            announce_clip(app, &settings, &output_path, game, progress);
            return Ok(output_path);
        }
    };
    // Buffer-specific overrides win last, same order as at buffer start:
    // global buffer override, then (most specific) this game's own.
    if settings.video.replay_buffer.use_custom_video {
        if let Some(c) = &settings.video.replay_buffer.video_override.container {
            container = c.clone();
        }
    }
    if let Some(c) = per_game_buffer_container {
        container = c;
    }
    // MOV can't hold AV1, so fall back to MP4 to avoid an empty output.
    let adjusted = container.compatible_with_av1(is_av1);
    if adjusted != container {
        log::warn!("MOV can't carry AV1; saving replay clip as {} instead", adjusted.extension());
        container = adjusted;
    }
    let output_path = crate::recording::make_video_save_path(&dir, container.extension(), "Clip_").map_err(|e| e.to_string())?;

    if let Some(ring) = mem_ring {
        // Memory mode
        let sidecar = crate::integrity::ffmpeg_sidecar(app).map_err(|e| e.to_string())?;
        let window = Duration::from_secs(window_secs as u64);
        // Cheap clone (see `snapshot_refs`); the lock isn't held for the disk write.
        let groups = {
            let r = ring.lock().unwrap();
            // Each fragment is one ~2s GOP; need a couple before there's anything worth saving.
            if r.fragment_count(window) < 2 {
                return Err("Not enough buffered footage yet".into());
            }
            r.snapshot_refs(window)
        };
        if groups.is_empty() {
            return Err("Not enough buffered footage yet".into());
        }
        let buffered: u64 = groups.iter().map(|(init, frags)| init.len() as u64 + frags.iter().map(|f| f.len() as u64).sum::<u64>()).sum();
        let mut written: Vec<PathBuf> = (0..groups.len()).map(|i| segment_dir.join(format!("mem_buffer_{i}.mp4"))).collect();
        written.push(output_path.clone());
        let watch = Watch::start(&progress, written, buffered * 2);
        std::fs::create_dir_all(&segment_dir).map_err(|e| e.to_string())?;
        // Already a valid fragmented MP4, so ffmpeg reads it directly with no bitstream filter;
        // fragment start times are normalized to 0.
        //
        // Written straight from the shared fragment buffers to avoid a second copy of the window in RAM.
        //
        // One file per generation (a pause restarts the encoder), joined with the concat demuxer like disk segments.
        let mut temp_files: Vec<PathBuf> = Vec::new();
        for (i, (init, frags)) in groups.iter().enumerate() {
            use std::io::Write;
            let path = segment_dir.join(format!("mem_buffer_{i}.mp4"));
            let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            file.write_all(init).map_err(|e| e.to_string())?;
            for frag in frags {
                file.write_all(frag).map_err(|e| e.to_string())?;
            }
            temp_files.push(path);
        }
        drop(groups);

        let list_path = segment_dir.join("mem_concat_list.txt");
        let mut mem_args: Vec<String> = vec!["-y".into()];
        if temp_files.len() == 1 {
            mem_args.extend(["-i".into(), temp_files[0].to_string_lossy().into_owned()]);
        } else {
            let list_body = temp_files
                .iter()
                .map(|p| format!("file '{}'", p.to_string_lossy().replace('\'', "'\\''")))
                .collect::<Vec<_>>()
                .join("\n");
            std::fs::write(&list_path, list_body).map_err(|e| e.to_string())?;
            mem_args.extend([
                "-f".into(), "concat".into(), "-safe".into(), "0".into(),
                "-i".into(), list_path.to_string_lossy().into_owned(),
            ]);
        }
        mem_args.extend([
            // -map 0 keeps every stream; default selection drops all but one audio track.
            "-map".into(), "0".into(), "-c".into(), "copy".into(),
        ]);
        push_audio_title_metadata(&mut mem_args, &read_audio_track_titles(&segment_dir));
        if let Some(flags) = container.movflags() {
            mem_args.push("-movflags".into());
            mem_args.push(flags.into());
        }
        mem_args.push(output_path.to_string_lossy().into_owned());
        let output = crate::host::async_runtime::block_on(sidecar.args(mem_args).output())
            .map_err(|e| e.to_string())?;
        for path in &temp_files {
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_file(&list_path);
        drop(watch);
        check_clip_output(output.status.success(), &output.stderr, "remux", &output_path)?;
    } else {
        // Disk mode
        let mut entries = list_segment_files(&segment_dir)?;

        // With an encoder running the newest segment is open (dropped below), so one extra is needed.
        // Paused, all are closed, and waiting for a rotation would stall the save.
        let mut is_open = encoder_open.load(Ordering::Relaxed);
        if entries.len() < if is_open { 2 } else { 1 } {
            // Not enough closed segments yet, normal right after start. Wait for the next rotation and retry
            // while the toast shows the save is under way.
            let deadline = std::time::Instant::now() + Duration::from_secs(SEGMENT_SECONDS as u64 * 4);
            loop {
                std::thread::sleep(Duration::from_secs(1));
                entries = list_segment_files(&segment_dir)?;
                is_open = encoder_open.load(Ordering::Relaxed);
                if entries.len() >= if is_open { 2 } else { 1 } {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return Err("Not enough buffered footage yet".into());
                }
            }
        }
        // Drop the newest segment; ffmpeg still has it open.
        if is_open {
            entries.pop();
        }

        let max_segments = (window_secs as u64 / SEGMENT_SECONDS as u64).max(1) as usize;
        let skip = entries.len().saturating_sub(max_segments);
        let chosen: Vec<PathBuf> = entries[skip..].to_vec();
        if chosen.is_empty() {
            return Err("Not enough buffered footage yet".into());
        }

        let expected = chosen.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum::<u64>();
        let passes = if matches!(container, VideoContainer::Mp4 | VideoContainer::Mov) { 2 } else { 1 };
        let written = [output_path.clone(), remux_temp(&output_path)];
        with_progress(&progress, &written, expected * passes, || {
            join_segment_files(app, &chosen, &segment_dir, &container, &output_path)
        })?;
    }

    announce_clip(app, &settings, &output_path, game, progress);
    Ok(output_path)
}

/// Where the clip writer puts its second pass, next to the clip.
fn remux_temp(path: &std::path::Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".remux");
    path.with_file_name(name)
}

/// Runs `work` while the toast follows the bytes written to `files`.
fn with_progress<T>(progress: &crate::toast::Progress, files: &[PathBuf], expected: u64, work: impl FnOnce() -> T) -> T {
    let _watch = Watch::start(progress, files.to_vec(), expected);
    work()
}

/// Moves a progress toast by the size of files being written, until dropped.
struct Watch(Arc<AtomicBool>);

impl Watch {
    fn start(progress: &crate::toast::Progress, files: Vec<PathBuf>, expected: u64) -> Watch {
        let done = Arc::new(AtomicBool::new(false));
        let (stop, set) = (done.clone(), progress.setter());
        if expected > 0 {
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let written: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
                    // The last step, closing the file, is not in the bytes.
                    set((written as f32 / expected as f32).min(0.97));
                    std::thread::sleep(Duration::from_millis(80));
                }
            });
        }
        Watch(done)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Where a save reads the buffer from.
enum SaveFrom {
    Ffmpeg(Option<Arc<Mutex<MemRing>>>, Arc<AtomicBool>),
    Builtin(Arc<telecine::Recorder>, VideoContainer),
}

/// Reports a saved clip: the gallery event, toast, sound, and its metadata.
fn announce_clip(
    app: &AppHandle, settings: &crate::config::Settings, output_path: &std::path::Path, game: Option<String>,
    progress: crate::toast::Progress,
) {
    let file_name = output_path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    // Keyed like the gallery lists it: with the game folder.
    let name = super::relative_video_name(app, output_path);
    // Same event as regular recordings; the gallery reloads on it.
    let _ = app.emit("video-saved", serde_json::json!({
        "path": output_path.to_string_lossy(),
        "name": name,
    }));
    progress.finish("info", "Clip saved", game.as_deref().unwrap_or(file_name));
    crate::sound::play(&settings.sound_effects.clip_saved);

    // Stamp mtime to now: concat -c copy can keep the first segment's mtime, and the gallery sorts by it.
    crate::set_mtime(output_path, SystemTime::now());

    // Every replay save is a clip, which drives the Videos/Clips filter. Game buffers stamp the game's
    // app, not the window title (see `recording::prepare`).
    let video_meta = crate::meta::VideoMeta {
        created: Some(chrono::Utc::now().timestamp()),
        kind: Some("clip".to_string()),
        stream_info: None,
        app: game,
        ..Default::default()
    };
    app.state::<Arc<crate::meta::MetaStore>>().set(name, video_meta);

    let local_now = Local::now();
    log::info!("replay saved at {local_now}");
}

// Disk-mode crash recovery: stage leftover segments so the user can recover or discard them.
// Memory mode has nothing to recover.

fn replay_crash_staging_dir(app: &AppHandle) -> PathBuf {
    app.path().temp_dir().unwrap_or_else(|_| std::env::temp_dir()).join("dev.xacnio.capcove").join("replay_segments_crash")
}

#[derive(Default)]
pub struct ReplayCrashRecoveryState(Mutex<Option<serde_json::Value>>);

impl ReplayCrashRecoveryState {
    pub fn take(&self) -> Option<serde_json::Value> {
        self.0.lock().unwrap().take()
    }
}

fn report_replay_crash_recovery(app: &AppHandle, segment_count: usize) {
    let payload = serde_json::json!({ "segment_count": segment_count });
    if let Some(state) = app.try_state::<Arc<ReplayCrashRecoveryState>>() {
        *state.0.lock().unwrap() = Some(payload.clone());
    }
    let _ = app.emit("replay-crash-recovery", payload);
}

/// Checked once at startup, before auto-start wipes the segment directory.
/// A directory still present means the app crashed while the buffer was
/// active; moves the leftovers to staging and reports how many are waiting.
pub fn stage_replay_buffer_crash_recovery(app: &AppHandle) {
    let segment_dir = segment_dir_for(app);
    let Ok(entries) = list_segment_files(&segment_dir) else { return };
    // The built-in engine's segments lose at most their last fragment in a crash, so all count.
    let builtin = super::builtin::has_segments(&segment_dir);
    if entries.len() < if builtin { 1 } else { 2 } {
        let _ = std::fs::remove_dir_all(&segment_dir);
        return;
    }
    let staging = replay_crash_staging_dir(app);
    let _ = std::fs::remove_dir_all(&staging); // clear out any previous, never-resolved staging
    if let Some(parent) = staging.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(&segment_dir, &staging).is_err() {
        log::warn!("crash recovery: could not stage leftover replay segments (different filesystem?) — leaving them in place");
        return;
    }
    // The newest is excluded; see `recover_replay_buffer_crash`.
    log::info!("crash recovery: staged {} leftover replay segment(s) for recovery", entries.len());
    report_replay_crash_recovery(app, if builtin { entries.len() } else { entries.len() - 1 });
}

/// Joins the staged segments into a clip like `save_replay`'s disk branch, dropping the last
/// segment, which was likely still being written at the crash.
pub async fn recover_replay_buffer_crash(app: &AppHandle) -> Result<PathBuf, String> {
    let staging = replay_crash_staging_dir(app);
    if super::builtin::has_segments(&staging) {
        return save_builtin_segments(app, &staging).await;
    }
    let mut entries = list_segment_files(&staging)?;
    if entries.len() < 2 {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("Not enough buffered footage to recover".into());
    }
    entries.pop();

    let store = app.state::<Arc<ConfigStore>>();
    let settings = store.get();
    let game = read_buffer_game_name(&staging);
    let dir = resolve_clip_dir(app, &settings, game.as_deref());
    let mut container = settings.video.container.clone();
    if settings.video.replay_buffer.use_custom_video {
        if let Some(c) = &settings.video.replay_buffer.video_override.container {
            container = c.clone();
        }
    }
    // MOV can't hold AV1, so fall back to MP4 to avoid an empty output.
    let adjusted = container.compatible_with_av1(segments_are_av1(&entries));
    if adjusted != container {
        log::warn!("MOV can't carry AV1; saving replay clip as {} instead", adjusted.extension());
        container = adjusted;
    }
    let output_path = crate::recording::make_video_save_path(&dir, container.extension(), "Clip_").map_err(|e| e.to_string())?;

    join_staged_segments(app, entries, &staging, container, &output_path).await?;

    let file_name = output_path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    // Keyed like the gallery lists it: with the game folder.
    let name = super::relative_video_name(app, &output_path);
    crate::set_mtime(&output_path, SystemTime::now());
    app.state::<Arc<crate::meta::MetaStore>>().set(name.clone(), crate::meta::VideoMeta {
        created: Some(chrono::Utc::now().timestamp()),
        kind: Some("clip".to_string()),
        stream_info: None,
        app: game,
        ..Default::default()
    });
    let _ = app.emit("video-saved", serde_json::json!({
        "path": output_path.to_string_lossy(),
        "name": name,
    }));
    log::info!("crash recovery: recovered replay buffer footage as {file_name}");
    Ok(output_path)
}

/// The user chose not to keep the leftover buffered footage.
pub fn discard_replay_buffer_crash(app: &AppHandle) -> Result<(), String> {
    let staging = replay_crash_staging_dir(app);
    std::fs::remove_dir_all(&staging).map_err(|e| e.to_string()).or_else(|e| {
        if staging.exists() { Err(e) } else { Ok(()) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A top-level MP4 box: 4-byte big-endian size, 4-byte type, payload.
    fn mp4_box(typ: &[u8; 4], payload_len: usize) -> Vec<u8> {
        let mut b = ((8 + payload_len) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(typ);
        b.extend(std::iter::repeat(0u8).take(payload_len));
        b
    }

    /// One encoder run's stdout: the init segment followed by `fragments`
    /// keyframe fragments.
    fn generation_bytes(fragments: usize) -> Vec<u8> {
        let mut out = mp4_box(b"ftyp", 8);
        out.extend(mp4_box(b"moov", 32));
        for _ in 0..fragments {
            out.extend(mp4_box(b"moof", 16));
            out.extend(mp4_box(b"mdat", 64));
        }
        out
    }

    #[test]
    fn ring_keeps_each_encoder_run_separate() {
        let mut ring = MemRing::new(Duration::from_secs(60));
        ring.push_stream(&generation_bytes(3));
        ring.start_generation();
        ring.push_stream(&generation_bytes(2));

        assert_eq!(ring.fragment_count(Duration::from_secs(60)), 5);
        let snap = ring.snapshot_refs(Duration::from_secs(60));
        assert_eq!(snap.len(), 2, "each run must be saved as its own concat input");
        assert_eq!(snap[0].1.len(), 3);
        assert_eq!(snap[1].1.len(), 2);
        assert!(!snap[0].0.is_empty() && !snap[1].0.is_empty(), "each run needs its own init");
    }

    #[test]
    fn ring_drops_a_run_whose_footage_all_expired() {
        let mut ring = MemRing::new(Duration::from_millis(30));
        ring.push_stream(&generation_bytes(3));
        ring.start_generation();
        std::thread::sleep(Duration::from_millis(60));
        // Eviction runs as new bytes arrive.
        ring.push_stream(&generation_bytes(2));

        assert_eq!(ring.fragment_count(Duration::from_secs(60)), 2);
        let snap = ring.snapshot_refs(Duration::from_secs(60));
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].1.len(), 2);
    }

    #[test]
    fn shifting_ages_keeps_footage_buffered_across_a_pause() {
        let mut ring = MemRing::new(Duration::from_secs(60));
        ring.push_stream(&generation_bytes(3));
        // Paused far longer than the window; without the shift this would evict.
        ring.shift_ages(Duration::from_secs(600));
        ring.start_generation();
        ring.push_stream(&generation_bytes(2));

        assert_eq!(ring.fragment_count(Duration::from_secs(60)), 5);
    }

    #[test]
    fn ring_skips_a_run_with_no_init_segment() {
        let mut ring = MemRing::new(Duration::from_secs(60));
        ring.push_stream(&generation_bytes(3));
        ring.start_generation();
        // Trailing flush from the previous encoder: fragments with no init.
        ring.push_stream(&mp4_box(b"moof", 16));
        ring.push_stream(&mp4_box(b"mdat", 64));
        ring.push_stream(&mp4_box(b"moof", 16));
        ring.push_stream(&mp4_box(b"mdat", 64));

        let snap = ring.snapshot_refs(Duration::from_secs(60));
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].1.len(), 3);
    }

    /// Joins the disk-mode segments in each folder of `CAPCOVE_TEST_SEGMENTS` into
    /// `joined.mp4` and `joined.mkv` there, and prints their lengths.
    #[test]
    #[ignore = "needs CAPCOVE_TEST_SEGMENTS with folders of segment files"]
    fn joins_disk_segments() {
        let root = PathBuf::from(std::env::var("CAPCOVE_TEST_SEGMENTS").unwrap());
        let app = AppHandle::new(crate::host::Paths {
            config: root.join("config"),
            cache: root.join("cache"),
            log: root.join("log"),
            resources: root.clone(),
            isolated: true,
        });
        for dir in std::fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            let segments: Vec<_> = list_segment_files(&dir).unwrap().into_iter().filter(|p| !p.ends_with("joined.mp4")).collect();
            if segments.is_empty() {
                continue;
            }
            for container in [VideoContainer::Mp4, VideoContainer::Mkv] {
                let out = dir.join(format!("joined.{}", container.extension()));
                let _ = std::fs::remove_file(&out);
                join_segment_files(&app, &segments, &dir, &container, &out).unwrap();
                let info = telecine::media::probe(&out).unwrap();
                let names: Vec<_> = info.audio.iter().map(|a| a.name.clone().unwrap_or_default()).collect();
                eprintln!("{}: av1 {} {:.3}s, audio {names:?}", out.display(), segments_are_av1(&segments), info.duration.as_secs_f64());
            }
        }
    }
}
