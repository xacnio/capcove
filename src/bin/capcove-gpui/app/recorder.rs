//! Recorder: a floating control bar, the engine's dashed frame around the
//! area, and a thumbnail grid for picking a window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use capcove_engine::capture;
use capcove_engine::host::Manager;
use capcove_engine::recorder_frame as frame;
use capcove_engine::recording::RecordingManager;
use capcove_engine::shortcuts::{self, Capture};
use gpui::{
    canvas, div, img, point, prelude::*, px, size, AnyWindowHandle, App, Bounds, Context, FocusHandle, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, RenderImage, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowControlArea, WindowHandle, WindowKind, WindowOptions,
};
use serde_json::json;

use super::icon;
use crate::i18n::t;
use crate::settings::Settings;
use crate::theme::*;

const BAR_W: f32 = 560.;
const BAR_H: f32 = 56.;
const GAP: f32 = 12.;
const MARGIN: f32 = 24.;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Area,
    Window,
    Fullscreen,
}

#[derive(Clone)]
struct Target {
    hwnd: u32,
    title: String,
    app: String,
}

/// The open mode, for the gallery's toolbar.
static MODE: Mutex<Option<Mode>> = Mutex::new(None);

thread_local! {
    static BAR: RefCell<Option<WindowHandle<Bar>>> = const { RefCell::new(None) };
    static PICKER: RefCell<Option<AnyWindowHandle>> = const { RefCell::new(None) };
}

pub fn mode() -> Option<Mode> {
    *MODE.lock().unwrap()
}

fn set_mode(mode: Option<Mode>) {
    *MODE.lock().unwrap() = mode;
}

/// Closes the bar and the frame without asking.
#[cfg(debug_assertions)]
pub(super) fn close_all(cx: &mut App) {
    if let Some(engine) = crate::engine::handle() {
        frame::close(engine);
    }
    if let Some(handle) = BAR.with(|bar| bar.borrow_mut().take()) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    set_mode(None);
}

/// The gallery toolbar's entry point. Window mode picks first and opens the
/// bar only once a window is chosen.
pub fn open_mode(mode: Mode, cx: &mut App) {
    if mode == Mode::Window {
        open_picker(cx);
        return;
    }
    with_bar(cx, move |bar, window, cx| bar.switch(mode, window, cx));
}

fn with_bar(cx: &mut App, f: impl FnOnce(&mut Bar, &mut Window, &mut Context<Bar>) + 'static) {
    let mut f = Some(f);
    if let Some(handle) = BAR.with(|bar| *bar.borrow()) {
        let updated = handle.update(cx, |bar, window, cx| {
            window.activate_window();
            if let Some(f) = f.take() {
                f(bar, window, cx);
            }
        });
        if updated.is_ok() {
            return;
        }
    }
    let Some(f) = f else { return };
    let Some(engine) = crate::engine::handle() else { return };
    let (x, y) = corner(engine);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(x), px(y)), size(px(BAR_W), px(BAR_H))))),
        titlebar: Some(TitlebarOptions { title: Some("Capcove".into()), appears_transparent: true, ..Default::default() }),
        kind: WindowKind::PopUp,
        is_resizable: false,
        ..Default::default()
    };
    let hide = Settings::load().bool(&["hide_overlays_from_capture"], true);
    let opened = cx.open_window(options, |window, cx| {
        if let Some(hwnd) = super::desktop::hwnd(window) {
            capcove_engine::win_util::set_capture_hidden(hwnd.0 as usize as u32, hide);
            topmost(hwnd);
            frame::set_companion(hwnd.0 as isize);
        }
        cx.new(|cx| {
            let mut bar = Bar::new(window, cx);
            f(&mut bar, window, cx);
            bar
        })
    });
    match opened {
        Ok(handle) => BAR.with(|bar| *bar.borrow_mut() = Some(handle)),
        Err(e) => log::warn!("recorder bar could not be opened: {e}"),
    }
}

fn topmost(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// The part of the monitor at a point that the taskbar leaves free, physical px.
fn work_area(x: i32, y: i32) -> Option<(f32, f32, f32, f32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool().then(|| {
        let r = info.rcWork;
        (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32)
    })
}

/// Bottom-right corner of the primary monitor, above the taskbar, logical px.
fn corner(engine: &capcove_engine::AppHandle) -> (f32, f32) {
    let Some(m) = engine.primary_monitor().ok().flatten() else { return (100., 100.) };
    let s = m.scale_factor() as f32 * gpui::text_scale();
    let (x, y, w, h) = work_area(m.position().x, m.position().y).unwrap_or((
        m.position().x as f32,
        m.position().y as f32,
        m.size().width as f32,
        m.size().height as f32,
    ));
    ((x + w) / s - BAR_W - MARGIN, (y + h) / s - BAR_H - MARGIN)
}

/// Where the bar sits next to a frame (physical px): below, above, beside,
/// or else in the corner.
fn attach(frame: (i32, i32, u32, u32), window: &Window) -> Option<(i32, i32)> {
    let (fx, fy, fw, fh) = (frame.0 as f32, frame.1 as f32, frame.2 as f32, frame.3 as f32);
    let monitors = capture::list_monitors();
    let (cx, cy) = (fx + fw / 2., fy + fh / 2.);
    let m = monitors
        .iter()
        .find(|m| cx >= m.x as f32 && cx < (m.x + m.w as i32) as f32 && cy >= m.y as f32 && cy < (m.y + m.h as i32) as f32)
        .or(monitors.first())?;
    let s = window.scale_factor();
    let (bw, bh, gap) = (BAR_W * s, BAR_H * s, GAP * s);
    let (mx, my, mw, mh) = work_area(cx as i32, cy as i32).unwrap_or((m.x as f32, m.y as f32, m.w as f32, m.h as f32));
    let centered_x = (cx - bw / 2.).clamp(mx, (mx + mw - bw).max(mx));
    let centered_y = (cy - bh / 2.).clamp(my, (my + mh - bh).max(my));
    let spot = if fy + fh + gap + bh <= my + mh {
        (centered_x, fy + fh + gap)
    } else if fy - gap - bh >= my {
        (centered_x, fy - gap - bh)
    } else if fx + fw + gap + bw <= mx + mw {
        (fx + fw + gap, centered_y)
    } else if fx - gap - bw >= mx {
        (fx - gap - bw, centered_y)
    } else {
        (mx + mw - bw - MARGIN * s, my + mh - bh - MARGIN * s)
    };
    Some((spot.0.round() as i32, spot.1.round() as i32))
}

fn move_to(window: &Window, x: i32, y: i32, cx: &mut App) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE};
    super::desktop::after_update(window, cx, move |hwnd| unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    });
}

fn window_rect(window: &Window) -> Option<windows::Win32::Foundation::RECT> {
    let hwnd = super::desktop::hwnd(window)?;
    let mut rect = windows::Win32::Foundation::RECT::default();
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(rect)
}

/// The window's top left corner, physical px.
fn position(window: &Window) -> Option<(i32, i32)> {
    window_rect(window).map(|rect| (rect.left, rect.top))
}

/// The window lies wholly on one monitor, clear of the taskbar.
fn on_screen(window: &Window) -> bool {
    let Some(r) = window_rect(window) else { return false };
    let Some((x, y, w, h)) = work_area((r.left + r.right) / 2, (r.top + r.bottom) / 2) else { return false };
    let (left, top, right, bottom) = (r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
    left >= x && top >= y && right <= x + w && bottom <= y + h
}

fn park(window: &Window, cx: &mut App) -> Option<(i32, i32)> {
    let engine = crate::engine::handle()?;
    let s = window.scale_factor();
    let (x, y) = corner(engine);
    let spot = ((x * s).round() as i32, (y * s).round() as i32);
    move_to(window, spot.0, spot.1, cx);
    Some(spot)
}

fn recording() -> Option<capcove_engine::recording::RecordingSession> {
    crate::engine::handle()?.state::<Arc<RecordingManager>>().current_session()
}

struct Bar {
    mode: Mode,
    target: Option<Target>,
    want_live: bool,
    opacity: u8,
    session: Option<capcove_engine::recording::RecordingSession>,
    slider: Rc<Cell<Bounds<Pixels>>>,
    /// Frame rect the bar was last attached to.
    attached: Option<(i32, i32, u32, u32)>,
    /// Where the bar was last put or seen, physical px.
    placed: Option<(i32, i32)>,
    /// When the user last dragged the bar.
    dragged: Option<Instant>,
    /// The frame is being dragged and moves the bar along.
    following: bool,
    minimized: bool,
}

impl Bar {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let entity = cx.entity();
        window.on_window_should_close(cx, move |_, cx| entity.update(cx, |bar, cx| bar.can_close(cx)));
        cx.observe_window_activation(window, |bar, window, cx| {
            if window.is_window_active() && bar.minimized {
                bar.minimized = false;
                bar.show_frame(window, cx, false);
            }
        })
        .detach();
        cx.observe_window_bounds(window, |bar, window, _| bar.moved(window)).detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            if this.update_in(cx, |bar, window, cx| bar.tick(window, cx)).is_err() {
                return;
            }
        })
        .detach();
        Bar {
            mode: Mode::Area,
            target: None,
            want_live: false,
            opacity: 100,
            session: recording(),
            slider: Rc::default(),
            attached: None,
            placed: None,
            dragged: None,
            following: false,
            minimized: false,
        }
    }

    /// Dragging the bar in area mode takes the frame along.
    fn moved(&mut self, window: &mut Window) {
        let Some(spot) = position(window) else { return };
        let Some(last) = self.placed.replace(spot) else { return };
        // A dragged frame moves the bar itself.
        if spot == last || self.mode != Mode::Area || self.minimized || self.following || frame::moving() {
            return;
        }
        let (Some(engine), Some((x, y, w, h))) = (crate::engine::handle(), self.attached.or_else(frame::rect)) else { return };
        let (x, y) = (x + spot.0 - last.0, y + spot.1 - last.1);
        frame::move_to(engine, x, y);
        self.attached = Some((x, y, w, h));
        self.dragged = Some(Instant::now());
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = recording();
        if session.is_some() != self.session.is_some() {
            if let Some(engine) = crate::engine::handle() {
                frame::set_recording(engine, session.is_some());
            }
        }
        let changed = session.as_ref().map(|s| (s.started_at, s.live)) != self.session.as_ref().map(|s| (s.started_at, s.live));
        self.session = session;
        if frame::moving() {
            self.following = true;
        } else if self.following {
            // Keep the gap the drag left, unless the bar went off screen.
            self.following = false;
            self.placed = position(window);
            self.attached = if on_screen(window) { frame::rect() } else { None };
        }
        let dragging = self.dragged.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if self.mode == Mode::Area && !self.minimized && !dragging && !frame::moving() {
            let rect = frame::rect();
            if rect.is_some() && rect != self.attached {
                self.attached = rect;
                if let Some((x, y)) = rect.and_then(|r| attach(r, window)) {
                    self.placed = Some((x, y));
                    move_to(window, x, y, cx);
                }
            }
        }
        // A click on the taskbar raises it over the bar where they overlap.
        if !self.minimized && !on_screen(window) {
            super::desktop::after_update(window, cx, topmost);
        }
        // The clock ticks every second.
        if changed || self.session.is_some() {
            cx.notify();
        }
    }

    fn can_close(&mut self, _cx: &mut Context<Self>) -> bool {
        if self.session.is_some() {
            return false;
        }
        if let Some(engine) = crate::engine::handle() {
            frame::close(engine);
        }
        BAR.with(|bar| bar.borrow_mut().take());
        set_mode(None);
        true
    }

    fn show_frame(&mut self, window: &mut Window, cx: &mut Context<Self>, fresh: bool) {
        let Some(engine) = crate::engine::handle() else { return };
        match self.mode {
            Mode::Area => {
                if fresh {
                    self.attached = None;
                }
                frame::show_area(engine, None);
            }
            Mode::Window => match &self.target {
                Some(target) => {
                    frame::track_window(engine, target.hwnd);
                    if fresh {
                        self.placed = park(window, cx).or(self.placed);
                    }
                }
                None => frame::hide(engine),
            },
            Mode::Fullscreen => {
                frame::hide(engine);
                if fresh {
                    self.placed = park(window, cx).or(self.placed);
                }
            }
        }
    }

    fn switch(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            return;
        }
        self.mode = mode;
        set_mode(Some(mode));
        self.show_frame(window, cx, true);
        cx.notify();
    }

    fn pick(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.target = Some(target);
        self.switch(Mode::Window, window, cx);
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = crate::engine::handle() else { return };
        let capture = match self.mode {
            Mode::Area => {
                let Some((x, y, w, h)) = frame::interior() else { return };
                Capture::Area { x, y, w, h }
            }
            Mode::Window => {
                let Some(target) = self.target.clone() else { return };
                Capture::Window { hwnd: target.hwnd, title: target.title, app: target.app }
            }
            Mode::Fullscreen => Capture::Monitor,
        };
        shortcuts::start_capture(engine, capture, self.want_live);
        self.want_live = false;
        cx.notify();
    }

    fn toggle_mic(&mut self, cx: &mut Context<Self>) {
        let mut settings = Settings::load();
        let muted = settings.bool(&["video", "audio", "mic_muted"], false);
        if let Err(e) = settings.set(&["video", "audio", "mic_muted"], json!(!muted)) {
            log::warn!("recorder could not save the microphone setting: {e}");
        }
        cx.notify();
    }

    fn toggle_live(&mut self, cx: &mut Context<Self>) {
        match (&self.session, crate::engine::handle()) {
            (Some(_), Some(engine)) => {
                shortcuts::wheel_action(engine, "toggle_live_streaming", None);
            }
            _ => self.want_live = !self.want_live,
        }
        cx.notify();
    }

    fn set_opacity(&mut self, percent: u8, window: &mut Window, cx: &mut Context<Self>) {
        self.opacity = percent.clamp(40, 100);
        if let Some(hwnd) = super::desktop::hwnd(window) {
            let alpha = (u32::from(self.opacity) * 255 / 100) as u8;
            capcove_engine::win_util::set_window_opacity(hwnd.0 as usize as u32, alpha);
        }
        cx.notify();
    }

    fn minimize(&mut self, window: &mut Window) {
        if let Some(engine) = crate::engine::handle() {
            frame::hide(engine);
        }
        self.minimized = true;
        window.minimize_window();
    }
}

fn toggle_button(id: &'static str, name: &'static str, active: bool, disabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(c(if active { ACCENT_500 } else { STONE_800 }))
        .bg(if active { a(ACCENT_500, 0.1) } else { c(STONE_900) })
        .when(disabled, |s| s.opacity(0.4))
        .when(!disabled, |s| s.occlude().cursor_pointer().hover(|s| s.border_color(c(STONE_700))))
        .child(icon(name, 15., if active { ACCENT_400 } else { STONE_400 }))
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = self.session.is_some();
        let live = self.session.as_ref().map_or(self.want_live, |s| s.live);
        let mic = !Settings::load().bool(&["video", "audio", "mic_muted"], false);
        let elapsed = self.session.as_ref().map(|s| {
            let secs = (chrono::Utc::now().timestamp() - s.started_at).max(0);
            format!("{:02}:{:02}", secs / 60, secs % 60)
        });
        let can_start = self.mode != Mode::Window || self.target.is_some();
        let opacity = self.opacity;

        let modes = [
            ("rec-area", "crop-free", Mode::Area),
            ("rec-window", "window", Mode::Window),
            ("rec-full", "fullscreen", Mode::Fullscreen),
        ]
        .into_iter()
        .map(|(id, name, mode)| {
            toggle_button(id, name, self.mode == mode, recording).when(!recording, |s| {
                s.on_click(cx.listener(move |bar, _, window, cx| {
                    if mode == Mode::Window {
                        open_picker(cx);
                    } else if bar.mode != mode {
                        bar.switch(mode, window, cx);
                    }
                }))
            })
        });

        let bounds = self.slider.clone();
        let slider = div()
            .id("opacity")
            .relative()
            .w(px(64.))
            .h(px(16.))
            .flex_none()
            .flex()
            .items_center()
            .occlude()
            .cursor_pointer()
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| ()).absolute().size_full())
            .child(
                div().w_full().h(px(6.)).rounded_full().bg(c(STONE_800)).child(
                    div().h_full().rounded_full().bg(c(ACCENT_500)).w(px(64. * (f32::from(opacity) - 40.) / 60.)),
                ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|bar, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    bar.slide(event.position.x, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|bar, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    bar.slide(event.position.x, window, cx);
                }
            }));

        let right = if let Some(elapsed) = elapsed {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(a(RED_500, 0.3))
                        .bg(a(RED_500, 0.1))
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(RED_400))
                        .child(div().size(px(6.)).rounded_full().bg(c(RED_400)))
                        .child(elapsed),
                )
                .child(
                    div()
                        .id("rec-stop")
                        .size(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .occlude()
                        .bg(c(STONE_800))
                        .hover(|s| s.bg(c(STONE_700)))
                        .cursor_pointer()
                        .child(icon("wheel-stop", 15., STONE_100))
                        .on_click(|_, _, _| {
                            if let Some(engine) = crate::engine::handle() {
                                shortcuts::stop_recording(engine);
                            }
                        }),
                )
                .into_any_element()
        } else {
            div()
                .id("rec-start")
                .h(px(32.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .occlude()
                .bg(c(ACCENT_500))
                .when(can_start, |s| s.cursor_pointer().hover(|s| s.bg(c(ACCENT_400))))
                .when(!can_start, |s| s.opacity(0.6))
                .child(icon("record-dot", 13., STONE_950))
                .when(can_start, |s| s.on_click(cx.listener(|bar, _, _, cx| bar.start(cx))))
                .into_any_element()
        };

        div()
            .id("recorder")
            .font_family(super::FONT)
            .size_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .bg(c(0x0f0f0f))
            .border_1()
            .border_color(a(WHITE, 0.08))
            .text_color(c(STONE_200))
            .window_control_area(WindowControlArea::Drag)
            .child(icon("wheel-record", 18., ACCENT_400).mr(px(4.)))
            .children(modes)
            .child(toggle_button("rec-mic", "mic", mic, false).on_click(cx.listener(|bar, _, _, cx| bar.toggle_mic(cx))))
            .child(toggle_button("rec-live", "youtube", live, false).on_click(cx.listener(|bar, _, _, cx| bar.toggle_live(cx))))
            .child(slider)
            .child(div().flex_1())
            .child(right)
            .child(
                div()
                    .id("rec-min")
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .occlude()
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.08)))
                    .child(icon("win-min", 12., STONE_500))
                    .on_click(cx.listener(|bar, _, window, _| bar.minimize(window))),
            )
            .child(
                div()
                    .id("rec-close")
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .occlude()
                    .when(!recording, |s| s.cursor_pointer().hover(|s| s.bg(c(RED_500))))
                    .when(recording, |s| s.opacity(0.4))
                    .child(icon("win-close", 12., STONE_500))
                    .on_click(cx.listener(|bar, _, window, cx| {
                        if bar.can_close(cx) {
                            window.remove_window();
                        }
                    })),
            )
    }
}

impl Bar {
    fn slide(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let track = self.slider.get();
        let ratio = (f32::from(x - track.origin.x) / f32::from(track.size.width).max(1.)).clamp(0., 1.);
        self.set_opacity((40. + ratio * 60.).round() as u8, window, cx);
    }
}

struct Thumb {
    hwnd: u32,
    title: String,
    app: String,
    image: Option<Arc<RenderImage>>,
}

struct Picker {
    focus: FocusHandle,
    windows: Option<Vec<Thumb>>,
}

fn open_picker(cx: &mut App) {
    if let Some(handle) = PICKER.with(|p| *p.borrow()) {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return;
        }
    }
    let Some(engine) = crate::engine::handle() else { return };
    let (w, h) = engine
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| {
            let s = m.scale_factor() as f32 * gpui::text_scale();
            ((m.size().width as f32 / s * 0.7).max(720.), (m.size().height as f32 / s * 0.7).max(480.))
        })
        .unwrap_or((900., 620.));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(w), px(h)), cx))),
        titlebar: Some(TitlebarOptions { title: Some("Capcove".into()), appears_transparent: true, ..Default::default() }),
        kind: WindowKind::PopUp,
        is_resizable: false,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        if let Some(hwnd) = super::desktop::hwnd(window) {
            topmost(hwnd);
        }
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            cx.spawn(async move |this, cx| {
                let windows = cx.background_executor().spawn(async { capture::list_windows() }).await;
                let hwnds: Vec<u32> = windows.iter().map(|w| w.id).collect();
                let list = windows
                    .into_iter()
                    .map(|w| Thumb { hwnd: w.id, title: w.title, app: w.app, image: None })
                    .collect();
                if this.update(cx, |p: &mut Picker, cx| {
                    p.windows = Some(list);
                    cx.notify();
                })
                .is_err()
                {
                    return;
                }
                // One capture per window, filled in as they land.
                for hwnd in hwnds {
                    let image = cx
                        .background_executor()
                        .spawn(async move { capture::capture_window_thumbnail(hwnd).map(|i| thumbnail(&i)) })
                        .await;
                    let Some(image) = image else { continue };
                    let alive = this.update(cx, |p: &mut Picker, cx| {
                        if let Some(thumb) = p.windows.iter_mut().flatten().find(|t| t.hwnd == hwnd) {
                            thumb.image = Some(image);
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        return;
                    }
                }
            })
            .detach();
            Picker { focus, windows: None }
        })
    });
    match opened {
        Ok(handle) => PICKER.with(|p| *p.borrow_mut() = Some(handle.into())),
        Err(e) => log::warn!("window picker could not be opened: {e}"),
    }
}

fn thumbnail(image: &image::RgbaImage) -> Arc<RenderImage> {
    let scale = (320. / image.width().max(1) as f32).min(1.);
    let w = ((image.width() as f32 * scale).round() as u32).max(1);
    let h = ((image.height() as f32 * scale).round() as u32).max(1);
    let mut small = image::imageops::resize(image, w, h, image::imageops::FilterType::Triangle);
    for pixel in small.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(small)]))
}

fn close_picker(window: &mut Window) {
    PICKER.with(|p| p.borrow_mut().take());
    window.remove_window();
}

impl Picker {
    fn cancel(&mut self, window: &mut Window) {
        close_picker(window);
        if BAR.with(|bar| bar.borrow().is_none()) {
            set_mode(None);
        }
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thumb) = self.windows.as_ref().and_then(|w| w.get(index)) else { return };
        let target = Target { hwnd: thumb.hwnd, title: thumb.title.clone(), app: thumb.app.clone() };
        close_picker(window);
        capcove_engine::win_util::bring_window_to_foreground(target.hwnd);
        cx.defer(move |cx| with_bar(cx, move |bar, window, cx| bar.pick(target, window, cx)));
    }
}

impl Render for Picker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.windows {
            None => div().size_full().flex().items_center().justify_center().text_size(px(13.)).text_color(c(STONE_500)).child(t("Loading windows…")).into_any_element(),
            Some(list) if list.is_empty() => div().size_full().flex().items_center().justify_center().text_size(px(13.)).text_color(c(STONE_500)).child(t("No windows found")).into_any_element(),
            Some(list) => div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .children(list.iter().enumerate().map(|(i, thumb)| {
                    let label: SharedString = if thumb.title.is_empty() { thumb.app.clone() } else { thumb.title.clone() }.into();
                    div()
                        .id(("thumb", i))
                        .group(SharedString::from(format!("thumb-{i}")))
                        .w(px(200.))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(c(STONE_800))
                        .bg(c(STONE_900))
                        .cursor_pointer()
                        .hover(|s| s.border_color(c(ACCENT_500)))
                        .child(
                            div()
                                .w_full()
                                .h(px(112.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(c(0x000000))
                                .child(match &thumb.image {
                                    Some(image) => img(image.clone()).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                                    None => div().text_size(px(11.)).text_color(c(STONE_600)).child(t("No preview")).into_any_element(),
                                }),
                        )
                        .child(
                            div()
                                .px(px(8.))
                                .py(px(6.))
                                .text_size(px(12.))
                                .text_color(c(STONE_300))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(label),
                        )
                        .on_click(cx.listener(move |p, _, window, cx| p.choose(i, window, cx)))
                }))
                .into_any_element(),
        };
        div()
            .size_full()
            .font_family(super::FONT)
            .flex()
            .flex_col()
            .bg(c(0x0f0f0f))
            .border_1()
            .border_color(a(WHITE, 0.08))
            .text_color(c(STONE_200))
            .on_key_down(cx.listener(|p, event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    p.cancel(window);
                }
            }))
            .child(
                div()
                    .id("picker-head")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(16.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(a(WHITE, 0.06))
                    .window_control_area(WindowControlArea::Drag)
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_300)).child(t("Pick a window")))
                    .child(
                        div()
                            .id("picker-close")
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .occlude()
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(icon("close", 16., STONE_500))
                            .on_click(cx.listener(|p, _, window, _| p.cancel(window))),
                    ),
            )
            .child(div().id("picker-grid").track_focus(&self.focus).flex_1().overflow_y_scroll().p(px(16.)).child(body))
    }
}
