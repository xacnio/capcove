//! Small window in the corner of the screen that asks, after the game closed,
//! whether to keep the replay buffer's footage as a clip.

use std::cell::RefCell;

use capcove_engine::commands::recording as commands;
use capcove_engine::host::async_runtime;
use gpui::{
    div, point, prelude::*, px, size, AnyWindowHandle, App, Bounds, Context, FontWeight, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use super::settings::button;
use super::{glass, icon};
use crate::i18n::{t, tf};
use crate::theme::*;

const WIDTH: f32 = 380.;
const HEIGHT: f32 = 158.;

thread_local! {
    static OPEN: RefCell<Option<AnyWindowHandle>> = const { RefCell::new(None) };
}

pub struct PendingClip {
    game: Option<String>,
    frosted: bool,
    busy: Option<&'static str>,
    error: Option<String>,
}

/// Opens the window in the bottom right corner of the primary screen, above
/// every other window, without taking the focus.
pub(super) fn open(game: Option<String>, cx: &mut App) {
    if let Some(open) = OPEN.with(|slot| slot.borrow_mut().take()) {
        let _ = open.update(cx, |_, window, _| window.remove_window());
    }
    let (x, y, scale) = place();
    let bounds = Bounds::new(point(px(x as f32 / scale), px(y as f32 / scale)), size(px(WIDTH), px(HEIGHT)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: false,
        show: true,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let frosted = glass::acrylic(window);
        cx.new(|_| PendingClip { game, frosted, busy: None, error: None })
    });
    if let Ok(handle) = opened {
        let handle: AnyWindowHandle = handle.into();
        OPEN.with(|slot| *slot.borrow_mut() = Some(handle));
        pin(handle, x, y, cx);
    }
}

/// Physical position and scale of the window inside the primary work area.
fn place() -> (i32, i32, f32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let scale = dpi as f32 / 96. * gpui::text_scale();
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let (w, h) = ((WIDTH * scale).round() as i32, (HEIGHT * scale).round() as i32);
        let gap = (16. * scale) as i32;
        ((work.right - w - gap).max(work.left), (work.bottom - h - gap).max(work.top), scale)
    }
}

/// Exact physical position, rounded corners, and above other windows. Runs
/// outside any update, so the window still hears that it moved.
fn pin(handle: AnyWindowHandle, x: i32, y: i32, cx: &mut App) {
    cx.spawn(async move |cx| {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW,
        };
        let Ok(Some(hwnd)) = handle.update(cx, |_, window, _| super::desktop::hwnd(window)) else { return };
        let corners = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corners as *const _ as *const _,
                std::mem::size_of_val(&corners) as u32,
            );
            // The frame is wider than the content; line the content up with the corner instead.
            let (mut frame, mut content) = (RECT::default(), POINT::default());
            let (x, y) = match GetWindowRect(hwnd, &mut frame).is_ok() && ClientToScreen(hwnd, &mut content).as_bool() {
                true => (x - (content.x - frame.left), y - (content.y - frame.top)),
                false => (x, y),
            };
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    })
    .detach();
}

fn close(window: &mut Window) {
    OPEN.with(|slot| slot.borrow_mut().take());
    window.remove_window();
}

impl PendingClip {
    fn answer(&mut self, action: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = crate::engine::handle().cloned() else {
            close(window);
            return;
        };
        self.busy = Some(action);
        self.error = None;
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            match action {
                "save" => async_runtime::block_on(commands::confirm_pending_clip(engine)).map(drop),
                _ => commands::discard_pending_clip(engine),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                // A failed discard still closes; there is nothing else to do.
                Err(e) if action == "save" => {
                    this.busy = None;
                    this.error = Some(e);
                    cx.notify();
                }
                _ => close(window),
            });
        })
        .detach();
    }
}

impl Render for PendingClip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        let body = match (&self.error, &self.game) {
            (Some(error), _) => error.clone(),
            (None, Some(game)) => tf("{} just closed. Do you want to save the buffered footage as a clip, or discard it?", &[game]),
            (None, None) => t("The game just closed. Do you want to save the buffered footage as a clip, or discard it?").to_owned(),
        };
        let choice = |id: &'static str, label: &'static str, primary: bool| {
            button(id, label, primary).when(busy.is_some(), |s| s.opacity(0.5).cursor_default())
        };
        div()
            .id("pending-clip")
            .size_full()
            .font_family(super::FONT)
            .bg(if self.frosted { glass::gradient(a(0x22222a, 0.7), a(0x141418, 0.8)) } else { glass::sheet() })
            .text_color(c(STONE_200))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().mt(px(1.)).flex_none().child(icon("videocam", 20., ACCENT_400)))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(t("Save the last few minutes?")))
                            .child(
                                div()
                                    .mt(px(4.))
                                    .text_size(px(12.))
                                    .text_color(c(if self.error.is_some() { RED_400 } else { STONE_400 }))
                                    .child(body),
                            ),
                    ),
            )
            .child(
                div()
                    .mt_auto()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        choice("clip-discard", if busy == Some("discard") { "Discarding…" } else { "Discard" }, false)
                            .when(busy.is_none(), |s| s.on_click(cx.listener(|this, _, window, cx| this.answer("discard", window, cx)))),
                    )
                    .child(
                        choice("clip-save", if busy == Some("save") { "Saving…" } else { "Save" }, true)
                            .when(busy.is_none(), |s| s.on_click(cx.listener(|this, _, window, cx| this.answer("save", window, cx)))),
                    ),
            )
    }
}
