//! Tray and window requests from the engine; the UI owns the tray icon and
//! windows and reacts to these events.

use crate::host::{AppHandle, Emitter};

pub fn refresh_tray_menu(app: &AppHandle) {
    let _ = app.emit("tray-refresh", ());
}

pub fn set_tray_recording(app: &AppHandle, on: bool) {
    let _ = app.emit("tray-recording", on);
}

pub fn set_tray_buffering(app: &AppHandle, on: bool) {
    let _ = app.emit("tray-buffering", on);
}

pub fn show_main(app: &AppHandle) {
    let _ = app.emit("show-main", ());
}
