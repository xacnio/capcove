//! The main window. It is opened on demand and closed to the tray, so a
//! hidden app keeps no window, swap chain or image caches around.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui::{
    point, prelude::*, px, size, App, Bounds, Context, Entity, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions,
};

use super::CapcoveApp;

thread_local! {
    static APP: RefCell<Option<Entity<CapcoveApp>>> = const { RefCell::new(None) };
    static MAIN: RefCell<Option<WindowHandle<Shell>>> = const { RefCell::new(None) };
    /// Whether the window is in front, and when it last stopped being.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static LEFT: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub struct Shell {
    pub(super) app: Entity<CapcoveApp>,
    _activation: gpui::Subscription,
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::splash::finish();
            if let Some(launched) = crate::engine::LAUNCHED.get() {
                log::info!("Window ready {:?} after launch", launched.elapsed());
            }
            std::thread::spawn(log_foreign_modules);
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

/// The main window, while it is open.
#[cfg(debug_assertions)]
pub(super) fn main_window() -> Option<WindowHandle<Shell>> {
    MAIN.with(|main| *main.borrow())
}

/// Opens the window, or brings it to the front.
pub fn show(cx: &mut App) {
    cx.defer(open);
}

/// Closes the window to the tray when it was in front (a tray click takes the
/// focus first), else shows it.
pub fn toggle(cx: &mut App) {
    cx.defer(|cx| {
        let front = ACTIVE.get() || LEFT.get().is_some_and(|at| at.elapsed() < Duration::from_millis(900));
        if let Some(handle) = MAIN.with(|main| *main.borrow()).filter(|_| front) {
            if handle.update(cx, |_, window, _| window.remove_window()).is_ok() {
                closed(cx);
                return;
            }
        }
        open(cx);
    });
}

fn open(cx: &mut App) {
    if let Some(handle) = MAIN.with(|main| *main.borrow()) {
        if handle.update(cx, |_, window, cx| super::desktop::reveal(window, cx)).is_ok() {
            return;
        }
    }
    let Some(app) = APP.with(|slot| slot.borrow().clone()) else { return };
    // Reuse the splash window, keeping its place and state.
    let adopted = crate::splash::hand_over();
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Capcove".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.), px(12.))),
        }),
        window_min_size: Some(size(px(720.), px(480.))),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        super::glass::frost(window);
        window.on_window_should_close(cx, |_, cx| {
            closed(cx);
            true
        });
        cx.new(|cx| {
            let activation = cx.observe_window_activation(window, |_, window, _| {
                let active = window.is_window_active();
                if ACTIVE.replace(active) && !active {
                    LEFT.set(Some(Instant::now()));
                }
            });
            Shell { app: app.clone(), _activation: activation }
        })
    });
    match opened {
        Ok(handle) => {
            MAIN.with(|main| *main.borrow_mut() = Some(handle));
            app.update(cx, |app, cx| app.window_opened(cx));
            if !adopted {
                cx.activate(true);
            }
        }
        Err(e) => log::warn!("failed to open the window: {e}"),
    }
}

fn closed(cx: &mut App) {
    MAIN.with(|main| *main.borrow_mut() = None);
    ACTIVE.set(false);
    LEFT.set(None);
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

/// Logs DLLs loaded from outside Windows and the app folder. Overlays and
/// capture tools that hook the GPU device show up here when startup is slow.
fn log_foreign_modules() {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleFileNameExW};
    use windows::Win32::System::Threading::GetCurrentProcess;

    let app_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_string_lossy().to_lowercase()));
    let windows_dir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    let mut modules = vec![HMODULE::default(); 1024];
    let mut needed = 0u32;
    let process = unsafe { GetCurrentProcess() };
    let size = (modules.len() * std::mem::size_of::<HMODULE>()) as u32;
    if unsafe { EnumProcessModules(process, modules.as_mut_ptr(), size, &mut needed) }.is_err() {
        return;
    }
    let count = (needed as usize / std::mem::size_of::<HMODULE>()).min(modules.len());
    let mut foreign = Vec::new();
    for module in &modules[..count] {
        let mut name = [0u16; 512];
        let len = unsafe { GetModuleFileNameExW(process, *module, &mut name) } as usize;
        let path = String::from_utf16_lossy(&name[..len]);
        let lower = path.to_lowercase();
        if lower.starts_with(&windows_dir) || app_dir.as_ref().is_some_and(|d| lower.starts_with(d.as_str())) {
            continue;
        }
        foreign.push(path);
    }
    if !foreign.is_empty() {
        log::info!("Foreign modules: {}", foreign.join(", "));
    }
}
