//! Window opened by a left click on the tray icon: status, recent recordings
//! and Drive transfers.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, img, point, prelude::*, px, relative, size, AnyElement, AnyWindowHandle, App, Bounds, Context,
    FocusHandle, FontWeight, Image, KeyDownEvent, ObjectFit, Subscription, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use super::desktop::{self, Command};
use super::drive_sync::Direction;
use super::{glass, icon, CapcoveApp};
use crate::format;
use crate::i18n::t;
use crate::theme::*;

const WIDTH: f32 = 340.;
const HEIGHT: f32 = 430.;
const RECENT: usize = 6;
const OPEN_MS: f32 = 160.;

thread_local! {
    static OPEN: RefCell<Option<AnyWindowHandle>> = const { RefCell::new(None) };
    static CLOSED: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub struct TrayPopup {
    app: WeakEntity<CapcoveApp>,
    logo: Arc<Image>,
    frosted: bool,
    focus: FocusHandle,
    opened: Instant,
    seen_active: bool,
    _subscriptions: Vec<Subscription>,
}

/// Closes the popup if it is open.
pub fn dismiss(cx: &mut App) {
    if let Some(open) = OPEN.with(|slot| slot.borrow_mut().take()) {
        CLOSED.set(Some(Instant::now()));
        let _ = open.update(cx, |_, window, _| window.remove_window());
    }
}

/// Opens the popup above the tray icon (`rect`: physical x, y, width, height), or closes it.
pub fn toggle(rect: (i32, i32, i32, i32), app: WeakEntity<CapcoveApp>, logo: Arc<Image>, cx: &mut App) {
    if CLOSED.get().is_some_and(|at| at.elapsed() < Duration::from_millis(300)) {
        return;
    }
    if let Some(open) = OPEN.with(|slot| slot.borrow_mut().take()) {
        if open.update(cx, |_, window, _| window.remove_window()).is_ok() {
            return;
        }
    }
    super::tray_menu::close_start_menu();
    let (x, y, scale) = place(rect);
    let bounds = Bounds::new(point(px(x as f32 / scale), px(y as f32 / scale)), size(px(WIDTH), px(HEIGHT)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: true,
        show: true,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let frosted = glass::acrylic(window);
        super::tray_menu::pin(window, x, y, true, cx);
        super::tray_menu::close_on_outside_click(window, cx, close);
        cx.new(|cx: &mut Context<TrayPopup>| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            let mut subscriptions = vec![cx.observe_window_activation(window, |this, window, _| {
                if window.is_window_active() {
                    this.seen_active = true;
                } else if this.seen_active {
                    close(window);
                }
            })];
            if let Some(entity) = app.upgrade() {
                subscriptions.push(cx.observe(&entity, |_, _, cx| cx.notify()));
            }
            // The recording time ticks while open.
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            })
            .detach();
            TrayPopup {
                app,
                logo,
                frosted,
                focus,
                opened: Instant::now(),
                seen_active: false,
                _subscriptions: subscriptions,
            }
        })
    });
    if let Ok(handle) = opened {
        OPEN.with(|slot| *slot.borrow_mut() = Some(handle.into()));
    }
}

fn close(window: &mut Window) {
    CLOSED.set(Some(Instant::now()));
    OPEN.with(|slot| slot.borrow_mut().take());
    window.remove_window();
}

fn send(command: Command, window: &mut Window) {
    desktop::send(command);
    close(window);
}

/// Centered above the icon (or beside it for a side taskbar), inside the work area.
fn place(rect: (i32, i32, i32, i32)) -> (i32, i32, f32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (ix, iy, iw, ih) = rect;
    let center = (ix + iw / 2, iy + ih / 2);
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: center.0, y: center.1 }, MONITOR_DEFAULTTONEAREST);
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let scale = dpi as f32 / 96. * gpui::text_scale();
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (work, screen) = (info.rcWork, info.rcMonitor);
        let (w, h) = ((WIDTH * scale).round() as i32, (HEIGHT * scale).round() as i32);
        let gap = (10. * scale) as i32;
        let (x, y) = if work.bottom < screen.bottom {
            (center.0 - w / 2, work.bottom - h - gap)
        } else if work.top > screen.top {
            (center.0 - w / 2, work.top + gap)
        } else if work.left > screen.left {
            (work.left + gap, center.1 - h / 2)
        } else if work.right < screen.right {
            (work.right - w - gap, center.1 - h / 2)
        } else {
            (center.0 - w / 2, iy - h - gap)
        };
        let x = x.clamp(work.left + gap, (work.right - w - gap).max(work.left));
        let y = y.clamp(work.top + gap, (work.bottom - h - gap).max(work.top));
        (x, y, scale)
    }
}

fn heading(text: &'static str) -> gpui::Div {
    div()
        .px(px(4.))
        .mb(px(6.))
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(c(STONE_400))
        .child(t(text))
}

fn round_button(id: &'static str, name: &'static str, command: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(a(WHITE, 0.1)))
        .child(icon(name, 15., STONE_300))
        .on_click(move |_, window, _| send(Command::Menu(command.to_owned()), window))
}

impl TrayPopup {
    fn header(&self, app: &CapcoveApp) -> AnyElement {
        let buffering = app.desktop.as_ref().is_some_and(|desktop| desktop.buffering);
        let (dot, label) = super::tray_menu::status(buffering);
        let avatar = match &app.avatar {
            Some(image) => img(image.clone()).size(px(34.)).rounded_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => img(self.logo.clone()).size(px(32.)).into_any_element(),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .p(px(8.))
            .rounded(px(16.))
            .bg(glass::pane())
            .border_1()
            .border_color(glass::edge())
            .child(div().size(px(34.)).flex_none().flex().items_center().justify_center().child(avatar))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_size(px(13.5)).font_weight(FontWeight::BOLD).text_color(c(STONE_100)).child("Capcove"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .text_color(c(STONE_400))
                            .child(div().size(px(7.)).flex_none().rounded_full().bg(c(dot)))
                            .child(div().truncate().child(label)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(round_button("popup-gallery", "layout-grid", "gallery"))
                    .child(round_button("popup-folder", "folder", "folder"))
                    .child(round_button("popup-settings", "gear", "settings")),
            )
            .into_any_element()
    }

    fn recent(&self, app: &CapcoveApp) -> AnyElement {
        let mut items: Vec<_> = app
            .library
            .as_ref()
            .map(|library| library.items.iter().filter(|item| item.hosted.is_none()).collect())
            .unwrap_or_default();
        items.sort_by_key(|item| std::cmp::Reverse(item.modified_ms));
        items.truncate(RECENT);
        let section = div().flex_none().child(heading("Recent"));
        if items.is_empty() {
            return section
                .child(
                    div()
                        .py(px(16.))
                        .flex()
                        .justify_center()
                        .text_size(px(11.5))
                        .text_color(c(STONE_500))
                        .child(t("No recordings yet.")),
                )
                .into_any_element();
        }
        let cell_h = ((WIDTH - 20. - 12.) / 3. * 9. / 16.).round();
        let mut cells: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| {
                let probed = app.probed.get(&item.name).and_then(|p| p.image.clone());
                let picture = match (&item.thumb, probed) {
                    (Some(path), _) => img(path.clone()).size_full().rounded(px(9.)).object_fit(ObjectFit::Cover).into_any_element(),
                    (None, Some(image)) => img(image).size_full().rounded(px(9.)).object_fit(ObjectFit::Cover).into_any_element(),
                    (None, None) => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("videocam", 18., STONE_600))
                        .into_any_element(),
                };
                let duration = item.duration_secs.or(app.probed.get(&item.name).and_then(|p| p.duration_secs));
                let name = item.name.clone();
                div()
                    .id(("popup-recent", ix))
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(cell_h))
                    .rounded(px(10.))
                    .bg(a(BLACK, 0.3))
                    .cursor_pointer()
                    .child(div().absolute().inset(px(1.)).child(picture))
                    .when_some(duration, |s, secs| {
                        s.child(
                            div()
                                .absolute()
                                .right(px(4.))
                                .bottom(px(4.))
                                .rounded_full()
                                .bg(a(0x101014, 0.7))
                                .px(px(5.))
                                .text_size(px(9.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c(WHITE))
                                .child(format::duration(secs)),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(glass::edge())
                            .hover(|s| s.border_color(c(ACCENT_400))),
                    )
                    .on_click(move |_, window, _| send(Command::Play(name.clone()), window))
                    .into_any_element()
            })
            .collect();
        // Rows of three that stretch to the full width.
        let mut rows = Vec::new();
        while !cells.is_empty() {
            let mut row: Vec<AnyElement> = cells.drain(..cells.len().min(3)).collect();
            while row.len() < 3 {
                row.push(div().flex_1().into_any_element());
            }
            rows.push(div().flex().gap(px(6.)).children(row));
        }
        section
            .child(div().flex().flex_col().gap(px(6.)).children(rows))
            .into_any_element()
    }

    fn transfers(&self, app: &CapcoveApp) -> AnyElement {
        let mut transfers: Vec<_> = app.transfers.iter().collect();
        transfers.sort_by(|a, b| b.1.started().cmp(&a.1.started()).then(a.0.cmp(b.0)));
        let rows: Vec<AnyElement> = transfers
            .into_iter()
            .take(20)
            .map(|(name, transfer)| {
                let tint = if transfer.direction == Direction::Upload { ACCENT_400 } else { SKY_400 };
                let fraction = transfer.fraction();
                let file = app
                    .library
                    .as_ref()
                    .and_then(|library| library.items.iter().find(|item| &item.name == name))
                    .map_or_else(|| name.clone(), |item| item.file_name().to_owned());
                div()
                    .px(px(12.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(a(WHITE, 0.06))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(
                                if transfer.direction == Direction::Upload { "cloud-upload" } else { "download" },
                                12.,
                                tint,
                            ))
                            .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(11.5)).text_color(c(STONE_200)).child(file))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.5))
                                    .text_color(c(STONE_400))
                                    .child(match fraction {
                                        Some(f) => format!("{}%", (f * 100.).round() as u32),
                                        None if transfer.started() => "…".to_owned(),
                                        None => t("Queued").to_owned(),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(5.))
                            .ml(px(20.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(a(WHITE, 0.08))
                            .child(div().h_full().rounded_full().bg(c(tint)).w(relative(fraction.unwrap_or(0.)))),
                    )
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.))
            .bg(glass::pane())
            .border_1()
            .border_color(glass::edge())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .py(px(9.))
                    .child(div().text_size(px(11.)).font_weight(FontWeight::BOLD).text_color(c(STONE_400)).child(t("Transfers")))
                    .when(!app.drive_connected, |s| {
                        s.child(div().text_size(px(10.5)).text_color(c(STONE_500)).child(t("Drive not connected")))
                    }),
            )
            .child(
                div()
                    .id("popup-transfers")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .when(empty, |s| {
                        s.flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(c(STONE_500))
                            .child(t("No active transfers"))
                    })
                    .children(rows),
            )
            .into_any_element()
    }
}

impl Render for TrayPopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = (self.opened.elapsed().as_secs_f32() * 1000. / OPEN_MS).min(1.);
        let shown = 1. - (1. - t).powi(3);
        if t < 1. {
            window.request_animation_frame();
        }
        let content: Vec<AnyElement> = match self.app.upgrade() {
            Some(app) => {
                let app = app.read(cx);
                vec![self.header(app), self.recent(app), self.transfers(app)]
            }
            None => Vec::new(),
        };
        div()
            .id("tray-popup")
            .track_focus(&self.focus)
            .size_full()
            .font_family(super::FONT)
            .bg(if self.frosted { glass::gradient(a(0x22222a, 0.7), a(0x141418, 0.8)) } else { glass::sheet() })
            .text_color(c(STONE_200))
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    close(window);
                }
            })
            .child(
                div()
                    .relative()
                    .top(px(8. * (1. - shown)))
                    .opacity(shown)
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(10.))
                    .children(content),
            )
    }
}
