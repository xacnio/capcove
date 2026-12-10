//! Window and area pickers: one topmost window per monitor over a frozen screenshot.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use capcove_engine::capture::{self, WinInfo};
use capcove_engine::host::{async_runtime, AppHandle, Manager};
use capcove_engine::MonitorInfo;
use gpui::{
    canvas, div, fill, img, point, prelude::*, px, quad, rgb, rgba, size, AnyWindowHandle, App, BorderStyle, Bounds,
    Context, Div, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    RenderImage, Rgba, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use image::RgbaImage;

use crate::i18n::t;

pub struct Screen {
    info: MonitorInfo,
    image: Option<RgbaImage>,
}

/// What the picker should collect before it opens.
pub struct Plan {
    screens: Vec<Screen>,
    windows: Option<Vec<WinInfo>>,
}

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Collects monitors, windows and screenshots; runs off the UI thread.
pub fn prepare(engine: &AppHandle, windows: bool, every_monitor: bool) -> Result<Plan, String> {
    let mut monitors = capture::list_monitors();
    if monitors.is_empty() {
        return Err("No monitors found".into());
    }
    if !every_monitor {
        let (x, y) = capture::cursor_position();
        let at = monitors
            .iter()
            .position(|m| x >= m.x && x < m.x + m.w as i32 && y >= m.y && y < m.y + m.h as i32)
            .unwrap_or(0);
        monitors = vec![monitors.swap_remove(at)];
    }
    let windows = windows.then(|| {
        let games = engine.state::<Arc<capcove_engine::games_db::GamesDb>>();
        capture::list_windows()
            .into_iter()
            .map(|mut window| {
                let path = capture::window_exe_path(window.id);
                if let Some(entry) = games.lookup(&window.app, path.as_deref()) {
                    window.app = entry.name;
                }
                window
            })
            .collect()
    });
    let screens = monitors
        .into_iter()
        .map(|info| {
            let shot = capture::capture_monitor_at(info.x + info.w as i32 / 2, info.y + info.h as i32 / 2);
            let image = shot.ok().map(|shot| shot.image).filter(|image| image.width() == info.w);
            Screen { info, image }
        })
        .collect();
    Ok(Plan { screens, windows })
}

pub fn is_open() -> bool {
    OPEN.with(Cell::get)
}

enum Pick {
    Window(WinInfo),
    Area { x: i32, y: i32, w: u32, h: u32 },
}

struct Session {
    windows: RefCell<Vec<AnyWindowHandle>>,
    live: Cell<bool>,
    done: Cell<bool>,
}

impl Session {
    fn finish(self: &Rc<Self>, pick: Option<Pick>, cx: &mut App) {
        if self.done.replace(true) {
            return;
        }
        OPEN.with(|open| open.set(false));
        let windows = self.windows.take();
        cx.defer(move |cx| {
            for window in windows {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            if let Some(pick) = pick {
                start(pick);
            }
        });
    }

    fn go_live(&self, cx: &mut App) {
        self.live.set(true);
        let windows = self.windows.borrow().clone();
        cx.defer(move |cx| {
            for window in windows {
                let _ = window.update(cx, |_, window, _| window.refresh());
            }
        });
    }
}

fn start(pick: Pick) {
    let Some(engine) = crate::engine::handle().cloned() else { return };
    async_runtime::spawn(async move {
        let result = match pick {
            Pick::Window(window) => {
                capcove_engine::recording::start_window_recording(&engine, window.id, window.title, window.app).await
            }
            Pick::Area { x, y, w, h } => capcove_engine::recording::start_area_recording(&engine, x, y, w, h).await,
        };
        if let Err(error) = result {
            capcove_engine::notify_error(&engine, &error);
        }
    });
}

pub fn open(plan: Plan, cx: &mut App) -> gpui::Result<()> {
    let session = Rc::new(Session { windows: RefCell::default(), live: Cell::new(false), done: Cell::new(false) });
    let windows = plan.windows.map(Rc::new);
    OPEN.with(|open| open.set(true));
    for screen in plan.screens {
        match open_screen(screen, windows.clone(), session.clone(), cx) {
            Ok(window) => session.windows.borrow_mut().push(window),
            Err(error) => {
                session.finish(None, cx);
                return Err(error);
            }
        }
    }
    Ok(())
}

fn open_screen(
    screen: Screen,
    windows: Option<Rc<Vec<WinInfo>>>,
    session: Rc<Session>,
    cx: &mut App,
) -> gpui::Result<AnyWindowHandle> {
    let info = screen.info.clone();
    let scale = info.scale.max(0.1);
    let bounds = Bounds::new(
        point(px(info.x as f32 / scale), px(info.y as f32 / scale)),
        size(px(info.w as f32 / scale), px(info.h as f32 / scale)),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // A frame is removed afterwards; a frameless window gets an inset.
        titlebar: Some(Default::default()),
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_movable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let handle = cx.open_window(options, |window, cx| {
        cover(window, &info, cx);
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            let preview = screen.image.as_ref().map(bgra);
            Overlay { preview, monitor: info.clone(), windows, session, focus, cursor: None, drag: None }
        })
    })?;
    Ok(handle.into())
}

fn bgra(image: &RgbaImage) -> Arc<RenderImage> {
    let mut image = image.clone();
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

/// Puts the window exactly over the monitor, above everything, and focuses it.
pub(super) fn cover(window: &mut Window, info: &MonitorInfo, cx: &mut App) {
    let (x, y, w, h) = (info.x, info.y, info.w as i32, info.h as i32);
    window.defer(cx, move |window, _| {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, SWP_FRAMECHANGED,
            SWP_SHOWWINDOW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };
        let Some(hwnd) = super::desktop::hwnd(window) else {
            window.activate_window();
            return;
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
            // No taskbar button.
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & !(WS_EX_APPWINDOW.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW.0 as isize);
            // Twice, as a DPI change resizes the first time.
            for _ in 0..2 {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW | SWP_FRAMECHANGED);
            }
        }
        take_foreground(hwnd);
    });
}

pub(super) fn take_foreground(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    };
    unsafe {
        let current = GetCurrentThreadId();
        let foreground = GetWindowThreadProcessId(GetForegroundWindow(), None);
        // Sharing the input queue lifts the focus lock.
        let attached = foreground != 0 && foreground != current && AttachThreadInput(current, foreground, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(current, foreground, false);
        }
    }
}

struct Overlay {
    preview: Option<Arc<RenderImage>>,
    monitor: MonitorInfo,
    windows: Option<Rc<Vec<WinInfo>>>,
    session: Rc<Session>,
    focus: FocusHandle,
    cursor: Option<gpui::Point<Pixels>>,
    drag: Option<gpui::Point<Pixels>>,
}

fn selection(a: gpui::Point<Pixels>, b: gpui::Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(point(a.x.min(b.x), a.y.min(b.y)), size((a.x - b.x).abs(), (a.y - b.y).abs()))
}

impl Overlay {
    /// Monitor pixels per window pixel.
    fn ratio(&self, window: &Window) -> f32 {
        self.monitor.w as f32 / f32::from(window.viewport_size().width).max(1.)
    }

    fn window_at(&self, cursor: gpui::Point<Pixels>, ratio: f32) -> Option<(&WinInfo, Bounds<Pixels>)> {
        self.windows.as_ref()?.iter().find_map(|target| {
            let rect = Bounds::new(
                point(px((target.x - self.monitor.x) as f32 / ratio), px((target.y - self.monitor.y) as f32 / ratio)),
                size(px(target.w as f32 / ratio), px(target.h as f32 / ratio)),
            );
            rect.contains(&cursor).then_some((target, rect))
        })
    }

    /// Monitor pixels, clamped to the monitor.
    fn pixels(&self, rect: Bounds<Pixels>, ratio: f32) -> [u32; 4] {
        let (mw, mh) = (self.monitor.w, self.monitor.h);
        let x = ((f32::from(rect.left()).max(0.) * ratio).round() as u32).min(mw.saturating_sub(1));
        let y = ((f32::from(rect.top()).max(0.) * ratio).round() as u32).min(mh.saturating_sub(1));
        let w = (f32::from(rect.size.width) * ratio).round() as u32;
        let h = (f32::from(rect.size.height) * ratio).round() as u32;
        [x, y, w.min(mw - x), h.min(mh - y)]
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.windows.is_some() {
            if let Some((target, _)) = self.window_at(event.position, self.ratio(window)) {
                self.session.finish(Some(Pick::Window(target.clone())), cx);
            }
            return;
        }
        self.drag = Some(event.position);
        self.cursor = Some(event.position);
        cx.notify();
    }

    fn release(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(start) = self.drag.take() else { return };
        let rect = selection(start, event.position);
        if rect.size.width < px(4.) || rect.size.height < px(4.) {
            cx.notify();
            return;
        }
        let [x, y, w, h] = self.pixels(rect, self.ratio(window));
        let pick = Pick::Area { x: self.monitor.x + x as i32, y: self.monitor.y + y as i32, w: w.max(2), h: h.max(2) };
        self.session.finish(Some(pick), cx);
    }
}

fn badge(text: String) -> Div {
    div()
        .absolute()
        .whitespace_nowrap()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(rgba(0x1c1917eb))
        .text_size(px(12.))
        .text_color(rgb(0xf5f5f4))
        .child(text)
}

fn outline(window: &mut Window, rect: Bounds<Pixels>, width: f32, color: Rgba) {
    window.paint_quad(quad(rect, px(0.), rgba(0x00000000), px(width), color, BorderStyle::Solid));
}

/// The parts of `bounds` outside `hole`.
fn around(bounds: Bounds<Pixels>, hole: Bounds<Pixels>) -> [Bounds<Pixels>; 4] {
    [
        Bounds::new(bounds.origin, size(bounds.size.width, hole.top() - bounds.top())),
        Bounds::new(point(bounds.left(), hole.bottom()), size(bounds.size.width, bounds.bottom() - hole.bottom())),
        Bounds::new(point(bounds.left(), hole.top()), size(hole.left() - bounds.left(), hole.size.height)),
        Bounds::new(point(hole.right(), hole.top()), size(bounds.right() - hole.right(), hole.size.height)),
    ]
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let live = self.session.live.get() || self.preview.is_none();
        let picking = self.windows.is_some();
        let ratio = self.ratio(window);
        let hovered = self
            .cursor
            .and_then(|cursor| self.window_at(cursor, ratio))
            .map(|(target, rect)| (target.title.chars().take(70).collect::<String>(), rect));
        let dragged = self.drag.zip(self.cursor).map(|(start, end)| selection(start, end));
        let highlight = hovered.as_ref().map(|(_, rect)| *rect);
        let hint = match (picking, live) {
            (true, false) => t("Screen frozen — select window · Middle mouse for live · Esc to cancel"),
            (true, true) => t("Live screen — select window · Esc to cancel"),
            (false, false) => t("Screen frozen — select area · Middle mouse for live · Esc to cancel"),
            (false, true) => t("Live screen — select area · Esc to cancel"),
        };
        div()
            .id("picker")
            .font_family(super::FONT)
            .size_full()
            .relative()
            // A faint fill keeps the transparent window clickable.
            .bg(rgba(0x00000002))
            .when(!picking, |el| el.cursor_crosshair())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.session.finish(None, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.session.finish(None, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, _, _, cx| this.session.go_live(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.cursor = Some(event.position);
                cx.notify();
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered && this.drag.is_none() {
                    this.cursor = None;
                    cx.notify();
                }
            }))
            .when_some(self.preview.clone().filter(|_| !live), |el, preview| {
                el.child(img(preview).absolute().size_full())
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if picking {
                            if let Some(rect) = highlight {
                                window.paint_quad(fill(rect, rgba(0xffffff80)));
                                outline(window, rect, 2., rgba(0xf59e0bd9));
                            }
                            return;
                        }
                        if !live {
                            let shade = rgba(0x00000073);
                            match dragged {
                                Some(rect) => around(bounds, rect).into_iter().for_each(|area| window.paint_quad(fill(area, shade))),
                                None => window.paint_quad(fill(bounds, shade)),
                            }
                        }
                        if let Some(rect) = dragged {
                            outline(window, rect, 1.5, rgb(0x22d3ee));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .when_some(dragged.zip(self.cursor), |el, (rect, cursor)| {
                let [_, _, w, h] = self.pixels(rect, ratio);
                el.child(badge(format!("{w} × {h}")).left(cursor.x + px(14.)).top(cursor.y + px(14.)))
            })
            .when_some(hovered, |el, (title, rect)| {
                el.child(badge(title).left(rect.left()).top((rect.top() - px(26.)).max(px(0.))))
            })
            .when(dragged.is_none() && highlight.is_none(), |el| {
                el.child(
                    div().absolute().top(px(24.)).w_full().flex().justify_center().child(
                        div()
                            .px(px(18.))
                            .py(px(8.))
                            .rounded_full()
                            .bg(rgba(0x1c1917e0))
                            .text_size(px(13.))
                            .text_color(rgb(0xf5f5f4))
                            .child(hint),
                    ),
                )
            })
    }
}
