//! Tray icon and menu, global shortcuts, and closing to the tray.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capcove_engine::shortcuts::{self, MenuEntry, Request};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{Context, Window};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{CapcoveApp, View};

const ICON_PNG: &[u8] = include_bytes!("../../../../assets/app/32x32.png");

#[derive(Clone, Debug)]
pub enum Command {
    Show,
    Menu(String),
    Hotkey(String),
    Play(String),
    /// Window picker when true, area picker otherwise.
    Pick(bool),
}

thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    static SENDER: RefCell<Option<Sender<Command>>> = const { RefCell::new(None) };
}

/// Queues a command for the main window.
pub fn send(command: Command) {
    SENDER.with(|sender| {
        if let Some(sender) = sender.borrow().as_ref() {
            let _ = sender.send(command);
        }
    });
}

pub struct Desktop {
    hotkeys: Option<Hotkeys>,
    recording: bool,
    buffering: bool,
}

/// Sets up the tray and shortcuts when this process runs the engine.
pub fn init(window: &mut Window, cx: &mut Context<CapcoveApp>) -> Option<Desktop> {
    let engine = crate::engine::handle()?;
    let (sender, receiver) = channel::<Command>();
    SENDER.with(|slot| *slot.borrow_mut() = Some(sender.clone()));
    let hotkeys = match Hotkeys::new(sender.clone()) {
        Ok(hotkeys) => Some(hotkeys),
        Err(e) => {
            log::warn!("global shortcuts unavailable: {e}");
            None
        }
    };
    match make_tray(sender, engine) {
        Ok(tray) => {
            TRAY.with(|slot| *slot.borrow_mut() = Some(tray));
            window.on_window_should_close(cx, |window, _| {
                hide(window);
                false
            });
        }
        Err(e) => log::warn!("tray icon unavailable: {e}"),
    }
    cx.spawn_in(window, async move |this, cx| loop {
        cx.background_executor().timer(Duration::from_millis(50)).await;
        while let Ok(command) = receiver.try_recv() {
            if this.update_in(cx, |this, window, cx| this.run_desktop(command, window, cx)).is_err() {
                return;
            }
        }
    })
    .detach();
    let mut desktop = Desktop { hotkeys, recording: false, buffering: false };
    desktop.reload(engine);
    Some(desktop)
}

impl Desktop {
    /// Re-reads shortcuts and rebuilds the tray menu.
    pub fn reload(&mut self, engine: &capcove_engine::AppHandle) {
        if let Some(hotkeys) = &mut self.hotkeys {
            hotkeys.reload(engine);
        }
        refresh_menu(engine);
    }

    pub fn set_recording(&mut self, on: bool) {
        self.recording = on;
        self.apply_icon();
    }

    pub fn set_buffering(&mut self, on: bool) {
        self.buffering = on;
        self.apply_icon();
    }

    fn apply_icon(&self) {
        let Some(icon) = badge_icon(self.recording, self.buffering) else { return };
        TRAY.with(|tray| {
            if let Some(tray) = tray.borrow().as_ref() {
                let _ = tray.set_icon(Some(icon));
            }
        });
    }
}

impl CapcoveApp {
    fn run_desktop(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = crate::engine::handle() else { return };
        match command {
            Command::Show => reveal(window, cx),
            Command::Hotkey(id) => self.run_shortcut(&id, cx),
            Command::Play(name) => {
                self.view = View::Gallery;
                reveal(window, cx);
                self.open_player(&name, window, cx);
            }
            Command::Pick(windows) => self.pick(windows, windows, cx),
            Command::Menu(id) => match id.as_str() {
                "gallery" => {
                    self.view = View::Gallery;
                    reveal(window, cx);
                }
                "settings" => {
                    self.view = View::Settings;
                    reveal(window, cx);
                }
                "folder" => shortcuts::open_recordings_folder(engine),
                "sync_now" => shortcuts::sync_now(engine),
                "hotkeys_toggle" => {
                    shortcuts::toggle_hotkeys(engine);
                    if let Some(desktop) = &mut self.desktop {
                        desktop.reload(engine);
                    }
                }
                "quit" => cx.quit(),
                other => {
                    if let Some(slot) = other.strip_prefix("slot:") {
                        self.run_shortcut(slot, cx);
                    }
                }
            },
        }
        cx.notify();
    }

    fn run_shortcut(&mut self, slot: &str, cx: &mut Context<Self>) {
        let Some(engine) = crate::engine::handle() else { return };
        match shortcuts::run_slot_id(engine, slot) {
            None => {}
            Some(Request::Wheel) => super::wheel::toggle(self.recent_clips(), cx),
            Some(Request::PickWindow { multi_monitor }) => self.pick(true, multi_monitor, cx),
            Some(Request::PickArea) => self.pick(false, false, cx),
        }
    }

    pub(super) fn recent_clips(&self) -> Vec<super::wheel::Clip> {
        let Some(library) = &self.library else { return Vec::new() };
        let mut items: Vec<_> = library.items.iter().filter(|item| item.hosted.is_none()).collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.modified_ms));
        items
            .into_iter()
            .take(5)
            .map(|item| super::wheel::Clip { name: item.name.clone(), thumb: item.thumb.clone() })
            .collect()
    }

    fn pick(&mut self, windows: bool, every_monitor: bool, cx: &mut Context<Self>) {
        if super::picker::is_open() {
            return;
        }
        let Some(engine) = crate::engine::handle().cloned() else { return };
        cx.spawn(async move |this, cx| {
            let plan = cx.background_executor().spawn(async move { super::picker::prepare(&engine, windows, every_monitor) }).await;
            let error = match plan {
                Ok(plan) => cx.update(|cx| super::picker::open(plan, cx)).ok().and_then(|r| r.err()).map(|e| e.to_string()),
                Err(error) => Some(error),
            };
            if let Some(error) = error {
                let _ = this.update(cx, |this, cx| this.toast_with(error.into(), true, cx));
            }
        })
        .detach();
    }

    /// Engine events that change the tray or the shortcuts.
    pub(super) fn desktop_event(&mut self, event: &crate::engine::Event) {
        let (Some(engine), Some(desktop)) = (crate::engine::handle(), self.desktop.as_mut()) else { return };
        let on = || event.payload() == "true";
        match event.name.as_str() {
            "tray-refresh" => refresh_menu(engine),
            "settings-changed" => desktop.reload(engine),
            "tray-recording" => {
                desktop.set_recording(on());
                refresh_menu(engine);
            }
            "tray-buffering" => desktop.set_buffering(on()),
            _ => {}
        }
    }

    /// Settings edited in this window may change shortcuts or menu labels.
    pub(super) fn settings_saved(&mut self) {
        let Some(engine) = crate::engine::handle() else { return };
        capcove_engine::autostart::apply(engine);
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.reload(engine);
        }
    }
}

fn base_image() -> Option<image::RgbaImage> {
    Some(image::load_from_memory(ICON_PNG).ok()?.into_rgba8())
}

fn to_icon(img: image::RgbaImage) -> Option<Icon> {
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

/// Red dot bottom right while recording, green bottom left while buffering.
fn badge_icon(recording: bool, buffering: bool) -> Option<Icon> {
    let mut img = base_image()?;
    let (w, h) = img.dimensions();
    if buffering {
        draw_dot(&mut img, w, h, false, [34, 197, 94, 255]);
    }
    if recording {
        draw_dot(&mut img, w, h, true, [239, 68, 68, 255]);
    }
    to_icon(img)
}

fn draw_dot(img: &mut image::RgbaImage, w: u32, h: u32, right: bool, color: [u8; 4]) {
    let radius = (w.min(h) as f32 * 0.22).max(3.0);
    let outline = radius + 1.3;
    let cx = if right { w as f32 - radius - 1.0 } else { radius + 1.0 };
    let cy = h as f32 - radius - 1.0;
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 - cx, y as f32 - cy);
            let d = dx * dx + dy * dy;
            if d <= radius * radius {
                img.put_pixel(x, y, image::Rgba(color));
            } else if d <= outline * outline {
                img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
    }
}

fn build_menu(engine: &capcove_engine::AppHandle) -> Menu {
    let menu = Menu::new();
    for entry in shortcuts::tray_menu(engine) {
        let _ = match entry {
            MenuEntry::Item { id, label, accelerator, enabled } => {
                let accel = accelerator.parse().ok();
                menu.append(&MenuItem::with_id(id, label, enabled, accel))
            }
            MenuEntry::Check { id, label, checked } => menu.append(&CheckMenuItem::with_id(id, label, true, checked, None)),
            MenuEntry::Separator => menu.append(&PredefinedMenuItem::separator()),
        };
    }
    menu
}

fn refresh_menu(engine: &capcove_engine::AppHandle) {
    let menu = build_menu(engine);
    TRAY.with(|tray| {
        if let Some(tray) = tray.borrow().as_ref() {
            tray.set_menu(Some(Box::new(menu)));
        }
    });
}

fn make_tray(sender: Sender<Command>, engine: &capcove_engine::AppHandle) -> Result<TrayIcon, String> {
    let icon = base_image().and_then(to_icon).ok_or("icon")?;
    let clicks = sender.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        let show = matches!(
            event,
            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
                | TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
        );
        if show {
            let _ = clicks.send(Command::Show);
        }
    }));
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = sender.send(Command::Menu(event.id().as_ref().to_owned()));
    }));
    TrayIconBuilder::new()
        .with_id("main")
        .with_tooltip("Capcove")
        .with_icon(icon)
        .with_menu(Box::new(build_menu(engine)))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())
}

struct Hotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    slots: Arc<Mutex<HashMap<u32, String>>>,
}

impl Hotkeys {
    fn new(sender: Sender<Command>) -> global_hotkey::Result<Self> {
        let manager = GlobalHotKeyManager::new()?;
        let slots = Arc::new(Mutex::new(HashMap::<u32, String>::new()));
        let lookup = slots.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                if let Some(slot) = lookup.lock().ok().and_then(|slots| slots.get(&event.id).cloned()) {
                    let _ = sender.send(Command::Hotkey(slot));
                }
            }
        }));
        Ok(Self { manager, registered: Vec::new(), slots })
    }

    fn reload(&mut self, engine: &capcove_engine::AppHandle) {
        let _ = self.manager.unregister_all(&self.registered);
        self.registered.clear();
        let mut slots = HashMap::new();
        for (combo, slot) in shortcuts::hotkeys(engine) {
            match combo.parse::<HotKey>() {
                Ok(key) if self.manager.register(key).is_ok() => {
                    self.registered.push(key);
                    slots.insert(key.id(), slot);
                }
                _ => log::warn!("failed to register shortcut {combo}"),
            }
        }
        if let Ok(mut map) = self.slots.lock() {
            *map = slots;
        }
    }
}

pub(super) fn hwnd(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Hides the window and its taskbar button; the app keeps running.
pub fn hide(window: &mut Window) {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    match hwnd(window) {
        Some(hwnd) => unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        },
        None => window.minimize_window(),
    }
}

pub fn reveal(window: &mut Window, cx: &mut gpui::App) {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, ShowWindowAsync, SW_RESTORE, SW_SHOW};
    if let Some(hwnd) = hwnd(window) {
        // Async: a synchronous show would re-enter while the window is borrowed.
        unsafe {
            let command = if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindowAsync(hwnd, command);
        }
    }
    cx.activate(true);
    window.activate_window();
}
