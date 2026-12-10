//! Settings screen: sidebar navigation plus the General and About pages.

use crate::i18n::{t, t_owned, upper};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    anchored, deferred, div, img, point, prelude::*, px, AnyElement, Context, Div, FontWeight, Image, KeyDownEvent,
    SharedString, Stateful, Window,
};
use serde_json::Value;

use super::legal_doc::LegalDoc;
use super::{icon, menus::edit_text, CapcoveApp};
use crate::theme::*;

/// Label, whether it is the current value, and what picking it does.
pub(super) type SelectOption = (SharedString, bool, Rc<dyn Fn(&mut CapcoveApp)>);

const REPO: &str = "https://github.com/xacnio/capcove";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    General,
    Shortcuts,
    About,
    Mode,
    Quality,
    Replay,
    Youtube,
    Audio,
    Games,
    Indicator,
    Notifications,
    Sounds,
    Drive,
    Storage,
}

const GROUPS: [(&str, &[Page]); 4] = [
    ("App Settings", &[Page::General, Page::Shortcuts, Page::About]),
    (
        "Recording",
        &[Page::Mode, Page::Quality, Page::Replay, Page::Youtube, Page::Audio, Page::Games],
    ),
    ("Alerts", &[Page::Indicator, Page::Notifications, Page::Sounds]),
    ("Cloud & Storage", &[Page::Drive, Page::Storage]),
];

const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("tr", "Türkçe")];

const CREDITS: &[(&str, &str, &str)] = &[
    ("GPUI", "Apache-2.0", "https://www.gpui.rs"),
    ("windows-rs", "MIT / Apache-2.0", "https://github.com/microsoft/windows-rs"),
    ("image-rs", "MIT / Apache-2.0", "https://github.com/image-rs/image"),
    ("serde / serde_json", "MIT / Apache-2.0", "https://serde.rs"),
    ("chrono", "MIT / Apache-2.0", "https://github.com/chronotope/chrono"),
    ("Lucide", "ISC", "https://lucide.dev"),
    ("Material Icons", "Apache-2.0", "https://fonts.google.com/icons"),
    ("Simple Icons", "CC0-1.0", "https://simpleicons.org"),
];

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::General => t("General"),
            Page::Shortcuts => t("Shortcuts"),
            Page::About => t("About"),
            Page::Mode => t("Recording Mode"),
            Page::Quality => t("Recording Quality"),
            Page::Replay => t("Replay Buffer"),
            Page::Youtube => t("YouTube Streaming"),
            Page::Audio => t("Recording Audio"),
            Page::Games => t("Games"),
            Page::Indicator => t("Recording Indicator"),
            Page::Notifications => t("Notifications"),
            Page::Sounds => t("Sound Effects"),
            Page::Drive => "Google Drive",
            Page::Storage => t("Storage"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Page::General => "tune",
            Page::Shortcuts => "keyboard",
            Page::About => "info-fill",
            Page::Mode => "videocam",
            Page::Quality => "high-quality",
            Page::Replay => "replay",
            Page::Youtube => "live-tv",
            Page::Audio => "volume-up",
            Page::Games => "sports-esports",
            Page::Indicator => "record-dot",
            Page::Notifications => "bell",
            Page::Sounds => "music-note",
            Page::Drive => "google-drive",
            Page::Storage => "storage",
        }
    }

    fn desc(self) -> &'static str {
        match self {
            Page::General => t("Language, startup behavior and admin mode."),
            Page::Shortcuts => t("Customize hotkeys for recording windows, areas, full screen and replay saves."),
            Page::About => t("Version, updates and licenses."),
            Page::Mode => t("What Capcove does automatically when it detects a fullscreen game."),
            Page::Quality => t("Resolution, encoder, bitrate and output format for your recordings."),
            Page::Replay => t("Keep the last few minutes buffered so you can save them after the fact."),
            Page::Youtube => t("Settings for streaming your gameplay live to YouTube."),
            Page::Audio => t("Pick which system outputs and microphones get recorded."),
            Page::Games => t("Which games auto-detection reacts to — toggle games on or off, sync the catalog, add your own."),
            Page::Indicator => t("Corner for the on-screen recording/replay/mic badges."),
            Page::Notifications => t("Corner and which on-screen alerts Capcove shows you."),
            Page::Sounds => t("Sound effects for recording and replay-buffer start/stop/save, each on its own switch."),
            Page::Drive => t("Back your recordings and screenshots up to Google Drive."),
            Page::Storage => t("Choose where Capcove stores the gameplay it captures and how Capcove should use space on your PC."),
        }
    }

    /// Extra words the sidebar search matches for pages with real content.
    fn keywords(self) -> &'static str {
        match self {
            Page::General => "language english türkçe startup system administrator logs",
            Page::About => "version updates license developer terms privacy github credits",
            _ => "",
        }
    }

    fn matches(self, needle: &str) -> bool {
        [self.label(), self.desc(), self.keywords(), t(self.label()), t(self.desc())]
            .iter()
            .any(|text| text.to_lowercase().contains(needle))
    }
}

pub(super) fn is_elevated() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

fn log_file() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|dir| std::path::PathBuf::from(dir).join("Capcove").join("capcove.log"))
}

pub(super) fn card(title: Option<&'static str>, rows: Vec<AnyElement>) -> Div {
    card_with(title, None, rows)
}

/// Card whose header also carries `right` (buttons, switches) next to the title.
pub(super) fn card_with(title: Option<&'static str>, right: Option<AnyElement>, rows: Vec<AnyElement>) -> Div {
    div()
        .rounded(px(16.))
        .border_1()
        .border_color(super::glass::edge())
        .bg(super::glass::card())
        .shadow_md()
        .when_some(title, |s, title| {
            s.child(
                div()
                    .border_b_1()
                    .border_color(a(WHITE, 0.07))
                    .px(px(22.))
                    .py(px(16.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_100))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(t(title))
                    .children(right),
            )
        })
        .child(div().px(px(22.)).py(px(4.)).children(rows.into_iter().enumerate().map(|(ix, row)| {
            div()
                .when(ix > 0, |s| s.border_t_1().border_color(a(WHITE, 0.07)))
                .child(row)
        })))
}

pub(super) fn row(label: &'static str, hint: Option<&'static str>, controls: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(20.))
        .py(px(16.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(div().text_size(px(14.)).text_color(c(STONE_200)).child(t(label)))
                .when_some(hint, |s, hint| {
                    s.child(div().mt(px(4.)).text_size(px(12.5)).line_height(px(18.)).text_color(c(STONE_400)).child(t(hint)))
                }),
        )
        .child(div().flex_none().flex().items_center().gap(px(8.)).children(controls))
        .into_any_element()
}

pub(super) fn button(id: &'static str, label: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .rounded(px(8.))
        .px(px(14.))
        .py(px(8.))
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(primary, |s| s.bg(c(ACCENT_400)).text_color(c(STONE_950)).hover(|s| s.bg(c(ACCENT_300))))
        .when(!primary, |s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_200)).hover(|s| s.bg(a(WHITE, 0.14))))
        .child(t(label))
}

fn outline_button(id: &'static str, icon_name: Option<&'static str>, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .group(id)
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(a(WHITE, 0.12))
        .bg(a(WHITE, 0.06))
        .px(px(12.))
        .py(px(8.))
        .text_size(px(12.))
        .text_color(c(STONE_300))
        .cursor_pointer()
        .hover(|s| s.bg(a(WHITE, 0.12)).text_color(c(STONE_100)))
        .when_some(icon_name, |s, name| {
            s.child(icon(name, 13., STONE_300).group_hover(id, |s| s.text_color(c(STONE_100))))
        })
        .child(t(label))
}

impl CapcoveApp {
    pub(super) fn set_setting(&mut self, path: &[&str], value: Value) {
        self.settings_error = self
            .settings
            .set(path, value)
            .err()
            .map(|err| SharedString::from(format!("Settings could not be saved: {err}")));
    }

    pub(super) fn toggle(&self, path: &'static [&'static str], default: bool, cx: &mut Context<Self>) -> AnyElement {
        let checked = self.settings.bool(path, default);
        switch(SharedString::from(format!("toggle-{}", path.join("."))), checked)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_setting(path, Value::Bool(!checked));
                cx.notify();
            }))
            .into_any_element()
    }

    /// A trigger that opens `popup` below itself; only one popover is open at a time.
    pub(super) fn popover(
        &self,
        id: SharedString,
        trigger: impl FnOnce(bool) -> Stateful<Div>,
        popup: impl FnOnce() -> AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.settings_popover.as_ref() == Some(&id);
        let toggle_id = id.clone();
        let trigger = trigger(open).on_click(cx.listener(move |this, _, _, cx| {
            // The outside-click handler already closed this popover on mouse down.
            let just_closed = this
                .popover_closed
                .take()
                .is_some_and(|(closed, at)| closed == toggle_id && at.elapsed() < Duration::from_millis(300));
            this.settings_popover = if open || just_closed { None } else { Some(toggle_id.clone()) };
            cx.notify();
        }));
        let popup = open.then(|| {
            deferred(
                anchored().snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("settings-popover")
                        .mt(px(6.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(a(WHITE, 0.14))
                        .bg(super::glass::sheet())
                        .shadow_xl()
                        .occlude()
                        .child(popup())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if let Some(id) = this.settings_popover.take() {
                                this.popover_closed = Some((id, Instant::now()));
                                cx.notify();
                            }
                        })),
                ),
            )
            .with_priority(1)
        });
        div().relative().flex_none().child(trigger).children(popup).into_any_element()
    }

    /// Dropdown styled like a native `<select>`.
    pub(super) fn select(
        &self,
        id: SharedString,
        width: f32,
        current: SharedString,
        options: Vec<SelectOption>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity();
        self.popover(
            id.clone(),
            |open| {
                div()
                    .id(id.clone())
                    .w(px(width))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if open { c(ACCENT_500) } else { a(WHITE, 0.12) })
                    .bg(a(WHITE, 0.08))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(14.))
                    .text_color(c(STONE_100))
                    .cursor_pointer()
                    .child(div().min_w(px(0.)).truncate().child(t_owned(&current)))
                    .child(icon(if open { "chevron-up" } else { "chevron-down" }, 12., STONE_400))
            },
            move || {
                div()
                    .id("select-list")
                    .min_w(px(width))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .p(px(6.))
                    .children(options.into_iter().enumerate().map(|(ix, (label, selected, pick))| {
                        let entity = entity.clone();
                        div()
                            .id(ix)
                            .rounded(px(6.))
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(13.))
                            .cursor_pointer()
                            .when(selected, |s| s.bg(a(ACCENT_500, 0.15)).text_color(c(ACCENT_300)))
                            .when(!selected, |s| s.text_color(c(STONE_300)).hover(|s| s.bg(a(WHITE, 0.07))))
                            .child(div().whitespace_nowrap().child(t_owned(&label)))
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| {
                                    pick(this);
                                    this.settings_popover = None;
                                    cx.notify();
                                });
                            })
                    }))
                    .into_any_element()
            },
            cx,
        )
    }

    pub(super) fn settings_view(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let mut sections = Vec::new();
        if self.settings_page != Page::About {
            sections.push(self.page_header());
        }
        if let Some(error) = self.settings_error.clone() {
            sections.push(
                div()
                    .rounded(px(8.))
                    .bg(a(RED_500, 0.12))
                    .px(px(12.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(c(RED_500))
                    .child(error)
                    .into_any_element(),
            );
        }
        sections.extend(match self.settings_page {
            Page::General => self.general_page(cx),
            Page::About => self.about_page(cx),
            Page::Indicator => self.indicator_page(cx),
            Page::Notifications => self.notifications_page(cx),
            Page::Sounds => self.sounds_page(cx),
            Page::Mode => self.mode_page(cx),
            Page::Storage => self.storage_page(cx),
            Page::Replay => self.replay_page(cx),
            Page::Quality => self.quality_page(cx),
            Page::Shortcuts => self.shortcuts_page(window, cx),
            Page::Youtube => self.youtube_page(window, cx),
            Page::Audio => self.audio_page(window, cx),
            Page::Games => self.games_page(window, cx),
            Page::Drive => self.drive_page(window, cx),
        });
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .child(self.settings_sidebar(window, cx))
            .child(
                div()
                    .id("settings-content")
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll)
                    .child(
                        div()
                            .mx_auto()
                            .w_full()
                            .max_w(px(860.))
                            .px(px(40.))
                            .py(px(36.))
                            // Block layout: a flex column measures wrapped text too short.
                            .children(sections.into_iter().enumerate().map(|(ix, section)| {
                                div().when(ix > 0, |s| s.mt(px(20.))).child(section)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn settings_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let search = self.settings_search_box(window, cx);
        let needle = self.settings_search.trim().to_lowercase();
        let groups = GROUPS.iter().filter_map(|(label, pages)| {
            let pages: Vec<Page> = pages
                .iter()
                .copied()
                .filter(|page| needle.is_empty() || page.matches(&needle))
                .collect();
            (!pages.is_empty()).then(|| {
                div()
                    .mb(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .mb(px(4.))
                            .px(px(12.))
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_600))
                            .child(upper(t(label))),
                    )
                    .children(pages.into_iter().map(|page| {
                        let active = page == self.settings_page;
                        div()
                            .id(SharedString::from(format!("settings-nav-{}", page as u8)))
                            .w_full()
                            .rounded(px(10.))
                            .px(px(12.))
                            .py(px(9.))
                            .text_size(px(14.))
                            .cursor_pointer()
                            .when(active, |s| {
                                s.bg(super::glass::lit()).font_weight(FontWeight::MEDIUM).text_color(c(STONE_100))
                            })
                            .when(!active, |s| {
                                s.text_color(c(STONE_400))
                                    .hover(|s| s.bg(a(WHITE, 0.07)).text_color(c(STONE_200)))
                            })
                            .child(div().truncate().child(t(page.label())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_page = page;
                                this.settings_scroll.set_offset(point(px(0.), px(0.)));
                                if page == Page::Audio {
                                    this.start_audio_poll(cx);
                                }
                                cx.notify();
                            }))
                    }))
            })
        });

        div()
            .w(px(260.))
            .ml(px(8.))
            .mb(px(10.))
            .flex_none()
            .flex()
            .flex_col()
            .rounded(px(20.))
            .overflow_hidden()
            .bg(super::glass::pane())
            .border_1()
            .border_color(super::glass::edge())
            .child(div().p(px(12.)).child(search))
            .child(
                div()
                    .id("settings-nav")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(10.))
                    .pb(px(10.))
                    .children(groups),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(a(WHITE, 0.07))
                    .px(px(20.))
                    .py(px(10.))
                    .text_size(px(10.))
                    .text_color(c(STONE_600))
                    .child(concat!("Capcove v", env!("CARGO_PKG_VERSION"))),
            )
            .into_any_element()
    }

    fn settings_search_box(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.settings_search_focus.is_focused(window);
        let text = if self.settings_search.is_empty() && !focused {
            div().text_color(c(STONE_600)).child(t("Search settings"))
        } else {
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .overflow_hidden()
                .text_color(c(STONE_200))
                .child(div().whitespace_nowrap().child(self.settings_search.clone()))
                .when(focused, |s| s.child(div().w(px(1.)).h(px(13.)).flex_none().bg(c(STONE_300))))
        };
        div()
            .id("settings-search")
            .track_focus(&self.settings_search_focus)
            .relative()
            .w_full()
            .h(px(30.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.1) })
            .bg(a(WHITE, 0.05))
            .pl(px(32.))
            .pr(px(10.))
            .text_size(px(12.))
            .cursor_text()
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(icon("search", 14., STONE_600)),
            )
            .child(text)
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.settings_search_focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if edit_text(&mut this.settings_search, event, window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn page_header(&self) -> AnyElement {
        let page = self.settings_page;
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(4.))
            .child(
                div()
                    .size(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .bg(super::glass::lit())
                    .border_1()
                    .border_color(a(ACCENT_400, 0.3))
                    .child(icon(page.icon(), 20., ACCENT_300)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_size(px(19.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(STONE_100))
                            .child(t(page.label())),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(c(STONE_400))
                            .child(t(page.desc())),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn language_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let language = self.settings.str(&["language"]).unwrap_or("en").to_owned();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .py(px(12.))
            .children(LANGUAGES.iter().zip(self.flags.iter()).map(|(&(code, label), flag)| {
                let selected = language == code;
                div()
                    .id(SharedString::from(format!("lang-{code}")))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(selected, |s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_100)))
                    .when(!selected, |s| s.text_color(c(STONE_500)).hover(|s| s.bg(a(WHITE, 0.07))))
                    .child(flag_image(flag))
                    .child(t(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_setting(&["language"], Value::String(code.to_owned()));
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    fn general_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let languages = self.language_picker(cx);
        let run_as_admin = self.settings.bool(&["run_as_admin"], false);
        let autostart = self.settings.bool(&["autostart"], false);
        let badge = div()
            .rounded_full()
            .px(px(8.))
            .py(px(2.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(self.elevated, |s| s.bg(a(EMERALD_500, 0.2)).text_color(c(EMERALD_500)))
            .when(!self.elevated, |s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_500)))
            .child(if self.elevated { t("Administrator") } else { t("Standard user") })
            .into_any_element();

        let mut startup = vec![
            row(t("Start on system startup"), None, vec![self.toggle(&["autostart"], false, cx)]),
            row(t("Open gallery on start"), None, vec![self.toggle(&["start_with_gallery"], true, cx)]),
            row(
                t("Run as administrator"),
                Some(t("Required for shortcuts to work with programs that run elevated")),
                vec![badge, self.toggle(&["run_as_admin"], false, cx)],
            ),
        ];
        if run_as_admin && !self.elevated {
            startup.push(row(
                t("Restart required to activate administrator mode"),
                None,
                vec![button("restart-admin", t("Restart as Administrator"), true)
                    .on_click(cx.listener(|_, _, _, cx| restart_elevated(cx)))
                    .into_any_element()],
            ));
        }
        if run_as_admin && autostart && self.elevated {
            startup.push(
                div()
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(a(ACCENT_400, 0.8))
                    .child(t("Windows startup will use Task Scheduler (elevated) instead of the registry"))
                    .into_any_element(),
            );
        }

        vec![
            card(Some(t("Language")), vec![languages]).into_any_element(),
            card(Some(t("Startup")), startup).into_any_element(),
            card(
                Some(t("Playback")),
                vec![row(
                    t("Hardware video decoding"),
                    Some(t("Plays and seeks videos on the GPU. Turn it off if videos show glitches or green frames.")),
                    vec![self.toggle(&["hardware_video_decoding"], true, cx)],
                )],
            )
            .into_any_element(),
            card(
                Some(t("Logs")),
                vec![row(
                    t("Open the app log file to diagnose recording issues."),
                    None,
                    vec![button("open-logs", t("Open Logs"), false)
                        .on_click(cx.listener(|_, _, _, cx| {
                            if let Some(path) = log_file().filter(|path| path.exists()) {
                                cx.open_with_system(&path);
                            }
                        }))
                        .into_any_element()],
                )],
            )
            .into_any_element(),
        ]
    }

    fn about_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let link = |id: &'static str, icon_name: Option<&'static str>, label: &'static str, url: &'static str| {
            outline_button(id, icon_name, label).on_click(move |_, _, cx| cx.open_url(url))
        };
        let fact = |label: &'static str, value: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(12.))
                .child(div().text_size(px(13.)).text_color(c(STONE_400)).child(t(label)))
                .child(value)
                .into_any_element()
        };
        let value = |text: &'static str| div().text_size(px(13.)).text_color(c(STONE_200)).child(text).into_any_element();

        let support = div()
            .id("support")
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded_full()
            .border_1()
            .border_color(a(AMBER_500, 0.4))
            .bg(a(AMBER_500, 0.12))
            .px(px(14.))
            .py(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(AMBER_400))
            .cursor_pointer()
            .hover(|s| s.bg(a(AMBER_500, 0.2)))
            .child("☕")
            .child(t("Support the developer"))
            .on_click(|_, _, cx| cx.open_url("https://buymeacoffee.com/xacnio"));

        let hero = div()
            .flex()
            .items_center()
            .gap(px(18.))
            .rounded(px(20.))
            .border_1()
            .border_color(super::glass::edge())
            .bg(super::glass::gradient(a(ACCENT_400, 0.14), a(WHITE, 0.03)))
            .shadow_md()
            .px(px(22.))
            .py(px(20.))
            .child(img(self.logo.clone()).size(px(64.)).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c(STONE_100))
                                    .child("Capcove"),
                            )
                            .child(
                                div()
                                    .rounded_full()
                                    .bg(a(ACCENT_400, 0.16))
                                    .border_1()
                                    .border_color(a(ACCENT_400, 0.35))
                                    .px(px(8.))
                                    .py(px(2.))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(ACCENT_300))
                                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(c(STONE_400))
                            .child(t("Screenshot capture, editing and cloud backup tool.")),
                    ),
            )
            .child(support)
            .into_any_element();

        let store = capcove_engine::win_util::is_packaged();
        let mut update_rows = if store {
            vec![div()
                .py(px(12.))
                .text_size(px(13.))
                .text_color(c(STONE_400))
                .child(t("Updates are managed by the Microsoft Store."))
                .into_any_element()]
        } else {
            vec![
                row(
                    "Check for updates automatically",
                    Some("Looks for a new version on startup"),
                    vec![self.toggle(&["auto_update"], true, cx)],
                ),
                div().py(px(12.)).child(self.update_section(cx)).into_any_element(),
            ]
        };
        update_rows.push(
                div()
                    .py(px(10.))
                    .child(
                        div()
                            .id("release-history")
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.))
                            .rounded(px(10.))
                            .py(px(8.))
                            .text_size(px(13.))
                            .text_color(c(STONE_300))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.07)).text_color(c(STONE_100)))
                            .child(if self.release_history_loading { t("Loading history…") } else { t("Release history") })
                            .on_click(cx.listener(|this, _, _, cx| this.open_release_history(cx))),
                    )
                    .into_any_element(),
        );
        let updates = card(Some("Updates"), update_rows);

        let license = div()
            .id("license")
            .text_size(px(13.))
            .text_color(c(ACCENT_300))
            .cursor_pointer()
            .hover(|s| s.underline())
            .child("MIT")
            .on_click(cx.listener(|this, _, window, cx| this.open_legal_doc(LegalDoc::License, window, cx)))
            .into_any_element();
        let facts = card(
            Some("About"),
            vec![
                fact("Developer", value("Alperen Çetin (xacnio)")),
                fact("Platform", value("Windows")),
                fact("License", license),
            ],
        );

        let links = card(
            Some("Links"),
            vec![div()
                .py(px(14.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(link("github", Some("github"), "GitHub", "https://github.com/xacnio"))
                        .child(link("repo", Some("repo"), t("Repository"), REPO))
                        .child(link("issues", Some("issue"), t("Issues"), "https://github.com/xacnio/capcove/issues")),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(outline_button("terms", None, t("Terms of Service")).on_click(cx.listener(
                            |this, _, window, cx| this.open_legal_doc(LegalDoc::Terms, window, cx),
                        )))
                        .child(outline_button("privacy", None, t("Privacy Policy")).on_click(cx.listener(
                            |this, _, window, cx| this.open_legal_doc(LegalDoc::Privacy, window, cx),
                        ))),
                )
                .into_any_element()],
        );

        let credit_rows = CREDITS
            .iter()
            .enumerate()
            .map(|(ix, &(name, license, url))| {
                let id = SharedString::from(format!("credit-{ix}"));
                div()
                    .id(id.clone())
                    .group(id.clone())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .rounded(px(10.))
                    .px(px(12.))
                    .py(px(9.))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.07)))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(c(STONE_300))
                            .group_hover(id.clone(), |s| s.text_color(c(STONE_100)))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .rounded_full()
                            .bg(a(WHITE, 0.06))
                            .px(px(8.))
                            .py(px(2.))
                            .text_size(px(11.))
                            .font_family("Consolas")
                            .text_color(c(STONE_400))
                            .child(license),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(url)))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let mut columns = [Vec::new(), Vec::new()];
        for (ix, row) in credit_rows.into_iter().enumerate() {
            columns[ix % 2].push(row);
        }
        let [left, right] = columns;
        let credits = card(
            Some("Open source credits"),
            vec![div()
                .py(px(12.))
                .child(
                    div()
                        .mb(px(8.))
                        .px(px(2.))
                        .text_size(px(12.5))
                        .text_color(c(STONE_400))
                        .child(t("Capcove is built on top of these open source projects.")),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(2.)).children(left))
                        .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(2.)).children(right)),
                )
                .into_any_element()],
        );

        vec![
            hero,
            div()
                .flex()
                .items_start()
                .gap(px(20.))
                .child(div().flex_1().min_w(px(0.)).child(updates))
                .child(div().flex_1().min_w(px(0.)).child(facts))
                .into_any_element(),
            links.into_any_element(),
            div().pb(px(24.)).child(credits).into_any_element(),
        ]
    }
}

pub(super) fn switch(id: SharedString, checked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .w(px(44.))
        .h(px(24.))
        .flex_none()
        .rounded_full()
        .cursor_pointer()
        .bg(if checked { c(ACCENT_500) } else { a(WHITE, 0.16) })
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if checked { 22. } else { 2. }))
                .size(px(20.))
                .rounded_full()
                .bg(c(WHITE))
                .shadow_sm(),
        )
}

fn flag_image(flag: &Arc<Image>) -> AnyElement {
    div()
        .w(px(20.))
        .h(px(14.))
        .flex_none()
        .rounded(px(2.))
        .overflow_hidden()
        .child(img(flag.clone()).size_full().rounded(px(2.)))
        .into_any_element()
}

fn restart_elevated(cx: &mut Context<CapcoveApp>) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let Ok(exe) = std::env::current_exe() else { return };
    let script = format!(
        "Start-Process -FilePath '{}' -Verb RunAs",
        exe.display().to_string().replace('\'', "''")
    );
    cx.spawn(async move |_, cx| {
        let started = cx
            .background_spawn(async move {
                std::process::Command::new("powershell")
                    .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                    .creation_flags(CREATE_NO_WINDOW)
                    .status()
                    .is_ok_and(|status| status.success())
            })
            .await;
        if started {
            cx.update(|cx| cx.quit()).ok();
        }
    })
    .detach();
}
