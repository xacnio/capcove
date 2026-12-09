//! Per-video context menu and the details dialog.

use gpui::{
    anchored, deferred, div, img, prelude::*, px, AnyElement, Context, ElementId, FontWeight,
    KeyDownEvent, ObjectFit, Pixels, Point, SharedString, Window,
};

use super::folders::Location;
use super::{icon, CapcoveApp, View};
use crate::format;
use crate::library::{Kind, VideoItem};
use crate::theme::*;

pub(super) struct CardMenu {
    pub name: String,
    pub position: Point<Pixels>,
}

enum Action {
    OpenUrl(String),
    Details,
    Reveal,
    ShowInFolderView,
    Delete,
}

impl CapcoveApp {
    pub(super) fn open_card_menu(&mut self, name: String, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.selected.len() > 1 && self.selected.contains(&name) {
            self.open_bulk_menu(position, cx);
            return;
        }
        self.card_menu = Some(CardMenu { name, position });
        self.menu = None;
        cx.notify();
    }

    fn item(&self, name: &str) -> Option<&VideoItem> {
        self.library.as_ref()?.items.iter().find(|item| item.name == name)
    }

    pub(super) fn card_menu_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.card_menu.as_ref()?;
        let item = self.item(&menu.name)?;

        let mut entries: Vec<Option<(&'static str, &'static str, u32, Action)>> = Vec::new();
        if let Some(id) = &item.youtube_id {
            entries.push(Some((
                "youtube",
                "Open on YouTube",
                ACCENT_300,
                Action::OpenUrl(format!("https://youtube.com/watch?v={id}")),
            )));
            entries.push(Some((
                "youtube",
                "Open in YT Studio",
                STONE_200,
                Action::OpenUrl(format!("https://studio.youtube.com/video/{id}/edit")),
            )));
            entries.push(None);
        }
        entries.push(Some(("info", "Details", STONE_200, Action::Details)));
        entries.push(None);
        entries.push(Some(("folder", "Show in Folder", STONE_200, Action::Reveal)));
        if self.view == View::Gallery {
            entries.push(Some(("folders", "Show in Folder View", STONE_200, Action::ShowInFolderView)));
        }
        entries.push(None);
        entries.push(Some(("delete-outline", "Delete local copy", RED_400, Action::Delete)));

        let rows = entries.into_iter().enumerate().map(|(ix, entry)| match entry {
            None => div().my(px(4.)).h(px(1.)).bg(c(STONE_800)).into_any_element(),
            Some((icon_name, label, color, action)) => {
                let name = item.name.clone();
                div()
                    .id(ElementId::NamedInteger("card-menu-item".into(), ix as u64))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(8.))
                    .text_size(px(13.))
                    .text_color(c(color))
                    .when(color == ACCENT_300, |s| s.font_weight(FontWeight::MEDIUM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(STONE_800)))
                    .child(icon(icon_name, 14., if icon_name == "youtube" { RED_500 } else { color }))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(label))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.card_menu = None;
                        this.run(&name, &action, window, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
        });

        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("card-menu")
                            .occlude()
                            .w(px(224.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(c(STONE_800))
                            .bg(c(STONE_900))
                            .py(px(6.))
                            .children(rows)
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.card_menu = None;
                                cx.notify();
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
            Action::Reveal => cx.reveal_path(&item.path),
            Action::Details => {
                self.details = Some(name.to_string());
                window.focus(&self.details_focus);
            }
            Action::Delete => self.confirm_delete(vec![name.to_owned()], cx),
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
                .border_color(a(STONE_800, 0.7))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(STONE_500))
                        .child(label),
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
            rows.push(row("Game / App", text(app.clone())));
        }
        if let Some(folder) = &item.folder {
            rows.push(row("Folder", text(folder.clone())));
        }
        rows.push(row(
            "Type",
            text(if item.kind == Kind::Clip { "Clip" } else { "Recording" }.into()),
        ));
        if let Some(ms) = item.modified_ms {
            rows.push(row("Date", text(format::full_date(ms))));
        }
        rows.push(row("Size", text(format::bytes_card(item.size))));
        let resolution = item
            .resolution
            .or_else(|| self.probed.get(&item.name).and_then(|p| p.resolution));
        if let Some((w, h)) = resolution {
            rows.push(row("Resolution", text(format!("{w}×{h}"))));
        }
        rows.push(row("Location", text("Local only".into())));
        let tags: Vec<_> = item
            .tags
            .iter()
            .filter_map(|id| library.tags.iter().find(|tag| &tag.id == id))
            .collect();
        if !tags.is_empty() {
            rows.push(row(
                "Tags",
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
                            .bg(c(STONE_800))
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
            "Path",
            div()
                .text_size(px(11.))
                .text_color(c(STONE_400))
                .child(SharedString::from(item.path.display().to_string()))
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
                .bg(c(STONE_800))
                .child(icon("monitor", 16., STONE_600))
                .into_any_element(),
        };

        let dialog = div()
            .id("details")
            .w(px(448.))
            .rounded(px(12.))
            .border_1()
            .border_color(c(STONE_800))
            .bg(c(STONE_900))
            .p(px(16.))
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
                            .hover(|s| s.bg(c(STONE_800)))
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
                .bg(a(BLACK, 0.6))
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
