//! Upload to YouTube modal.

use crate::i18n::{t, t_message};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    div, prelude::*, px, AnyElement, ClipboardItem, Context, FocusHandle, FontWeight, KeyDownEvent, SharedString, Task,
    Window,
};

use super::menus::edit_text;
use super::settings::{button, Page};
use super::{icon, CapcoveApp, View};
use crate::drive;
use crate::format;
use crate::theme::*;

const PRIVACY: [(&str, &str); 3] = [("public", "Public"), ("unlisted", "Unlisted"), ("private", "Private")];

enum Status {
    Idle,
    Uploading,
    Done(String),
    Error(String),
}

pub(super) struct YoutubeUpload {
    name: String,
    path: PathBuf,
    title: String,
    description: String,
    privacy: &'static str,
    connected: bool,
    status: Status,
    progress: (u64, u64),
    focus: FocusHandle,
    title_focus: FocusHandle,
    description_focus: FocusHandle,
    _task: Task<()>,
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Title,
    Description,
}

impl CapcoveApp {
    pub(super) fn open_youtube_upload(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.library.as_ref().and_then(|library| library.items.iter().find(|item| item.name == name)) else { return };
        let title = item.file_name().rsplit_once('.').map_or(item.file_name(), |(stem, _)| stem).to_owned();
        let state = YoutubeUpload {
            name: item.name.clone(),
            path: item.path.clone(),
            title,
            description: String::new(),
            privacy: "unlisted",
            connected: drive::account().is_some(),
            status: Status::Idle,
            progress: (0, 0),
            focus: cx.focus_handle(),
            title_focus: cx.focus_handle(),
            description_focus: cx.focus_handle(),
            _task: Task::ready(()),
        };
        window.focus(if state.connected { &state.title_focus } else { &state.focus });
        self.youtube_upload = Some(state);
        cx.notify();
    }

    fn close_youtube_upload(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.youtube_upload.as_ref().map(|state| &state.status), Some(Status::Uploading)) {
            self.youtube_upload = None;
            cx.notify();
        }
    }

    fn start_youtube_upload(&mut self, cx: &mut Context<Self>) {
        let client = self.drive_client();
        let Some(state) = &mut self.youtube_upload else { return };
        if matches!(state.status, Status::Uploading) {
            return;
        }
        let title = state.title.trim().to_owned();
        let (path, description, privacy) = (state.path.clone(), state.description.clone(), state.privacy);
        let title = if title.is_empty() { state.name.rsplit('/').next().unwrap_or(&state.name).to_owned() } else { title };
        state.status = Status::Uploading;
        state.progress = (0, 0);
        // (sent, total, finished)
        let shared = Arc::new(Mutex::new((0u64, 0u64, false)));
        state._task = cx.spawn(async move |this, cx| {
            let progress = shared.clone();
            let job = cx.background_spawn(async move {
                let result = drive::upload_youtube(&client, &path, &title, &description, privacy, |sent, total| {
                    let mut p = progress.lock().unwrap();
                    (p.0, p.1) = (sent, total);
                });
                progress.lock().unwrap().2 = true;
                result
            });
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let (sent, total, finished) = *shared.lock().unwrap();
                if finished {
                    break;
                }
                let alive = this.update(cx, |this, cx| {
                    if let Some(state) = &mut this.youtube_upload {
                        state.progress = (sent, total);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let Some(name) = this.youtube_upload.as_ref().map(|state| state.name.clone()) else { return };
                let status = match result {
                    Ok(id) => {
                        this.edit_item(&name, |item| item.youtube_id = Some(id.clone()), |_, entry| {
                            entry.insert("youtube_video_id".into(), id.clone().into());
                        });
                        Status::Done(format!("https://www.youtube.com/watch?v={id}"))
                    }
                    Err(err) => Status::Error(err),
                };
                if let Some(state) = &mut this.youtube_upload {
                    state.status = status;
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    fn upload_input(&self, state: &YoutubeUpload, field: Field, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (handle, text, placeholder) = match field {
            Field::Title => (&state.title_focus, &state.title, t("Video title")),
            Field::Description => (&state.description_focus, &state.description, t("Optional description")),
        };
        let focused = handle.is_focused(window);
        let busy = matches!(state.status, Status::Uploading);
        let multiline = field == Field::Description;
        div()
            .id(if multiline { "yt-description" } else { "yt-title" })
            .track_focus(handle)
            .w_full()
            .when(!multiline, |s| s.h(px(34.)).flex().items_center().overflow_hidden())
            .when(multiline, |s| s.min_h(px(72.)).py(px(8.)))
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
            .bg(a(WHITE, 0.08))
            .px(px(12.))
            .text_size(px(13.))
            .cursor_text()
            .when(busy, |s| s.opacity(0.5))
            .when(text.is_empty() && !focused, |s| s.child(div().text_color(c(STONE_500)).child(placeholder)))
            .when(!text.is_empty() || focused, |s| {
                s.child(
                    div()
                        .when(!multiline, |s| s.flex().items_center().whitespace_nowrap())
                        .text_color(c(STONE_100))
                        .child(if multiline && focused { format!("{text}▏") } else { text.clone() })
                        .when(focused && !multiline, |s| s.child(div().w(px(1.)).h(px(15.)).flex_none().bg(c(STONE_100)))),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(state) = &this.youtube_upload {
                    window.focus(match field {
                        Field::Title => &state.title_focus,
                        Field::Description => &state.description_focus,
                    });
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                cx.stop_propagation();
                let Some(state) = &mut this.youtube_upload else { return };
                if matches!(state.status, Status::Uploading) {
                    return;
                }
                let key = event.keystroke.key.as_str();
                match (key, field) {
                    ("escape", _) => return this.close_youtube_upload(cx),
                    ("enter", Field::Title) => return this.start_youtube_upload(cx),
                    ("enter", Field::Description) => state.description.push('\n'),
                    _ => {
                        let text = match field {
                            Field::Title => &mut state.title,
                            Field::Description => &mut state.description,
                        };
                        if !edit_text(text, event, window, cx) {
                            return;
                        }
                    }
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn upload_form(&self, state: &YoutubeUpload, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let busy = matches!(state.status, Status::Uploading);
        let label = |text: &'static str| div().mb(px(4.)).text_size(px(12.)).text_color(c(STONE_500)).child(text);
        let privacy = div().flex().flex_col().gap(px(6.)).children(PRIVACY.map(|(value, text)| {
            let checked = state.privacy == value;
            div()
                .id(SharedString::from(format!("yt-privacy-{value}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .when(busy, |s| s.opacity(0.5))
                .child(
                    div()
                        .size(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(c(if checked { ACCENT_400 } else { STONE_600 }))
                        .when(checked, |s| s.child(div().size(px(6.)).rounded_full().bg(c(ACCENT_400)))),
                )
                .child(div().text_size(px(12.)).text_color(c(STONE_300)).child(t(text)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(state) = this.youtube_upload.as_mut().filter(|s| !matches!(s.status, Status::Uploading)) {
                        state.privacy = value;
                    }
                    cx.notify();
                }))
        }));
        let (sent, total) = state.progress;
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().child(label(t("Title"))).child(self.upload_input(state, Field::Title, window, cx)))
            .child(div().child(label(t("Description"))).child(self.upload_input(state, Field::Description, window, cx)))
            .child(div().child(label(t("Privacy"))).child(privacy))
            .when_some(
                match &state.status {
                    Status::Error(err) => Some(err.clone()),
                    _ => None,
                },
                |s, err| s.child(div().text_size(px(12.)).text_color(c(RED_400)).child(t_message(&format!("Upload failed: {err}")))),
            )
            .when(busy && total > 0, |s| {
                s.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div().h(px(6.)).rounded_full().bg(a(WHITE, 0.08)).overflow_hidden().child(
                                div().h_full().bg(c(ACCENT_400)).w(gpui::relative((sent as f32 / total as f32).min(1.))),
                            ),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(c(STONE_500))
                                .child(format!("{} / {}", format::bytes_card(sent), format::bytes_card(total))),
                        ),
                )
            })
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .when(!busy, |s| {
                        s.child(
                            button("yt-cancel", t("Cancel"), false)
                                .on_click(cx.listener(|this, _, _, cx| this.close_youtube_upload(cx))),
                        )
                    })
                    .child(
                        button("yt-upload", if busy { t("Uploading…") } else { t("Upload") }, true)
                            .when(busy, |s| s.opacity(0.6))
                            .on_click(cx.listener(|this, _, _, cx| this.start_youtube_upload(cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn youtube_upload_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.youtube_upload.as_ref()?;
        let busy = matches!(state.status, Status::Uploading);
        let body = if !state.connected {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c(STONE_400))
                        .child(t("Connect your Google account in Settings to upload videos to YouTube.")),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("yt-cancel", t("Cancel"), false).on_click(cx.listener(|this, _, _, cx| this.close_youtube_upload(cx))))
                        .child(button("yt-settings", t("Open Settings"), true).on_click(cx.listener(|this, _, _, cx| {
                            this.youtube_upload = None;
                            this.view = View::Settings;
                            this.settings_page = Page::Drive;
                            cx.notify();
                        }))),
                )
                .into_any_element()
        } else if let Status::Done(url) = &state.status {
            let (open_url, copy_url) = (url.clone(), url.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(div().text_size(px(12.)).text_color(c(EMERALD_500)).child(t("Upload complete! Your video is now on YouTube.")))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button("yt-open", t("Open video"), false)
                                .flex_1()
                                .flex()
                                .justify_center()
                                .on_click(move |_, _, cx| cx.open_url(&open_url)),
                        )
                        .child(button("yt-copy", t("Copy link"), false).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()))
                        })),
                )
                .child(
                    button("yt-close", t("Close"), true)
                        .flex()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| this.close_youtube_upload(cx))),
                )
                .into_any_element()
        } else {
            self.upload_form(state, window, cx)
        };
        let dialog = div()
            .id("yt-upload")
            .track_focus(&state.focus)
            .w(px(448.))
            .max_w_full()
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .shadow_2xl()
            .p(px(16.))
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_youtube_upload(cx);
                }
            }))
            .child(
                div()
                    .mb(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_200))
                            .child(icon("youtube", 16., RED_500))
                            .child(t("Upload to YouTube")),
                    )
                    .when(!busy, |s| {
                        s.child(
                            div()
                                .id("yt-x")
                                .rounded(px(4.))
                                .p(px(2.))
                                .cursor_pointer()
                                .hover(|s| s.bg(a(WHITE, 0.08)))
                                .child(icon("x", 16., STONE_500))
                                .on_click(cx.listener(|this, _, _, cx| this.close_youtube_upload(cx))),
                        )
                    }),
            )
            .child(body);
        Some(
            div()
                .id("yt-upload-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(24.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| this.close_youtube_upload(cx)))
                .into_any_element(),
        )
    }
}
