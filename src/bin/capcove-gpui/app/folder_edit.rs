//! Folder create/edit modal and the right-click menu of folder and game tiles.

use crate::i18n::{t, t_message, tf};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    anchored, deferred, div, prelude::*, px, AnyElement, Context, FocusHandle, FontWeight, KeyDownEvent, Pixels, Point,
    SharedString, Window,
};
use serde_json::{Map, Value};

use super::folders::Location;
use super::menus::edit_text;
use super::settings::{button, switch, SelectOption};
use super::{icon, CapcoveApp};
use crate::theme::*;

const AUTO_DELETE_DAYS: [u64; 7] = [1, 3, 7, 14, 30, 60, 90];
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub(super) struct TileMenu {
    target: Location,
    position: Point<Pixels>,
}

pub(super) struct FolderEdit {
    /// `None` when creating.
    id: Option<String>,
    game: Option<String>,
    name: String,
    original_name: String,
    auto_delete_days: Option<u64>,
    never_upload: bool,
    always_keep: bool,
    error: Option<String>,
    pub(super) focus: FocusHandle,
    name_focus: FocusHandle,
}

/// Same file-name cleanup the recorder applies to folder names.
pub(super) fn sanitize(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '<' | '>' | '|' | '"' => out.push('_'),
            c if (c as u32) < 32 || c as u32 == 127 => out.push('_'),
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}' => {}
            '\u{2018}' | '\u{2019}' => out.push('\''),
            c => out.push(c),
        }
    }
    let trimmed = out.trim_end_matches(['.', ' ']).trim_start_matches(' ');
    if trimmed.is_empty() { "file".into() } else { trimmed.into() }
}

fn uuid_v4() -> String {
    let mut b = crate::drive::random_bytes(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Moves every metadata and Drive record under `old/` to `new/`.
fn rekey(old_prefix: &str, new_prefix: &str) {
    use capcove_engine::host::Manager;
    if let Some(app) = crate::engine::handle() {
        app.state::<std::sync::Arc<capcove_engine::meta::MetaStore>>().rekey_prefix(old_prefix, new_prefix);
        app.state::<std::sync::Arc<capcove_engine::sync::SyncState>>().rekey_prefix(old_prefix, new_prefix);
        return;
    }
    let Some(dir) = config_dir() else { return };
    for file in ["metadata.json", "uploaded.json"] {
        rekey_file(&dir.join(file), old_prefix, new_prefix);
    }
}

/// Moves every key under `old/` to `new/` in a JSON object file keyed by relative path.
fn rekey_file(path: &Path, old_prefix: &str, new_prefix: &str) {
    let Ok(Some(Value::Object(map))) = crate::jsonfile::read(path) else { return };
    let old_lead = format!("{old_prefix}/");
    let rekeyed: Map<String, Value> = map
        .into_iter()
        .map(|(key, value)| match key.strip_prefix(&old_lead) {
            Some(rest) => (format!("{new_prefix}/{rest}"), value),
            None => (key, value),
        })
        .collect();
    let _ = crate::jsonfile::write(path, &Value::Object(rekeyed));
}

fn config_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("dev.xacnio.capcove"))
}

impl CapcoveApp {
    fn folder_entries(&self) -> Vec<Value> {
        self.settings.get(&["recording_folders"]).and_then(Value::as_array).cloned().unwrap_or_default()
    }

    fn folder_dir(&self, game: Option<&str>, name: &str) -> Option<PathBuf> {
        let mut dir = self.library.as_ref()?.root.clone();
        if let Some(game) = game {
            dir = dir.join(sanitize(game));
        }
        Some(dir.join(name))
    }

    pub(super) fn open_tile_menu(&mut self, target: Location, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.tile_menu = Some(TileMenu { target, position });
        self.card_menu = None;
        self.menu = None;
        cx.notify();
    }

    pub(super) fn open_folder_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let game = self.location().game.clone();
        self.show_folder_edit(None, game, String::new(), None, false, false, window, cx);
    }

    fn open_folder_settings(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.folder_entries().into_iter().find(|f| f["id"].as_str() == Some(id)) else { return };
        let text = |key: &str| entry[key].as_str().map(str::to_owned);
        self.show_folder_edit(
            Some(id.to_owned()),
            text("game"),
            text("name").unwrap_or_default(),
            entry["auto_delete_days"].as_u64(),
            entry["never_upload_to_drive"].as_bool().unwrap_or(false),
            entry["always_keep"].as_bool().unwrap_or(false),
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_folder_edit(
        &mut self,
        id: Option<String>,
        game: Option<String>,
        name: String,
        auto_delete_days: Option<u64>,
        never_upload: bool,
        always_keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = FolderEdit {
            id,
            game,
            original_name: name.clone(),
            name,
            auto_delete_days,
            never_upload,
            always_keep,
            error: None,
            focus: cx.focus_handle(),
            name_focus: cx.focus_handle(),
        };
        window.focus(&state.name_focus);
        self.folder_edit = Some(state);
        cx.notify();
    }

    fn validate_folder_name(&self, name: &str, game: Option<&str>, except: Option<&str>) -> Result<(), String> {
        let stem = name.split('.').next().unwrap_or(name);
        if RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r)) {
            return Err(tf("\"{}\" is a reserved Windows name and can't be used for a folder", &[&name]));
        }
        let library = self.library.as_ref();
        let is_game_folder = library.is_some_and(|l| l.items.iter().any(|i| i.app.as_deref().is_some_and(|app| sanitize(app).eq_ignore_ascii_case(name))))
            || self.games.as_ref().is_some_and(|g| g.rows.iter().any(|row| sanitize(&row.name).eq_ignore_ascii_case(name)));
        if game.is_none() && is_game_folder {
            return Err(format!("\"{name}\" is already used as a game's own recordings folder"));
        }
        let duplicate = self.folder_entries().iter().any(|f| {
            f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
                && f["game"].as_str() == game
                && f["id"].as_str() != except
        });
        if duplicate {
            return Err("A folder with that name already exists".into());
        }
        Ok(())
    }

    fn save_folder_edit(&mut self) -> Result<(), String> {
        let state = self.folder_edit.as_ref().ok_or("closed")?;
        let name = sanitize(state.name.trim());
        if state.name.trim().is_empty() {
            return Err(t("Folder name can't be empty").into());
        }
        let game = state.game.clone().filter(|g| !g.trim().is_empty());
        self.validate_folder_name(&name, game.as_deref(), state.id.as_deref())?;
        let mut entries = self.folder_entries();

        match state.id.clone() {
            None => {
                let dir = self.folder_dir(game.as_deref(), &name).ok_or("The library isn't loaded yet")?;
                std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
                entries.push(serde_json::json!({
                    "id": uuid_v4(),
                    "name": name,
                    "game": game,
                    "auto_delete_days": null,
                    "never_upload_to_drive": false,
                    "always_keep": false,
                }));
            }
            Some(id) => {
                let old_name = state.original_name.clone();
                if name != old_name {
                    let old_dir = self.folder_dir(game.as_deref(), &old_name).ok_or("The library isn't loaded yet")?;
                    let new_dir = self.folder_dir(game.as_deref(), &name).ok_or("The library isn't loaded yet")?;
                    if old_dir.exists() {
                        std::fs::rename(&old_dir, &new_dir).map_err(|err| err.to_string())?;
                        let base = game.as_deref().map(|g| format!("{}/", sanitize(g))).unwrap_or_default();
                        rekey(&format!("{base}{old_name}"), &format!("{base}{name}"));
                    } else {
                        std::fs::create_dir_all(&new_dir).map_err(|err| err.to_string())?;
                    }
                }
                let entry = entries.iter_mut().find(|f| f["id"].as_str() == Some(id.as_str())).ok_or("Folder not found")?;
                entry["name"] = Value::from(name);
                entry["auto_delete_days"] = state.auto_delete_days.map_or(Value::Null, Value::from);
                entry["never_upload_to_drive"] = Value::from(state.never_upload);
                entry["always_keep"] = Value::from(state.always_keep);
            }
        }
        self.settings.set(&["recording_folders"], Value::Array(entries)).map_err(|err| err.to_string())
    }

    fn submit_folder_edit(&mut self, cx: &mut Context<Self>) {
        match self.save_folder_edit() {
            Ok(()) => {
                self.folder_edit = None;
                self._load = Self::load(cx);
            }
            Err(err) => {
                if let Some(state) = &mut self.folder_edit {
                    state.error = Some(err);
                }
            }
        }
        cx.notify();
    }

    /// Drops the folder's rules only; its directory and recordings stay.
    fn delete_folder_edit(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.folder_edit.as_ref().and_then(|s| s.id.clone()) else { return };
        let mut entries = self.folder_entries();
        entries.retain(|f| f["id"].as_str() != Some(id.as_str()));
        match self.settings.set(&["recording_folders"], Value::Array(entries)) {
            Ok(()) => {
                self.folder_edit = None;
                if self.location().folder.as_deref() == Some(id.as_str()) {
                    let game = self.location().game.clone();
                    self.navigate(Location { game, folder: None }, cx);
                }
                self._load = Self::load(cx);
            }
            Err(err) => {
                if let Some(state) = &mut self.folder_edit {
                    state.error = Some(err.to_string());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn tile_menu_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.tile_menu.as_ref()?;
        let target = menu.target.clone();
        let folder_id = target.folder.clone();
        let dir = match &folder_id {
            Some(id) => {
                let folder = self.library.as_ref()?.folders.iter().find(|f| &f.id == id)?;
                self.folder_dir(folder.game.as_deref(), &folder.name)
            }
            None => self.library.as_ref().zip(target.game.as_ref()).map(|(l, g)| l.root.join(sanitize(g))),
        };
        let entry = |id: &'static str, icon_name: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(8.))
                .text_size(px(12.))
                .text_color(c(STONE_200))
                .cursor_pointer()
                .hover(|s| s.bg(a(WHITE, 0.08)))
                .child(icon(icon_name, 13., ACCENT_400))
                .child(t(label))
        };
        let settings_label = if folder_id.is_some() { t("Folder settings") } else { t("Game settings") };
        Some(
            deferred(
                anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("tile-menu")
                        .occlude()
                        .w(px(192.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(a(WHITE, 0.12))
                        .bg(super::glass::sheet())
                        .py(px(6.))
                        .shadow_2xl()
                        .child(entry("tile-explorer", "folder", t("Open in Explorer")).on_click(cx.listener(move |this, _, _, cx| {
                            this.tile_menu = None;
                            if let Some(dir) = &dir {
                                let _ = std::fs::create_dir_all(dir);
                                cx.open_with_system(dir);
                            }
                            cx.notify();
                        })))
                        .child(entry("tile-settings", "gear", settings_label).on_click(cx.listener(move |this, _, window, cx| {
                            this.tile_menu = None;
                            match (&target.folder, &target.game) {
                                (Some(id), _) => this.open_folder_settings(id, window, cx),
                                (None, Some(game)) => {
                                    this.load_games(cx);
                                    this.game_detail = Some(game.clone());
                                    window.focus(&this.game_detail_focus);
                                }
                                (None, None) => {}
                            }
                            cx.notify();
                        })))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.tile_menu = None;
                            cx.notify();
                        })),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn folder_rule(label: &'static str, hint: &'static str, control: AnyElement) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(c(STONE_300)).child(t(label)))
                    .child(div().text_size(px(11.)).text_color(c(STONE_500)).child(t(hint))),
            )
            .child(div().flex_none().child(control))
            .into_any_element()
    }

    fn folder_rules(&self, state: &FolderEdit, cx: &mut Context<Self>) -> AnyElement {
        let days_label = |days: Option<u64>| match days {
            None => t("Never").to_owned(),
            Some(n) => format!("{n} day{}", if n == 1 { "" } else { "s" }),
        };
        let options: Vec<SelectOption> = std::iter::once(None)
            .chain(AUTO_DELETE_DAYS.map(Some))
            .map(|days| {
                let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| {
                    if let Some(state) = &mut this.folder_edit {
                        state.auto_delete_days = days;
                    }
                });
                (SharedString::from(days_label(days)), state.auto_delete_days == days, pick)
            })
            .collect();
        let select = self.select("folder-auto-delete".into(), 110., days_label(state.auto_delete_days).into(), options, cx);
        let auto_delete = if state.always_keep { div().opacity(0.4).child(select).into_any_element() } else { select };
        let toggle = |id: &'static str, on: bool, set: fn(&mut FolderEdit)| {
            switch(id.into(), on)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(state) = &mut this.folder_edit {
                        set(state);
                    }
                    cx.notify();
                }))
                .into_any_element()
        };
        div()
            .mb(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .border_t_1()
            .border_color(a(WHITE, 0.08))
            .pt(px(12.))
            .child(Self::folder_rule(
                t("Auto-delete after"),
                t("Applies regardless of the global storage limit — a folder-specific rule you set on purpose."),
                auto_delete,
            ))
            .child(Self::folder_rule(
                t("Don't auto-upload to Drive"),
                t("Recordings in this folder aren't uploaded automatically — you can still upload any of them manually whenever you want."),
                toggle("folder-never-upload", state.never_upload, |s| s.never_upload = !s.never_upload),
            ))
            .child(Self::folder_rule(
                t("Always keep"),
                t("Exempts this folder from every auto-delete — the global storage limit and its own auto-delete-after-days alike."),
                toggle("folder-always-keep", state.always_keep, |s| s.always_keep = !s.always_keep),
            ))
            .into_any_element()
    }

    pub(super) fn folder_edit_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.folder_edit.as_ref()?;
        let creating = state.id.is_none();
        let focused = state.name_focus.is_focused(window);
        let ready = !state.name.trim().is_empty();
        let scope = match &state.game {
            Some(game) => div().flex().items_center().gap(px(6.)).child(icon("monitor", 12., STONE_500)).child(tf("Only for {}", &[&game])),
            None => div().flex().items_center().gap(px(6.)).child(icon("folder", 12., STONE_500)).child(t("Available for any game")),
        };
        let name_input = div()
            .id("folder-name")
            .track_focus(&state.name_focus)
            .mb(px(12.))
            .w_full()
            .h(px(34.))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
            .bg(a(WHITE, 0.08))
            .px(px(12.))
            .text_size(px(14.))
            .cursor_text()
            .when(state.name.is_empty() && !focused, |s| s.child(div().text_color(c(STONE_500)).child(t("Folder name (e.g. Highlights)"))))
            .when(!state.name.is_empty() || focused, |s| s.child(div().whitespace_nowrap().text_color(c(STONE_100)).child(state.name.clone())))
            .when(focused, |s| s.child(div().w(px(1.)).h(px(16.)).flex_none().bg(c(STONE_100))))
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(state) = &this.folder_edit {
                    window.focus(&state.name_focus);
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.submit_folder_edit(cx),
                    "escape" => {
                        this.folder_edit = None;
                        this.settings_popover = None;
                        cx.notify();
                    }
                    _ => {}
                }
                if matches!(event.keystroke.key.as_str(), "enter" | "escape") {
                    cx.stop_propagation();
                    return;
                }
                let Some(state) = &mut this.folder_edit else { return };
                if edit_text(&mut state.name, event, window, cx) {
                    state.error = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }));
        let close = || {
            cx.listener(|this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.folder_edit = None;
                this.settings_popover = None;
                cx.notify();
            })
        };
        let (close_x, close_cancel, close_backdrop) = (close(), close(), close());
        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .pt(px(4.))
            .child(if creating {
                div().into_any_element()
            } else {
                div()
                    .id("folder-delete")
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_500))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(RED_400)))
                    .child(t("Delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete_folder_edit(cx)))
                    .into_any_element()
            })
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("folder-cancel")
                            .rounded(px(8.))
                            .px(px(14.))
                            .py(px(6.))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_300))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(t("Cancel"))
                            .on_click(close_cancel),
                    )
                    .child(
                        button("folder-save", if creating { t("Create") } else { t("Save") }, true)
                            .when(!ready, |s| s.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.submit_folder_edit(cx))),
                    ),
            );
        let dialog = div()
            .id("folder-edit")
            .w(px(384.))
            .max_w_full()
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .p(px(20.))
            .shadow_2xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .mb(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_100))
                            .child(if creating { t("New folder") } else { t("Edit folder") }),
                    )
                    .child(
                        div()
                            .id("folder-edit-close")
                            .rounded(px(4.))
                            .p(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(icon("x", 16., STONE_500))
                            .on_click(close_x),
                    ),
            )
            .child(div().mb(px(12.)).text_size(px(12.)).text_color(c(STONE_500)).child(scope))
            .child(name_input)
            .when(!creating, |s| s.child(self.folder_rules(state, cx)))
            .when_some(state.error.clone(), |s, err| s.child(div().mb(px(8.)).text_size(px(12.)).text_color(c(RED_400)).child(t_message(&err))))
            .child(footer);
        Some(
            div()
                .id("folder-edit-backdrop")
                .track_focus(&state.focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(24.))
                .child(dialog)
                .on_click(close_backdrop)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.folder_edit = None;
                        this.settings_popover = None;
                        cx.notify();
                    }
                }))
                .into_any_element(),
        )
    }
}
