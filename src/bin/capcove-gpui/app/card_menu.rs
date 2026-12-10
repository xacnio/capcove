//! Per-video context menu and the details dialog.

use crate::i18n::t;
use gpui::{
    anchored, deferred, div, img, prelude::*, px, AnyElement, ClipboardItem, Context, ElementId, FontWeight,
    KeyDownEvent, MouseDownEvent, ObjectFit, Pixels, Point, SharedString, Window,
};

use super::bulk::DeleteTarget;
use super::folders::Location;
use super::{icon, CapcoveApp, View};
use crate::format;
use crate::library::{Hosted, Kind, VideoItem};
use crate::theme::*;

pub(super) struct CardMenu {
    pub name: String,
    pub position: Point<Pixels>,
    tags_open: bool,
}

const ITEM_H: f32 = 32.;
const SEPARATOR_H: f32 = 9.;
const MENU_W: f32 = 224.;
const FLYOUT_W: f32 = 200.;
const FLYOUT_MAX_H: f32 = 260.;
const GAP: f32 = 4.;
const MARGIN: f32 = 8.;

enum Action {
    OpenUrl(String),
    Copy(String),
    Details,
    Reveal,
    ShowInFolderView,
    Delete,
    Tags,
    UploadYoutube,
    RemoveFromList,
    UploadDrive,
    DownloadDrive,
    DeleteFrom(DeleteTarget),
}

impl CapcoveApp {
    pub(super) fn open_card_menu(&mut self, name: String, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.selected.len() > 1 && self.selected.contains(&name) {
            self.open_bulk_menu(position, cx);
            return;
        }
        self.card_menu = Some(CardMenu { name, position, tags_open: false });
        self.menu = None;
        cx.notify();
    }

    fn item(&self, name: &str) -> Option<&VideoItem> {
        self.library.as_ref()?.items.iter().find(|item| item.name == name)
    }

    pub(super) fn card_menu_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.card_menu.as_ref()?;
        let item = self.item(&menu.name)?;

        let mut entries: Vec<Option<(&'static str, &'static str, u32, Action)>> = Vec::new();
        let hosted = item.hosted.is_some();
        let drive_only = item.hosted == Some(Hosted::Drive);
        if item.youtube_id.is_none() && !drive_only {
            entries.push(Some(("youtube", t("Upload to YouTube"), ACCENT_300, Action::UploadYoutube)));
            entries.push(None);
        }
        if let Some(id) = &item.youtube_id {
            entries.push(Some((
                "youtube",
                t("Open on YouTube"),
                ACCENT_300,
                Action::OpenUrl(format!("https://youtube.com/watch?v={id}")),
            )));
            entries.push(Some((
                "youtube",
                t("Open in YT Studio"),
                STONE_200,
                Action::OpenUrl(format!("https://studio.youtube.com/video/{id}/edit")),
            )));
            entries.push(None);
        }
        let busy = self.transfers.contains_key(&item.name);
        if drive_only && !busy {
            entries.push(Some(("download", t("Download to device"), ACCENT_300, Action::DownloadDrive)));
        }
        if !hosted && item.drive_id.is_none() && self.drive_connected && !busy {
            entries.push(Some(("cloud-upload", t("Upload to Drive"), STONE_200, Action::UploadDrive)));
        }
        if let Some(url) = item.drive_url() {
            entries.push(Some(("external", t("Open in Drive"), STONE_200, Action::OpenUrl(url.clone()))));
            entries.push(Some(("link", t("Copy Drive link"), STONE_200, Action::Copy(url))));
        }
        if matches!(entries.last(), Some(Some(_))) {
            entries.push(None);
        }
        if item.on_youtube_only() {
            entries.push(Some(("delete-outline", t("Remove from list"), RED_400, Action::RemoveFromList)));
            entries.push(None);
        }
        entries.push(Some(("tag", t("Tags"), STONE_200, Action::Tags)));
        entries.push(Some(("info", t("Details"), STONE_200, Action::Details)));
        if !hosted {
            entries.push(None);
            entries.push(Some(("folder", t("Show in Folder"), STONE_200, Action::Reveal)));
            if self.view == View::Gallery {
                entries.push(Some(("folders", t("Show in Folder View"), STONE_200, Action::ShowInFolderView)));
            }
            entries.push(None);
            entries.push(Some(("hard-drive", t("Delete local copy"), RED_400, Action::Delete)));
            if item.drive_id.is_some() && !busy {
                entries.push(Some(("cloud", t("Remove Drive backup"), RED_400, Action::DeleteFrom(DeleteTarget::Drive))));
                entries.push(None);
                entries.push(Some(("delete-outline", t("Delete everywhere"), RED_400, Action::DeleteFrom(DeleteTarget::Both))));
            }
        }
        if drive_only && !busy {
            entries.push(None);
            entries.push(Some(("delete-outline", t("Delete from Drive"), RED_400, Action::DeleteFrom(DeleteTarget::Drive))));
        }

        let tags_top = 6.
            + entries
                .iter()
                .take_while(|entry| !matches!(entry, Some((_, _, _, Action::Tags))))
                .map(|entry| if entry.is_some() { ITEM_H } else { SEPARATOR_H })
                .sum::<f32>();
        let tags_open = menu.tags_open;
        // Where the menu lands once kept inside the window, so the flyout can be placed
        // without resizing the menu (which would move it).
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let menu_h = 12.
            + entries.iter().map(|entry| if entry.is_some() { ITEM_H } else { SEPARATOR_H }).sum::<f32>();
        let menu_x = f32::from(menu.position.x).min(vw - MARGIN - MENU_W).max(MARGIN);
        let menu_y = f32::from(menu.position.y).min(vh - MARGIN - menu_h).max(MARGIN);
        let tag_count = self.library.as_ref().map_or(0, |library| library.tags.len()).max(1);
        let flyout_h = (12. + (tag_count + 1) as f32 * ITEM_H + SEPARATOR_H).min(FLYOUT_MAX_H);
        let flyout_left = menu_x + MENU_W + GAP + FLYOUT_W > vw - MARGIN;
        let flyout_top = (menu_y + tags_top - 6.).min(vh - MARGIN - flyout_h).max(MARGIN) - menu_y;
        let flyout_x = if flyout_left { menu_x - GAP - FLYOUT_W } else { menu_x + MENU_W + GAP };
        let in_flyout = move |at: Point<Pixels>| {
            let (x, y) = (f32::from(at.x), f32::from(at.y));
            tags_open
                && x >= flyout_x - GAP
                && x <= flyout_x + FLYOUT_W
                && y >= menu_y + flyout_top
                && y <= menu_y + flyout_top + flyout_h
        };
        let rows = entries.into_iter().enumerate().map(|(ix, entry)| match entry {
            None => div().my(px(4.)).h(px(1.)).bg(a(WHITE, 0.08)).into_any_element(),
            Some((icon_name, label, color, action)) => {
                let name = item.name.clone();
                let is_tags = matches!(action, Action::Tags);
                div()
                    .id(ElementId::NamedInteger("card-menu-item".into(), ix as u64))
                    .w_full()
                    .h(px(ITEM_H))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .when(is_tags && tags_open, |s| s.bg(a(WHITE, 0.08)))
                    .text_size(px(13.))
                    .text_color(c(color))
                    .when(color == ACCENT_300, |s| s.font_weight(FontWeight::MEDIUM))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.08)))
                    .child(icon(icon_name, 14., if icon_name == "youtube" { RED_500 } else { color }))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(t(label)))
                    .when(is_tags, |s| s.child(icon("chevron-right", 13., STONE_500)))
                    // Hovering Tags opens its flyout; any other row closes it.
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if let Some(menu) = this.card_menu.as_mut().filter(|menu| *hovered && menu.tags_open != is_tags) {
                            menu.tags_open = is_tags;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Action::Tags = action {
                            if let Some(menu) = &mut this.card_menu {
                                menu.tags_open = true;
                            }
                        } else {
                            this.card_menu = None;
                            this.run(&name, &action, window, cx);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
        });

        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(MARGIN))
                    .child(
                        div()
                            .id("card-menu")
                            .occlude()
                            .relative()
                            .w(px(MENU_W))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(a(WHITE, 0.14))
                            .bg(super::glass::sheet())
                            .shadow_xl()
                            .py(px(6.))
                            .children(rows)
                            .when(tags_open, |s| {
                                s.child(
                                    div()
                                        .absolute()
                                        .top(px(flyout_top))
                                        .map(|s| {
                                            if flyout_left {
                                                s.right(px(MENU_W + GAP))
                                            } else {
                                                s.left(px(MENU_W + GAP))
                                            }
                                        })
                                        .child(self.tags_flyout(item, cx)),
                                )
                            })
                            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                if !in_flyout(event.position) {
                                    this.card_menu = None;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn run(&mut self, name: &str, action: &Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.item(name) else { return };
        match action {
            Action::OpenUrl(url) => cx.open_url(url),
            Action::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text.clone())),
            Action::Reveal => cx.reveal_path(&item.path),
            Action::Details => {
                self.details = Some(name.to_string());
                window.focus(&self.details_focus);
            }
            Action::Delete => self.confirm_delete(vec![name.to_owned()], cx),
            Action::RemoveFromList => self.delete_now(vec![name.to_owned()], cx),
            Action::Tags => {}
            Action::UploadYoutube => self.open_youtube_upload(name, window, cx),
            Action::UploadDrive => self.upload_to_drive(name, cx),
            Action::DownloadDrive => self.download_from_drive(name, cx),
            Action::DeleteFrom(target) => self.confirm_delete_from(vec![name.to_owned()], *target, cx),
            Action::ShowInFolderView => {
                let target = Location {
                    game: item.app.clone(),
                    folder: item.folder_id.clone(),
                };
                self.view = View::Folders;
                self.navigate(target, cx);
            }
        }
    }

    fn tags_flyout(&self, item: &VideoItem, cx: &mut Context<Self>) -> AnyElement {
        let tags = self.library.as_ref().map(|library| library.tags.clone()).unwrap_or_default();
        let empty = tags.is_empty();
        div()
            .id("card-tags")
            .occlude()
            .w(px(FLYOUT_W))
            .max_h(px(FLYOUT_MAX_H))
            .overflow_y_scroll()
            .rounded(px(12.))
            .border_1()
            .border_color(a(WHITE, 0.14))
            .bg(super::glass::sheet())
            .shadow_xl()
            .py(px(6.))
            .children(tags.into_iter().map(|tag| {
                let assigned = item.tags.contains(&tag.id);
                let (name, id) = (item.name.clone(), tag.id.clone());
                div()
                    .id(SharedString::from(format!("card-tag:{}", tag.id)))
                    .h(px(ITEM_H))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .text_size(px(13.))
                    .text_color(c(STONE_200))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.08)))
                    .child(div().size(px(10.)).flex_none().rounded_full().bg(c(tag.color.unwrap_or(STONE_500))))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(tag.name))
                    .when(assigned, |s| s.child(icon("check", 13., ACCENT_400)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_tag(&name, &id);
                        cx.notify();
                    }))
            }))
            .when(empty, |s| {
                s.child(div().px(px(14.)).py(px(8.)).text_size(px(12.)).text_color(c(STONE_500)).child(t("No tags yet")))
            })
            .child(div().my(px(4.)).h(px(1.)).bg(a(WHITE, 0.08)))
            .child(
                div()
                    .id("card-tags-manage")
                    .h(px(ITEM_H))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .text_size(px(13.))
                    .text_color(c(STONE_400))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_200)))
                    .child(icon("pencil", 13., STONE_500))
                    .child(t("Manage Tags"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.card_menu = None;
                        this.open_tag_manage(window, cx);
                    })),
            )
            .into_any_element()
    }

    /// Updates an item in memory and in `metadata.json`.
    pub(super) fn edit_item(&mut self, name: &str, change: impl Fn(&mut VideoItem), entry: impl FnOnce(&VideoItem, &mut serde_json::Map<String, serde_json::Value>)) {
        let Some(item) = self.library.as_mut().and_then(|library| library.items.iter_mut().find(|item| item.name == name)) else { return };
        change(item);
        let item = &*item;
        let saved = crate::library::edit_metadata(|meta| {
            let value = meta.entry(name.to_owned()).or_insert_with(|| serde_json::json!({}));
            if let Some(object) = value.as_object_mut() {
                entry(item, object);
            }
        });
        self.settings_error = saved.err().map(|err| SharedString::from(format!("Metadata could not be saved: {err}")));
    }

    pub(super) fn toggle_favorite(&mut self, name: &str) {
        self.edit_item(name, |item| item.favorite = !item.favorite, |item, entry| {
            if item.favorite {
                entry.insert("favorite".into(), true.into());
            } else {
                entry.remove("favorite");
            }
        });
    }

    fn toggle_tag(&mut self, name: &str, tag: &str) {
        self.edit_item(
            name,
            |item| {
                if let Some(ix) = item.tags.iter().position(|t| t == tag) {
                    item.tags.remove(ix);
                } else {
                    item.tags.push(tag.to_owned());
                }
            },
            |item, entry| {
                if item.tags.is_empty() {
                    entry.remove("tags");
                } else {
                    entry.insert("tags".into(), item.tags.clone().into());
                }
            },
        );
    }

    pub(super) fn details_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let item = self.item(self.details.as_deref()?)?;
        let library = self.library.as_ref()?;
        let row = |label: &'static str, value: AnyElement| {
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(16.))
                .py(px(8.))
                .border_t_1()
                .border_color(a(WHITE, 0.08))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(STONE_500))
                        .child(t(label)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex()
                        .justify_end()
                        .text_size(px(13.))
                        .text_color(c(STONE_200))
                        .child(value),
                )
        };
        let text = |value: String| div().child(value).into_any_element();

        let mut rows = Vec::new();
        if let Some(app) = &item.app {
            rows.push(row(t("Game / App"), text(app.clone())));
        }
        if let Some(folder) = &item.folder {
            rows.push(row(t("Folder"), text(folder.clone())));
        }
        rows.push(row(
            t("Type"),
            text(if item.kind == Kind::Clip { "Clip" } else { "Recording" }.into()),
        ));
        if let Some(ms) = item.modified_ms {
            rows.push(row(t("Date"), text(format::full_date(ms))));
        }
        rows.push(row(t("Size"), text(format::bytes_card(item.size))));
        let resolution = item
            .resolution
            .or_else(|| self.probed.get(&item.name).and_then(|p| p.resolution));
        if let Some((w, h)) = resolution {
            rows.push(row("Resolution", text(format!("{w}×{h}"))));
        }
        let location = match (item.hosted, &item.drive_id) {
            (Some(Hosted::Drive), _) => t("Drive only"),
            (None, Some(_)) => t("Local + Drive"),
            _ => t("Local only"),
        };
        rows.push(row(t("Location"), text(location.into())));
        let tags: Vec<_> = item
            .tags
            .iter()
            .filter_map(|id| library.tags.iter().find(|tag| &tag.id == id))
            .collect();
        if !tags.is_empty() {
            rows.push(row(
                t("Tags"),
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(4.))
                    .children(tags.into_iter().map(|tag| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .rounded_full()
                            .bg(a(WHITE, 0.08))
                            .px(px(8.))
                            .py(px(2.))
                            .text_size(px(11.))
                            .when_some(tag.color, |s, color| {
                                s.child(div().size(px(6.)).rounded_full().bg(c(color)))
                            })
                            .child(tag.name.clone())
                    }))
                    .into_any_element(),
            ));
        }
        rows.push(row(
            t("Path"),
            div()
                .text_size(px(11.))
                .text_color(c(STONE_400))
                .child(SharedString::from(match item.hosted {
                    Some(_) => item.hosted_url().unwrap_or_default(),
                    None => item.path.display().to_string(),
                }))
                .into_any_element(),
        ));

        let header_icon = match &item.app_icon {
            Some(path) => img(path.clone())
                .size(px(32.))
                .flex_none()
                .rounded(px(8.))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(a(WHITE, 0.08))
                .child(icon("monitor", 16., STONE_600))
                .into_any_element(),
        };

        let dialog = div()
            .id("details")
            .w(px(448.))
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .shadow_2xl()
            .p(px(20.))
            .child(
                div()
                    .mb(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(header_icon)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_100))
                            .child(item.file_name().to_string()),
                    )
                    .child(
                        div()
                            .id("details-close")
                            .group("details-close")
                            .p(px(4.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(
                                icon("x", 16., STONE_500)
                                    .group_hover("details-close", |s| s.text_color(c(STONE_200))),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.details = None;
                                cx.notify();
                            })),
                    ),
            )
            .children(rows)
            .on_click(|_, _, cx| cx.stop_propagation());

        Some(
            div()
                .id("details-backdrop")
                .track_focus(&self.details_focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(24.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.details = None;
                    cx.notify();
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.details = None;
                        cx.notify();
                    }
                }))
                .into_any_element(),
        )
    }
}
