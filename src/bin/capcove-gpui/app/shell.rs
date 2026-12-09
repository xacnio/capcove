//! The main window. It is opened on demand and closed to the tray, so a
//! hidden app keeps no window, swap chain or image caches around.

use std::cell::RefCell;
use std::time::Duration;

use gpui::{
    point, prelude::*, px, size, App, Bounds, Context, Entity, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions,
};

use super::CapcoveApp;

thread_local! {
    static APP: RefCell<Option<Entity<CapcoveApp>>> = const { RefCell::new(None) };
    static MAIN: RefCell<Option<WindowHandle<Shell>>> = const { RefCell::new(None) };
}

pub struct Shell {
    app: Entity<CapcoveApp>,
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::splash::close();
            // The splash was closed while this window was being created.
            if crate::splash::dismissed() && super::desktop::has_tray() {
                window.remove_window();
                closed(cx);
            }
            if let Some(launched) = crate::engine::LAUNCHED.get() {
                log::info!("Window ready {:?} after launch", launched.elapsed());
            }
        }
        self.app.clone()
    }
}

/// Creates the app state and opens the window unless it starts in the tray.
pub fn start(visible: bool, cx: &mut App) {
    let app = cx.new(CapcoveApp::new);
    APP.with(|slot| *slot.borrow_mut() = Some(app));
    if (visible && !crate::splash::dismissed()) || !super::desktop::has_tray() {
        open(cx);
    } else {
        trim_working_set(cx);
    }
}

pub fn is_open() -> bool {
    MAIN.with(|main| main.borrow().is_some())
}

/// Opens the window, or brings it to the front.
pub fn show(cx: &mut App) {
    cx.defer(open);
}

fn open(cx: &mut App) {
    if let Some(handle) = MAIN.with(|main| *main.borrow()) {
        if handle.update(cx, |_, window, cx| super::desktop::reveal(window, cx)).is_ok() {
            return;
        }
    }
    let Some(app) = APP.with(|slot| slot.borrow().clone()) else { return };
    // Take over the splash's place, size and state.
    let splash = crate::splash::placement();
    let bounds = match &splash {
        Some(p) => Bounds::new(
            point(px(p.x as f32 / p.scale), px(p.y as f32 / p.scale)),
            size(px(p.width as f32 / p.scale), px(p.height as f32 / p.scale)),
        ),
        None => Bounds::centered(None, size(px(1280.), px(800.)), cx),
    };
    let minimized = splash.as_ref().is_some_and(|p| p.minimized);
    let options = WindowOptions {
        window_bounds: Some(if splash.as_ref().is_some_and(|p| p.maximized) {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }),
        titlebar: Some(TitlebarOptions {
            title: Some("Capcove".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.), px(12.))),
        }),
        window_min_size: Some(size(px(720.), px(480.))),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        window.on_window_should_close(cx, |_, cx| {
            closed(cx);
            true
        });
        cx.new(|_| Shell { app: app.clone() })
    });
    match opened {
        Ok(handle) => {
            MAIN.with(|main| *main.borrow_mut() = Some(handle));
            app.update(cx, |app, cx| app.window_opened(cx));
            if minimized {
                let _ = handle.update(cx, |_, window, _| window.minimize_window());
            } else {
                cx.activate(true);
            }
        }
        Err(e) => {
            crate::splash::close();
            log::warn!("failed to open the window: {e}");
        }
    }
}

fn closed(cx: &mut App) {
    MAIN.with(|main| *main.borrow_mut() = None);
    cx.defer(|cx| {
        if let Some(app) = APP.with(|slot| slot.borrow().clone()) {
            app.update(cx, |app, _| app.window_closed());
        }
        cx.clear_assets();
        trim_working_set(cx);
    });
}

/// Hands unused pages back to the system once the freed memory settles.
fn trim_working_set(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        if is_open() {
            return;
        }
        use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    })
    .detach();
}
