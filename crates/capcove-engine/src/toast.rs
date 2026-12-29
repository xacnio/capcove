//! Corner toasts, drawn by `toast_native`, gated per category by settings.

use std::sync::Arc;

use crate::config::ConfigStore;
use crate::host::{AppHandle, Manager};

/// What a toast is about, so one kind can be silenced. `General` always shows.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastCategory {
    Recording,
    Session,
    Stream,
    Buffer,
    Clip,
    General,
}

impl ToastCategory {
    pub(crate) fn enabled(self, app: &AppHandle) -> bool {
        let cats = app.state::<Arc<ConfigStore>>().get().video.toast_categories;
        match self {
            ToastCategory::Recording => cats.recording,
            ToastCategory::Session => cats.session,
            ToastCategory::Stream => cats.stream,
            ToastCategory::Buffer => cats.buffer,
            ToastCategory::Clip => cats.clip,
            ToastCategory::General => true,
        }
    }
}

pub fn preload(app: &AppHandle) {
    #[cfg(windows)]
    crate::toast_native::preload(app);
}

pub fn apply_capture_hidden(app: &AppHandle, hidden: bool) {
    #[cfg(windows)]
    crate::toast_native::apply_capture_hidden(app, hidden);
}

static TRANSLATOR: std::sync::OnceLock<fn(&str) -> String> = std::sync::OnceLock::new();

/// The UI's translation of toast text. Without one, toasts stay in English.
pub fn set_translator(translate: fn(&str) -> String) {
    let _ = TRANSLATOR.set(translate);
}

fn translated(text: &str) -> String {
    TRANSLATOR.get().map_or_else(|| text.to_owned(), |translate| translate(text))
}

pub fn show(app: &AppHandle, kind: &str, category: ToastCategory, title: &str, body: &str) {
    show_with_icon(app, kind, category, title, body, None);
}

pub fn show_with_icon(app: &AppHandle, kind: &str, category: ToastCategory, title: &str, body: &str, icon: Option<String>) {
    #[cfg(windows)]
    crate::toast_native::show_with_icon(app, kind, category, &translated(title), &translated(body), icon);
}

/// `body` is the game's name, shown as is.
pub fn show_for_game(app: &AppHandle, kind: &str, category: ToastCategory, title: &str, body: &str, game_name: &str) {
    #[cfg(windows)]
    crate::toast_native::show_for_game(app, kind, category, &translated(title), body, game_name);
}
