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
        let app = app.clone();
        async_runtime::spawn_blocking(move || {
            if let Err(e) = crate::recording::replay_buffer::save_replay(&app) {
                crate::notify_error(&app, &e);
            }
        });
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
        return loc.action_save_replay.clone();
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
