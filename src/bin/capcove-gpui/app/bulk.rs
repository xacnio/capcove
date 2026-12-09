//! Multi-selection: floating action bar, right-click bulk menu and the delete confirmation.

use std::path::{Path, PathBuf};

use gpui::{anchored, deferred, div, prelude::*, px, AnyElement, Context, FontWeight, Pixels, Point};
use serde_json::{Map, Value};

use super::{icon, CapcoveApp};
use crate::theme::*;

pub(super) struct BulkMenu {
    pub position: Point<Pixels>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DeleteTarget {
    Local,
    Drive,
    Both,
}

pub(super) struct ConfirmDelete {
    names: Vec<String>,
    target: DeleteTarget,
}

fn config_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("dev.xacnio.capcove"))
}

fn read_map(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Sends `paths` to the Recycle Bin in one shell operation.
fn recycle(paths: &[PathBuf]) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW,
    };

    let mut from: Vec<u16> = Vec::new();
    for path in paths {
        from.extend(path.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0) as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// Deletes the local files of `names` (relative to `root`) and updates metadata the same way
/// the recorder does: YouTube uploads stay as link-only entries, Drive-backed ones keep
/// their record, everything else is forgotten. Returns how many files could not be removed.
fn delete_local(root: &Path, names: &[String], recycle_bin: bool) -> usize {
    let paths: Vec<PathBuf> = names.iter().map(|name| root.join(name)).filter(|path| path.exists()).collect();
    if recycle_bin && !paths.is_empty() {
        recycle(&paths);
    } else {
        for path in &paths {
            let _ = std::fs::remove_file(path);
        }
    }
    let failed = paths.iter().filter(|path| path.exists()).count();

    let Some(dir) = config_dir() else { return failed };
    let uploaded = read_map(&dir.join("uploaded.json"));
    let _ = crate::library::edit_metadata(|meta| {
        for name in names {
            if root.join(name).exists() {
                continue;
            }
            let Some(entry) = meta.get_mut(name) else { continue };
            let kind = entry.get("kind").and_then(Value::as_str);
            if matches!(kind, Some("youtube_live" | "youtube_only")) {
                meta.remove(name);
            } else if entry.get("youtube_video_id").is_some_and(|id| !id.is_null()) {
                if let Some(entry) = entry.as_object_mut() {
                    entry.insert("kind".into(), "youtube_only".into());
                }
            } else if !uploaded.contains_key(&crate::drive::sanitize_filename(name)) && !uploaded.contains_key(name) {
                meta.remove(name);
            }
        }
    });
    failed
}

impl CapcoveApp {
    pub(super) fn open_bulk_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.bulk_menu = Some(BulkMenu { position });
        self.card_menu = None;
        self.menu = None;
        cx.notify();
    }

    pub(super) fn confirm_delete(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.confirm_delete_from(names, DeleteTarget::Local, cx);
    }

    pub(super) fn confirm_delete_from(&mut self, names: Vec<String>, target: DeleteTarget, cx: &mut Context<Self>) {
        self.bulk_menu = None;
        self.card_menu = None;
        if !names.is_empty() {
            self.confirm_delete = Some(ConfirmDelete { names, target });
        }
        cx.notify();
    }

    /// Selected items that can be deleted here; Drive-only cards have nothing local.
    fn selected_names(&self) -> Vec<String> {
        let Some(library) = &self.library else { return Vec::new() };
        library
            .items
            .iter()
            .filter(|item| self.selected.contains(&item.name) && item.hosted != Some(crate::library::Hosted::Drive))
            .map(|item| item.name.clone())
            .collect()
    }

    /// Deletes without asking; used where the item has no local file to lose.
    pub(super) fn delete_now(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.confirm_delete = Some(ConfirmDelete { names, target: DeleteTarget::Local });
        self.run_delete(cx);
    }

    fn run_delete(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm_delete.take() else { return };
        let Some(root) = self.library.as_ref().map(|library| library.root.clone()) else { return };
        let recycle_bin = self.settings.get(&["use_recycle_bin"]).and_then(Value::as_bool).unwrap_or(true);
        for name in &confirm.names {
            self.selected.remove(name);
        }
        self.deleting = confirm.names.iter().cloned().collect();
        let target = confirm.target;
        let remote = if target == DeleteTarget::Local { Vec::new() } else { self.drive_delete_jobs(&confirm.names) };
        let client = self.drive_client();
        let removed_ids: Vec<String> = remote.iter().map(|(_, id)| id.clone()).collect();
        cx.notify();
        self._load = cx.spawn(async move |this, cx| {
            let names = confirm.names;
            let (failed, drive_error) = cx
                .background_spawn(async move {
                    let mut drive_error = None;
                    for (name, id) in &remote {
                        if let Err(err) = crate::drive::delete_file(&client, id, name) {
                            drive_error = Some(err);
                        }
                    }
                    // Drive-only cards keep their metadata only while a copy exists somewhere.
                    let local: Vec<String> = match target {
                        DeleteTarget::Drive => names.into_iter().filter(|name| !root.join(name).exists()).collect(),
                        _ => names,
                    };
                    (delete_local(&root, &local, recycle_bin), drive_error)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.deleting.clear();
                this.removed_drive_ids.extend(removed_ids);
                if failed > 0 {
                    this.show_toast(
                        format!("{failed} file{} could not be deleted", if failed == 1 { "" } else { "s" }),
                        cx,
                    );
                } else if let Some(err) = drive_error {
                    this.show_toast(err, cx);
                }
                this._load = Self::load(cx);
                cx.notify();
            });
        });
    }

    pub(super) fn selection_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.selected.len();
        if count == 0 {
            return None;
        }
        let bar = div()
            .id("selection-bar")
            .occlude()
            .flex()
            .items_center()
            .gap(px(16.))
            .rounded_full()
            .border_1()
            .border_color(a(STONE_700, 0.6))
            .bg(a(STONE_900, 0.95))
            .px(px(24.))
            .py(px(10.))
            .shadow_2xl()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_r_1()
                    .border_color(c(STONE_800))
                    .pr(px(16.))
                    .child(
                        div()
                            .id("selection-clear")
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(c(STONE_800)))
                            .child(icon("x", 12., STONE_400))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_200))
                            .child(format!("{count} selected")),
                    ),
            )
            .child(
                div()
                    .id("selection-delete")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded_full()
                    .bg(a(RED_500, 0.15))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(RED_400))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(RED_500, 0.25)))
                    .child(icon("delete-outline", 13., RED_400))
                    .child("Delete")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let names = this.selected_names();
                        this.confirm_delete(names, cx);
                    })),
            );
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(24.))
                .flex()
                .justify_center()
                .child(bar)
                .into_any_element(),
        )
    }

    pub(super) fn bulk_menu_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.bulk_menu.as_ref()?;
        Some(
            deferred(
                anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("bulk-menu")
                        .occlude()
                        .w(px(224.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(c(STONE_800))
                        .bg(c(STONE_900))
                        .py(px(6.))
                        .child(
                            div()
                                .px(px(14.))
                                .pt(px(4.))
                                .pb(px(6.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(STONE_500))
                                .child(format!("{} SELECTED", self.selected.len())),
                        )
                        .child(div().my(px(4.)).h(px(1.)).bg(c(STONE_800)))
                        .child(
                            div()
                                .id("bulk-delete-local")
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .px(px(14.))
                                .py(px(8.))
                                .text_size(px(13.))
                                .text_color(c(RED_400))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(STONE_800)))
                                .child(icon("hard-drive", 14., RED_400))
                                .child("Delete local copy")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let names = this.selected_names();
                                    this.confirm_delete(names, cx);
                                })),
                        )
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.bulk_menu = None;
                            cx.notify();
                        })),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    pub(super) fn confirm_delete_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.confirm_delete.as_ref()?;
        let place = match confirm.target {
            DeleteTarget::Local => "local",
            DeleteTarget::Drive => "Drive",
            DeleteTarget::Both => "local and Drive",
        };
        let message = match confirm.names.as_slice() {
            [name] => {
                let file = name.rsplit('/').next().unwrap_or(name);
                format!("\"{file}\" will be deleted from {place}. Are you sure?")
            }
            names => format!("{} items will be deleted from {place}. Are you sure?", names.len()),
        };
        let close = || {
            cx.listener(|this: &mut Self, _: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut Context<Self>| {
                this.confirm_delete = None;
                cx.notify();
            })
        };
        let (close_backdrop, close_cancel) = (close(), close());
        let dialog = div()
            .id("confirm-delete")
            .w(px(384.))
            .max_w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(c(STONE_800))
            .bg(c(STONE_900))
            .p(px(20.))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .mb(px(4.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_100))
                    .child("Confirm Delete"),
            )
            .child(div().mb(px(16.)).text_size(px(13.)).text_color(c(STONE_400)).child(message))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("confirm-cancel")
                            .rounded(px(8.))
                            .px(px(14.))
                            .py(px(6.))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_300))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(STONE_800)))
                            .child("Cancel")
                            .on_click(close_cancel),
                    )
                    .child(
                        div()
                            .id("confirm-delete-go")
                            .rounded(px(8.))
                            .px(px(14.))
                            .py(px(6.))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .bg(c(RED_500))
                            .text_color(c(WHITE))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(RED_400)))
                            .child("Delete")
                            .on_click(cx.listener(|this, _, _, cx| this.run_delete(cx))),
                    ),
            );
        Some(
            div()
                .id("confirm-delete-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.6))
                .p(px(24.))
                .child(dialog)
                .on_click(close_backdrop)
                .into_any_element(),
        )
    }
}
