//! An animated window shown where the gallery will open, so a launch gives
//! feedback before the GPU device and the first frame are ready. It looks and
//! behaves like the gallery window, which then takes the same window over.
//!
//! The window belongs to the UI thread, which handles its input. The animation
//! is drawn by its own thread, so it keeps moving while the UI thread is busy.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, ExcludeClipRect, FillRect, GdiFlush, GetDC, InvalidateRect, ReleaseDC, ScreenToClient,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_TOP,
    DT_VCENTER, FF_DONTCARE, FONT_WEIGHT, FW_BOLD, FW_SEMIBOLD, HBITMAP, HDC, HFONT, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics, IsIconic, IsWindow, IsZoomed,
    DispatchMessageW, LoadCursorW, LoadIconW, PeekMessageW, RegisterClassW, TranslateMessage, IDC_ARROW, MSG, PM_REMOVE, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HTCLIENT, HTCLOSE,
    HTMAXBUTTON, HTMINBUTTON, HTTOP, MINMAXINFO, NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER, SM_CXSCREEN, SM_CXSIZEFRAME,
    SM_CYSCREEN, SWP_FRAMECHANGED, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
    WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_PAINT, WM_SIZE, WNDCLASSW, WS_EX_APPWINDOW,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

/// The splash window while it is still ours.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static DISMISSED: AtomicBool = AtomicBool::new(false);
/// Tells the animation thread to stop now.
static STOP: AtomicBool = AtomicBool::new(false);
/// When the animation thread stops, once the gallery draws.
static STOP_AT: Mutex<Option<Instant>> = Mutex::new(None);

thread_local! {
    static CHROME: RefCell<Option<Chrome>> = const { RefCell::new(None) };
}

type Rgb = [f32; 3];

const BACKGROUND: Rgb = [15.0, 15.0, 15.0];
const GLOW: Rgb = [6.0, 182.0, 212.0];
const ACCENT: Rgb = [34.0, 211.0, 238.0];
const TRACK: Rgb = [30.0, 30.0, 30.0];
const TEXT: Rgb = [200.0, 200.0, 200.0];
const MUTED: Rgb = [102.0, 102.0, 102.0];
const HOVER_TEXT: Rgb = [227.0, 227.0, 227.0];
const WHITE: Rgb = [255.0, 255.0, 255.0];
const DANGER: Rgb = [239.0, 68.0, 68.0];

/// Gallery window sizes, in logical pixels.
const WINDOW_W: f32 = 1280.0;
const WINDOW_H: f32 = 800.0;
const MIN_W: f32 = 720.0;
const MIN_H: f32 = 480.0;
const TITLEBAR_H: f32 = 56.0;
const CONTROL_W: f32 = 46.0;
/// The animated area, centered below the title bar.
const AREA_W: f32 = 560.0;
const AREA_H: f32 = 440.0;

const FRAME: Duration = Duration::from_millis(15);

/// Shows the splash. It must be called on the thread that runs the UI, which
/// later takes the window over with `hand_over`.
pub fn show() {
    unsafe { run() };
}

/// The user closed the splash: the app should stay in the tray.
pub fn dismissed() -> bool {
    DISMISSED.load(Ordering::Acquire)
}

/// Lets the next window opened reuse the splash. The animation keeps running
/// under it until `finish`, so there is no still frame before its first one.
pub fn hand_over() -> bool {
    let hwnd = WINDOW.swap(0, Ordering::AcqRel);
    if hwnd == 0 {
        return false;
    }
    CHROME.with(|slot| slot.borrow_mut().take());
    gpui::adopt_window(hwnd);
    true
}

/// Stops the animation shortly after the window's new content is drawn.
pub fn finish() {
    if let Ok(mut at) = STOP_AT.lock() {
        at.get_or_insert_with(|| Instant::now() + Duration::from_millis(300));
    }
}

/// Premultiplied RGBA pixels of an image at its on-screen size.
struct Sprite {
    size: usize,
    pixels: Vec<[f32; 4]>,
}

/// A 32-bit DIB with a memory DC to draw text on it.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    width: usize,
    height: usize,
}

impl Canvas {
    unsafe fn new(width: usize, height: usize, font: HFONT) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width.max(1) as i32,
                biHeight: -(height.max(1) as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dc = CreateCompatibleDC(None);
        SelectObject(dc, bitmap);
        SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT);
        Some(Self { dc, bitmap, bits: bits as *mut u32, width: width.max(1), height: height.max(1) })
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.width * self.height) }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap);
        }
    }
}

fn colorref(rgb: Rgb) -> COLORREF {
    COLORREF(((rgb[2] as u32) << 16) | ((rgb[1] as u32) << 8) | rgb[0] as u32)
}

fn pack(c: Rgb) -> u32 {
    ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32
}

fn unpack(p: u32) -> Rgb {
    [((p >> 16) & 0xff) as f32, ((p >> 8) & 0xff) as f32, (p & 0xff) as f32]
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn logo_image() -> Option<image::RgbaImage> {
    image::load_from_memory(crate::assets::LOGO).ok().map(|i| i.into_rgba8())
}

fn sprite(image: &image::RgbaImage, size: usize) -> Sprite {
    let image = image::imageops::resize(image, size as u32, size as u32, image::imageops::FilterType::Lanczos3);
    let pixels = image
        .pixels()
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            [p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, a]
        })
        .collect();
    Sprite { size, pixels }
}

fn bilinear(sprite: &Sprite, u: f32, v: f32) -> [f32; 4] {
    let n = sprite.size as i32;
    let (x0, y0) = (u.floor() as i32, v.floor() as i32);
    let (fx, fy) = (u - x0 as f32, v - y0 as f32);
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x >= n || y >= n {
            [0.0; 4]
        } else {
            sprite.pixels[(y * n + x) as usize]
        }
    };
    let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
    let mut out = [0.0; 4];
    for i in 0..4 {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        out[i] = top + (bottom - top) * fy;
    }
    out
}

/// Distance from a point to a line segment.
fn segment_distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let (wx, wy) = (p.0 - a.0, p.1 - a.1);
    let t = ((wx * vx + wy * vy) / (vx * vx + vy * vy).max(1e-6)).clamp(0.0, 1.0);
    let (dx, dy) = (wx - vx * t, wy - vy * t);
    (dx * dx + dy * dy).sqrt()
}

unsafe fn font(height: f32, weight: FONT_WEIGHT) -> HFONT {
    CreateFontW(
        -(height as i32),
        0,
        0,
        0,
        weight.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        w!("Segoe UI"),
    )
}

fn titlebar_h(scale: f32) -> i32 {
    (TITLEBAR_H * scale) as i32
}

/// Where the animated area sits in a client rect.
fn area_rect(client: RECT, scale: f32) -> RECT {
    let (w, h) = ((AREA_W * scale) as i32, (AREA_H * scale) as i32);
    let bar = titlebar_h(scale);
    let x = (client.right - client.left - w) / 2;
    let y = (bar + (client.bottom - client.top - bar - h) / 2).max(bar);
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// Frame insets the gallery uses, so the client area never moves when the
/// gallery takes the window over.
unsafe fn client_insets(hwnd: HWND, maximized: bool) -> RECT {
    let dpi = GetDpiForWindow(hwnd);
    let frame = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
    let top = if maximized {
        frame
    } else if windows_build() >= 22000 {
        (dpi as f32 / 96.0).round() as i32
    } else {
        0
    };
    RECT { left: frame, top, right: frame, bottom: frame }
}

fn windows_build() -> u32 {
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut info = OSVERSIONINFOW { dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    unsafe {
        let _ = RtlGetVersion(&mut info);
    }
    info.dwBuildNumber
}

unsafe fn run() {
    let Ok(module) = GetModuleHandleW(None) else { return };
    let class = w!("CapcoveSplash");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: module.into(),
        lpszClassName: class,
        style: CS_HREDRAW | CS_VREDRAW,
        // Resource 1 is the app icon embedded by build.rs.
        hIcon: LoadIconW(module, PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return;
    }
    let scale = GetDpiForSystem() as f32 / 96.0 * gpui::text_scale();
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_APPWINDOW,
        class,
        w!("Capcove"),
        WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
        0,
        0,
        0,
        0,
        None,
        None,
        module,
        None,
    ) else {
        return;
    };
    CHROME.with(|slot| *slot.borrow_mut() = Some(Chrome::new(scale)));
    WINDOW.store(hwnd.0 as isize, Ordering::Release);

    // Same size and place as the gallery window.
    let insets = client_insets(hwnd, false);
    let (cw, ch) = ((WINDOW_W * scale) as i32, (WINDOW_H * scale) as i32);
    let (w, h) = (cw + insets.left + insets.right, ch + insets.top + insets.bottom);
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let _ = SetWindowPos(hwnd, None, (sw - w) / 2, (sh - h) / 2, w, h, SWP_FRAMECHANGED | SWP_NOZORDER);
    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);
    // Reading the queue ends the "app starting" cursor Windows shows after a launch.
    let mut msg = MSG::default();
    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let raw = hwnd.0 as isize;
    let _ = std::thread::Builder::new().name("Splash".into()).spawn(move || animate(HWND(raw as *mut _), scale));
}

/// Title bar state, owned by the UI thread.
struct Chrome {
    scale: f32,
    canvas: Option<Canvas>,
    font: HFONT,
    logo: Option<Sprite>,
    hover: u32,
    pressed: u32,
}

impl Drop for Chrome {
    fn drop(&mut self) {
        self.canvas = None;
        unsafe {
            let _ = DeleteObject(self.font);
        }
    }
}

impl Chrome {
    fn new(scale: f32) -> Self {
        Self {
            scale,
            canvas: None,
            font: unsafe { font(12.0 * scale, FW_BOLD) },
            logo: logo_image().map(|l| sprite(&l, (28.0 * scale) as usize)),
            hover: 0,
            pressed: 0,
        }
    }

    /// Hit-test code of the title bar control under a client point, if any.
    fn control_at(&self, client: RECT, x: i32, y: i32) -> Option<u32> {
        if y < 0 || y >= titlebar_h(self.scale) {
            return None;
        }
        let w = (CONTROL_W * self.scale) as i32;
        [HTCLOSE, HTMAXBUTTON, HTMINBUTTON]
            .into_iter()
            .enumerate()
            .find(|(i, _)| x >= client.right - w * (*i as i32 + 1) && x < client.right - w * *i as i32)
            .map(|(_, hit)| hit)
    }

    /// Draws the title bar: logo, name and the window controls.
    unsafe fn render(&mut self, width: usize, maximized: bool) -> Option<&Canvas> {
        let s = self.scale;
        let width = width.max(1);
        let height = titlebar_h(s).max(1) as usize;
        if self.canvas.as_ref().is_none_or(|c| c.width != width || c.height != height) {
            self.canvas = Canvas::new(width, height, self.font);
        }
        let (hover, pressed) = (self.hover, self.pressed);
        let control_w = CONTROL_W * s;
        let canvas = self.canvas.as_mut()?;
        let line = pack(mix(BACKGROUND, WHITE, 0.06));
        let bg = pack(BACKGROUND);
        for (y, row) in canvas.pixels().chunks_mut(width).enumerate() {
            row.fill(if y + 1 == height { line } else { bg });
        }

        if let Some(logo) = &self.logo {
            let (lx, ly) = ((14.0 * s) as usize, height.saturating_sub(logo.size) / 2);
            let pixels = canvas.pixels();
            for y in 0..logo.size {
                for x in 0..logo.size {
                    let p = logo.pixels[y * logo.size + x];
                    let i = (ly + y) * width + lx + x;
                    if i < pixels.len() && x + lx < width {
                        let base = unpack(pixels[i]);
                        pixels[i] = pack([0, 1, 2].map(|c| p[c] + base[c] * (1.0 - p[3])));
                    }
                }
            }
        }

        // Minimize, maximize or restore, and close, drawn like the gallery's icons.
        for (hit, slot) in [(HTMINBUTTON, 2.0), (HTMAXBUTTON, 1.0), (HTCLOSE, 0.0)] {
            let x0 = width as f32 - control_w * (slot + 1.0);
            let active = hover == hit && (pressed == 0 || pressed == hit);
            let danger = hit == HTCLOSE;
            let fill = match (active, danger) {
                (true, true) => Some(DANGER),
                (true, false) => Some(mix(BACKGROUND, WHITE, if pressed == hit { 0.12 } else { 0.08 })),
                _ => None,
            };
            let stroke = match (active, danger) {
                (true, true) => WHITE,
                (true, false) => HOVER_TEXT,
                _ => MUTED,
            };
            let (ox, oy) = (x0 + control_w / 2.0 - 6.0 * s, height as f32 / 2.0 - 6.0 * s);
            let at = |x: f32, y: f32| (ox + x * s, oy + y * s);
            let segments: Vec<((f32, f32), (f32, f32))> = match hit {
                HTMINBUTTON => vec![(at(2.0, 6.0), at(10.0, 6.0))],
                HTMAXBUTTON if maximized => vec![
                    (at(3.5, 1.5), at(10.5, 1.5)),
                    (at(10.5, 1.5), at(10.5, 8.5)),
                    (at(10.5, 8.5), at(3.5, 8.5)),
                    (at(3.5, 8.5), at(3.5, 1.5)),
                    (at(1.5, 4.5), at(1.5, 10.5)),
                    (at(1.5, 10.5), at(7.5, 10.5)),
                ],
                HTMAXBUTTON => vec![
                    (at(1.5, 1.5), at(10.5, 1.5)),
                    (at(10.5, 1.5), at(10.5, 10.5)),
                    (at(10.5, 10.5), at(1.5, 10.5)),
                    (at(1.5, 10.5), at(1.5, 1.5)),
                ],
                _ => vec![(at(2.0, 2.0), at(10.0, 10.0)), (at(10.0, 2.0), at(2.0, 10.0))],
            };
            let half = 0.65 * s;
            let pixels = canvas.pixels();
            for y in 0..height.saturating_sub(1) {
                for x in (x0.max(0.0) as usize)..((x0 + control_w) as usize).min(width) {
                    let p = (x as f32 + 0.5, y as f32 + 0.5);
                    let d = segments.iter().map(|&(a, b)| segment_distance(p, a, b)).fold(f32::MAX, f32::min);
                    let cover = (half + 0.5 - d).clamp(0.0, 1.0);
                    if fill.is_some() || cover > 0.0 {
                        pixels[y * width + x] = pack(mix(fill.unwrap_or(BACKGROUND), stroke, cover));
                    }
                }
            }
        }

        let _ = GdiFlush();
        SetTextColor(canvas.dc, colorref(MUTED));
        let mut text: Vec<u16> = "CAPCOVE".encode_utf16().collect();
        let mut rect = RECT { left: (54.0 * s) as i32, top: 0, right: width as i32, bottom: height as i32 - 1 };
        DrawTextW(canvas.dc, &mut text, &mut rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        Some(canvas)
    }
}

/// The glowing logo and loading bar, owned by the animation thread.
struct Animation {
    scale: f32,
    started: Instant,
    canvas: Canvas,
    font: HFONT,
    icon: Option<Sprite>,
    /// Distance of each pixel from the icon center, and its static glow.
    distance: Vec<f32>,
    glow: Vec<f32>,
}

impl Drop for Animation {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.font);
        }
    }
}

fn animate(hwnd: HWND, scale: f32) {
    let Some(mut animation) = (unsafe { Animation::new(scale) }) else { return };
    loop {
        let stop_at = STOP_AT.lock().ok().and_then(|at| *at);
        if STOP.load(Ordering::Acquire)
            || stop_at.is_some_and(|at| Instant::now() >= at)
            || unsafe { !IsWindow(hwnd).as_bool() }
        {
            break;
        }
        unsafe {
            if !IsIconic(hwnd).as_bool() {
                animation.render();
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let a = area_rect(client, scale);
                let hdc = GetDC(hwnd);
                let _ = BitBlt(hdc, a.left, a.top, a.right - a.left, a.bottom - a.top, animation.canvas.dc, 0, 0, SRCCOPY);
                ReleaseDC(hwnd, hdc);
            }
        }
        std::thread::sleep(FRAME);
    }
}

impl Animation {
    unsafe fn new(scale: f32) -> Option<Self> {
        let font = font(22.0 * scale, FW_SEMIBOLD);
        let width = (AREA_W * scale) as usize;
        let height = (AREA_H * scale) as usize;
        let canvas = Canvas::new(width, height, font)?;
        let (cx, cy) = (width as f32 / 2.0, Self::icon_center_y(height, scale));
        let sigma = 80.0 * scale;
        let edge = (width.min(height) as f32) / 2.0;
        let mut distance = Vec::with_capacity(width * height);
        let mut glow = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let r = (dx * dx + dy * dy).sqrt();
                // Fades to nothing before the area's edge so no seam shows.
                let window = 1.0 - smoothstep(edge * 0.75, edge, r);
                distance.push(r);
                glow.push((-(r * r) / (2.0 * sigma * sigma)).exp() * window);
            }
        }
        Some(Self {
            scale,
            started: Instant::now(),
            canvas,
            font,
            icon: logo_image().map(|l| sprite(&l, (112.0 * scale) as usize)),
            distance,
            glow,
        })
    }

    fn icon_center_y(height: usize, scale: f32) -> f32 {
        height as f32 / 2.0 - 36.0 * scale
    }

    unsafe fn render(&mut self) {
        let t = self.started.elapsed().as_secs_f32();
        let s = self.scale;
        let appear = ease_out(t / 0.6);

        // Breathing glow and rings rippling out from the icon.
        let breath = (0.36 + 0.12 * (t * std::f32::consts::TAU / 2.4).sin()) * appear;
        let rings: Vec<(f32, f32)> = (0..2)
            .filter_map(|i| {
                let phase = (t - 0.25 - i as f32) / 2.0;
                if phase < 0.0 {
                    return None;
                }
                let f = phase.fract();
                Some((62.0 * s + f * 160.0 * s, (1.0 - f).powi(2) * 0.32))
            })
            .collect();
        let ring_width = 2.5 * s;
        let pixels = std::slice::from_raw_parts_mut(self.canvas.bits, self.canvas.width * self.canvas.height);
        for (i, px) in pixels.iter_mut().enumerate() {
            let r = self.distance[i];
            let mut ring = 0.0;
            for &(radius, alpha) in &rings {
                let d = (r - radius) / ring_width;
                ring += alpha * (-d * d).exp();
            }
            ring *= self.glow[i].sqrt();
            let light = (self.glow[i] * breath + ring).min(1.0);
            *px = pack(mix(mix(BACKGROUND, GLOW, light), ACCENT, ring));
        }

        self.draw_icon(t);
        self.draw_bar(t);

        let _ = GdiFlush();
        let (w, h) = (self.canvas.width as i32, self.canvas.height as i32);
        let mut text: Vec<u16> = "Capcove".encode_utf16().collect();
        let mut rect = RECT { left: 0, top: (h as f32 / 2.0 + 58.0 * s) as i32, right: w, bottom: h };
        SetTextColor(self.canvas.dc, colorref(mix(BACKGROUND, TEXT, ease_out((t - 0.15) / 0.5))));
        DrawTextW(self.canvas.dc, &mut text, &mut rect, DT_CENTER | DT_TOP | DT_SINGLELINE);
    }

    fn draw_icon(&mut self, t: f32) {
        let Some(icon) = &self.icon else { return };
        let grow = ease_out(t / 0.5);
        let zoom = 0.86 + 0.14 * grow;
        let size = icon.size as f32 * zoom;
        let (width, height) = (self.canvas.width, self.canvas.height);
        let cx = width as f32 / 2.0;
        let cy = Self::icon_center_y(height, self.scale);
        let (x0, y0) = ((cx - size / 2.0).floor() as i32, (cy - size / 2.0).floor() as i32);
        let (x1, y1) = ((cx + size / 2.0).ceil() as i32, (cy + size / 2.0).ceil() as i32);
        // A light band sweeps across every 2.4s.
        let sweep = ((t - 0.45) / 2.4).fract() * 2.4 / 0.9;
        let band = -0.3 + sweep * 1.6;
        let n = icon.size as f32;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.canvas.bits, width * height) };
        for y in y0.max(0)..y1.min(height as i32) {
            for x in x0.max(0)..x1.min(width as i32) {
                let u = (x as f32 + 0.5 - (cx - size / 2.0)) / zoom - 0.5;
                let v = (y as f32 + 0.5 - (cy - size / 2.0)) / zoom - 0.5;
                let sample = bilinear(icon, u, v);
                let a = sample[3] * grow;
                if a <= 0.0 {
                    continue;
                }
                let i = y as usize * width + x as usize;
                let base = unpack(pixels[i]);
                let diag = (u + v) / (2.0 * n);
                let shine = if (0.0..=1.0).contains(&sweep) {
                    (1.0 - (diag - band).abs() / 0.14).max(0.0).powi(2) * 0.55
                } else {
                    0.0
                };
                let mut out = [0.0; 3];
                for c in 0..3 {
                    let lit = sample[c] + (255.0 * sample[3] - sample[c]) * shine;
                    out[c] = (lit * grow + base[c] * (1.0 - a)).min(255.0);
                }
                pixels[i] = pack(out);
            }
        }
    }

    fn draw_bar(&mut self, t: f32) {
        let s = self.scale;
        let appear = ease_out((t - 0.3) / 0.5);
        if appear <= 0.0 {
            return;
        }
        let (width, height) = (self.canvas.width, self.canvas.height);
        let track_w = 160.0 * s;
        let thick = 3.0 * s;
        let left = width as f32 / 2.0 - track_w / 2.0;
        let mid = height as f32 / 2.0 + 112.0 * s;
        let head = ease_in_out(((t - 0.3) / 1.3).fract()) * 1.5 - 0.25;
        let seg = 0.35;
        let pad = 8.0 * s;
        let pixels = self.canvas.pixels();
        for y in ((mid - pad) as i32).max(0)..((mid + pad) as i32).min(height as i32) {
            for x in (left as i32).max(0)..((left + track_w) as i32 + 1).min(width as i32) {
                let along = (x as f32 + 0.5 - left) / track_w;
                if !(0.0..=1.0).contains(&along) {
                    continue;
                }
                let dy = (y as f32 + 0.5 - mid).abs();
                // Rounded ends and soft edges.
                let end = ((along.min(1.0 - along) * track_w) / (thick / 2.0)).min(1.0);
                let body = (1.0 - smoothstep(thick / 2.0 - 0.5, thick / 2.0 + 0.5, dy)) * end;
                let k = (along - (head - seg / 2.0)) / seg;
                let lit = if (0.0..=1.0).contains(&k) { (k * std::f32::consts::PI).sin() } else { 0.0 };
                let halo = lit * 0.35 * (-(dy / (3.0 * s)).powi(2)).exp();
                let i = y as usize * width + x as usize;
                let bar = mix(TRACK, ACCENT, lit);
                pixels[i] = pack(mix(mix(unpack(pixels[i]), bar, body * appear), ACCENT, halo * appear));
            }
        }
    }
}

/// Paints the title bar and background; the animation thread draws the area.
unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let maximized = IsZoomed(hwnd).as_bool();
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    CHROME.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(chrome) = slot.as_mut() else { return };
        let a = area_rect(client, chrome.scale);
        ExcludeClipRect(hdc, a.left, a.top, a.right, a.bottom);
        if let Some(bar) = chrome.render((client.right - client.left) as usize, maximized) {
            let _ = BitBlt(hdc, 0, 0, bar.width as i32, bar.height as i32, bar.dc, 0, 0, SRCCOPY);
            ExcludeClipRect(hdc, 0, 0, bar.width as i32, bar.height as i32);
        }
    });
    let brush = CreateSolidBrush(colorref(BACKGROUND));
    FillRect(hdc, &ps.rcPaint, brush);
    let _ = DeleteObject(brush);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn hit_test(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> u32 {
    // Side and bottom borders are the native frame.
    let native = DefWindowProcW(hwnd, msg, wparam, lparam).0 as u32;
    if native != HTCLIENT {
        return native;
    }
    let mut p = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
    let _ = ScreenToClient(hwnd, &mut p);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    if !IsZoomed(hwnd).as_bool() && p.y < client_insets(hwnd, false).left {
        return HTTOP;
    }
    CHROME.with(|slot| {
        let slot = slot.borrow();
        let Some(chrome) = slot.as_ref() else { return HTCLIENT };
        if let Some(hit) = chrome.control_at(client, p.x, p.y) {
            return hit;
        }
        if p.y < titlebar_h(chrome.scale) { HTCAPTION } else { HTCLIENT }
    })
}

unsafe fn set_hover(hwnd: HWND, hover: u32, pressed: Option<u32>) {
    let height = CHROME.with(|slot| {
        let mut slot = slot.borrow_mut();
        let chrome = slot.as_mut()?;
        let changed = chrome.hover != hover || pressed.is_some_and(|p| p != chrome.pressed);
        chrome.hover = hover;
        if let Some(p) = pressed {
            chrome.pressed = p;
        }
        changed.then(|| titlebar_h(chrome.scale))
    });
    if let Some(height) = height {
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        rect.bottom = height;
        let _ = InvalidateRect(hwnd, Some(&rect), false);
    }
}

/// Closing the splash leaves the app in the tray.
unsafe fn dismiss(hwnd: HWND) {
    DISMISSED.store(true, Ordering::Release);
    STOP.store(true, Ordering::Release);
    WINDOW.store(0, Ordering::Release);
    let _ = DestroyWindow(hwnd);
}

fn is_control(hit: u32) -> bool {
    matches!(hit, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

unsafe fn toggle_maximize(hwnd: HWND) {
    let _ = ShowWindow(hwnd, if IsZoomed(hwnd).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let hit = wparam.0 as u32;
    match msg {
        WM_NCCALCSIZE if wparam.0 != 0 => {
            let insets = client_insets(hwnd, IsZoomed(hwnd).as_bool());
            let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
            let rect = &mut params.rgrc[0];
            rect.left += insets.left;
            rect.top += insets.top;
            rect.right -= insets.right;
            rect.bottom -= insets.bottom;
            LRESULT(0)
        }
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(hit_test(hwnd, msg, wparam, lparam) as isize),
        WM_NCMOUSEMOVE => {
            set_hover(hwnd, if is_control(hit) { hit } else { 0 }, None);
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCMOUSELEAVE => {
            set_hover(hwnd, 0, Some(0));
            LRESULT(0)
        }
        WM_NCLBUTTONDOWN if is_control(hit) => {
            set_hover(hwnd, hit, Some(hit));
            LRESULT(0)
        }
        WM_NCLBUTTONUP if is_control(hit) => {
            let pressed = CHROME.with(|slot| slot.borrow().as_ref().map(|c| c.pressed)).unwrap_or(0);
            set_hover(hwnd, hit, Some(0));
            if pressed == hit {
                match hit {
                    HTMINBUTTON => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    HTMAXBUTTON => toggle_maximize(hwnd),
                    _ => dismiss(hwnd),
                }
            }
            LRESULT(0)
        }
        WM_NCLBUTTONDBLCLK if hit == HTCAPTION => {
            toggle_maximize(hwnd);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let scale = GetDpiForSystem() as f32 / 96.0 * gpui::text_scale();
            info.ptMinTrackSize = POINT { x: (MIN_W * scale) as i32, y: (MIN_H * scale) as i32 };
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            dismiss(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            STOP.store(true, Ordering::Release);
            CHROME.with(|slot| slot.borrow_mut().take());
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
