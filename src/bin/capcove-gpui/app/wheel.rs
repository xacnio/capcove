//! Radial shortcut wheel: a dimmed full-screen window on the cursor's monitor.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use capcove_engine::config::GameOverrides;
use capcove_engine::games_db::GamesDb;
use capcove_engine::host::Manager;
use capcove_engine::recording::replay_buffer::{ReplayBufferManager, ReplayBufferStatus};
use capcove_engine::recording::{RecordTarget, RecordingManager, RecordingSession};
use gpui::{
    canvas, div, img, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, rgba, size, AnyElement, Background, AnyWindowHandle, App, Bounds, Context,
    FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, PathBuilder, Pixels,
    SharedString, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use serde_json::{json, Value};

use super::desktop::Command;
use crate::i18n::t;
use crate::settings::Settings;

const SIZE: f32 = 560.;
const C: f32 = SIZE / 2.;
const R_OUTER: f32 = 258.;
const R_INNER: f32 = 92.;
const R_MID: f32 = (R_OUTER + R_INNER) / 2.;

/// Opening and submenu transitions, in milliseconds.
const OPEN_MS: f32 = 340.;
const SWAP_MS: f32 = 240.;

/// Thin light edge of glass surfaces.
const EDGE: u32 = 0xffffff2b;

fn ease(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(4)
}

/// Progress of an animation started at `at`, eased.
fn progress(at: Instant, delay_ms: f32, length_ms: f32) -> f32 {
    ease((at.elapsed().as_secs_f32() * 1000. - delay_ms) / length_ms)
}

fn gradient(top: u32, bottom: u32) -> Background {
    linear_gradient(180., linear_color_stop(rgba(top), 0.), linear_color_stop(rgba(bottom), 1.))
}

/// Translucent surface over the frosted backdrop.
fn glass() -> Background {
    gradient(0x2c2c34b8, 0x141418c7)
}

fn glass_lit() -> Background {
    gradient(0x22d3ee59, 0x0e749033)
}

/// Measured bitrates from the encoders, in kbps (0 = none yet).
pub static LOCAL_KBPS: AtomicU32 = AtomicU32::new(0);
pub static STREAM_KBPS: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static OPEN: RefCell<Option<AnyWindowHandle>> = const { RefCell::new(None) };
}

pub struct Clip {
    pub name: String,
    pub thumb: Option<PathBuf>,
}

/// Opens the wheel, or closes it when it is already open.
pub fn toggle(recent: Vec<Clip>, cx: &mut App) {
    if let Some(handle) = OPEN.with(|open| open.borrow_mut().take()) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return;
    }
    let Some(engine) = crate::engine::handle() else { return };
    // Read while the game still has focus.
    capcove_engine::recording::game_detect::refresh_current_now(engine);
    let (x, y) = capcove_engine::capture::cursor_position();
    let monitors = capcove_engine::capture::list_monitors();
    let Some(info) = monitors
        .iter()
        .find(|m| x >= m.x && x < m.x + m.w as i32 && y >= m.y && y < m.y + m.h as i32)
        .or(monitors.first())
        .cloned()
    else {
        return;
    };
    let scale = info.scale.max(0.1);
    let bounds = Bounds::new(
        point(px(info.x as f32 / scale), px(info.y as f32 / scale)),
        size(px(info.w as f32 / scale), px(info.h as f32 / scale)),
    );
    let frosted = super::glass::transparency_enabled();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(Default::default()),
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_movable: false,
        window_background: if frosted {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Transparent
        },
        ..Default::default()
    };
    let hide = Settings::load().bool(&["hide_overlays_from_capture"], true);
    let opened = cx.open_window(options, |window, cx| {
        if let Some(hwnd) = super::desktop::hwnd(window) {
            let id = hwnd.0 as usize as u32;
            capcove_engine::win_util::make_overlay_ghost(id);
            capcove_engine::win_util::set_capture_hidden(id, hide);
        }
        super::picker::cover(window, &info, cx);
        cx.new(|cx| Wheel::new(recent, frosted, window, cx))
    });
    match opened {
        Ok(handle) => OPEN.with(|open| *open.borrow_mut() = Some(handle.into())),
        Err(e) => log::warn!("shortcut wheel could not be opened: {e}"),
    }
}

fn close(window: &mut Window) {
    OPEN.with(|open| open.borrow_mut().take());
    window.remove_window();
}

#[derive(Clone)]
struct Action {
    id: String,
    icon: &'static str,
    label: SharedString,
    disabled: bool,
    danger: bool,
    active: bool,
}

fn action(id: impl Into<String>, icon: &'static str, label: impl Into<SharedString>) -> Action {
    Action { id: id.into(), icon, label: label.into(), disabled: false, danger: false, active: false }
}

impl Action {
    fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    fn active(mut self, on: bool) -> Self {
        self.active = on;
        self
    }
}

struct Snapshot {
    settings: Settings,
    recording: Option<RecordingSession>,
    buffer: ReplayBufferStatus,
    game: Option<String>,
    overrides: GameOverrides,
}

impl Snapshot {
    fn read() -> Option<Self> {
        let engine = crate::engine::handle()?;
        let games = engine.state::<Arc<GamesDb>>();
        let game = games.current_game();
        let overrides = game.as_deref().and_then(|name| games.overrides_for(name)).unwrap_or_default();
        #[allow(unused_mut)]
        let mut snapshot = Snapshot {
            settings: Settings::load(),
            recording: engine.state::<Arc<RecordingManager>>().current_session(),
            buffer: engine.state::<Arc<ReplayBufferManager>>().status(),
            game,
            overrides,
        };
        #[cfg(debug_assertions)]
        if let Some(buffer) = super::store_shots::demo_buffer() {
            snapshot.game = buffer.app.clone();
            snapshot.buffer = buffer;
        }
        Some(snapshot)
    }

    fn video(&self, key: &str) -> Option<&Value> {
        self.settings.get(&["video", key])
    }
}

const STREAM_MODES: [&str; 3] = ["record", "both", "stream"];
const RESOLUTIONS: [&str; 4] = ["native", "p1080", "p720", "p480"];
const FPS: [u32; 5] = [24, 30, 60, 120, 144];
const BITRATES: [u32; 8] = [4000, 6000, 8000, 12000, 15000, 20000, 30000, 50000];
const CONTAINERS: [(&str, &str); 5] =
    [("mp4", "MP4"), ("mkv", "MKV"), ("mov", "MOV"), ("mp4_fragmented", "MP4 (Fragmented)"), ("mov_fragmented", "MOV (Fragmented)")];
const MODES: [(&str, &str); 3] = [("clips", "CLIPS"), ("full_session", "FULL"), ("off", "OFF")];
const BUFFER_MINUTES: [u32; 6] = [1, 2, 3, 5, 10, 15];
/// Clip lengths offered when saving part of the buffer, in seconds.
const CLIP_SECONDS: [u32; 8] = [30, 60, 120, 300, 600, 900, 1800, 3600];

fn encoders(vendor: &str) -> &'static [(&'static str, &'static str)] {
    match vendor {
        "nvenc" => &[("nvenc_h264", "H.264"), ("nvenc_hevc", "HEVC"), ("nvenc_av1", "AV1")],
        "amf" => &[("amf_h264", "H.264"), ("amf_hevc", "HEVC"), ("amf_av1", "AV1")],
        "qsv" => &[("qsv_h264", "H.264"), ("qsv_hevc", "HEVC"), ("qsv_av1", "AV1")],
        _ => &[("x264_software", "x264"), ("x265_software", "x265"), ("svt_av1", "SVT-AV1"), ("aom_av1", "AOM AV1")],
    }
}

fn encoder_label(value: &str) -> String {
    match value {
        "auto" => "Auto".into(),
        "x264_software" => "x264".into(),
        "x265_software" => "x265".into(),
        "svt_av1" => "SVT-AV1".into(),
        "aom_av1" => "AOM AV1".into(),
        other => match other.split_once('_') {
            Some((vendor, codec)) => format!("{} {}", vendor.to_uppercase(), if codec == "h264" { "H.264".into() } else { codec.to_uppercase() }),
            None => other.into(),
        },
    }
}

fn resolution_label(value: &str) -> Option<&'static str> {
    match value {
        "p2160" => Some("2160p"),
        "p1440" => Some("1440p"),
        "p1080" => Some("1080p"),
        "p720" => Some("720p"),
        "p480" => Some("480p"),
        _ => None,
    }
}

fn parent(branch: &str) -> Option<&'static str> {
    match branch {
        "mode_pick" | "buffer_pick" | "fps_pick" | "bitrate_pick" | "encoder_pick" | "container_pick" => Some("settings"),
        "encoder_nvenc" | "encoder_amf" | "encoder_qsv" | "encoder_sw" => Some("encoder_pick"),
        "folder_pick" => Some("record"),
        _ => None,
    }
}

fn branch_title(branch: &str) -> &'static str {
    match branch {
        "record" => t("Start Recording"),
        "settings" => t("Settings"),
        "mode_pick" => t("Recording Mode"),
        "buffer_pick" => t("Buffer Duration"),
        "fps_pick" => "FPS",
        "bitrate_pick" => t("Bitrate"),
        "encoder_pick" => t("Encoder"),
        "container_pick" => t("Format"),
        "encoder_nvenc" => "NVIDIA",
        "encoder_amf" => "AMD",
        "encoder_qsv" => "Intel QSV",
        "encoder_sw" => t("Software"),
        "folder_pick" => t("Recording Folder"),
        "save_pick" => t("Save the Last"),
        _ => "Capcove",
    }
}

fn str_of(value: &impl serde::Serialize) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn clock(secs: i64) -> String {
    let secs = secs.max(0);
    format!("{}:{:02}", secs / 60, secs % 60)
}

struct Wheel {
    focus: FocusHandle,
    data: Option<Snapshot>,
    branch: Option<&'static str>,
    hover: Option<usize>,
    hub_hover: bool,
    stream_mode: usize,
    folder: Option<String>,
    editing_game: bool,
    recent: Vec<Clip>,
    ring: Rc<Cell<Bounds<Pixels>>>,
    frosted: bool,
    opened: Instant,
    /// When the shown menu last changed, for its transition.
    swapped: Option<Instant>,
    shown_branch: Option<&'static str>,
}

impl Wheel {
    fn new(recent: Vec<Clip>, frosted: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        // Closes on focus loss, but only after it has had focus once.
        let shown = Cell::new(false);
        cx.observe_window_activation(window, move |_, window, _| {
            let active = window.is_window_active();
            if active {
                shown.set(true);
            } else if shown.get() {
                close(window);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let data = Snapshot::read();
            if this.update(cx, |this, cx| {
                this.data = data;
                cx.notify();
            })
            .is_err()
            {
                return;
            }
        })
        .detach();
        Wheel {
            focus,
            data: Snapshot::read(),
            branch: None,
            hover: None,
            hub_hover: false,
            stream_mode: 0,
            folder: None,
            editing_game: false,
            recent,
            ring: Rc::new(Cell::new(Bounds::default())),
            frosted,
            opened: Instant::now(),
            swapped: None,
            shown_branch: None,
        }
    }

    fn editing_game(&self) -> bool {
        self.editing_game && self.data.as_ref().is_some_and(|d| d.game.is_some())
    }

    fn folders(&self) -> Vec<(String, String)> {
        let Some(data) = &self.data else { return Vec::new() };
        let game = data.game.as_deref();
        data.settings
            .get(&["recording_folders"])
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter(|f| f["game"].as_str().is_none_or(|g| Some(g) == game))
                    .filter_map(|f| Some((f["id"].as_str()?.to_owned(), f["name"].as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The effective value: the game's override when editing a game, else the global setting.
    fn value(&self, key: &str) -> Value {
        let Some(data) = &self.data else { return Value::Null };
        let global = match key {
            "mode" => data.settings.get(&["video", "replay_buffer", "game_detect_mode"]).cloned().unwrap_or(json!("off")),
            "fps" => data.video("fps").cloned().unwrap_or(json!(30)),
            "bitrate" => data.video("bitrate_kbps").cloned().unwrap_or(json!(12000)),
            "container" => data.video("container").cloned().unwrap_or(json!("mp4")),
            "encoder" => data.video("encoder").cloned().unwrap_or(json!("auto")),
            _ => Value::Null,
        };
        if !self.editing_game() {
            return global;
        }
        let field = serde_json::to_value(&data.overrides).unwrap_or_default();
        let own = &field[game_field(key)];
        if own.is_null() { global } else { own.clone() }
    }

    fn has_override(&self, key: &str) -> bool {
        let Some(data) = &self.data else { return false };
        !serde_json::to_value(&data.overrides).unwrap_or_default()[game_field(key)].is_null()
    }

    fn actions(&self) -> Vec<Action> {
        let Some(data) = &self.data else { return Vec::new() };
        let recording = data.recording.as_ref();
        let buffering = data.buffer.running;
        let editing = self.editing_game();
        let default_wedge = |key: &str, icon: &'static str| {
            editing.then(|| action(format!("clear:{key}"), icon, t("Default")).active(!self.has_override(key)))
        };
        match self.branch {
            None => {
                let mut list = vec![action("save_replay", "wheel-save", t("Save Clip")).disabled(!buffering)];
                // Only worth a branch when the buffer holds more than the shortest length.
                if data.buffer.max_seconds.is_some_and(|max| max > u64::from(CLIP_SECONDS[0])) {
                    list.push(action("branch:save_pick", "hud-history", t("Save the Last…")).disabled(!buffering));
                }
                match recording {
                    Some(session) => {
                        list.push(action("toggle_recording", "wheel-stop", t("Stop Recording")).danger());
                        list.push(if session.local {
                            action("toggle_local_recording", "wheel-stop", t("Stop Local Recording")).danger()
                        } else {
                            action("toggle_local_recording", "wheel-record", t("Start Local Recording"))
                        });
                        list.push(if session.live {
                            action("toggle_live_streaming", "wheel-stop", t("Stop Streaming")).danger()
                        } else {
                            action("toggle_live_streaming", "wheel-youtube", t("Start Streaming"))
                        });
                    }
                    None => list.push(action("branch:record", "wheel-record", t("Record"))),
                }
                list.push(if buffering {
                    action("toggle_buffer", "wheel-buffer", t("Stop Buffer")).danger()
                } else {
                    action("toggle_buffer", "wheel-buffer", t("Start Buffer"))
                });
                list.push(action("open_gallery", "wheel-gallery", t("Gallery")));
                list.push(action("branch:settings", "wheel-settings", t("Settings")));
                list
            }
            Some("record") => {
                let mode = STREAM_MODES[self.stream_mode];
                let (screen, screen_label, session, session_label, icon) = match mode {
                    "both" => ("record_monitor_live", t("Stream Screen"), "record_session_live", t("Stream Session"), "wheel-live"),
                    "stream" => (
                        "record_monitor_stream_only",
                        t("Stream Screen (No Recording)"),
                        "record_session_stream_only",
                        t("Stream Session (No Recording)"),
                        "wheel-youtube",
                    ),
                    _ => ("toggle_recording", t("Record Screen"), "record_session", t("Start as Session"), "wheel-record"),
                };
                let mut list = vec![
                    action(screen, icon, screen_label),
                    action(session, if mode == "record" { "wheel-target" } else { icon }, session_label).disabled(data.game.is_none()),
                    action("record_window", "wheel-window", t("Record Window")),
                    action("record_area", "wheel-area", t("Record Area")),
                ];
                let folders = self.folders();
                if !folders.is_empty() {
                    let name = self
                        .folder
                        .as_ref()
                        .and_then(|id| folders.iter().find(|(f, _)| f == id))
                        .map_or_else(|| t("Default").to_owned(), |(_, name)| name.clone());
                    list.push(
                        action("branch:folder_pick", "wheel-folder", t("Folder: {}").replace("{}", &name)).active(self.folder.is_some()),
                    );
                }
                list
            }
            Some("save_pick") => {
                let max = data.buffer.max_seconds.unwrap_or(0);
                let buffered = data.buffer.buffered_seconds;
                CLIP_SECONDS
                    .iter()
                    .filter(|&&s| u64::from(s) < max)
                    .map(|&s| {
                        let label = capcove_engine::shortcuts::clip_length_label(s, t("min"), t("s"));
                        // Longer than what is buffered so far would save the same as all of it.
                        action(format!("save_replay:{s}"), "wheel-save", label).disabled(!buffering || u64::from(s) > buffered.max(1) + 30)
                    })
                    .collect()
            }
            Some("folder_pick") => std::iter::once(action("select_folder:", "wheel-folder", t("Default")).active(self.folder.is_none()))
                .chain(self.folders().into_iter().map(|(id, name)| {
                    let active = self.folder.as_deref() == Some(id.as_str());
                    action(format!("select_folder:{id}"), "wheel-folder", name).active(active)
                }))
                .collect(),
            Some("settings") => {
                let mut list = Vec::new();
                if let Some(game) = &data.game {
                    list.push(if editing {
                        action("cycle_target", "wheel-controller", game.clone()).active(true)
                    } else {
                        action("cycle_target", "wheel-globe", t("Global"))
                    });
                }
                list.push(action("branch:mode_pick", "wheel-target", t("Mode")));
                if !editing {
                    list.push(action("branch:buffer_pick", "wheel-buffer", t("Buffer")));
                }
                list.push(action("branch:fps_pick", "wheel-gauge", "FPS"));
                list.push(action("branch:bitrate_pick", "wheel-signal", t("Bitrate")));
                list.push(action("branch:encoder_pick", "wheel-chip", t("Encoder")));
                list.push(action("branch:container_pick", "wheel-file", t("Format")));
                list
            }
            Some("mode_pick") => {
                let current = self.value("mode");
                default_wedge("mode", "wheel-target")
                    .into_iter()
                    .chain(MODES.iter().map(|(value, label)| {
                        action(format!("select:mode:{value}"), "wheel-target", *label).active(current == json!(value))
                    }))
                    .collect()
            }
            Some("buffer_pick") => {
                let current = data.settings.get(&["video", "replay_buffer", "buffer_minutes"]).and_then(Value::as_u64).unwrap_or(3);
                BUFFER_MINUTES
                    .iter()
                    .map(|m| action(format!("select:buffer:{m}"), "wheel-buffer", format!("{m}m")).active(u64::from(*m) == current))
                    .collect()
            }
            Some("fps_pick") => {
                let current = self.value("fps");
                default_wedge("fps", "wheel-gauge")
                    .into_iter()
                    .chain(FPS.iter().map(|f| action(format!("select:fps:{f}"), "wheel-gauge", f.to_string()).active(current == json!(f))))
                    .collect()
            }
            Some("bitrate_pick") => {
                let current = self.value("bitrate");
                default_wedge("bitrate", "wheel-signal")
                    .into_iter()
                    .chain(BITRATES.iter().map(|b| {
                        action(format!("select:bitrate:{b}"), "wheel-signal", format!("{}M", b / 1000)).active(current == json!(b))
                    }))
                    .collect()
            }
            Some("container_pick") => {
                let current = self.value("container");
                default_wedge("container", "wheel-file")
                    .into_iter()
                    .chain(CONTAINERS.iter().map(|(value, label)| {
                        action(format!("select:container:{value}"), "wheel-file", *label).active(current == json!(value))
                    }))
                    .collect()
            }
            Some("encoder_pick") => {
                let current = self.value("encoder");
                default_wedge("encoder", "wheel-chip")
                    .into_iter()
                    .chain([
                        action("select:encoder:auto", "wheel-chip", "Auto").active(current == json!("auto")),
                        action("branch:encoder_nvenc", "wheel-chip", "NVIDIA"),
                        action("branch:encoder_amf", "wheel-chip", "AMD"),
                        action("branch:encoder_qsv", "wheel-chip", "Intel QSV"),
                        action("branch:encoder_sw", "wheel-chip", t("Software")),
                    ])
                    .collect()
            }
            Some(branch) => {
                let current = self.value("encoder");
                let vendor = branch.trim_start_matches("encoder_");
                encoders(vendor)
                    .iter()
                    .map(|(value, label)| action(format!("select:encoder:{value}"), "wheel-chip", *label).active(current == json!(value)))
                    .collect()
            }
        }
    }

    fn back_or_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.branch {
            Some(branch) => {
                self.branch = parent(branch);
                self.hover = None;
                cx.notify();
            }
            None => close(window),
        }
    }

    fn patch(&mut self, path: &[&str], value: Value, cx: &mut Context<Self>) {
        let mut settings = Settings::load();
        if let Err(e) = settings.set(path, value) {
            log::warn!("wheel could not save settings: {e}");
        }
        self.data = Snapshot::read();
        cx.notify();
    }

    fn apply(&mut self, key: &str, raw: Option<&str>, cx: &mut Context<Self>) {
        let number = |raw: Option<&str>| raw.and_then(|v| v.parse::<u64>().ok()).map_or(Value::Null, |n| json!(n));
        if self.editing_game() {
            let (Some(engine), Some(data)) = (crate::engine::handle(), &self.data) else { return };
            let Some(game) = data.game.clone() else { return };
            let mut fields = serde_json::to_value(&data.overrides).unwrap_or_default();
            fields[game_field(key)] = match key {
                "fps" | "bitrate" => number(raw),
                _ => raw.map_or(Value::Null, |v| json!(v)),
            };
            if let Ok(overrides) = serde_json::from_value::<GameOverrides>(fields) {
                engine.state::<Arc<GamesDb>>().set_overrides(&game, overrides);
            }
            self.data = Snapshot::read();
            cx.notify();
            return;
        }
        let Some(raw) = raw else { return };
        match key {
            "mode" => self.patch(&["video", "replay_buffer", "game_detect_mode"], json!(raw), cx),
            "buffer" => self.patch(&["video", "replay_buffer", "buffer_minutes"], number(Some(raw)), cx),
            "fps" => self.patch(&["video", "fps"], number(Some(raw)), cx),
            "bitrate" => self.patch(&["video", "bitrate_kbps"], number(Some(raw)), cx),
            "encoder" => self.patch(&["video", "encoder"], json!(raw), cx),
            "container" => self.patch(&["video", "container"], json!(raw), cx),
            _ => {}
        }
    }

    fn run(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.hover = None;
        if id == "cycle_target" {
            self.editing_game = !self.editing_game;
        } else if let Some(branch) = id.strip_prefix("branch:") {
            self.branch = BRANCHES.iter().copied().find(|b| *b == branch);
        } else if let Some(rest) = id.strip_prefix("select:") {
            if let Some((key, value)) = rest.split_once(':') {
                self.apply(key, Some(value), cx);
            }
            self.branch = Some("settings");
        } else if let Some(key) = id.strip_prefix("clear:") {
            self.apply(key, None, cx);
            self.branch = Some("settings");
        } else if let Some(folder) = id.strip_prefix("select_folder:") {
            self.folder = (!folder.is_empty()).then(|| folder.to_owned());
            self.branch = Some("record");
        } else if id == "open_gallery" {
            super::desktop::send(Command::Menu("gallery".into()));
            close(window);
            return;
        } else {
            let folder = self.folder.clone();
            close(window);
            let Some(engine) = crate::engine::handle() else { return };
            match capcove_engine::shortcuts::wheel_action(engine, id, folder) {
                Some(capcove_engine::shortcuts::Request::PickWindow { .. }) => super::desktop::send(Command::Pick(true)),
                Some(capcove_engine::shortcuts::Request::PickArea) => super::desktop::send(Command::Pick(false)),
                _ => {}
            }
            return;
        }
        cx.notify();
    }

    /// Wedge index or hub under a window position.
    fn hit(&self, position: gpui::Point<Pixels>, count: usize) -> Option<Option<usize>> {
        let ring = self.ring.get();
        let dx = f32::from(position.x - ring.origin.x) - C;
        let dy = f32::from(position.y - ring.origin.y) - C;
        let distance = (dx * dx + dy * dy).sqrt();
        if distance < R_INNER - 8. {
            return Some(None);
        }
        if !(R_INNER..=R_OUTER).contains(&distance) || count == 0 {
            return None;
        }
        let angle = dx.atan2(-dy).to_degrees().rem_euclid(360.);
        Some(Some(((angle / (360. / count as f32)) as usize).min(count - 1)))
    }
}

const BRANCHES: [&str; 14] = [
    "save_pick",
    "record",
    "settings",
    "mode_pick",
    "buffer_pick",
    "fps_pick",
    "bitrate_pick",
    "container_pick",
    "encoder_pick",
    "encoder_nvenc",
    "encoder_amf",
    "encoder_qsv",
    "encoder_sw",
    "folder_pick",
];

fn game_field(key: &str) -> &'static str {
    match key {
        "mode" => "game_detect_mode",
        "fps" => "fps",
        "bitrate" => "bitrate_kbps",
        "encoder" => "encoder",
        _ => "container",
    }
}

fn polar(angle: f32, radius: f32) -> gpui::Point<Pixels> {
    let a = (angle - 90.).to_radians();
    point(px(C + radius * a.cos()), px(C + radius * a.sin()))
}

fn offset(origin: gpui::Point<Pixels>, p: gpui::Point<Pixels>) -> gpui::Point<Pixels> {
    point(origin.x + p.x, origin.y + p.y)
}

struct Panel {
    dot: u32,
    title: SharedString,
    big: String,
    bitrate: Option<(String, u32)>,
    sub: Option<String>,
    stats: Option<String>,
}

fn panel(panel: Panel) -> impl IntoElement {
    let row = |text: String| {
        div().text_size(px(10.5)).text_color(rgb(0xa8a29e)).whitespace_nowrap().overflow_hidden().text_ellipsis().child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .min_w(px(148.))
        .max_w(px(260.))
        .bg(glass())
        .border_1()
        .border_color(rgba(EDGE))
        .rounded(px(14.))
        .shadow_lg()
        .px(px(14.))
        .py(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().size(px(7.)).rounded_full().bg(rgb(panel.dot)))
                .child(div().text_size(px(10.5)).font_weight(gpui::FontWeight::BOLD).text_color(rgb(0xd6d3d1)).child(panel.title.to_uppercase())),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .child(div().text_size(px(21.)).font_weight(gpui::FontWeight::BOLD).text_color(rgb(0xffffff)).child(panel.big))
                .when_some(panel.bitrate, |el, (text, color)| {
                    el.child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(rgb(color)).child(text))
                }),
        )
        .when_some(panel.sub, |el, sub| el.child(row(sub)))
        .when_some(panel.stats, |el, stats| el.child(row(stats)))
}

fn mbps(kbps: u32) -> Option<String> {
    (kbps > 0).then(|| format!("{:.*} Mbps", if kbps < 10000 { 1 } else { 0 }, kbps as f32 / 1000.))
}

fn target_label(target: &RecordTarget) -> String {
    match target {
        RecordTarget::Window { app, .. } => app.clone(),
        RecordTarget::Area { .. } => t("Area").into(),
        RecordTarget::Monitor => t("Screen").into(),
    }
}

fn joined(parts: &[Option<String>]) -> Option<String> {
    let text = parts.iter().flatten().cloned().collect::<Vec<_>>().join(" · ");
    (!text.is_empty()).then_some(text)
}

fn round_button(on: bool, content: AnyElement, label: &'static str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .size(px(54.))
                .rounded_full()
                .bg(if on { glass_lit() } else { glass() })
                .border_1()
                .border_color(if on { rgba(0x22d3eeb3) } else { rgba(EDGE) })
                .shadow_md()
                .child(content),
        )
        .child(
            div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(if on { 0xe7e5e4 } else { 0x78716c }))
                .child(label),
        )
}

const MONTHS_TR: [&str; 12] =
    ["Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım", "Aralık"];

fn date_line(now: &chrono::DateTime<chrono::Local>) -> String {
    use chrono::Datelike;
    if crate::i18n::is_turkish() {
        format!("{} {} {}", now.day(), MONTHS_TR[now.month0() as usize], now.year())
    } else {
        now.format("%B %-d, %Y").to_string()
    }
}

impl Render for Wheel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.branch != self.shown_branch {
            self.shown_branch = self.branch;
            self.swapped = Some(Instant::now());
        }
        let open = progress(self.opened, 0., OPEN_MS);
        let swap = self.swapped.map_or(1., |at| progress(at, 0., SWAP_MS));
        let label_delay = |i: usize| 90. + i as f32 * 22.;
        let label_alpha = |i: usize| {
            let opening = progress(self.opened, label_delay(i), 220.);
            let swapping = self.swapped.map_or(1., |at| progress(at, 40. + i as f32 * 14., 180.));
            opening.min(swapping)
        };
        let settled = self.opened.elapsed() > Duration::from_millis(900)
            && self.swapped.is_none_or(|at| at.elapsed() > Duration::from_millis(600));
        if !settled {
            window.request_animation_frame();
        }
        // The ring grows into place, and dips slightly when its menu changes.
        let scale = (0.84 + 0.16 * open) * (0.95 + 0.05 * swap);
        let (r_outer, r_inner) = (R_OUTER * scale, R_INNER * scale);

        let actions = self.actions();
        let count = actions.len();
        let step = 360. / count.max(1) as f32;
        let now = chrono::Local::now();
        let unix = now.timestamp();

        let mut left: Vec<Panel> = Vec::new();
        let game = self.data.as_ref().and_then(|d| d.game.clone());
        left.push(Panel {
            dot: 0x78716c,
            title: game.clone().unwrap_or_else(|| t("Desktop").into()).into(),
            big: now.format("%H:%M:%S").to_string(),
            bitrate: None,
            sub: Some(date_line(&now)),
            stats: None,
        });
        let mut right = None;
        if let Some(data) = &self.data {
            if let Some(session) = &data.recording {
                let elapsed = clock(unix - session.started_at);
                let encoder = encoder_label(&str_of(&session.encoder));
                if session.local {
                    let measured = mbps(LOCAL_KBPS.load(Ordering::Relaxed));
                    left.push(Panel {
                        dot: 0xef4444,
                        title: t("Recording").into(),
                        big: elapsed.clone(),
                        bitrate: measured
                            .map(|m| (m, 0x86efac))
                            .or_else(|| mbps(session.bitrate_kbps).map(|m| (m, 0x78716c))),
                        sub: Some(target_label(&session.target)),
                        stats: joined(&[
                            Some(encoder.clone()),
                            Some(format!("{} FPS", session.fps)),
                            resolution_label(&str_of(&session.resolution)).map(Into::into),
                        ]),
                    });
                }
                if session.live {
                    let measured = mbps(STREAM_KBPS.load(Ordering::Relaxed));
                    left.push(Panel {
                        dot: 0xdc2626,
                        title: t("LIVE").into(),
                        big: elapsed,
                        bitrate: measured
                            .map(|m| (m, 0x86efac))
                            .or_else(|| session.live_bitrate_kbps.and_then(mbps).map(|m| (m, 0x78716c))),
                        sub: Some(target_label(&session.target)),
                        stats: joined(&[
                            Some(encoder),
                            session.live_fps.map(|f| format!("{f} FPS")),
                            session.live_resolution.as_ref().and_then(|r| resolution_label(&str_of(r))).map(Into::into),
                        ]),
                    });
                }
            }
            let buffer = &data.buffer;
            if buffer.running {
                let seconds = match buffer.started_at {
                    Some(start) => (unix - start as i64).max(0).min(buffer.max_seconds.map_or(i64::MAX, |m| m as i64)),
                    None => buffer.buffered_seconds as i64,
                };
                right = Some(Panel {
                    dot: 0xf59e0b,
                    title: t("Clipping").into(),
                    big: clock(seconds),
                    bitrate: buffer.bitrate_kbps.and_then(mbps).map(|m| (m, 0x78716c)),
                    sub: Some(buffer.app.clone().unwrap_or_else(|| t("Screen").into())),
                    stats: joined(&[
                        buffer.encoder.as_ref().map(|e| encoder_label(&str_of(e))),
                        buffer.fps.map(|f| format!("{f} FPS")),
                        buffer.resolution.as_ref().and_then(|r| resolution_label(&str_of(r))).map(Into::into),
                    ]),
                });
            }
        }

        let hover = self.hover.filter(|i| actions.get(*i).is_some_and(|a| !a.disabled));
        #[cfg(debug_assertions)]
        let hover = super::store_shots::demo_hover().and_then(|id| actions.iter().position(|a| a.id == id)).or(hover);
        let fills: Vec<(f32, f32, Background)> = actions
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let color = if hover == Some(i) {
                    glass_lit()
                } else if a.active {
                    gradient(0x06b6d433, 0x0e74901f)
                } else {
                    glass()
                };
                (i as f32 * step, (i + 1) as f32 * step, color)
            })
            .collect();
        let lit = hover.map(|i| (i as f32 * step, (i + 1) as f32 * step));
        let ring_cell = self.ring.clone();
        let ring = canvas(
            move |bounds, _, _| ring_cell.set(bounds),
            move |bounds, _, window, _| {
                let o = bounds.origin;
                for (start, end, color) in &fills {
                    let mut path = PathBuilder::fill();
                    path.move_to(offset(o, polar(*start, r_outer)));
                    let large = end - start > 180.;
                    path.arc_to(point(px(r_outer), px(r_outer)), px(0.), large, true, offset(o, polar(*end, r_outer)));
                    path.line_to(offset(o, polar(*end, r_inner)));
                    path.arc_to(point(px(r_inner), px(r_inner)), px(0.), large, false, offset(o, polar(*start, r_inner)));
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, *color);
                    }
                }
                if fills.len() > 1 {
                    for (start, _, _) in &fills {
                        let mut line = PathBuilder::stroke(px(1.));
                        line.move_to(offset(o, polar(*start, r_inner)));
                        line.line_to(offset(o, polar(*start, r_outer)));
                        if let Ok(line) = line.build() {
                            window.paint_path(line, rgba(0xffffff1f));
                        }
                    }
                }
                // A bright rim on the hovered wedge's outer edge.
                if let Some((start, end)) = lit {
                    let rim = r_outer - 1.5;
                    let mut arc = PathBuilder::stroke(px(3.));
                    arc.move_to(offset(o, polar(start + 0.6, rim)));
                    arc.arc_to(point(px(rim), px(rim)), px(0.), end - start > 180., true, offset(o, polar(end - 0.6, rim)));
                    if let Ok(arc) = arc.build() {
                        window.paint_path(arc, rgba(0x67e8f9e6));
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let labels = actions.iter().enumerate().map(|(i, a)| {
            let center = polar(i as f32 * step + step / 2., R_MID * scale);
            let alpha = label_alpha(i);
            let hovered = hover == Some(i);
            let (glyph, text) = if a.disabled {
                (0x57534e, 0x57534e)
            } else if hovered {
                (0x67e8f9, 0xa5f3fc)
            } else if a.danger {
                (0xf87171, 0xf87171)
            } else if a.active {
                (0x67e8f9, 0x67e8f9)
            } else {
                (0xd6d3d1, 0xa8a29e)
            };
            div()
                .absolute()
                .left(center.x - px(60.))
                .top(center.y - px(34.))
                .w(px(120.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .opacity(alpha)
                .child(super::icon(a.icon, 24., glyph))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(text))
                        .text_center()
                        .child(a.label.clone()),
                )
        });

        // The dim behind the wheel fades in.
        let dim = {
            let full = if self.frosted { 0x70 } else { 0xb8 } as f32;
            (full * progress(self.opened, 0., 200.)) as u32
        };
        let editing = self.editing_game();
        let in_settings = self.branch.is_some_and(|b| b == "settings" || parent(b).is_some_and(|p| p != "record"));
        let hub_bottom: SharedString = match (&game, self.branch) {
            (Some(game), Some(_)) if editing && in_settings => game.clone().into(),
            (_, Some(_)) => t("Back").into(),
            _ => t("close").into(),
        };
        let hub = div()
            .absolute()
            .left(px(C - (R_INNER - 8.)))
            .top(px(C - (R_INNER - 8.)))
            .size(px(2. * (R_INNER - 8.)))
            .rounded_full()
            .bg(if self.hub_hover { gradient(0x3a3a44d9, 0x1c1c22e6) } else { gradient(0x30303ad1, 0x16161be0) })
            .border_1()
            .border_color(rgba(if self.hub_hover { 0xffffff47 } else { EDGE }))
            .shadow_lg()
            .opacity(open)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .child(match self.branch {
                Some(_) => super::icon("wheel-back", 18., 0xa8a29e).into_any_element(),
                None => img(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, crate::assets::LOGO.to_vec())))
                    .size(px(30.))
                    .into_any_element(),
            })
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(0xe7e5e4))
                    .child(self.branch.map_or("Capcove", branch_title)),
            )
            .child(div().text_size(px(10.5)).text_color(rgb(0x78716c)).child(hub_bottom));

        let settings_row = self.data.as_ref().map(|data| {
            let flag = |path: &[&str], default: bool| data.settings.bool(path, default);
            let cursor = flag(&["video", "capture_cursor"], true);
            let sound = !flag(&["video", "audio", "system_muted"], false);
            let mic = !flag(&["video", "audio", "mic_muted"], false);
            let resolution = data.video("resolution").and_then(Value::as_str).unwrap_or("native").to_owned();
            let mode = STREAM_MODES[self.stream_mode];
            let toggle = |icon: &'static str, on: bool| {
                let mut el = div().relative().size_full().flex().items_center().justify_center();
                el = el.child(super::icon(icon, 24., if on { 0x67e8f9 } else { 0x78716c }));
                if !on {
                    el = el.child(
                        canvas(
                            |_, _, _| (),
                            |bounds, _, window, _| {
                                let mut line = PathBuilder::stroke(px(2.5));
                                line.move_to(point(bounds.origin.x + px(12.), bounds.origin.y + px(38.)));
                                line.line_to(point(bounds.origin.x + px(38.), bounds.origin.y + px(12.)));
                                if let Ok(line) = line.build() {
                                    window.paint_path(line, rgb(0x78716c));
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    );
                }
                el.into_any_element()
            };
            let value = |text: &str, on: bool| {
                div()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(if on { 0x67e8f9 } else { 0xa8a29e }))
                    .child(text.to_owned())
                    .into_any_element()
            };
            let res_label = resolution_label(&resolution).unwrap_or("Auto");
            let mode_display = match mode {
                "both" => "REC+",
                "stream" => "LIVE",
                _ => "REC",
            };
            let mode_label = match mode {
                "both" => t("Stream + Record"),
                "stream" => t("Stream Only"),
                _ => t("Record Only"),
            };
            div()
                .flex()
                .gap(px(26.))
                .child(round_button(cursor, toggle("wheel-cursor", cursor), t("Cursor")).id("cursor").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.patch(&["video", "capture_cursor"], json!(!cursor), cx);
                    }),
                ))
                .child(round_button(sound, toggle("wheel-speaker", sound), t("Sound")).id("sound").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.patch(&["video", "audio", "system_muted"], json!(sound), cx);
                    }),
                ))
                .child(round_button(mic, toggle("wheel-mic", mic), t("Mic")).id("mic").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.patch(&["video", "audio", "mic_muted"], json!(mic), cx);
                    }),
                ))
                .child({
                    let on = resolution != "native";
                    let next = RESOLUTIONS[(RESOLUTIONS.iter().position(|r| *r == resolution).map_or(0, |i| i + 1)) % RESOLUTIONS.len()];
                    round_button(on, value(res_label, on), t("Quality")).id("quality").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.patch(&["video", "resolution"], json!(next), cx);
                        }),
                    )
                })
                .child({
                    let on = mode != "record";
                    round_button(on, value(mode_display, on), mode_label).id("stream").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.stream_mode = (this.stream_mode + 1) % STREAM_MODES.len();
                            cx.notify();
                        }),
                    )
                })
        });

        let clips = (!self.recent.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(self.recent.iter().map(|clip| {
                    let name = clip.name.clone();
                    div()
                        .id(SharedString::from(format!("clip-{}", clip.name)))
                        .w(px(76.))
                        .h(px(43.))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .bg(glass())
                        .border_1()
                        .border_color(rgba(EDGE))
                        .cursor_pointer()
                        .hover(|s| s.border_color(rgba(0x22d3eed9)))
                        .when_some(clip.thumb.clone(), |el, thumb| el.child(img(thumb).size_full().object_fit(ObjectFit::Cover)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_, _, window, cx| {
                                cx.stop_propagation();
                                super::desktop::send(Command::Play(name.clone()));
                                close(window);
                            }),
                        )
                }))
                .child(
                    div()
                        .id("full-gallery")
                        .size(px(43.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(glass())
                        .border_1()
                        .border_color(rgba(EDGE))
                        .cursor_pointer()
                        .child(super::icon("wheel-gallery", 18., 0xa8a29e))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.run("open_gallery", window, cx);
                            }),
                        ),
                )
        });

        let side = progress(self.opened, 60., 300.);
        let lower = progress(self.opened, 120., 300.);
        let clips_in = progress(self.opened, 170., 300.);
        div()
            .id("wheel")
            .font_family(super::FONT)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(26.))
            .bg(rgba(dim))
            .text_color(rgb(0xe7e5e4))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.back_or_close(window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.back_or_close(window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let actions = this.actions();
                    match this.hit(event.position, actions.len()) {
                        Some(Some(i)) => {
                            if let Some(a) = actions.get(i).filter(|a| !a.disabled) {
                                let id = a.id.clone();
                                this.run(&id, window, cx);
                            }
                        }
                        Some(None) | None => this.back_or_close(window, cx),
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                let hit = this.hit(event.position, count);
                let (hover, hub) = match hit {
                    Some(Some(i)) => (Some(i), false),
                    Some(None) => (None, true),
                    None => (None, false),
                };
                if hover != this.hover || hub != this.hub_hover {
                    this.hover = hover;
                    this.hub_hover = hub;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .absolute()
                    .top(px(28.))
                    .left(px(28. - 24. * (1. - side)))
                    .opacity(side)
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(left.into_iter().map(panel)),
            )
            .when_some(right, |el, right| {
                el.child(div().absolute().top(px(28.)).right(px(28. - 24. * (1. - side))).opacity(side).child(panel(right)))
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .size(px(SIZE))
                    .when(hover.is_some() || self.hub_hover, |el| el.cursor_pointer())
                    .child(div().absolute().size_full().opacity(open).child(ring))
                    .child(
                        div()
                            .absolute()
                            .left(px(C - r_outer - 3.))
                            .top(px(C - r_outer - 3.))
                            .size(px(2. * (r_outer + 3.)))
                            .rounded_full()
                            .border_1()
                            .border_color(rgba(EDGE))
                            .opacity(open),
                    )
                    .children(labels)
                    .child(hub),
            )
            .children(settings_row.map(|row| div().relative().top(px(18. * (1. - lower))).opacity(lower).child(row)))
            .children(clips.map(|row| div().relative().top(px(18. * (1. - clips_in))).opacity(clips_in).child(row)))
    }
}
