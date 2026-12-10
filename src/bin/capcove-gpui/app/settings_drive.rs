//! Settings → Google Drive page.

use crate::i18n::t;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::{
    div, img, prelude::*, px, AnyElement, Context, Div, FocusHandle, FontWeight, Image, ImageFormat, KeyDownEvent,
    ObjectFit, SharedString, Stateful, Task, Window,
};
use serde_json::Value;

use super::menus::edit_text;
use super::settings::{button, card, card_with, row, SelectOption};
use super::{icon, CapcoveApp};
use crate::drive;
use crate::theme::*;

const SYNC_WARN: &str = "Recordings are large — auto-uploading every video can fill your Drive storage fast.";
const SYNC_MODES: [(&str, &str, &str, bool); 3] = [
    ("full", "Full Sync", "Local ↔ Drive — new files are downloaded automatically", true),
    ("local_first", "Local Priority", "Local → Drive upload; Drive files visible but not downloaded", true),
    ("manual", "Manual", "No auto upload/download; sync manually", false),
];

struct FolderPanel {
    /// Shown right after connecting, as a larger chooser.
    post_connect: bool,
    /// `None` while loading.
    list: Option<Vec<drive::Folder>>,
}

pub(super) struct DriveState {
    loaded: bool,
    account: Option<drive::Account>,
    photo: Option<Arc<Image>>,
    /// (title, thumbnail); `None` when unknown.
    channel: Option<(String, Option<Arc<Image>>)>,
    channel_loaded: bool,
    connecting: Option<Arc<AtomicBool>>,
    folders: Option<FolderPanel>,
    custom_creds: Option<bool>,
    manual: String,
    folder_focus: FocusHandle,
    manual_focus: FocusHandle,
    id_focus: FocusHandle,
    secret_focus: FocusHandle,
    task: Task<()>,
    side_task: Task<()>,
}

impl DriveState {
    pub(super) fn new(cx: &mut Context<CapcoveApp>) -> Self {
        DriveState {
            loaded: false,
            account: None,
            photo: None,
            channel: None,
            channel_loaded: false,
            connecting: None,
            folders: None,
            custom_creds: None,
            manual: String::new(),
            folder_focus: cx.focus_handle(),
            manual_focus: cx.focus_handle(),
            id_focus: cx.focus_handle(),
            secret_focus: cx.focus_handle(),
            task: Task::ready(()),
            side_task: Task::ready(()),
        }
    }
}

fn danger_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .rounded(px(8.))
        .px(px(14.))
        .py(px(8.))
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(a(RED_500, 0.15))
        .text_color(c(RED_400))
        .hover(|s| s.bg(a(RED_500, 0.25)))
        .child(t(label))
}

fn radio(checked: bool) -> Div {
    div()
        .mt(px(2.))
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(c(if checked { ACCENT_400 } else { STONE_600 }))
        .when(checked, |s| s.child(div().size(px(6.)).rounded_full().bg(c(ACCENT_400))))
}

fn avatar(photo: Option<Arc<Image>>, initial: char, size: f32) -> AnyElement {
    match photo {
        Some(photo) => img(photo).size(px(size)).flex_none().rounded_full().object_fit(ObjectFit::Cover).into_any_element(),
        None => div()
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(c(ACCENT_700))
            .text_size(px(14.))
            .font_weight(FontWeight::BOLD)
            .text_color(c(WHITE))
            .child(initial.to_string())
            .into_any_element(),
    }
}

impl CapcoveApp {
    pub(super) fn drive_connecting(&self) -> bool {
        self.drive.connecting.is_some()
    }

    /// The folder chooser shown right after a new sign-in, if open.
    pub(super) fn post_connect_chooser(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.drive.folders.as_ref().filter(|panel| panel.post_connect && self.drive.account.is_some())?;
        Some(self.post_connect_panel(&panel.list, window, cx))
    }

    pub(super) fn drive_loaded(&self) -> bool {
        self.drive.loaded
    }

    pub(super) fn drive_account(&self) -> Option<drive::Account> {
        self.drive.account.clone()
    }

    pub(super) fn drive_client(&self) -> drive::Client {
        drive::Client::new(
            &self.str_at(&[], "google_client_id").unwrap_or_default(),
            &self.str_at(&[], "google_client_secret").unwrap_or_default(),
        )
    }

    pub(super) fn refresh_drive(&mut self) {
        let state = &mut self.drive;
        state.loaded = true;
        state.account = drive::account();
        #[cfg(debug_assertions)]
        if let Some(account) = super::store_shots::demo_account() {
            state.account = Some(account);
        }
        state.photo = state
            .account
            .as_ref()
            .and_then(|_| drive::photo())
            .map(|bytes| Arc::new(Image::from_bytes(image_format(&bytes), bytes)));
        state.channel = None;
        state.channel_loaded = false;
    }

    fn load_channel(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.drive;
        if state.channel_loaded || !state.account.as_ref().is_some_and(|a| a.youtube) {
            return;
        }
        state.channel_loaded = true;
        let client = self.drive_client();
        self.drive.side_task = cx.spawn(async move |this, cx| {
            let channel = cx.background_spawn(async move { drive::youtube_channel(&client).ok() }).await;
            this.update(cx, |this, cx| {
                this.drive.channel = channel.map(|ch| {
                    (ch.title, ch.thumbnail.map(|bytes| Arc::new(Image::from_bytes(image_format(&bytes), bytes))))
                });
                cx.notify();
            })
            .ok();
        });
    }

    /// Opens the browser sign-in and waits for it in the background.
    pub(super) fn connect_google(&mut self, youtube: bool, login_hint: Option<String>, cx: &mut Context<Self>) {
        let client = self.drive_client();
        let auth = match drive::authorize(&client, youtube, login_hint.as_deref()) {
            Ok(auth) => auth,
            Err(err) => {
                self.settings_error = Some(err.into());
                return;
            }
        };
        self.settings_error = None;
        cx.open_url(&auth.url);
        let cancel = Arc::new(AtomicBool::new(false));
        self.drive.connecting = (!youtube).then(|| cancel.clone());
        self.drive.task = cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { auth.finish(&client, &cancel) }).await;
            this.update(cx, |this, cx| {
                this.drive.connecting = None;
                this.refresh_drive();
                match result {
                    Ok(()) if !youtube => this.load_drive_folders(true, cx),
                    Ok(()) => {}
                    Err(err) if err == "cancelled" || youtube => {}
                    Err(err) => this.settings_error = Some(err.into()),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn load_drive_folders(&mut self, post_connect: bool, cx: &mut Context<Self>) {
        self.drive.folders = Some(FolderPanel { post_connect, list: None });
        self.drive.manual.clear();
        let client = self.drive_client();
        self.drive.side_task = cx.spawn(async move |this, cx| {
            let list = cx.background_spawn(async move { drive::folders(&client).unwrap_or_default() }).await;
            this.update(cx, |this, cx| {
                if let Some(panel) = &mut this.drive.folders {
                    panel.list = Some(list);
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn pick_drive_folder(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.set_setting(&["drive_folder_name"], Value::from(name));
            self.drive.folders = None;
            self.drive.manual.clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn drive_input(
        &self,
        id: &'static str,
        focus: &FocusHandle,
        value: String,
        placeholder: &'static str,
        masked: bool,
        window: &Window,
        cx: &mut Context<Self>,
        on_change: impl Fn(&mut Self, String) + 'static,
        on_enter: Option<fn(&mut Self)>,
    ) -> Stateful<Div> {
        let focused = focus.is_focused(window);
        let shown = if masked { "•".repeat(value.chars().count()) } else { value.clone() };
        let focus_click = focus.clone();
        div()
            .id(id)
            .track_focus(focus)
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
            .bg(a(WHITE, 0.08))
            .px(px(10.))
            .py(px(6.))
            .text_size(px(13.))
            .cursor_text()
            .when(value.is_empty() && !focused, |s| s.child(div().whitespace_nowrap().text_color(c(STONE_500)).child(placeholder)))
            .when(!value.is_empty() || focused, |s| s.child(div().whitespace_nowrap().text_color(c(STONE_100)).child(shown)))
            .when(focused, |s| s.child(div().w(px(1.)).h(px(15.)).flex_none().bg(c(STONE_100))))
            .on_click(cx.listener(move |_, _, window, cx| {
                window.focus(&focus_click);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" {
                    if let Some(enter) = on_enter {
                        enter(this);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
                let mut text = value.clone();
                if edit_text(&mut text, event, window, cx) {
                    on_change(this, text);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
    }

    pub(super) fn drive_account_row(&self, account: &drive::Account) -> AnyElement {
        let initial = account.name.as_deref().or(account.email.as_deref()).and_then(|s| s.chars().next()).unwrap_or('G');
        let title = account.name.clone().or_else(|| account.email.clone()).unwrap_or_else(|| t("Connected").into());
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(12.))
            .child(avatar(self.drive.photo.clone(), initial.to_ascii_uppercase(), 40.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(title))
                    .when_some(account.name.as_ref().and(account.email.clone()), |s, email| {
                        s.child(div().truncate().text_size(px(12.)).text_color(c(STONE_500)).child(email))
                    }),
            )
            .into_any_element()
    }

    fn drive_youtube_row(&self, account: &drive::Account, cx: &mut Context<Self>) -> AnyElement {
        let text = |title: String, hint: &'static str| {
            div()
                .flex_1()
                .min_w(px(0.))
                .child(div().truncate().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(title))
                .child(div().truncate().text_size(px(11.)).text_color(c(STONE_500)).child(t(hint)))
        };
        let connect = |id: &'static str, label: &'static str, primary: bool| {
            button(id, label, primary).text_size(px(12.)).px(px(10.)).py(px(5.)).on_click(cx.listener(|this, _, _, cx| {
                let hint = this.drive.account.as_ref().and_then(|a| a.email.clone());
                this.connect_google(true, hint, cx);
                cx.notify();
            }))
        };
        let base = div().flex().items_center().gap(px(12.)).py(px(10.)).child(icon("youtube", 17., RED_500));
        if !account.youtube {
            return base
                .child(text("No YouTube channel connected".into(), t("Connect a channel to upload or stream — pick your main account or a brand channel")))
                .child(connect("yt-connect", t("Connect Channel"), true))
                .into_any_element();
        }
        let (title, thumb) = match &self.drive.channel {
            Some((title, thumb)) => (title.clone(), thumb.clone()),
            None => (t("Channel info unavailable — reconnect to see it").into(), None),
        };
        base.when_some(thumb, |s, thumb| s.child(img(thumb).size(px(28.)).flex_none().rounded_full().object_fit(ObjectFit::Cover)))
            .child(text(title, t("YouTube uploads and streams go to this channel")))
            .child(
                div()
                    .id("yt-disconnect")
                    .flex_none()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_500))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(RED_400)))
                    .child(t("Disconnect"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        drive::disconnect_youtube();
                        this.refresh_drive();
                        cx.notify();
                    })),
            )
            .child(connect("yt-change", t("Change Channel"), false))
            .into_any_element()
    }

    fn sync_modes(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.str_at(&[], "sync_mode").unwrap_or_else(|| "local_first".into());
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .py(px(8.))
            .children(SYNC_MODES.map(|(value, label, desc, warn)| {
                let checked = current == value;
                div()
                    .id(value)
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .rounded(px(6.))
                    .px(px(12.))
                    .py(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.07)))
                    .child(radio(checked))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(c(STONE_200)).child(t(label)))
                            .child(div().text_size(px(11.)).text_color(c(STONE_500)).child(t(desc)))
                            .when(warn && checked, |s| {
                                s.child(div().mt(px(2.)).text_size(px(11.)).text_color(a(AMBER_500, 0.9)).child(format!("⚠ {SYNC_WARN}")))
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_setting(&["sync_mode"], Value::from(value));
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    fn folder_row(&self, connected: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let name = self.str_at(&[], "drive_folder_name").unwrap_or_else(|| "Capcove".into());
        let loading = self.drive.folders.as_ref().is_some_and(|p| p.list.is_none() && !p.post_connect);
        let input = self
            .drive_input(
                "drive-folder",
                &self.drive.folder_focus,
                name,
                "Capcove",
                false,
                window,
                cx,
                |this, text| {
                    let text = if text.is_empty() { "Capcove".to_owned() } else { text };
                    this.set_setting(&["drive_folder_name"], Value::from(text));
                },
                None,
            )
            .w(px(128.));
        let mut controls = vec![input.into_any_element()];
        if connected {
            controls.push(
                div()
                    .id("drive-browse")
                    .rounded(px(4.))
                    .bg(a(WHITE, 0.08))
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .text_color(c(STONE_300))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.14)))
                    .child(if loading { "…" } else { t("Browse") })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_drive_folders(false, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        row(t("Drive folder name"), None, controls)
    }

    fn folder_badge(folder: &drive::Folder, post_connect: bool) -> Option<Div> {
        if folder.capcove {
            Some(
                div()
                    .text_size(px(10.))
                    .text_color(c(ACCENT_400))
                    .when(post_connect, |s| s.rounded(px(4.)).bg(a(ACCENT_400, 0.1)).px(px(6.)).py(px(2.)))
                    .child(t("Capcove backup")),
            )
        } else {
            folder.empty.then(|| div().text_size(px(10.)).text_color(c(STONE_500)).child(t("Empty")))
        }
    }

    fn manual_folder(&self, post_connect: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let input = self
            .drive_input(
                "drive-manual",
                &self.drive.manual_focus,
                self.drive.manual.clone(),
                t("e.g. Capcove"),
                false,
                window,
                cx,
                |this, text| this.drive.manual = text,
                Some(|this| {
                    let name = this.drive.manual.clone();
                    this.pick_drive_folder(&name);
                }),
            )
            .flex_1()
            .min_w(px(0.));
        let ready = !self.drive.manual.trim().is_empty();
        let confirm = div()
            .id("drive-manual-use")
            .flex_none()
            .rounded(px(if post_connect { 8. } else { 4. }))
            .px(px(if post_connect { 12. } else { 8. }))
            .py(px(if post_connect { 6. } else { 4. }))
            .text_size(px(if post_connect { 13. } else { 12. }))
            .font_weight(FontWeight::MEDIUM)
            .when(post_connect, |s| s.bg(c(ACCENT_700)).text_color(c(WHITE)))
            .when(!post_connect, |s| s.bg(a(WHITE, 0.14)).text_color(c(STONE_300)))
            .when(!ready, |s| s.opacity(0.4))
            .when(ready, |s| s.cursor_pointer())
            .child(t("Use"))
            .on_click(cx.listener(|this, _, _, cx| {
                let name = this.drive.manual.clone();
                this.pick_drive_folder(&name);
                cx.notify();
            }));
        div().flex().gap(px(8.)).child(input).child(confirm)
    }

    fn browse_panel(&self, list: &Option<Vec<drive::Folder>>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let body = match list {
            None => div().px(px(10.)).py(px(8.)).text_size(px(12.)).text_color(c(STONE_500)).child("…").into_any_element(),
            Some(list) if list.is_empty() => div()
                .px(px(10.))
                .py(px(8.))
                .text_size(px(12.))
                .text_color(c(STONE_500))
                .child(t("No eligible folders found (no empty or Capcove backup folders)"))
                .into_any_element(),
            Some(list) => div()
                .id("drive-folder-list")
                .max_h(px(160.))
                .overflow_y_scroll()
                .children(list.iter().enumerate().map(|(ix, folder)| {
                    let name = folder.name.clone();
                    div()
                        .id(ix)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(a(WHITE, 0.07)))
                        .child(div().truncate().text_size(px(12.)).text_color(c(STONE_200)).child(folder.name.clone()))
                        .children(Self::folder_badge(folder, false))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pick_drive_folder(&name);
                            cx.notify();
                        }))
                }))
                .into_any_element(),
        };
        div()
            .mb(px(8.))
            .overflow_hidden()
            .rounded(px(4.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(a(WHITE, 0.05))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(a(WHITE, 0.12))
                    .px(px(10.))
                    .py(px(6.))
                    .child(div().text_size(px(12.)).text_color(c(STONE_400)).child(t("Select Drive folder")))
                    .child(
                        div().id("drive-browse-close").cursor_pointer().child(icon("x", 12., STONE_500)).on_click(cx.listener(|this, _, _, cx| {
                            this.drive.folders = None;
                            cx.notify();
                        })),
                    ),
            )
            .child(body)
            .child(div().border_t_1().border_color(a(WHITE, 0.12)).px(px(10.)).py(px(8.)).child(self.manual_folder(false, window, cx)))
            .into_any_element()
    }

    fn post_connect_panel(&self, list: &Option<Vec<drive::Folder>>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let option = |id: SharedString, label: Div, badge: Option<Div>, name: String| {
            div()
                .id(id)
                .group("pick")
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .border_t_1()
                .border_color(a(WHITE, 0.07))
                .px(px(16.))
                .py(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(a(ACCENT_500, 0.1)))
                .child(label)
                .child(div().flex().flex_none().items_center().gap(px(8.)).children(badge).child(
                    div().text_size(px(12.)).text_color(c(ACCENT_400)).invisible().group_hover("pick", |s| s.visible()).child(t("Use this folder")),
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_drive_folder(&name);
                    cx.notify();
                }))
        };
        let body = match list {
            None => div()
                .px(px(16.))
                .py(px(16.))
                .text_size(px(12.))
                .text_color(c(STONE_400))
                .child(t("Loading your Drive folders…"))
                .into_any_element(),
            Some(list) => {
                let default_label = if list.is_empty() { t("New folder · Capcove") } else { t("Use default (Capcove)") };
                div()
                    .id("post-connect-list")
                    .max_h(px(208.))
                    .overflow_y_scroll()
                    .children(list.iter().enumerate().map(|(ix, folder)| {
                        option(
                            SharedString::from(format!("pc-{ix}")),
                            div().truncate().text_size(px(14.)).text_color(c(STONE_200)).child(folder.name.clone()),
                            Self::folder_badge(folder, true),
                            folder.name.clone(),
                        )
                    }))
                    .child(option(
                        "pc-default".into(),
                        div().text_size(px(14.)).text_color(c(STONE_400)).child(default_label),
                        None,
                        "Capcove".into(),
                    ))
                    .into_any_element()
            }
        };
        let close = || {
            cx.listener(|this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.drive.folders = None;
                cx.notify();
            })
        };
        let (close_x, close_skip) = (close(), close());
        let manual = self.manual_folder(true, window, cx);
        div()
            .my(px(4.))
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(a(ACCENT_500, 0.3))
            .bg(a(ACCENT_500, 0.05))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(16.))
                    .py(px(12.))
                    .child(
                        div()
                            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(ACCENT_300)).child(t("Select Drive Folder")))
                            .child(div().mt(px(2.)).text_size(px(12.)).text_color(c(STONE_400)).child(t("Choose an existing folder or type a name."))),
                    )
                    .child(div().id("pc-close").cursor_pointer().child(icon("x", 14., STONE_500)).on_click(close_x)),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(a(ACCENT_500, 0.15))
                    .px(px(16.))
                    .py(px(12.))
                    .child(div().text_size(px(11.)).text_color(c(STONE_500)).child(t("Or type a folder name:")))
                    .child(manual),
            )
            .child(
                div().flex().justify_end().border_t_1().border_color(a(ACCENT_500, 0.2)).px(px(16.)).py(px(8.)).child(
                    div()
                        .id("pc-skip")
                        .text_size(px(12.))
                        .text_color(c(STONE_500))
                        .cursor_pointer()
                        .hover(|s| s.text_color(c(STONE_300)))
                        .child(t("Skip"))
                        .on_click(close_skip),
                ),
            )
            .into_any_element()
    }

    fn drive_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let connecting = self.drive.connecting.is_some();
        let waiting = t("Waiting for browser approval…");
        let mut buttons: Vec<AnyElement> = Vec::new();
        if self.drive.account.is_some() {
            buttons.push(
                danger_button("drive-disconnect", t("Disconnect"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        drive::disconnect();
                        this.drive.folders = None;
                        this.refresh_drive();
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            buttons.push(
                button("drive-reconnect", if connecting { waiting } else { t("Reconnect") }, true)
                    .when(connecting, |s| s.opacity(0.6))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if connecting {
                            return;
                        }
                        let hint = this.drive.account.as_ref().and_then(|a| a.email.clone());
                        drive::disconnect();
                        this.refresh_drive();
                        this.connect_google(false, hint, cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        } else {
            buttons.push(
                button("drive-connect", if connecting { waiting } else { t("Connect Google account") }, true)
                    .when(connecting, |s| s.opacity(0.6))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !connecting {
                            this.connect_google(false, None, cx);
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
            );
        }
        if let Some(cancel) = self.drive.connecting.clone() {
            buttons.push(
                button("drive-cancel", t("Cancel"), false)
                    .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed))
                    .into_any_element(),
            );
        }
        buttons.push(
            button("drive-sync-now", t("Sync now"), false)
                .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx)))
                .into_any_element(),
        );
        div().flex().flex_wrap().items_center().gap(px(8.)).py(px(12.)).children(buttons).into_any_element()
    }

    fn transfer_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut running: Vec<_> = self.transfers.iter().collect();
        running.sort_by_key(|(name, t)| (!t.started(), (*name).clone()));
        for (name, transfer) in running {
            let (mark, color, note) = match (transfer.started(), transfer.fraction()) {
                (true, Some(f)) => ("↑", SKY_400, Some(format!("{}%", (f * 100.).round() as u32))),
                (true, None) => ("↑", SKY_400, None),
                (false, _) => ("·", STONE_500, Some(t("Waiting").to_owned())),
            };
            let mark = if transfer.direction == super::drive_sync::Direction::Download && mark == "↑" { "↓" } else { mark };
            rows.push(history_row(name, mark, color, note, None));
        }
        for finished in &self.transfer_history {
            let (mark, color) = if finished.error.is_some() { ("✗", RED_400) } else { ("✓", EMERALD_400) };
            let verb = if finished.direction == super::drive_sync::Direction::Upload { t("Uploaded") } else { t("Downloaded") };
            let note = finished.error.clone().unwrap_or_else(|| verb.to_owned());
            rows.push(history_row(&finished.name, mark, color, Some(note), Some(finished.at.format("%H:%M:%S").to_string())));
        }
        let has_history = !self.transfer_history.is_empty();
        div()
            .mb(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(a(WHITE, 0.07))
            .bg(a(BLACK, 0.28))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(a(WHITE, 0.07))
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_400))
                    .child(t("Transfer History"))
                    .when(has_history, |s| {
                        s.child(
                            div()
                                .id("drive-history-clear")
                                .cursor_pointer()
                                .font_weight(FontWeight::NORMAL)
                                .text_color(c(STONE_600))
                                .hover(|s| s.text_color(c(STONE_400)))
                                .child(t("Clear"))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_transfer_history(cx))),
                        )
                    }),
            )
            .child(if rows.is_empty() {
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(c(STONE_600))
                    .child(t("No transfers yet. Transfers will appear here when sync starts."))
                    .into_any_element()
            } else {
                div().id("drive-history").max_h(px(192.)).overflow_y_scroll().children(rows).into_any_element()
            })
            .into_any_element()
    }

    fn credentials_card(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let builtin = drive::has_builtin_credentials();
        let id = self.str_at(&[], "google_client_id").unwrap_or_default();
        let secret = self.str_at(&[], "google_client_secret").unwrap_or_default();
        let custom = !builtin || self.drive.custom_creds.unwrap_or(!id.trim().is_empty());
        let hint = if builtin {
            t("By default Capcove uses its own credentials. You can supply your own Google Cloud OAuth client to use a personal quota.")
        } else {
            t("No built-in credentials. Enter your own Google Cloud OAuth client to enable Drive sync.")
        };
        let mut rows = vec![div().py(px(12.)).text_size(px(12.)).text_color(c(STONE_500)).child(t(hint)).into_any_element()];
        if builtin {
            let options: Vec<SelectOption> = [(t("Capcove (built-in)"), false), (t("Custom"), true)]
                .into_iter()
                .map(|(label, value)| {
                    let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| {
                        this.drive.custom_creds = Some(value);
                        if !value {
                            this.set_setting(&["google_client_id"], Value::from(""));
                            this.set_setting(&["google_client_secret"], Value::from(""));
                        }
                    });
                    (SharedString::from(label), custom == value, pick)
                })
                .collect();
            let current = if custom { t("Custom") } else { t("Capcove (built-in)") };
            rows.push(row(t("Credentials mode"), None, vec![self.select("drive-creds".into(), 176., current.into(), options, cx)]));
        }
        if custom {
            let id_input = self
                .drive_input(
                    "drive-client-id",
                    &self.drive.id_focus,
                    id,
                    "xxxx.apps.googleusercontent.com",
                    false,
                    window,
                    cx,
                    |this, text| this.set_setting(&["google_client_id"], Value::from(text.trim())),
                    None,
                )
                .w(px(208.));
            let secret_input = self
                .drive_input(
                    "drive-client-secret",
                    &self.drive.secret_focus,
                    secret,
                    "GOCSPX-…",
                    true,
                    window,
                    cx,
                    |this, text| this.set_setting(&["google_client_secret"], Value::from(text.trim())),
                    None,
                )
                .w(px(208.));
            rows.push(row("Client ID", None, vec![id_input.into_any_element()]));
            rows.push(row("Client Secret", None, vec![secret_input.into_any_element()]));
        }
        card(Some(t("Google OAuth Credentials")), rows).into_any_element()
    }

    pub(super) fn drive_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.drive.loaded {
            self.refresh_drive();
        }
        self.load_channel(cx);
        let account = self.drive.account.clone();
        let connected = account.is_some();

        let status = div()
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(if connected { EMERALD_500 } else { STONE_500 }))
            .child(if connected { t("Connected") } else { t("Not connected") })
            .into_any_element();
        let mut rows = Vec::new();
        if let Some(account) = &account {
            rows.push(self.drive_account_row(account));
            rows.push(self.drive_youtube_row(account, cx));
        }
        rows.push(row(t("Sync"), None, vec![self.toggle(&["sync_enabled"], true, cx)]));
        rows.push(self.sync_modes(cx));
        rows.push(self.folder_row(connected, window, cx));

        let mut extra: Vec<AnyElement> = Vec::new();
        if let Some(panel) = self.drive.folders.as_ref() {
            if panel.post_connect && connected {
                extra.push(self.post_connect_panel(&panel.list, window, cx));
            } else if !panel.post_connect {
                extra.push(self.browse_panel(&panel.list, window, cx));
            }
        }
        extra.push(self.drive_actions(cx));
        extra.push(self.transfer_history(cx));
        extra.push(
            div()
                .pb(px(12.))
                .flex()
                .flex_wrap()
                .items_center()
                .text_size(px(12.))
                .text_color(c(STONE_500))
                .child(t("The app only accesses the Drive folder it created ("))
                .child(div().rounded(px(4.)).bg(a(WHITE, 0.08)).px(px(4.)).text_color(c(STONE_300)).child("drive.file"))
                .child(t(" permission); it cannot access your other files."))
                .into_any_element(),
        );
        rows.push(div().children(extra).into_any_element());

        vec![
            card_with(Some("Google Drive"), Some(status), rows).into_any_element(),
            self.credentials_card(window, cx),
        ]
    }
}

fn image_format(bytes: &[u8]) -> ImageFormat {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [b'G', b'I', b'F', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => ImageFormat::Jpeg,
    }
}

fn history_row(name: &str, mark: &'static str, color: u32, note: Option<String>, time: Option<String>) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .border_b_1()
        .border_color(a(WHITE, 0.07))
        .px(px(12.))
        .py(px(6.))
        .text_size(px(12.))
        .child(div().flex_none().text_color(c(color)).child(mark))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(div().truncate().text_color(c(STONE_300)).child(name.to_owned()))
                .when_some(note, |s, note| {
                    s.child(div().truncate().text_color(c(if color == RED_400 { RED_400 } else { STONE_500 })).child(note))
                }),
        )
        .when_some(time, |s, time| s.child(div().flex_none().text_color(c(STONE_600)).child(time)))
        .into_any_element()
}
