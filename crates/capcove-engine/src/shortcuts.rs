//! What shortcuts and tray entries do, independent of how the UI shows them.

use std::sync::Arc;

use crate::config::{ConfigStore, ShortcutAction, ShortcutCapture, ShortcutSlot};
use crate::host::{async_runtime, AppHandle, Emitter, Manager};
use crate::recording::RecordingManager;

/// Work the UI has to finish with a window of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    PickWindow { multi_monitor: bool },
    PickArea,
    Wheel,
}

/// Runs a shortcut slot: saves the replay, stops a running recording, or
/// starts one. Window and area recordings need a picker from the UI first.
pub fn run_slot(app: &AppHandle, slot: &ShortcutSlot) -> Option<Request> {
    if slot.actions.contains(&ShortcutAction::OpenWheel) {
        return Some(Request::Wheel);
    }
    if slot.actions.contains(&ShortcutAction::SaveReplay) {
        save_replay(app, slot.clip_seconds);
        return None;
    }
    if app.state::<Arc<RecordingManager>>().is_recording() {
        stop_recording(app);
        return None;
    }
    match slot.capture {
        ShortcutCapture::RecordWindow => Some(Request::PickWindow { multi_monitor: slot.multi_monitor }),
        ShortcutCapture::RecordArea => Some(Request::PickArea),
        ShortcutCapture::RecordMonitor => {
            let app = app.clone();
            async_runtime::spawn(async move {
                if let Err(e) = crate::recording::start_monitor_recording(&app).await {
                    crate::notify_error(&app, &e);
                }
            });
            None
        }
    }
}

pub fn run_slot_id(app: &AppHandle, id: &str) -> Option<Request> {
    let settings = app.state::<Arc<ConfigStore>>().get();
    let slot = settings.shortcuts.iter().find(|s| s.id == id)?;
    run_slot(app, slot)
}

/// Saves the replay buffer, or its newest `seconds`, in the background.
pub fn save_replay(app: &AppHandle, seconds: Option<u32>) {
    let app = app.clone();
    async_runtime::spawn_blocking(move || {
        if let Err(e) = crate::recording::replay_buffer::save_replay(&app, seconds) {
            crate::notify_error(&app, &e);
        }
    });
}

/// A clip length like "5 min" or "30 s", with the given unit names.
pub fn clip_length_label(seconds: u32, minutes: &str, secs: &str) -> String {
    if seconds >= 60 && seconds.is_multiple_of(60) {
        format!("{} {minutes}", seconds / 60)
    } else {
        format!("{seconds} {secs}")
    }
}

pub fn stop_recording(app: &AppHandle) {
    let app = app.clone();
    async_runtime::spawn_blocking(move || {
        if let Err(e) = crate::recording::stop_recording(&app) {
            log::warn!("failed to stop recording: {e}");
        }
    });
}

pub fn open_recordings_folder(app: &AppHandle) {
    let dir = app.state::<Arc<ConfigStore>>().get().resolved_recordings_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = crate::host::open(&dir.to_string_lossy());
}

pub fn sync_now(app: &AppHandle) {
    crate::sync::scan_and_enqueue(app);
}

pub fn toggle_hotkeys(app: &AppHandle) {
    let config = app.state::<Arc<ConfigStore>>();
    let mut settings = config.get();
    settings.hotkeys_enabled = !settings.hotkeys_enabled;
    let _ = config.save(settings);
    let _ = app.emit("settings-changed", ());
}

/// Hotkeys to register: combo and slot id.
pub fn hotkeys(app: &AppHandle) -> Vec<(String, String)> {
    let settings = app.state::<Arc<ConfigStore>>().get();
    if !settings.hotkeys_enabled {
        return Vec::new();
    }
    settings
        .shortcuts
        .iter()
        .filter(|slot| !slot.combo.trim().is_empty())
        .map(|slot| (slot.combo.clone(), slot.id.clone()))
        .collect()
}

#[derive(Clone, Debug)]
pub enum MenuEntry {
    Item { id: String, label: String, accelerator: String, enabled: bool },
    Check { id: String, label: String, checked: bool },
    Separator,
}

#[derive(serde::Deserialize)]
struct Locale {
    open_gallery: String,
    open_folder: String,
    sync_now: String,
    settings: String,
    shortcuts_enabled: String,
    quit: String,
    capture_record_window: String,
    capture_record_area: String,
    capture_record_monitor: String,
    action_save_replay: String,
    action_open_wheel: String,
    recording_status: String,
    minutes: String,
    seconds: String,
}

fn locale(language: &str) -> &'static Locale {
    static ALL: std::sync::LazyLock<std::collections::HashMap<String, Locale>> =
        std::sync::LazyLock::new(|| serde_json::from_str(include_str!("../locales/tray.json")).expect("tray locale"));
    ALL.get(language).unwrap_or_else(|| &ALL["en"])
}

fn slot_label(slot: &ShortcutSlot, loc: &Locale) -> String {
    if !slot.label.trim().is_empty() {
        return slot.label.clone();
    }
    if slot.actions.contains(&ShortcutAction::SaveReplay) {
        return match slot.clip_seconds {
            Some(seconds) => format!("{} ({})", loc.action_save_replay, clip_length_label(seconds, &loc.minutes, &loc.seconds)),
            None => loc.action_save_replay.clone(),
        };
    }
    if slot.actions.contains(&ShortcutAction::OpenWheel) {
        return loc.action_open_wheel.clone();
    }
    match slot.capture {
        ShortcutCapture::RecordWindow => loc.capture_record_window.clone(),
        ShortcutCapture::RecordArea => loc.capture_record_area.clone(),
        ShortcutCapture::RecordMonitor => loc.capture_record_monitor.clone(),
    }
}

/// The tray menu, in the order the previous release used.
pub fn tray_menu(app: &AppHandle) -> Vec<MenuEntry> {
    let settings = app.state::<Arc<ConfigStore>>().get();
    let loc = locale(&settings.language);
    let item = |id: &str, label: &str| MenuEntry::Item {
        id: id.to_owned(),
        label: label.to_owned(),
        accelerator: String::new(),
        enabled: true,
    };
    let mut entries = Vec::new();
    if let Some(session) = app.state::<Arc<RecordingManager>>().current_session() {
        let elapsed = (chrono::Utc::now().timestamp() - session.started_at).max(0);
        entries.push(MenuEntry::Item {
            id: "recording_status".into(),
            label: format!("● {} · {:02}:{:02}", loc.recording_status, elapsed / 60, elapsed % 60),
            accelerator: String::new(),
            enabled: false,
        });
        entries.push(MenuEntry::Separator);
    }
    let slots: Vec<MenuEntry> = settings
        .shortcuts
        .iter()
        .filter(|slot| slot.show_in_menu)
        .map(|slot| MenuEntry::Item {
            id: format!("slot:{}", slot.id),
            label: slot_label(slot, loc),
            accelerator: slot.combo.clone(),
            enabled: true,
        })
        .collect();
    if !slots.is_empty() {
        entries.extend(slots);
        entries.push(MenuEntry::Separator);
    }
    entries.extend([
        item("folder", &loc.open_folder),
        item("sync_now", &loc.sync_now),
        MenuEntry::Separator,
        MenuEntry::Check { id: "hotkeys_toggle".into(), label: loc.shortcuts_enabled.clone(), checked: settings.hotkeys_enabled },
        MenuEntry::Separator,
        item("gallery", &loc.open_gallery),
        MenuEntry::Separator,
        item("settings", &loc.settings),
        item("quit", &loc.quit),
    ]);
    entries
}

fn spawn_result<F>(app: &AppHandle, task: impl FnOnce(AppHandle) -> F + Send + 'static)
where
    F: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    let app = app.clone();
    async_runtime::spawn(async move {
        if let Err(e) = task(app.clone()).await {
            crate::notify_error(&app, &e);
        }
    });
}

fn is_recording(app: &AppHandle) -> bool {
    app.state::<Arc<RecordingManager>>().is_recording()
}

/// Runs a wheel wedge. `folder` overrides the recording folder for actions
/// that start a recording directly.
pub fn wheel_action(app: &AppHandle, action: &str, folder: Option<String>) -> Option<Request> {
    use crate::games_db::GamesDb;
    use crate::recording::{self, replay_buffer};
    let target = || app.state::<Arc<GamesDb>>().current_target();
    match action {
        "save_replay" => save_replay(app, None),
        _ if action.starts_with("save_replay:") => {
            save_replay(app, action["save_replay:".len()..].parse().ok());
        }
        "toggle_recording" if is_recording(app) => stop_recording(app),
        "toggle_recording" => spawn_result(app, |app| async move {
            recording::start_monitor_recording(&app).await.map(drop)
        }),
        "toggle_local_recording" => spawn_result(app, |app| async move {
            recording::toggle_local_recording(&app).await.map(drop)
        }),
        "toggle_live_streaming" => spawn_result(app, |app| async move {
            recording::toggle_live_streaming(&app).await.map(drop)
        }),
        "toggle_buffer" => {
            if app.state::<Arc<replay_buffer::ReplayBufferManager>>().is_running() {
                let app = app.clone();
                async_runtime::spawn_blocking(move || {
                    let _ = replay_buffer::stop_replay_buffer(&app);
                });
            } else {
                // The detected game wins over the default target; the wheel has focus now.
                let target = target().map(|t| crate::config::ReplayBufferTarget::SpecificWindow {
                    hwnd: t.hwnd,
                    title: t.title,
                    app: t.app,
                });
                spawn_result(app, |app| async move { replay_buffer::start_replay_buffer_with_target(&app, target).await });
            }
        }
        "record_window" => return Some(Request::PickWindow { multi_monitor: true }),
        "record_area" => return Some(Request::PickArea),
        "record_monitor_live" | "record_monitor_stream_only" if !is_recording(app) => {
            let local = action == "record_monitor_live";
            spawn_result(app, move |app| async move {
                let live = recording::try_start_live_broadcast(&app, None).await;
                // Stream only: without a broadcast nothing starts.
                if live.is_none() && !local {
                    return Ok(());
                }
                recording::start_monitor_recording_live(&app, live, folder, local).await.map(drop)
            });
        }
        "record_session" | "record_session_live" | "record_session_stream_only" => {
            let t = target()?;
            if action != "record_session" && is_recording(app) {
                return None;
            }
            let stream = action != "record_session";
            let local = action != "record_session_stream_only";
            spawn_result(app, move |app| async move {
                let live = if stream { recording::try_start_live_broadcast(&app, Some(&t.app)).await } else { None };
                if stream && live.is_none() && !local {
                    return Ok(());
                }
                recording::start_window_recording_live(&app, t.hwnd, t.title, t.app, live, folder, local, false)
                    .await
                    .map(drop)
            });
        }
        _ => {}
    }
    None
}

/// What the recorder bar records.
#[derive(Clone, Debug)]
pub enum Capture {
    Area { x: i32, y: i32, w: u32, h: u32 },
    Window { hwnd: u32, title: String, app: String },
    Monitor,
}

/// Starts a recorder bar recording; `live` also starts a broadcast and falls
/// back to a local-only recording when that fails.
pub fn start_capture(app: &AppHandle, capture: Capture, live: bool) {
    use crate::recording;
    spawn_result(app, move |app| async move {
        let broadcast = if live { recording::try_start_live_broadcast(&app, None).await } else { None };
        let result = match capture {
            Capture::Area { x, y, w, h } => recording::start_area_recording_live(&app, x, y, w, h, broadcast).await,
            // Picked by hand, so its own audio is always captured.
            Capture::Window { hwnd, title, app: name } => {
                recording::start_window_recording_live(&app, hwnd, title, name, broadcast, None, true, true).await
            }
            Capture::Monitor => recording::start_monitor_recording_live(&app, broadcast, None, true).await,
        };
        result.map(drop).map_err(|e| format!("Could not start recording: {e}"))
    });
}
