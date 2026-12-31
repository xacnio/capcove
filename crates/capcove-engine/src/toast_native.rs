//! Toast overlay drawn into a GDI layered window. Windows-only.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::host::{AppHandle, Manager};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetMonitorInfoW, MonitorFromPoint, SelectObject, SetBkMode, SetTextColor, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DRAW_TEXT_FORMAT, DT_CALCRECT, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
    DT_WORDBREAK, HDC, HFONT, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS,
    TRANSPARENT as GDI_TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, KillTimer, RegisterClassExW, SetTimer,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, SWP_NOACTIVATE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::config::{ConfigStore, HudCorner};
use crate::toast::ToastCategory;

const CLASS_NAME: PCWSTR = w!("CapcoveNativeToast");
// Sizes in logical pixels, scaled by the primary monitor's DPI.
const CARD_W: f32 = 380.0;
/// Corners away from the screen edge; the ones on it stay square.
const RADIUS: f32 = 16.0;
const PAD: f32 = 16.0;
/// Width of the icon column; a game icon fills it.
const ICON: f32 = 36.0;
const ICON_RADIUS: f32 = 9.0;
/// The category symbol drawn when there is no game icon.
const SYMBOL: f32 = 30.0;
const ICON_GAP: f32 = 14.0;
const GAP: f32 = 6.0;
const EDGE: f32 = 3.0;
const SHADOW: f32 = 22.0;
const TITLE_PX: f32 = 15.0;
const TITLE_H: f32 = 21.0;
const BODY_PX: f32 = 13.0;
const BAR_H: f32 = 2.0;
const PROGRESS_H: f32 = 3.0;
/// How fast the progress bar catches up with the work, in seconds.
const PROGRESS_S: f32 = 0.15;
/// One sweep of the bar while the share done is unknown.
const SWEEP_MS: u64 = 1200;

const MAX_STACK: usize = 4;
const VISIBLE_MS: u64 = 3800;
const ENTER_MS: u64 = 340;
const EXIT_MS: u64 = 280;
const TOTAL_MS: u64 = VISIBLE_MS + EXIT_MS;
/// How fast the stack closes a gap, in seconds.
const SETTLE_S: f32 = 0.07;
const TIMER_ID: usize = 1;
// `SetTimer` is coarse (often ~10-15ms); 8ms asks for headroom.
const TIMER_INTERVAL_MS: u32 = 8;

type Rgb = (f32, f32, f32);

struct ToastEntry {
    /// Nonzero for a toast that is changed after it shows.
    id: u64,
    kind: String,
    category: ToastCategory,
    title: String,
    body: String,
    icon: Option<image::RgbaImage>,
    /// The icon at the size last drawn.
    sized: Option<image::RgbaImage>,
    /// Game art for the background.
    cover: Option<image::RgbaImage>,
    /// The cover cropped and blurred at the card size last drawn.
    backdrop: Option<image::RgbaImage>,
    created: Instant,
    /// Distance from the corner's edge, eased toward its slot in the stack.
    offset: Option<f32>,
    /// Card and body text height at the scale they were measured for.
    measured: Option<(f32, (f32, f32))>,
    /// The drawn card and its shadow, reused until the card's shape changes.
    sprites: Option<Sprites>,
    /// Set while work runs: the toast stays up and shows how far it got.
    progress: Option<Progress>,
}

struct Progress {
    /// Share done, once known.
    target: Option<f32>,
    /// The bar's width, eased toward `target`.
    shown: f32,
}

/// What a card's sprites depend on: scale, size, and the screen edges it touches.
type SpriteKey = (u32, i32, i32, bool, Option<bool>);

struct Sprites {
    key: SpriteKey,
    shadow: Canvas,
    card: Canvas,
}

struct SharedState {
    hwnd: isize,
    corner: HudCorner,
}

static STATE: Mutex<Option<SharedState>> = Mutex::new(None);
static TOASTS: Mutex<Vec<ToastEntry>> = Mutex::new(Vec::new());
static LAST_FRAME: Mutex<Option<Instant>> = Mutex::new(None);
/// Whether the last frame had something sliding or settling.
static MOVING: Mutex<bool> = Mutex::new(false);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// Frame interval while only the time bars change.
const IDLE_FRAME_MS: u128 = 33;

fn hwnd_of(state: &SharedState) -> HWND {
    HWND(state.hwnd as *mut _)
}

/// Builds the toast window at startup.
pub fn preload(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        ensure_window(&app2);
    });
}

fn ensure_window(app: &AppHandle) {
    if STATE.lock().unwrap().is_some() {
        return;
    }
    let Ok(Some(monitor)) = app.primary_monitor() else { return };
    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();

    unsafe {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&class);

        let ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let Ok(hwnd) = CreateWindowExW(
            ex_style,
            CLASS_NAME,
            w!("Capcove Toast"),
            WS_POPUP,
            monitor.position().x,
            monitor.position().y,
            1,
            1,
            None,
            None,
            windows::Win32::Foundation::HINSTANCE::from(hinstance),
            None,
        ) else {
            log::warn!("native toast window could not be created");
            return;
        };

        let hwnd_u32 = hwnd.0 as usize as u32;
        crate::win_util::make_overlay_ghost(hwnd_u32);
        let hide = app.state::<std::sync::Arc<ConfigStore>>().get().hide_overlays_from_capture;
        crate::win_util::set_capture_hidden(hwnd_u32, hide);
        // A `WS_POPUP` window is never mapped without this; `NOACTIVATE` keeps it from stealing focus.
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        *STATE.lock().unwrap() = Some(SharedState {
            hwnd: hwnd.0 as isize,
            corner: HudCorner::default(),
        });
    }
}

pub fn apply_capture_hidden(_app: &AppHandle, hidden: bool) {
    if let Some(state) = STATE.lock().unwrap().as_ref() {
        crate::win_util::set_capture_hidden(state.hwnd as usize as u32, hidden);
    }
}

pub fn show_with_icon(app: &AppHandle, kind: &str, category: ToastCategory, title: &str, body: &str, icon: Option<String>) {
    show(app, kind, category, title, body, icon, None);
}

pub fn show_for_game(app: &AppHandle, kind: &str, category: ToastCategory, title: &str, body: &str, game_name: &str) {
    if !category.enabled(app) {
        return;
    }
    let icon = game_icon_data_url(app, game_name);
    let cover = crate::games_db::cover_bytes(app, game_name);
    show(app, kind, category, title, body, icon, cover);
}

/// Shows a toast that stays up with a progress bar until `finish` or `dismiss`.
/// None when the category is turned off.
pub fn begin(app: &AppHandle, category: ToastCategory, title: &str, body: &str, game_name: Option<&str>) -> Option<u64> {
    if !category.enabled(app) {
        return None;
    }
    let icon = game_name.and_then(|name| game_icon_data_url(app, name));
    let cover = game_name.and_then(|name| crate::games_db::cover_bytes(app, name));
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    push(app, id, "info", category, title, body, icon, cover);
    Some(id)
}

/// Moves the bar of toast `id` to `done`, 0 to 1. It never goes back.
pub fn set_progress(id: u64, done: f32) {
    let mut toasts = TOASTS.lock().unwrap();
    if let Some(progress) = toasts.iter_mut().find(|t| t.id == id).and_then(|t| t.progress.as_mut()) {
        progress.target = Some(progress.target.unwrap_or(0.0).max(done.clamp(0.0, 1.0)));
    }
}

/// Turns toast `id` into a plain one with new text, shown for the usual time.
/// Runs `gone` instead when it was pushed out of the stack.
pub fn finish(app: &AppHandle, id: u64, kind: &str, title: &str, body: &str, gone: impl FnOnce() + Send + 'static) {
    let (kind, title, body) = (kind.to_string(), title.to_string(), body.to_string());
    let _ = app.run_on_main_thread(move || {
        let found = {
            let mut toasts = TOASTS.lock().unwrap();
            match toasts.iter_mut().find(|t| t.id == id) {
                Some(entry) => {
                    entry.kind = kind;
                    entry.title = title;
                    entry.body = body;
                    entry.progress = None;
                    entry.measured = None;
                    entry.sprites = None;
                    // Already in place, so no slide in.
                    entry.created = Instant::now() - std::time::Duration::from_millis(ENTER_MS);
                    true
                }
                None => false,
            }
        };
        if found {
            ensure_timer_running();
            render();
        } else {
            gone();
        }
    });
}

/// Slides toast `id` out.
pub fn dismiss(app: &AppHandle, id: u64) {
    let _ = app.run_on_main_thread(move || {
        let mut toasts = TOASTS.lock().unwrap();
        if let Some(entry) = toasts.iter_mut().find(|t| t.id == id) {
            entry.progress = None;
            entry.created = Instant::now() - std::time::Duration::from_millis(VISIBLE_MS);
        }
    });
}

fn show(
    app: &AppHandle, kind: &str, category: ToastCategory, title: &str, body: &str,
    icon: Option<String>, cover: Option<Vec<u8>>,
) {
    if !category.enabled(app) {
        return;
    }
    push(app, 0, kind, category, title, body, icon, cover);
}

#[allow(clippy::too_many_arguments)]
fn push(
    app: &AppHandle, id: u64, kind: &str, category: ToastCategory, title: &str, body: &str,
    icon: Option<String>, cover: Option<Vec<u8>>,
) {
    let icon_img = icon.as_deref().and_then(decode_data_url_icon);
    let cover = cover.and_then(|bytes| image::load_from_memory(&bytes).ok()).map(|art| {
        // Plenty for a card; keeps the per-toast crop cheap.
        art.resize(900, 900, image::imageops::FilterType::Triangle).to_rgba8()
    });
    let app2 = app.clone();
    let kind = kind.to_string();
    let title = title.to_string();
    let body = body.to_string();
    let _ = app.run_on_main_thread(move || {
        ensure_window(&app2);
        let corner = app2.state::<std::sync::Arc<ConfigStore>>().get().video.toast_corner;
        if let Some(state) = STATE.lock().unwrap().as_mut() {
            state.corner = corner;
        }
        {
            let mut toasts = TOASTS.lock().unwrap();
            let mut entry = ToastEntry::new(kind, category, title, body, icon_img);
            entry.cover = cover;
            if id != 0 {
                entry.id = id;
                entry.progress = Some(Progress { target: None, shown: 0.0 });
            }
            toasts.push(entry);
            let len = toasts.len();
            if len > MAX_STACK {
                toasts.drain(0..len - MAX_STACK);
            }
        }
        ensure_timer_running();
        render();
    });
}

fn game_icon_data_url(app: &AppHandle, name: &str) -> Option<String> {
    let ic = app.state::<std::sync::Arc<crate::icon_cache::IconCache>>();
    if let Some(b64) = ic.get_base64(name) {
        return Some(format!("data:image/png;base64,{b64}"));
    }
    crate::games_db::embedded_icon_data_url(app, name)
}

fn decode_data_url_icon(data_url: &str) -> Option<image::RgbaImage> {
    let b64 = data_url.split_once("base64,")?.1;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    Some(image::load_from_memory(&bytes).ok()?.to_rgba8())
}

impl ToastEntry {
    fn new(kind: String, category: ToastCategory, title: String, body: String, icon: Option<image::RgbaImage>) -> Self {
        ToastEntry {
            id: 0,
            kind,
            category,
            title,
            body,
            icon,
            sized: None,
            cover: None,
            backdrop: None,
            created: Instant::now(),
            offset: None,
            measured: None,
            sprites: None,
            progress: None,
        }
    }

    /// Milliseconds into its show; held at fully shown while work runs.
    fn age(&self) -> u64 {
        let age = self.created.elapsed().as_millis() as u64;
        if self.progress.is_some() { age.min(ENTER_MS) } else { age }
    }

    fn error(&self) -> bool {
        self.kind == "error"
    }

    fn accent(&self) -> Rgb {
        let (r, g, b) = match self.category {
            _ if self.error() => (0xf8, 0x71, 0x71),
            ToastCategory::Recording => (0xfb, 0x71, 0x85),
            ToastCategory::Stream => (0xa7, 0x8b, 0xfa),
            ToastCategory::Buffer => (0xfb, 0xbf, 0x24),
            ToastCategory::Clip => (0x34, 0xd3, 0x99),
            ToastCategory::Session | ToastCategory::General => (0x22, 0xd3, 0xee),
        };
        (r as f32, g as f32, b as f32)
    }

    /// The app's icon for the category, shown when there is no game icon.
    fn symbol(&self) -> &'static str {
        match self.category {
            _ if self.error() => include_str!("../../../src/bin/capcove-gpui/icons/warning.svg"),
            ToastCategory::Recording => include_str!("../../../src/bin/capcove-gpui/icons/videocam.svg"),
            ToastCategory::Session => include_str!("../../../src/bin/capcove-gpui/icons/sports-esports.svg"),
            ToastCategory::Stream => include_str!("../../../src/bin/capcove-gpui/icons/live-tv.svg"),
            ToastCategory::Buffer => include_str!("../../../src/bin/capcove-gpui/icons/replay.svg"),
            ToastCategory::Clip => include_str!("../../../src/bin/capcove-gpui/icons/content-cut.svg"),
            ToastCategory::General => include_str!("../../../src/bin/capcove-gpui/icons/info-fill.svg"),
        }
    }

    /// The icon resized to `size`, kept until the size changes.
    fn icon_at(&mut self, size: u32) -> Option<&image::RgbaImage> {
        let icon = self.icon.as_ref()?;
        if self.sized.as_ref().map(|i| i.width()) != Some(size) {
            self.sized = Some(image::imageops::resize(icon, size, size, image::imageops::FilterType::Lanczos3));
        }
        self.sized.as_ref()
    }

    /// The cover filling a `w` x `h` card, softly blurred, kept until the size changes.
    fn backdrop_at(&mut self, w: u32, h: u32) -> Option<&image::RgbaImage> {
        let cover = self.cover.as_ref()?;
        if self.backdrop.as_ref().map(|b| b.dimensions()) != Some((w, h)) {
            let art = image::DynamicImage::ImageRgba8(cover.clone());
            let filled = art.resize_to_fill(w, h, image::imageops::FilterType::Triangle);
            self.backdrop = Some(image::imageops::fast_blur(&filled.to_rgba8(), 2.5));
        }
        self.backdrop.as_ref()
    }
}

fn ensure_timer_running() {
    if let Some(state) = STATE.lock().unwrap().as_ref() {
        unsafe {
            SetTimer(hwnd_of(state), TIMER_ID, TIMER_INTERVAL_MS, None);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            tick();
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Drops expired toasts and re-renders; stops the timer once nothing's left.
fn tick() {
    let empty = {
        let mut toasts = TOASTS.lock().unwrap();
        toasts.retain(|t| t.age() < TOTAL_MS);
        toasts.is_empty()
    };
    if empty {
        if let Some(state) = STATE.lock().unwrap().as_ref() {
            unsafe { let _ = KillTimer(hwnd_of(state), TIMER_ID); }
        }
        *LAST_FRAME.lock().unwrap() = None;
        hide_window();
        return;
    }
    let idle = !*MOVING.lock().unwrap()
        && LAST_FRAME.lock().unwrap().is_some_and(|at| at.elapsed().as_millis() < IDLE_FRAME_MS);
    if !idle {
        render();
    }
}

fn hide_window() {
    if let Some(state) = STATE.lock().unwrap().as_ref() {
        let hwnd = hwnd_of(state);
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 1, 1, SWP_NOACTIVATE);
        }
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}

fn ease_in(t: f32) -> f32 {
    t * t * t
}

/// How far the card is pushed back past the screen edge, 0 to 1, for its age.
fn hidden(age_ms: u64) -> f32 {
    if age_ms < ENTER_MS {
        1.0 - ease_out(age_ms as f32 / ENTER_MS as f32)
    } else if age_ms < VISIBLE_MS {
        0.0
    } else if age_ms < TOTAL_MS {
        ease_in((age_ms - VISIBLE_MS) as f32 / EXIT_MS as f32)
    } else {
        1.0
    }
}

/// Work area and DPI scale of the primary monitor.
fn primary_work_area() -> (RECT, f32) {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        (info.rcWork, dpi.max(96) as f32 / 96.0)
    }
}

fn render() {
    let Some((hwnd, corner)) = STATE.lock().unwrap().as_ref().map(|s| (hwnd_of(s), s.corner)) else { return };
    let (work, scale) = primary_work_area();
    let from_right = matches!(corner, HudCorner::TopRight | HudCorner::BottomRight);
    let from_bottom = matches!(corner, HudCorner::BottomLeft | HudCorner::BottomRight);
    let dt = {
        let mut last = LAST_FRAME.lock().unwrap();
        let now = Instant::now();
        let dt = last.map_or(0.0, |at| now.duration_since(at).as_secs_f32());
        *last = Some(now);
        dt
    };

    let mut toasts = TOASTS.lock().unwrap();
    if toasts.is_empty() {
        return;
    }

    unsafe {
        let hdc_screen = windows::Win32::Graphics::Gdi::GetDC(None);
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let canvas = compose(&mut toasts, scale, from_right, from_bottom, dt, hdc_mem);

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = canvas.w;
        bmi.bmiHeader.biHeight = -canvas.h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbitmap) = CreateDIBSection(hdc_screen, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc_mem);
            windows::Win32::Graphics::Gdi::ReleaseDC(None, hdc_screen);
            return;
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(canvas.px.as_ptr(), bits as *mut u8, canvas.px.len());
        }
        let old_bmp = SelectObject(hdc_mem, HGDIOBJ(hbitmap.0));

        let win_x = if from_right { work.right - canvas.w } else { work.left };
        let win_y = if from_bottom { work.bottom - canvas.h } else { work.top };
        let src_pt = POINT { x: 0, y: 0 };
        let dst_pt = POINT { x: win_x, y: win_y };
        let size = SIZE { cx: canvas.w, cy: canvas.h };
        let blend = windows::Win32::Graphics::Gdi::BLENDFUNCTION {
            BlendOp: windows::Win32::Graphics::Gdi::AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: windows::Win32::Graphics::Gdi::AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(hwnd, hdc_screen, Some(&dst_pt), Some(&size), hdc_mem, Some(&src_pt), COLORREF(0), Some(&blend), ULW_ALPHA);

        SelectObject(hdc_mem, old_bmp);
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
        let _ = DeleteDC(hdc_mem);
        windows::Win32::Graphics::Gdi::ReleaseDC(None, hdc_screen);
    }
}

/// Straight (not premultiplied) BGRA pixels.
struct Canvas {
    w: i32,
    h: i32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Canvas { w, h, px: vec![0; (w * h * 4) as usize] }
    }

    fn pixel(&mut self, x: i32, y: i32) -> Option<&mut [u8]> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return None;
        }
        let i = ((y * self.w + x) * 4) as usize;
        Some(&mut self.px[i..i + 4])
    }

    /// Paints `rgb` over the pixel at coverage `a`.
    fn over(&mut self, x: i32, y: i32, (r, g, b): Rgb, a: f32) {
        if a <= 0.0 {
            return;
        }
        let Some(p) = self.pixel(x, y) else { return };
        let a = a.min(1.0);
        let da = p[3] as f32 / 255.0;
        let out = a + da * (1.0 - a);
        let keep = da * (1.0 - a);
        for (c, v) in [b, g, r].into_iter().enumerate() {
            p[c] = ((v * a + p[c] as f32 * keep) / out).round() as u8;
        }
        p[3] = (out * 255.0).round() as u8;
    }

    /// Lays a premultiplied sprite onto this premultiplied canvas at `opacity`.
    fn blit(&mut self, sprite: &Canvas, x: i32, y: i32, opacity: f32) {
        let k = (opacity.clamp(0.0, 1.0) * 256.0) as u32;
        for row in 0..sprite.h {
            let ty = y + row;
            if ty < 0 || ty >= self.h {
                continue;
            }
            for col in 0..sprite.w {
                let tx = x + col;
                if tx < 0 || tx >= self.w {
                    continue;
                }
                let si = ((row * sprite.w + col) * 4) as usize;
                let src = &sprite.px[si..si + 4];
                if src[3] == 0 {
                    continue;
                }
                let di = ((ty * self.w + tx) * 4) as usize;
                let keep = 255 - ((src[3] as u32 * k) >> 8);
                for c in 0..4 {
                    let value = ((src[c] as u32 * k) >> 8) + (self.px[di + c] as u32 * keep + 127) / 255;
                    self.px[di + c] = value.min(255) as u8;
                }
            }
        }
    }

    /// Paints `rgb` over a premultiplied pixel at coverage `a`.
    fn over_premultiplied(&mut self, x: i32, y: i32, (r, g, b): Rgb, a: f32) {
        if a <= 0.0 {
            return;
        }
        let Some(p) = self.pixel(x, y) else { return };
        let a = a.min(1.0);
        for (c, v) in [b, g, r, 255.0].into_iter().enumerate() {
            p[c] = (v * a + p[c] as f32 * (1.0 - a)).round().min(255.0) as u8;
        }
    }

    /// `ULW_ALPHA` needs premultiplied RGB.
    fn premultiply(&mut self) {
        for [b, g, r, a] in self.px.as_chunks_mut::<4>().0 {
            for c in [b, g, r] {
                *c = ((*c as u32 * *a as u32 + 127) / 255) as u8;
            }
        }
    }
}

/// A card's place on the canvas and which side touches the screen edge.
#[derive(Clone, Copy)]
struct Card {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    edge_right: bool,
    /// The top (false) or bottom (true) screen edge, for the card in the corner.
    edge_y: Option<bool>,
    radius: f32,
}

impl Card {
    /// Signed distance from the card's outline, negative inside. The corners
    /// on the screen edge are square.
    fn distance(&self, x: f32, y: f32) -> f32 {
        let on_edge = (x >= self.x + self.w / 2.0) == self.edge_right
            || self.edge_y == Some(y >= self.y + self.h / 2.0);
        let r = if on_edge { 0.0 } else { self.radius };
        let qx = (x - (self.x + self.w / 2.0)).abs() - (self.w / 2.0 - r);
        let qy = (y - (self.y + self.h / 2.0)).abs() - (self.h / 2.0 - r);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }

    /// 0 at the screen edge, 1 at the far side.
    fn edge_distance(&self, x: f32) -> f32 {
        let t = ((x - self.x) / self.w).clamp(0.0, 1.0);
        if self.edge_right { 1.0 - t } else { t }
    }

    fn rows(&self) -> std::ops::Range<i32> {
        self.y.floor() as i32..(self.y + self.h).ceil() as i32
    }

    fn cols(&self) -> std::ops::Range<i32> {
        self.x.floor() as i32..(self.x + self.w).ceil() as i32
    }
}

fn coverage(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

struct Fonts {
    title: HFONT,
    body: HFONT,
}

impl Fonts {
    unsafe fn new(scale: f32) -> Self {
        let (title, body) = match load_manrope() {
            true => (make_font(TITLE_PX * scale, 700, w!("Manrope")), make_font(BODY_PX * scale, 500, w!("Manrope Medium"))),
            false => (make_font(TITLE_PX * scale, 600, w!("Segoe UI")), make_font(BODY_PX * scale, 400, w!("Segoe UI"))),
        };
        Fonts { title, body }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for font in [self.title, self.body] {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

unsafe fn make_font(px: f32, weight: i32, face: PCWSTR) -> HFONT {
    CreateFontW(
        -(px.round() as i32), 0, 0, 0,
        weight,
        0, 0, 0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        0,
        face,
    )
}

/// The app's own font, loaded for this process only.
fn load_manrope() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| unsafe {
        static FONT: &[u8] = include_bytes!("../../../assets/fonts/Manrope.ttf");
        // Written by the call through a const pointer.
        let count = std::cell::Cell::new(0u32);
        let handle = AddFontMemResourceEx(FONT.as_ptr() as *const _, FONT.len() as u32, None, count.as_ptr());
        !handle.is_invalid() && count.get() > 0
    })
}

/// Coverage mask of an SVG icon drawn `size` pixels wide.
fn symbol_mask(svg: &str, size: u32) -> Option<resvg::tiny_skia::Pixmap> {
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width();
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some(pixmap)
}

/// Card height and body text height, from GDI's own layout so wrapping matches the drawing.
unsafe fn measure(hdc: HDC, entry: &ToastEntry, fonts: &Fonts, scale: f32) -> (f32, f32) {
    let px = |v: f32| v * scale;
    let text_w = px(CARD_W - PAD * 2.0 - EDGE - ICON - ICON_GAP);
    let mut body_h = 0.0;
    if !entry.body.is_empty() {
        let old = SelectObject(hdc, HGDIOBJ(fonts.body.0));
        let mut rect = RECT { left: 0, top: 0, right: text_w as i32, bottom: 0 };
        let mut wide: Vec<u16> = entry.body.encode_utf16().collect();
        DrawTextW(hdc, &mut wide, &mut rect, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        let mut line = RECT::default();
        DrawTextW(hdc, &mut [b'A' as u16], &mut line, DT_CALCRECT | DT_SINGLELINE);
        SelectObject(hdc, old);
        // At most three lines.
        body_h = rect.bottom.min(line.bottom * 3) as f32;
    }
    let text_h = px(TITLE_H) + if body_h > 0.0 { px(2.0) + body_h } else { 0.0 };
    (text_h.max(px(ICON)) + px(PAD) * 2.0, body_h)
}

/// Lays out and draws the stack. The canvas sits in the corner of the work area,
/// the cards against its edges. Returns premultiplied pixels.
unsafe fn compose(toasts: &mut [ToastEntry], scale: f32, from_right: bool, from_bottom: bool, dt: f32, hdc: HDC) -> Canvas {
    let px = |v: f32| v * scale;
    let mut fonts: Option<Fonts> = None;
    for entry in toasts.iter_mut() {
        if entry.measured.is_none_or(|(at, _)| at != scale) {
            let fonts = fonts.get_or_insert_with(|| Fonts::new(scale));
            entry.measured = Some((scale, measure(hdc, entry, fonts, scale)));
        }
    }
    let sizes: Vec<(f32, f32)> = toasts.iter().map(|t| t.measured.map_or((0.0, 0.0), |(_, m)| m)).collect();

    // Slots grow away from the corner, oldest first.
    let ease = if dt > 0.0 { 1.0 - (-dt / SETTLE_S).exp() } else { 1.0 };
    let mut slot = 0.0;
    let mut moving = false;
    for (entry, (height, _)) in toasts.iter_mut().zip(&sizes) {
        let offset = entry.offset.get_or_insert(slot);
        *offset += (slot - *offset) * ease;
        if (slot - *offset).abs() < 0.5 {
            *offset = slot;
        } else {
            moving = true;
        }
        slot += height.round() + px(GAP).round();
    }

    let shadow = px(SHADOW).round();
    let card_w = px(CARD_W).round();
    let reach = toasts.iter().zip(&sizes).map(|(t, (h, _))| t.offset.unwrap_or(0.0) + h.round()).fold(0.0, f32::max);
    let mut canvas = Canvas::new((card_w + shadow) as i32, (reach + shadow).ceil() as i32);
    let rest_x = if from_right { canvas.w as f32 - card_w } else { 0.0 };

    let mut cards = Vec::with_capacity(toasts.len());
    let catch_up = if dt > 0.0 { 1.0 - (-dt / PROGRESS_S).exp() } else { 1.0 };
    for (entry, (height, body_h)) in toasts.iter_mut().zip(&sizes) {
        if let Some(progress) = &mut entry.progress {
            if let Some(target) = progress.target {
                progress.shown += (target - progress.shown) * catch_up;
            }
        }
        let age = entry.age();
        moving |= !(ENTER_MS..VISIBLE_MS).contains(&age);
        let push = (hidden(age) * (card_w + shadow)).round();
        let x = rest_x + if from_right { push } else { -push };
        let offset = entry.offset.unwrap_or(0.0).round();
        let h = height.round();
        let y = if from_bottom { canvas.h as f32 - offset - h } else { offset };
        let edge_y = (offset < 1.0).then_some(from_bottom);
        let card = Card { x, y, w: card_w, h, edge_right: from_right, edge_y, radius: px(RADIUS) };
        let key = (scale.to_bits(), card_w as i32, h as i32, from_right, edge_y);
        if entry.sprites.as_ref().is_none_or(|sprites| sprites.key != key) {
            let fonts = fonts.get_or_insert_with(|| Fonts::new(scale));
            entry.sprites = Some(build_sprites(entry, Card { x: 0.0, y: 0.0, ..card }, *body_h, shadow, key, scale, fonts, hdc));
        }
        cards.push((card, 1.0 - hidden(age) * 0.4));
    }
    *MOVING.lock().unwrap() = moving;

    // Shadows first, so no shadow falls on a neighboring card.
    for (entry, (card, alpha)) in toasts.iter().zip(&cards) {
        if let Some(sprites) = &entry.sprites {
            canvas.blit(&sprites.shadow, (card.x - shadow) as i32, (card.y - shadow) as i32, *alpha);
        }
    }
    for (entry, (card, alpha)) in toasts.iter().zip(&cards) {
        if let Some(sprites) = &entry.sprites {
            canvas.blit(&sprites.card, card.x as i32, card.y as i32, *alpha);
        }
        match &entry.progress {
            Some(progress) => progress_bar(&mut canvas, entry, progress, *card, *alpha, scale),
            None => time_bar(&mut canvas, entry, *card, *alpha, scale),
        }
    }
    canvas
}

#[allow(clippy::too_many_arguments)]
unsafe fn build_sprites(
    entry: &mut ToastEntry, card: Card, body_h: f32, blur: f32, key: SpriteKey, scale: f32, fonts: &Fonts, hdc: HDC,
) -> Sprites {
    let mut shadow = Canvas::new((card.w + blur * 2.0) as i32, (card.h + blur * 2.0) as i32);
    drop_shadow(&mut shadow, Card { x: blur, y: blur, ..card }, blur, 0.5);
    shadow.premultiply();
    let mut drawn = Canvas::new(card.w as i32, card.h as i32);
    draw_card(&mut drawn, entry, card, body_h, 1.0, scale, fonts, hdc);
    drawn.premultiply();
    Sprites { key, shadow, card: drawn }
}

/// Time left, as a bar along the bottom edge, running out toward the screen edge.
fn time_bar(canvas: &mut Canvas, entry: &ToastEntry, card: Card, alpha: f32, scale: f32) {
    let left = (1.0 - entry.age() as f32 / VISIBLE_MS as f32).clamp(0.0, 1.0);
    bar(canvas, card, (0.0, left), BAR_H * scale, entry.accent(), 0.9 * alpha);
}

/// Work done, growing from the screen edge; a sweeping piece until the share is known.
fn progress_bar(canvas: &mut Canvas, entry: &ToastEntry, progress: &Progress, card: Card, alpha: f32, scale: f32) {
    let accent = entry.accent();
    let height = PROGRESS_H * scale;
    bar(canvas, card, (0.0, 1.0), height, accent, 0.22 * alpha);
    let span = match progress.target {
        Some(_) => (0.0, progress.shown),
        None => {
            let t = (entry.created.elapsed().as_millis() as u64 % SWEEP_MS) as f32 / SWEEP_MS as f32;
            let start = t * 1.35 - 0.35;
            (start.max(0.0), (start + 0.35).min(1.0))
        }
    };
    bar(canvas, card, span, height, accent, 0.95 * alpha);
}

/// A strip along the card's bottom edge between `a` and `b`, shares of its width
/// counted from the screen edge.
fn bar(canvas: &mut Canvas, card: Card, (a, b): (f32, f32), height: f32, accent: Rgb, alpha: f32) {
    if b <= a {
        return;
    }
    let bar = height.max(1.0);
    let (from, to) = match card.edge_right {
        true => (card.x + card.w * (1.0 - b), card.x + card.w * (1.0 - a)),
        false => (card.x + card.w * a, card.x + card.w * b),
    };
    for row in (card.y + card.h - bar).floor() as i32..(card.y + card.h).ceil() as i32 {
        let rows = ((row as f32 + 1.0).min(card.y + card.h) - (row as f32).max(card.y + card.h - bar)).clamp(0.0, 1.0);
        for col in from.floor() as i32..to.ceil() as i32 {
            let cols = ((col as f32 + 1.0).min(to) - (col as f32).max(from)).clamp(0.0, 1.0);
            let cov = coverage(card.distance(col as f32 + 0.5, row as f32 + 0.5));
            canvas.over_premultiplied(col, row, accent, rows * cols * cov * alpha);
        }
    }
}

fn drop_shadow(canvas: &mut Canvas, card: Card, blur: f32, strength: f32) {
    for row in (card.y - blur).floor() as i32..(card.y + card.h + blur).ceil() as i32 {
        for col in (card.x - blur).floor() as i32..(card.x + card.w + blur).ceil() as i32 {
            let d = card.distance(col as f32 + 0.5, row as f32 + 0.5);
            if d < -1.0 {
                continue;
            }
            let falloff = (1.0 - d.max(0.0) / blur).max(0.0);
            canvas.over(col, row, (0.0, 0.0, 0.0), strength * falloff * falloff * falloff);
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_card(
    canvas: &mut Canvas, entry: &mut ToastEntry, card: Card, body_h: f32, alpha: f32,
    scale: f32, fonts: &Fonts, hdc: HDC,
) {
    let px = |v: f32| v * scale;
    let accent = entry.accent();
    let base: Rgb = (17.0, 17.0, 22.0);
    let tint = mix(base, accent, 0.30);
    let opacity = 0.97 * alpha;

    // Background: the game's art under a dark veil, or a glow of the accent
    // spreading from the screen edge.
    let backdrop = entry.backdrop_at(card.w as u32, card.h as u32).cloned();
    let border = px(1.0).max(1.0);
    for row in card.rows() {
        let v = ((row as f32 + 0.5 - card.y) / card.h).clamp(0.0, 1.0);
        for col in card.cols() {
            let d = card.distance(col as f32 + 0.5, row as f32 + 0.5);
            let cov = coverage(d);
            if cov <= 0.0 {
                continue;
            }
            let u = card.edge_distance(col as f32 + 0.5);
            let fill = match &backdrop {
                Some(art) => {
                    let (ax, ay) = ((col as f32 - card.x) as i32, row - card.y as i32);
                    let p = art.get_pixel(ax.clamp(0, art.width() as i32 - 1) as u32, ay.clamp(0, art.height() as i32 - 1) as u32).0;
                    let veil = 0.50 + 0.30 * (1.0 - u) + 0.12 * v;
                    mix((p[0] as f32, p[1] as f32, p[2] as f32), mix(base, tint, 0.25), veil.min(0.92))
                }
                None => {
                    let glow = ((1.0 - u) * (1.0 - 0.55 * v)).powf(1.6);
                    mix(base, tint, glow)
                }
            };
            // A faint light line along the sides away from the screen edge.
            let inner = coverage(d + border);
            let color = mix(mix(fill, (255.0, 255.0, 255.0), 0.14), fill, inner / cov);
            canvas.over(col, row, color, cov * opacity);
        }
    }

    // Accent strip on the screen edge.
    let strip = px(EDGE).round().max(2.0);
    let strip_x = if card.edge_right { card.x + card.w - strip } else { card.x };
    for row in card.rows() {
        for col in strip_x.floor() as i32..(strip_x + strip).ceil() as i32 {
            canvas.over(col, row, accent, opacity);
        }
    }

    // Game icon, or the category's symbol in the accent color.
    let icon = px(ICON).round();
    let lead = if card.edge_right { 0.0 } else { strip };
    let (ix, iy) = ((card.x + lead + px(PAD)).round(), (card.y + (card.h - icon) / 2.0).round());
    let size = icon.max(1.0) as u32;
    if let Some(image) = entry.icon_at(size) {
        let bounds = Card { x: ix, y: iy, w: icon, h: icon, edge_right: false, edge_y: None, radius: px(ICON_RADIUS) };
        for row in 0..size {
            for col in 0..size {
                let (cx, cy) = (ix as i32 + col as i32, iy as i32 + row as i32);
                let d = rounded_square(cx as f32 + 0.5, cy as f32 + 0.5, bounds);
                let p = image.get_pixel(col, row).0;
                canvas.over(cx, cy, (p[0] as f32, p[1] as f32, p[2] as f32), p[3] as f32 / 255.0 * coverage(d) * alpha);
            }
        }
    } else {
        let side = px(SYMBOL).round();
        let (sx, sy) = ((ix + (icon - side) / 2.0).round() as i32, (iy + (icon - side) / 2.0).round() as i32);
        if let Some(mask) = symbol_mask(entry.symbol(), side as u32) {
            for (index, p) in mask.pixels().iter().enumerate() {
                let (col, row) = ((index as u32 % mask.width()) as i32, (index as u32 / mask.width()) as i32);
                canvas.over(sx + col, sy + row, accent, p.alpha() as f32 / 255.0 * alpha);
            }
        }
    }

    // Title and body, centered as a block beside the icon.
    let text_x = (ix + icon + px(ICON_GAP)).round() as i32;
    let trail = if card.edge_right { strip } else { 0.0 };
    let text_w = (card.x + card.w - trail - px(PAD)).round() as i32 - text_x;
    let block = px(TITLE_H) + if body_h > 0.0 { px(2.0) + body_h } else { 0.0 };
    let title_y = (card.y + (card.h - block) / 2.0).round() as i32;
    let title_h = px(TITLE_H).round() as i32;
    let flags = DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
    text(canvas, (text_x, title_y, text_w, title_h), &entry.title, hdc, fonts.title, (250.0, 250.0, 252.0), flags);
    if body_h > 0.0 {
        let area = (text_x, title_y + title_h + px(2.0).round() as i32, text_w, body_h.round() as i32);
        let flags = DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS | DT_NOPREFIX;
        text(canvas, area, &entry.body, hdc, fonts.body, (196.0, 196.0, 206.0), flags);
    }
}

/// Distance from a square with all corners rounded.
fn rounded_square(x: f32, y: f32, square: Card) -> f32 {
    let r = square.radius;
    let qx = (x - (square.x + square.w / 2.0)).abs() - (square.w / 2.0 - r);
    let qy = (y - (square.y + square.h / 2.0)).abs() - (square.h / 2.0 - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// GDI ignores alpha, so text is drawn onto a copy of the pixels already there
/// and only the colors are copied back; the card's alpha stays.
unsafe fn text(
    canvas: &mut Canvas, (x, y, w, h): (i32, i32, i32, i32), text: &str,
    hdc: HDC, font: HFONT, color: Rgb, flags: DRAW_TEXT_FORMAT,
) {
    if w <= 0 || h <= 0 || text.is_empty() {
        return;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(hbitmap) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else { return };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
        return;
    }
    let scratch = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
    for row in 0..h {
        for col in 0..w {
            if let Some(p) = canvas.pixel(x + col, y + row) {
                let i = ((row * w + col) * 4) as usize;
                scratch[i..i + 3].copy_from_slice(&p[..3]);
            }
        }
    }

    let old_bmp = SelectObject(hdc, HGDIOBJ(hbitmap.0));
    let old_font = SelectObject(hdc, HGDIOBJ(font.0));
    SetBkMode(hdc, GDI_TRANSPARENT);
    let rgb = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    SetTextColor(hdc, COLORREF(u32::from_le_bytes([rgb(color.0), rgb(color.1), rgb(color.2), 0])));
    let mut rect = RECT { left: 0, top: 0, right: w, bottom: h };
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(hdc, &mut wide, &mut rect, flags);
    SelectObject(hdc, old_font);
    SelectObject(hdc, old_bmp);

    for row in 0..h {
        for col in 0..w {
            if let Some(p) = canvas.pixel(x + col, y + row) {
                let i = ((row * w + col) * 4) as usize;
                p[..3].copy_from_slice(&scratch[i..i + 3]);
            }
        }
    }
    let _ = DeleteObject(HGDIOBJ(hbitmap.0));
}
