use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Shortcut system
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutCapture {
    /// Opens the window picker; the picked window starts recording.
    #[default]
    RecordWindow,
    /// Opens the area picker; the selected rectangle starts recording.
    RecordArea,
    /// Records the primary monitor immediately, without a picker.
    RecordMonitor,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    /// Saves the last `replay_buffer.buffer_minutes` of the replay buffer. Ignores `capture`.
    SaveReplay,
    /// Opens the shortcut wheel. Ignores `capture`.
    OpenWheel,
}

// ---------------------------------------------------------------------------
// Video recording settings
// ---------------------------------------------------------------------------

/// Recording encoder. `Auto` resolves at recording start (NVENC > AMF > software).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum EncoderChoice {
    #[default]
    Auto,
    NvencH264,
    NvencHevc,
    NvencAv1,
    AmfH264,
    AmfHevc,
    AmfAv1,
    QsvH264,
    QsvHevc,
    QsvAv1,
    X264Software,
    X265Software,
    SvtAv1,
    AomAv1,
}

impl EncoderChoice {
    /// Whether this encoder makes AV1, which MOV can't carry.
    pub fn is_av1(&self) -> bool {
        matches!(self, Self::NvencAv1 | Self::AmfAv1 | Self::QsvAv1 | Self::SvtAv1 | Self::AomAv1)
    }
}

/// Rate control for local recording and replay-buffer encodes. The live stream always uses strict CBR.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RateControl {
    /// Full bitrate on every frame.
    #[default]
    Cbr,
    /// Bitrate as an average/cap; usually smaller files, less predictable size.
    Vbr,
    /// Constant QP/CRF driven by `VideoSettings::quality`, no bitrate target. Size is unpredictable.
    Cqp,
    /// Quality-driven within a bitrate cap (NVENC target-quality VBR; approximated on other vendors).
    VbrCq,
    /// Lossless; very large files. `quality` is ignored.
    Lossless,
}

/// Output resolution cap. P* options downscale to that height, never upscale.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecordingResolution {
    #[default]
    Native,
    P2160,
    P1440,
    P1080,
    P720,
    P480,
}

impl RecordingResolution {
    /// Target height, or None for native.
    pub fn height(&self) -> Option<u32> {
        match self {
            Self::Native => None,
            Self::P2160 => Some(2160),
            Self::P1440 => Some(1440),
            Self::P1080 => Some(1080),
            Self::P720 => Some(720),
            Self::P480 => Some(480),
        }
    }
}

/// Audio codec for recorded tracks. FLAC is lossless and larger.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    #[default]
    Aac,
    Opus,
    Mp3,
    Flac,
}

impl AudioCodec {
    /// (ffmpeg encoder name, bitrate arg or None for lossless).
    pub fn ffmpeg_args(&self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Aac => ("aac", Some("192k")),
            Self::Opus => ("libopus", Some("160k")),
            Self::Mp3 => ("libmp3lame", Some("192k")),
            Self::Flac => ("flac", None),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VideoContainer {
    Mp4,
    Mkv,
    Mov,
    /// Fragmented `.mp4`: a crash leaves it playable up to the last complete chunk, like MKV.
    #[default]
    Mp4Fragmented,
    /// Fragmented `.mov`.
    MovFragmented,
}

impl VideoContainer {
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Mp4 | Self::Mp4Fragmented => "mp4",
            Self::Mkv => "mkv",
            Self::Mov | Self::MovFragmented => "mov",
        }
    }

    /// ffmpeg's `mov` muxer can't carry AV1, so swap a MOV choice for the matching MP4 one.
    pub fn compatible_with_av1(&self, is_av1: bool) -> Self {
        if !is_av1 {
            return self.clone();
        }
        match self {
            Self::Mov => Self::Mp4,
            Self::MovFragmented => Self::Mp4Fragmented,
            other => other.clone(),
        }
    }

    /// `-movflags` for this container. `+faststart` is only safe on a clean finish; fragmented needs none.
    pub fn movflags(&self) -> Option<&'static str> {
        match self {
            Self::Mp4 | Self::Mov => Some("+faststart"),
            Self::Mp4Fragmented | Self::MovFragmented => Some("+frag_keyframe+empty_moov+default_base_moof"),
            Self::Mkv => None,
        }
    }
}

/// One audio source; each becomes its own output track.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AudioSource {
    SystemOutput {
        device_id: String,
        label: String,
        /// When false, kept in the list but skipped at capture start.
        #[serde(default = "default_true")]
        enabled: bool,
        /// Included in the first ("Mix") track. Excluded sources still get their own track.
        #[serde(default = "default_true")]
        main_mix: bool,
    },
    Microphone {
        device_id: String,
        label: String,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_true")]
        main_mix: bool,
    },
    /// One application's audio, identified by exe stem and resolved to a pid at recording start.
    /// Skipped if not running.
    Application {
        exe: String,
        label: String,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_true")]
        main_mix: bool,
    },
}

impl AudioSource {
    pub fn is_enabled(&self) -> bool {
        match self {
            AudioSource::SystemOutput { enabled, .. }
            | AudioSource::Microphone { enabled, .. }
            | AudioSource::Application { enabled, .. } => *enabled,
        }
    }

    pub fn in_main_mix(&self) -> bool {
        match self {
            AudioSource::SystemOutput { main_mix, .. }
            | AudioSource::Microphone { main_mix, .. }
            | AudioSource::Application { main_mix, .. } => *main_mix,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AudioConfig {
    pub sources: Vec<AudioSource>,
    /// Quick mutes: skip the matching source kind at recording start without changing the selection.
    pub system_muted: bool,
    pub mic_muted: bool,
    /// On: each source plus a dedicated Game track gets its own track, with track 1 as the Mix.
    /// Off: everything is mixed into one track.
    #[serde(default = "default_true", alias = "game_track")]
    pub separate_tracks: bool,
    /// Whether the Game track is part of the Mix track. Separate-tracks mode only.
    #[serde(default = "default_true")]
    pub game_track_main_mix: bool,
    /// Single-track game sessions: whether the mic or the game is favored in the mix.
    #[serde(default)]
    pub mix_priority: MixPriority,
    /// Game sessions: take game audio from its process instead of System Audio.
    /// Avoids duplicate audio when System Audio shares the game's endpoint.
    #[serde(default)]
    pub game_audio_only: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MixPriority {
    #[default]
    Balanced,
    Input,
    Game,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            // Default system output (empty device_id = OS default).
            sources: vec![AudioSource::SystemOutput {
                device_id: String::new(),
                label: String::new(),
                enabled: true,
                main_mix: true,
            }],
            system_muted: false,
            mic_muted: false,
            separate_tracks: true,
            game_track_main_mix: true,
            mix_priority: MixPriority::default(),
            game_audio_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ReplayBufferTarget {
    #[default]
    PrimaryMonitor,
    SpecificWindow { hwnd: u32, title: String, app: String },
}

/// Automatic action when a fullscreen game is detected.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GameDetectMode {
    /// Run the replay buffer on the game while it is open.
    Clips,
    /// Record the game window; stop and save when it closes.
    FullSession,
    /// Recorded windows auto-register as custom games, so opt-in keeps them from auto-triggering.
    #[default]
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplayBufferSettings {
    /// Always-on desktop buffer from app launch. Game-detected buffering works regardless.
    pub enabled: bool,
    pub buffer_minutes: u32,
    pub target: ReplayBufferTarget,
    /// Action on fullscreen-game detection, independent of `enabled`.
    pub game_detect_mode: GameDetectMode,
    /// Show an "Alt-tabbed" card instead of the window's content while it is not focused.
    pub alt_tab_privacy: bool,
    /// Rotating segment files on disk, or an in-memory ring of the encoded stream.
    pub storage: ReplayBufferStorage,
    /// Full Session mode: also stream to YouTube as a private live broadcast.
    /// Needs a Google account, an H.264 encoder and AAC audio.
    pub full_session_youtube_live: bool,
    /// Clips mode: ask before discarding the buffer when the game closes.
    #[serde(default = "default_true")]
    pub confirm_save_on_close: bool,
    /// Apply `video_override` to the buffer's encode only, after any per-game overrides.
    #[serde(default)]
    pub use_custom_video: bool,
    #[serde(default)]
    pub video_override: ReplayBufferVideoOverride,
}

impl Default for ReplayBufferSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            buffer_minutes: 5,
            target: ReplayBufferTarget::default(),
            game_detect_mode: GameDetectMode::default(),
            alt_tab_privacy: false,
            storage: ReplayBufferStorage::default(),
            full_session_youtube_live: false,
            confirm_save_on_close: true,
            use_custom_video: false,
            video_override: ReplayBufferVideoOverride::default(),
        }
    }
}

/// Replay-buffer video override; `None` fields use the global (or per-game) setting.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ReplayBufferVideoOverride {
    pub fps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub encoder: Option<EncoderChoice>,
    #[serde(default)]
    pub rate_control: Option<RateControl>,
    #[serde(default)]
    pub quality: Option<u32>,
    pub container: Option<VideoContainer>,
    pub audio_codec: Option<AudioCodec>,
    pub resolution: Option<RecordingResolution>,
}

impl ReplayBufferVideoOverride {
    /// Overlays the set fields onto the video settings the buffer starts with.
    pub fn apply_to(&self, video: &mut VideoSettings) {
        if let Some(v) = self.fps {
            video.fps = v;
        }
        if let Some(v) = self.bitrate_kbps {
            video.bitrate_kbps = v;
        }
        if let Some(v) = &self.encoder {
            video.encoder = v.clone();
        }
        if let Some(v) = self.rate_control {
            video.rate_control = v;
        }
        if let Some(v) = self.quality {
            video.quality = v;
        }
        if let Some(v) = &self.container {
            video.container = v.clone();
        }
        if let Some(v) = self.audio_codec {
            video.audio_codec = v;
        }
        if let Some(v) = self.resolution {
            video.resolution = v;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayBufferStorage {
    #[default]
    Disk,
    Memory,
}

/// A short synthesized tone, so no bundled audio assets are needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundPreset {
    SoftPing,
    Marimba,
    Glass,
    #[default]
    SoftBell,
    TwoToneUp,
    TwoToneDown,
    Coin,
    Success,
    Alert,
}

/// A built-in preset or a user audio file (wav/mp3/ogg/flac).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SoundSource {
    Preset { preset: SoundPreset },
    Custom { path: String },
}

impl Default for SoundSource {
    fn default() -> Self {
        SoundSource::Preset { preset: SoundPreset::default() }
    }
}

/// Sound-effect config for one event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundEffectSetting {
    pub enabled: bool,
    pub source: SoundSource,
}

impl Default for SoundEffectSetting {
    fn default() -> Self {
        Self { enabled: true, source: SoundSource::default() }
    }
}

/// Sound effects for recording and replay-buffer state changes; see `sound::play`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundEffectsSettings {
    pub recording_started: SoundEffectSetting,
    pub recording_stopped: SoundEffectSetting,
    pub buffer_started: SoundEffectSetting,
    pub buffer_stopped: SoundEffectSetting,
    pub clip_saved: SoundEffectSetting,
}

impl Default for SoundEffectsSettings {
    fn default() -> Self {
        Self {
            // Rising tone for started, falling for stopped.
            recording_started: SoundEffectSetting { source: SoundSource::Preset { preset: SoundPreset::TwoToneUp }, ..Default::default() },
            recording_stopped: SoundEffectSetting { source: SoundSource::Preset { preset: SoundPreset::TwoToneDown }, ..Default::default() },
            // Light ping for buffer on, duller knock for off.
            buffer_started: SoundEffectSetting { source: SoundSource::Preset { preset: SoundPreset::SoftPing }, ..Default::default() },
            buffer_stopped: SoundEffectSetting { source: SoundSource::Preset { preset: SoundPreset::Marimba }, ..Default::default() },
            // Rising major-triad arpeggio.
            clip_saved: SoundEffectSetting { source: SoundSource::Preset { preset: SoundPreset::Success }, ..Default::default() },
        }
    }
}

/// Account-wide YouTube live settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct YoutubeLiveSettings {
    /// `{game}`/`{date}`/`{time}`/`{datetime}` tokens; see `recording::render_title_template`.
    pub title_template: String,
    /// YouTube `privacyStatus`: "private", "unlisted" or "public".
    pub privacy: String,
    /// Live feed resolution cap; YouTube ingest enforces per-resolution bitrate limits.
    pub max_resolution: RecordingResolution,
    pub max_bitrate_kbps: u32,
    /// Live feed fps cap; YouTube ingest tops out at 60.
    pub max_fps: u32,
    /// Keyframe interval for the live feed (YouTube recommends 2s).
    pub keyframe_interval_secs: u32,
    /// Live feed audio codec; YouTube ingest accepts only AAC or MP3.
    pub audio_codec: AudioCodec,
    pub audio_sample_rate: u32,
    /// CBR VBV buffer size in seconds of bitrate; larger smooths quality but adds latency.
    pub cbr_buffer_secs: f32,
}

impl Default for YoutubeLiveSettings {
    fn default() -> Self {
        Self {
            title_template: "{game} — {date} {time}".to_string(),
            privacy: "private".to_string(),
            max_resolution: RecordingResolution::P1080,
            max_bitrate_kbps: 8000,
            max_fps: 60,
            keyframe_interval_secs: 2,
            audio_codec: AudioCodec::Aac,
            audio_sample_rate: 48000,
            cbr_buffer_secs: 1.0,
        }
    }
}

/// Per-game overrides; `None` uses the global setting.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GameOverrides {
    pub game_detect_mode: Option<GameDetectMode>,
    pub fps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub encoder: Option<EncoderChoice>,
    pub container: Option<VideoContainer>,
    pub audio_codec: Option<AudioCodec>,
    pub resolution: Option<RecordingResolution>,
    /// Overrides `full_session_youtube_live` for this game.
    pub youtube_live: Option<bool>,
    /// Default recording folder id; `None` or a stale id uses the recordings root.
    pub folder_id: Option<String>,
    /// Replay-buffer override for this game; wins over the fields above and the global buffer override.
    #[serde(default)]
    pub replay_buffer_video: ReplayBufferVideoOverride,
}

impl GameOverrides {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Overlays the set fields onto a copy of the global video settings.
    pub fn apply_to(&self, video: &mut VideoSettings) {
        if let Some(v) = self.fps {
            video.fps = v;
        }
        if let Some(v) = self.bitrate_kbps {
            video.bitrate_kbps = v;
        }
        if let Some(v) = &self.encoder {
            video.encoder = v.clone();
        }
        if let Some(v) = &self.container {
            video.container = v.clone();
        }
        if let Some(v) = self.audio_codec {
            video.audio_codec = v;
        }
        if let Some(v) = self.resolution {
            video.resolution = v;
        }
    }
}

/// A recording destination subdirectory. Referenced by `id`, which survives renames.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecordingFolder {
    pub id: String,
    pub name: String,
    /// `None` = global folder. `Some(game)` scopes it to that game and nests it under the game's directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Delete recordings older than this many days, independent of the global storage limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_delete_days: Option<u32>,
    /// Never sync this folder to Drive.
    #[serde(default)]
    pub never_upload_to_drive: bool,
    /// Exempt from all auto-delete; wins over `auto_delete_days`.
    #[serde(default)]
    pub always_keep: bool,
}

/// What records, streams and buffers: ffmpeg, or the built-in engine, which captures, encodes
/// and writes in this process. Software encoders always use ffmpeg.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecordingEngine {
    #[default]
    Ffmpeg,
    Builtin,
}

/// What is encoded while the window is minimized (WGC produces no frames then).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MinimizedBehavior {
    /// Repeat the last frame; audio continues.
    Freeze,
    /// "Window minimized" card.
    #[default]
    Branded,
    /// Black frames.
    Black,
    /// Pause video and audio.
    Pause,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum HudCorner {
    TopLeft,
    #[default]
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Per-category toggles for toasts. Errors always show.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct ToastCategorySettings {
    pub recording: bool,
    pub session: bool,
    pub stream: bool,
    pub buffer: bool,
    pub clip: bool,
}

impl Default for ToastCategorySettings {
    fn default() -> Self {
        Self { recording: true, session: true, stream: true, buffer: true, clip: true }
    }
}

/// Per-badge visibility and icon for the on-screen HUD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudBadgeSettings {
    pub recording_enabled: bool,
    pub buffer_enabled: bool,
    pub mic_enabled: bool,
    pub recording_icon: String,
    pub buffer_icon: String,
    pub mic_icon: String,
}

impl Default for HudBadgeSettings {
    fn default() -> Self {
        Self {
            recording_enabled: true,
            buffer_enabled: true,
            mic_enabled: true,
            recording_icon: "dot".into(),
            buffer_icon: "history".into(),
            mic_icon: "mic".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub encoder: EncoderChoice,
    /// See `RateControl`.
    #[serde(default)]
    pub rate_control: RateControl,
    /// QP/CRF for `Cqp`/`VbrCq`: 0 (best) to 51 (worst).
    #[serde(default = "default_quality")]
    pub quality: u32,
    pub container: VideoContainer,
    /// Codec for every recorded audio track.
    #[serde(default)]
    pub audio_codec: AudioCodec,
    /// Output resolution cap (downscale only).
    #[serde(default)]
    pub resolution: RecordingResolution,
    /// Recordings folder; empty means the default Videos subfolder.
    pub recordings_dir: String,
    pub capture_cursor: bool,
    /// Window recordings: exclude separate top-level windows owned by the captured window.
    /// Overlays drawn into the game's own frames can't be removed this way.
    #[serde(default)]
    pub exclude_overlay_windows: bool,
    /// Window recordings: crop the title bar.
    #[serde(default = "default_true")]
    pub crop_titlebar: bool,
    pub audio: AudioConfig,
    pub replay_buffer: ReplayBufferSettings,
    /// Screen corner for the recording indicator.
    #[serde(default = "default_hud_corner")]
    pub hud_corner: HudCorner,
    /// See `HudBadgeSettings`.
    #[serde(default)]
    pub hud_badges: HudBadgeSettings,
    /// Screen corner toasts appear from, independent of `hud_corner`.
    #[serde(default = "default_toast_corner")]
    pub toast_corner: HudCorner,
    /// See `ToastCategorySettings`.
    #[serde(default)]
    pub toast_categories: ToastCategorySettings,
    /// What is written while the recorded window is minimized.
    #[serde(default)]
    pub minimized_behavior: MinimizedBehavior,
    /// See `RecordingEngine`.
    #[serde(default)]
    pub recording_engine: RecordingEngine,
    /// Built-in engine on NVIDIA: look a few frames ahead and use temporal AQ.
    /// Better worst frames for a little more encoder work and delay.
    #[serde(default = "default_true")]
    pub encoder_lookahead: bool,
    /// Shared YouTube live settings.
    #[serde(default)]
    pub youtube_live: YoutubeLiveSettings,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            fps: 30,
            bitrate_kbps: 12000,
            encoder: EncoderChoice::Auto,
            rate_control: RateControl::default(),
            quality: default_quality(),
            container: VideoContainer::Mp4Fragmented,
            recordings_dir: String::new(),
            capture_cursor: true,
            exclude_overlay_windows: false,
            crop_titlebar: true,
            replay_buffer: ReplayBufferSettings::default(),
            audio: AudioConfig::default(),
            audio_codec: AudioCodec::default(),
            resolution: RecordingResolution::default(),
            hud_corner: default_hud_corner(),
            hud_badges: HudBadgeSettings::default(),
            toast_corner: default_toast_corner(),
            toast_categories: ToastCategorySettings::default(),
            minimized_behavior: MinimizedBehavior::default(),
            recording_engine: RecordingEngine::default(),
            encoder_lookahead: true,
            youtube_live: YoutubeLiveSettings::default(),
        }
    }
}

fn default_true() -> bool { true }
fn default_hud_corner() -> HudCorner { HudCorner::BottomRight }
fn default_toast_corner() -> HudCorner { HudCorner::TopLeft }
fn default_quality() -> u32 { 23 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutSlot {
    pub id: String,
    pub combo: String,
    pub capture: ShortcutCapture,
    /// Ordered actions; only used by `SaveReplay` slots.
    pub actions: Vec<ShortcutAction>,
    pub show_in_menu: bool,
    pub label: String,
    /// Window picker spans all monitors when true, else only the one under the cursor. Not used by `RecordArea`.
    #[serde(default = "default_true")]
    pub multi_monitor: bool,
    /// Shortcut icon; `None` uses one matching the capture type.
    #[serde(default)]
    pub icon: Option<String>,
    /// How much of the replay buffer a `SaveReplay` slot saves; `None` saves all of it.
    #[serde(default)]
    pub clip_seconds: Option<u32>,
}

/// One-handed defaults (Ctrl+Alt+digit) that avoid common game, overlay and OS shortcuts.
pub fn default_shortcuts() -> Vec<ShortcutSlot> {
    vec![
        ShortcutSlot {
            id: "save_replay".into(),
            combo: "F8".into(),
            capture: ShortcutCapture::RecordMonitor, // ignored for action slots
            actions: vec![ShortcutAction::SaveReplay],
            show_in_menu: true,
            label: String::new(),
            multi_monitor: true,
            icon: None,
            clip_seconds: None,
        },
        ShortcutSlot {
            id: "shortcut_wheel".into(),
            combo: "Alt+F2".into(),
            capture: ShortcutCapture::RecordMonitor, // ignored for action slots
            actions: vec![ShortcutAction::OpenWheel],
            show_in_menu: false,
            label: String::new(),
            multi_monitor: true,
            icon: None,
            clip_seconds: None,
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    Full,
    #[default]
    LocalFirst,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub hotkeys_enabled: bool,
    pub shortcuts: Vec<ShortcutSlot>,
    pub autostart: bool,
    pub sync_enabled: bool,
    /// Drive folder name.
    pub drive_folder_name: String,
    pub google_client_id: String,
    pub google_client_secret: String,
    /// Whether the sync queue is paused.
    pub sync_paused: bool,
    /// Open the gallery on startup.
    pub start_with_gallery: bool,
    pub sync_mode: SyncMode,
    pub language: String,
    pub run_as_admin: bool,
    /// First-run onboarding completed.
    #[serde(default)]
    pub onboarded: bool,
    /// Check for updates on startup.
    #[serde(default = "default_true")]
    pub auto_update: bool,
    /// Decode videos on the GPU in the player.
    #[serde(default = "default_true")]
    pub hardware_video_decoding: bool,
    /// Accepted Terms/Privacy version; a mismatch prompts re-acceptance.
    #[serde(default)]
    pub accepted_legal_version: String,
    /// Last version whose release notes were shown.
    #[serde(default)]
    pub last_seen_version: String,
    /// Update version already notified about.
    #[serde(default)]
    pub last_notified_update_version: String,
    #[serde(default)]
    pub video: VideoSettings,
    /// Set `WDA_EXCLUDEFROMCAPTURE` on overlays so screen capture software doesn't see them.
    #[serde(default = "default_true")]
    pub hide_overlays_from_capture: bool,
    /// Reusable YouTube liveStream id, bound to every broadcast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub youtube_stream_id: Option<String>,
    /// Storage cap in MB; `None` = no limit. Only enforced with `auto_delete_oldest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_limit_mb: Option<u64>,
    /// When over the limit, delete the oldest local copies. Backups are never touched.
    #[serde(default)]
    pub auto_delete_oldest: bool,
    /// Auto-cleanup removes full recordings only, never clips.
    #[serde(default)]
    pub only_delete_long_recordings: bool,
    /// Send local deletions to the Recycle Bin.
    #[serde(default = "default_true")]
    pub use_recycle_bin: bool,
    /// Auto-cleanup skips favorites.
    #[serde(default)]
    pub keep_favorites: bool,
    /// See `RecordingFolder`.
    #[serde(default)]
    pub recording_folders: Vec<RecordingFolder>,
    /// Newest auto-deletion already shown in the startup summary; `0` = never.
    #[serde(default)]
    pub deletion_summary_acked_at: i64,
    #[serde(default)]
    pub sound_effects: SoundEffectsSettings,
    /// Whether the permissions explainer was already shown.
    #[serde(default)]
    pub permissions_prompt_seen: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkeys_enabled: true,
            shortcuts: default_shortcuts(),
            autostart: false,
            sync_enabled: true,
            drive_folder_name: "Capcove".into(),
            google_client_id: String::new(),
            google_client_secret: String::new(),
            sync_paused: false,
            start_with_gallery: true,
            sync_mode: SyncMode::Manual,
            language: "en".into(),
            run_as_admin: false,
            onboarded: false,
            auto_update: true,
            hardware_video_decoding: true,
            accepted_legal_version: String::new(),
            last_seen_version: String::new(),
            last_notified_update_version: String::new(),
            video: VideoSettings::default(),
            hide_overlays_from_capture: true,
            youtube_stream_id: None,
            storage_limit_mb: None,
            auto_delete_oldest: false,
            only_delete_long_recordings: false,
            use_recycle_bin: true,
            keep_favorites: false,
            recording_folders: Vec::new(),
            deletion_summary_acked_at: 0,
            sound_effects: SoundEffectsSettings::default(),
            permissions_prompt_seen: false,
        }
    }
}

// Credentials are XOR-obfuscated by build.rs. Key and ciphertext are stored apart
// so a `strings` scan can't recover them.
mod embedded_creds {
    include!(concat!(env!("OUT_DIR"), "/credentials.rs"));
}

fn xor_decrypt(enc: &[u8], key: &[u8]) -> String {
    enc.iter()
        .zip(key.iter().cycle())
        .map(|(b, k)| (b ^ k) as char)
        .collect()
}

/// True when built with embedded OAuth credentials; otherwise the user supplies their own.
pub fn has_builtin_credentials() -> bool {
    !default_client_id().is_empty()
}

fn default_client_id() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| xor_decrypt(embedded_creds::_ENC_CLIENT_ID, embedded_creds::_CRED_KEY))
}

fn default_client_secret() -> &'static str {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| xor_decrypt(embedded_creds::_ENC_CLIENT_SECRET, embedded_creds::_CRED_KEY))
}

impl Settings {
    pub fn effective_google_client_id(&self) -> &str {
        let id = self.google_client_id.trim();
        if id.is_empty() { default_client_id() } else { id }
    }

    pub fn effective_google_client_secret(&self) -> &str {
        let s = self.google_client_secret.trim();
        if s.is_empty() { default_client_secret() } else { s }
    }

    pub fn resolved_recordings_dir(&self) -> PathBuf {
        if !self.video.recordings_dir.trim().is_empty() {
            return PathBuf::from(self.video.recordings_dir.trim());
        }
        let videos = dirs_videos().unwrap_or_else(|| PathBuf::from("."));
        videos.join("Capcove")
    }

    pub fn folder_by_id(&self, id: &str) -> Option<&RecordingFolder> {
        self.recording_folders.iter().find(|f| f.id == id)
    }

    /// Finds a recording folder by name; a game-scoped match wins over a same-named global one.
    pub fn folder_by_name_scoped(&self, name: &str, game: Option<&str>) -> Option<&RecordingFolder> {
        // Case-insensitive, matching Windows folder names.
        if let Some(g) = game {
            if let Some(f) = self.recording_folders.iter().find(|f| f.name.eq_ignore_ascii_case(name) && f.game.as_deref() == Some(g)) {
                return Some(f);
            }
        }
        self.recording_folders.iter().find(|f| f.name.eq_ignore_ascii_case(name) && f.game.is_none())
    }
}

fn dirs_videos() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Videos"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Videos"))
    }
}

pub struct ConfigStore {
    store: crate::shared_json::SharedJson<Settings>,
}

/// Reverts a short-lived Cmd default to Ctrl, only for combos that exactly match it.
#[cfg(target_os = "macos")]
fn migrate_legacy_ctrl_shortcuts(settings: &mut Settings) {
    for slot in &mut settings.shortcuts {
        if let Some(n) = slot.combo.strip_prefix("Cmd+Shift+") {
            if n.len() == 1 && n.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                slot.combo = format!("Ctrl+Shift+{n}");
            }
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn migrate_legacy_ctrl_shortcuts(_settings: &mut Settings) {}

/// Replaces an untouched legacy default shortcut set with the current defaults.
fn migrate_legacy_default_shortcuts(settings: &mut Settings) {
    let s = &settings.shortcuts;
    let is_ctrl_shift_set = s.len() == 3
        && s.iter().all(|slot| slot.actions.is_empty() && slot.label.is_empty())
        && matches!(s[0].capture, ShortcutCapture::RecordWindow) && s[0].combo == "Ctrl+Shift+1"
        && matches!(s[1].capture, ShortcutCapture::RecordArea) && s[1].combo == "Ctrl+Shift+2"
        && matches!(s[2].capture, ShortcutCapture::RecordMonitor) && s[2].combo == "Ctrl+Shift+3";
    let is_retired_action_set = |c0: &str, c1: &str, c2: &str| {
        s.len() == 3
            && s.iter().all(|slot| slot.label.is_empty())
            && s[0].actions == vec![ShortcutAction::SaveReplay] && s[0].combo == c0
            && s[1].actions.is_empty() && matches!(s[1].capture, ShortcutCapture::RecordMonitor) && s[1].combo == c1
            && s[2].actions == vec![ShortcutAction::OpenWheel] && s[2].combo == c2
    };
    if is_ctrl_shift_set
        || is_retired_action_set("F8", "Alt+F7", "F9")
        || is_retired_action_set("Ctrl+F12", "Ctrl+F11", "Ctrl+F10")
        || is_retired_action_set("Alt+Q", "Alt+W", "Alt+E")
        || is_retired_action_set("Ctrl+Alt+1", "Ctrl+Alt+2", "Ctrl+Alt+3")
        || is_retired_action_set("Ctrl+Alt+1", "Ctrl+Alt+2", "Alt+F2")
    {
        settings.shortcuts = default_shortcuts();
    }
}

impl ConfigStore {
    pub fn load(config_dir: PathBuf) -> Self {
        let store = crate::shared_json::SharedJson::load_with(config_dir.join("settings.json"), |settings| {
            migrate_legacy_ctrl_shortcuts(settings);
            migrate_legacy_default_shortcuts(settings);
        });
        Self { store }
    }

    /// Current settings.
    pub fn get(&self) -> Settings {
        self.store.read(Clone::clone)
    }

    pub fn edit_json(&self, f: impl FnOnce(&mut serde_json::Value)) -> std::io::Result<serde_json::Value> {
        self.store.edit_json(f)
    }

    pub fn save(&self, new: Settings) -> anyhow::Result<()> {
        self.store.try_edit(|settings| *settings = new).1?;
        Ok(())
    }
}
