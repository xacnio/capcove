//! Tray menu drawn by the app: a small glass popup next to the cursor.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use capcove_engine::config::{ShortcutAction, ShortcutCapture};
use capcove_engine::shortcuts::{self, MenuEntry};
use gpui::{
    div, img, point, prelude::*, px, size, AnyElement, AnyWindowHandle, App, Bounds, Context, FocusHandle,
    FontWeight, Image, KeyDownEvent, SharedString, Subscription, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions,
};

use super::desktop::{self, Command};
use super::{glass, icon};
use crate::i18n::t;
use crate::theme::*;

const WIDTH: f32 = 272.;
const PAD: f32 = 6.;
const HEADER_H: f32 = 54.;
const ITEM_H: f32 = 34.;
const SEPARATOR_H: f32 = 9.;
const OPEN_MS: f32 = 140.;

thread_local! {
    static OPEN: RefCell<Option<AnyWindowHandle>> = const { RefCell::new(None) };
    static CLOSED: Cell<Option<Instant>> = const { Cell::new(None) };
}

enum Row {
    Item { id: String, label: String, icon: &'static str, keys: Vec<String>, danger: bool },
    Check { id: String, label: String, checked: bool },
    Separator,
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Separator => SEPARATOR_H,
            _ => ITEM_H,
        }
    }
}

enum Status {
    Recording(String),
    Buffering,
    Ready,
}

pub struct TrayMenu {
    rows: Vec<Row>,
    status: Status,
    frosted: bool,
    logo: Arc<Image>,
    focus: FocusHandle,
    opened: Instant,
    seen_active: bool,
    _activation: Option<Subscription>,
}

/// Opens the menu at `at` (physical screen pixels), or closes it when open.
pub fn toggle(at: (i32, i32), buffering: bool, logo: Arc<Image>, cx: &mut App) {
    // The click that closed the menu by taking focus away must not reopen it.
    if CLOSED.get().is_some_and(|at| at.elapsed() < Duration::from_millis(300)) {
        return;
    }
    if let Some(open) = OPEN.with(|slot| slot.borrow_mut().take()) {
        if open.update(cx, |_, window, _| window.remove_window()).is_ok() {
            return;
        }
    }
    let Some(engine) = crate::engine::handle() else { return };
    close_start_menu();
    let (rows, recording) = rows(engine);
    let status = match recording {
        Some(label) => Status::Recording(label),
        None if buffering => Status::Buffering,
        None => Status::Ready,
    };
    let height = PAD * 2. + HEADER_H + rows.iter().map(Row::height).sum::<f32>();
    let (x, y, scale) = place(at, WIDTH, height);
    let bounds = Bounds::new(point(px(x as f32 / scale), px(y as f32 / scale)), size(px(WIDTH), px(height)));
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
        pin(window, x, y, true, cx);
        close_on_outside_click(window, cx, close);
        cx.new(|cx: &mut Context<TrayMenu>| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            let activation = cx.observe_window_activation(window, |this, window, _| {
                if window.is_window_active() {
                    this.seen_active = true;
                } else if this.seen_active {
                    close(window);
                }
            });
            TrayMenu {
                rows,
                status,
                frosted,
                logo,
                focus,
                opened: Instant::now(),
                seen_active: false,
                _activation: Some(activation),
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

/// Status dot color and text: recording time, replay buffer, or ready.
pub(super) fn status(buffering: bool) -> (u32, SharedString) {
    let recording = crate::engine::handle().and_then(|engine| rows(engine).1);
    match recording {
        Some(label) => (RED_500, label.into()),
        None if buffering => (EMERALD_400, t("Replay Buffer").into()),
        None => (STONE_500, t("Ready").into()),
    }
}

/// The engine's tray entries, plus the recording line split off as a status.
fn rows(engine: &capcove_engine::AppHandle) -> (Vec<Row>, Option<String>) {
    let config = crate::engine::store::<capcove_engine::config::ConfigStore>().map(|store| store.get());
    let mut recording = None;
    let mut rows = Vec::new();
    for entry in shortcuts::tray_menu(engine) {
        match entry {
            MenuEntry::Item { id, label, .. } if id == "recording_status" => {
                recording = Some(label.trim_start_matches('●').trim().to_owned());
            }
            MenuEntry::Separator if recording.is_some() && rows.is_empty() => {}
            MenuEntry::Item { id, label, accelerator, .. } => {
                let icon = match id.as_str() {
                    "folder" => "folder",
                    "sync_now" => "sync",
                    "gallery" => "layout-grid",
                    "settings" => "gear",
                    "quit" => "close",
                    slot => {
                        let slot = slot.strip_prefix("slot:").unwrap_or(slot);
                        let found = config.as_ref().and_then(|c| c.shortcuts.iter().find(|s| s.id == slot).cloned());
                        match found {
                            Some(s) if s.actions.contains(&ShortcutAction::SaveReplay) => "wheel-save",
                            Some(s) if s.actions.contains(&ShortcutAction::OpenWheel) => "donut",
                            Some(s) => match s.capture {
                                ShortcutCapture::RecordWindow => "wheel-window",
                                ShortcutCapture::RecordArea => "wheel-area",
                                ShortcutCapture::RecordMonitor => "monitor",
                            },
                            None => "videocam",
                        }
                    }
                };
                let keys = accelerator.split('+').map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned).collect();
                let danger = id == "quit";
                rows.push(Row::Item { id, label, icon, keys, danger });
            }
            MenuEntry::Check { id, label, checked } => rows.push(Row::Check { id, label, checked }),
            MenuEntry::Separator => rows.push(Row::Separator),
        }
    }
    (rows, recording)
}

/// Closes the Start menu if it is open. It sits above every app window and a
/// click on the tray leaves it open, so a menu opened from there ends up behind it.
pub(super) fn close_start_menu() {
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_LWIN,
    };
    use windows::Win32::UI::Shell::{AppVisibility, IAppVisibility};
    let open = unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let open = CoCreateInstance::<_, IAppVisibility>(&AppVisibility, None, CLSCTX_INPROC_SERVER)
            .and_then(|visibility| visibility.IsLauncherVisible())
            .is_ok_and(|open| open.as_bool());
        if initialized {
            CoUninitialize();
        }
        open
    };
    if !open {
        return;
    }
    // The Windows key on its own toggles Start.
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_LWIN, dwFlags: flags, ..Default::default() } },
    };
    unsafe { SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], std::mem::size_of::<INPUT>() as i32) };
}

/// Top-left corner in physical pixels, kept inside the work area of the cursor's
/// monitor, and that monitor's scale.
fn place(at: (i32, i32), width: f32, height: f32) -> (i32, i32, f32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let scale = dpi as f32 / 96. * gpui::text_scale();
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let (w, h) = ((width * scale).round() as i32, (height * scale).round() as i32);
        let margin = (8. * scale) as i32;
        // Grows up and to the left of the cursor, like the system tray menus.
        let x = (at.0 - w).clamp(work.left + margin, (work.right - w - margin).max(work.left));
        let y = (at.1 - h).clamp(work.top + margin, (work.bottom - h - margin).max(work.top));
        (x, y, scale)
    }
}

/// Puts the content's top left corner at `x`, `y` (physical pixels), rounds the
/// corners, keeps the window above others, and gives it the foreground if `activate`.
pub(super) fn pin(window: &mut Window, x: i32, y: i32, activate: bool, cx: &mut App) {
    desktop::after_update(window, cx, move |hwnd| {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowRect, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW,
        };
        let corners = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corners as *const _ as *const _,
                std::mem::size_of_val(&corners) as u32,
            );
            // The frame is wider than the content.
            let (mut frame, mut content) = (RECT::default(), POINT::default());
            let (x, y) = match GetWindowRect(hwnd, &mut frame).is_ok() && ClientToScreen(hwnd, &mut content).as_bool() {
                true => (x - (content.x - frame.left), y - (content.y - frame.top)),
                false => (x, y),
            };
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        if activate {
            super::picker::take_foreground(hwnd);
        }
    });
}

/// Closes the window on a mouse press outside it. Activation alone misses
/// this when the window never got the foreground.
pub(super) fn close_on_outside_click(window: &Window, cx: &mut App, close: fn(&mut Window)) {
    let Some(hwnd) = desktop::hwnd(window) else { return };
    let hwnd = hwnd.0 as isize;
    window
        .spawn(cx, async move |cx| loop {
            cx.background_executor().timer(Duration::from_millis(40)).await;
            let outside = pressed_outside(hwnd);
            if cx.update(|window, _| if outside { close(window) }).is_err() || outside {
                return;
            }
        })
        .detach();
}

fn pressed_outside(hwnd: isize) -> bool {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};
    unsafe {
        if ![VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|key| GetAsyncKeyState(key.0 as i32) as u16 & 0x8000 != 0) {
            return false;
        }
        let (mut at, mut rect) = (POINT::default(), RECT::default());
        if GetCursorPos(&mut at).is_err() || GetWindowRect(HWND(hwnd as *mut _), &mut rect).is_err() {
            return false;
        }
        at.x < rect.left || at.x >= rect.right || at.y < rect.top || at.y >= rect.bottom
    }
}

fn keycap(key: String) -> AnyElement {
    div()
        .min_w(px(18.))
        .h(px(18.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(a(WHITE, 0.07))
        .border_1()
        .border_color(a(WHITE, 0.1))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(STONE_400))
        .child(key)
        .into_any_element()
}

impl TrayMenu {
    fn header(&self) -> AnyElement {
        let (dot, label): (u32, SharedString) = match &self.status {
            Status::Recording(label) => (RED_500, label.clone().into()),
            Status::Buffering => (EMERALD_400, t("Replay Buffer").into()),
            Status::Ready => (STONE_500, t("Ready").into()),
        };
        div()
            .h(px(HEADER_H))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .mb(px(2.))
            .border_b_1()
            .border_color(a(WHITE, 0.07))
            .child(img(self.logo.clone()).size(px(28.)).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::BOLD).text_color(c(STONE_100)).child("Capcove"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.5))
                            .text_color(c(STONE_400))
                            .child(div().size(px(7.)).flex_none().rounded_full().bg(c(dot)))
                            .child(div().truncate().child(label)),
                    ),
            )
            .into_any_element()
    }

    fn row(&self, ix: usize, row: &Row) -> AnyElement {
        let base = |id: &str| {
            let id = id.to_owned();
            div()
                .id(SharedString::from(format!("tray-{ix}")))
                .h(px(ITEM_H))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_size(px(13.))
                .hover(|s| s.bg(a(WHITE, 0.08)))
                .on_click(move |_, window, _| {
                    desktop::send(Command::Menu(id.clone()));
                    close(window);
                })
        };
        match row {
            Row::Separator => div().my(px(4.)).mx(px(8.)).h(px(1.)).bg(a(WHITE, 0.07)).into_any_element(),
            Row::Item { id, label, icon: name, keys, danger } => {
                let color = if *danger { RED_400 } else { STONE_200 };
                base(id)
                    .text_color(c(color))
                    .child(icon(name, 15., if *danger { RED_400 } else { STONE_400 }))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(label.clone()))
                    .child(div().flex_none().flex().gap(px(3.)).children(keys.iter().cloned().map(keycap)))
                    .into_any_element()
            }
            Row::Check { id, label, checked } => base(id)
                .text_color(c(STONE_200))
                .child(icon("keyboard", 15., STONE_400))
                .child(div().flex_1().min_w(px(0.)).truncate().child(label.clone()))
                .child(
                    div()
                        .relative()
                        .w(px(30.))
                        .h(px(17.))
                        .flex_none()
                        .rounded_full()
                        .bg(if *checked { c(ACCENT_500) } else { a(WHITE, 0.16) })
                        .child(
                            div()
                                .absolute()
                                .top(px(2.))
                                .left(px(if *checked { 15. } else { 2. }))
                                .size(px(13.))
                                .rounded_full()
                                .bg(c(WHITE)),
                        ),
                )
                .into_any_element(),
        }
    }
}

impl Render for TrayMenu {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = (self.opened.elapsed().as_secs_f32() * 1000. / OPEN_MS).min(1.);
        let shown = 1. - (1. - t).powi(3);
        if t < 1. {
            window.request_animation_frame();
        }
        let rows: Vec<AnyElement> = self.rows.iter().enumerate().map(|(ix, row)| self.row(ix, row)).collect();
        div()
            .id("tray-menu")
            .track_focus(&self.focus)
            .size_full()
            .p(px(PAD))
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
                    .top(px(6. * (1. - shown)))
                    .opacity(shown)
                    .child(self.header())
                    .children(rows),
            )
    }
}
