//! An animated window shown where the gallery will open, so a launch gives
//! feedback before the GPU device and the first frame are ready. It looks and
//! behaves like the gallery window, which takes over its place and state.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, ExcludeClipRect, FillRect, GdiFlush, GetMonitorInfoW, InvalidateRect, MonitorFromWindow,
    ScreenToClient, SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_TOP,
    DT_VCENTER, FF_DONTCARE, FONT_WEIGHT, FW_BOLD, FW_SEMIBOLD, HBITMAP, HDC, HFONT, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetSystemMetrics,
    GetWindowPlacement, IsIconic, IsZoomed, KillTimer, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetLayeredWindowAttributes, SetTimer, ShowWindow, TranslateMessage, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTCLOSE, HTLEFT, HTMAXBUTTON, HTMINBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, LWA_ALPHA,
    MINMAXINFO, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWMINIMIZED,
    SW_SHOWNORMAL, WINDOWPLACEMENT, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_PAINT, WM_SIZE,
    WM_TIMER, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
};

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static DISMISSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SPLASH: RefCell<Option<Splash>> = const { RefCell::new(None) };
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
const RESIZE_EDGE: f32 = 6.0;

const FADE_IN: f32 = 0.18;
const FADE_OUT: f32 = 0.15;

/// Where the splash is when the gallery takes over, in physical pixels.
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
    pub minimized: bool,
    pub scale: f32,
}

/// Shows the splash on its own thread.
pub fn show() {
    std::thread::spawn(|| unsafe { run() });
}

/// The user closed the splash: the app should stay in the tray.
pub fn dismissed() -> bool {
    DISMISSED.load(Ordering::Acquire)
}

pub fn placement() -> Option<Placement> {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return None;
    }
    let hwnd = HWND(hwnd as *mut _);
    let mut placement = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(hwnd, &mut placement).ok()? };
    let r = placement.rcNormalPosition;
    Some(Placement {
        x: r.left,
        y: r.top,
        width: r.right - r.left,
        height: r.bottom - r.top,
        maximized: unsafe { IsZoomed(hwnd).as_bool() },
        minimized: placement.showCmd == SW_SHOWMINIMIZED.0 as u32,
        scale: unsafe { GetDpiForSystem() } as f32 / 96.0,
    })
}

/// Closes the splash once the real window has had time to cover it.
pub fn close() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(400));
        let hwnd = WINDOW.swap(0, Ordering::AcqRel);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(HWND(hwnd as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    });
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

struct Splash {
    started: Instant,
    closing: Option<Instant>,
    scale: f32,
    client: RECT,
    /// The animated area, centered below the title bar.
    area: Canvas,
    titlebar: Option<Canvas>,
    label_font: HFONT,
    brand_font: HFONT,
    icon: Option<Sprite>,
    logo: Option<Sprite>,
    /// Distance of each area pixel from the icon center, and its static glow.
    distance: Vec<f32>,
    glow: Vec<f32>,
    hover: u32,
    pressed: u32,
}

impl Drop for Splash {
    fn drop(&mut self) {
        self.titlebar = None;
        unsafe {
            let _ = DeleteObject(self.label_font);
            let _ = DeleteObject(self.brand_font);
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

unsafe fn run() {
    let Ok(module) = GetModuleHandleW(None) else { return };
    let class = w!("CapcoveSplash");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: module.into(),
        lpszClassName: class,
        // Resource 1 is the app icon embedded by build.rs.
        hIcon: LoadIconW(module, PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return;
    }
    // Same size and place as the gallery window.
    let scale = GetDpiForSystem() as f32 / 96.0;
    let (w, h) = ((WINDOW_W * scale) as i32, (WINDOW_H * scale) as i32);
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_APPWINDOW | WS_EX_LAYERED,
        class,
        w!("Capcove"),
        WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
        (sw - w) / 2,
        (sh - h) / 2,
        w,
        h,
        None,
        None,
        module,
        None,
    ) else {
        return;
    };
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
    round_corners(hwnd);

    let Some(splash) = Splash::new(scale) else {
        let _ = DestroyWindow(hwnd);
        return;
    };
    SPLASH.with(|slot| *slot.borrow_mut() = Some(splash));
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    SetTimer(hwnd, 1, 15, None);

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    SPLASH.with(|slot| slot.borrow_mut().take());
}

unsafe fn round_corners(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    let pref = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &pref as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&pref) as u32,
    );
}

impl Splash {
    unsafe fn new(scale: f32) -> Option<Self> {
        let label_font = font(22.0 * scale, FW_SEMIBOLD);
        let brand_font = font(12.0 * scale, FW_BOLD);
        let width = (560.0 * scale) as usize;
        let height = (440.0 * scale) as usize;
        let area = Canvas::new(width, height, label_font)?;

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

        let logo = image::load_from_memory(crate::assets::LOGO).ok().map(|i| i.into_rgba8());
        Some(Self {
            started: Instant::now(),
            closing: None,
            scale,
            client: RECT::default(),
            area,
            titlebar: None,
            label_font,
            brand_font,
            icon: logo.as_ref().map(|l| sprite(l, (112.0 * scale) as usize)),
            logo: logo.as_ref().map(|l| sprite(l, (28.0 * scale) as usize)),
            distance,
            glow,
            hover: 0,
            pressed: 0,
        })
    }

    fn icon_center_y(height: usize, scale: f32) -> f32 {
        height as f32 / 2.0 - 36.0 * scale
    }

    fn titlebar_h(&self) -> i32 {
        (TITLEBAR_H * self.scale) as i32
    }

    /// Top-left of the animated area in the client.
    fn area_origin(&self) -> (i32, i32) {
        let bar = self.titlebar_h();
        let w = self.client.right - self.client.left;
        let h = self.client.bottom - self.client.top;
        let x = (w - self.area.width as i32) / 2;
        let y = (bar + (h - bar - self.area.height as i32) / 2).max(bar);
        (x, y)
    }

    fn area_rect(&self) -> RECT {
        let (x, y) = self.area_origin();
        RECT { left: x, top: y, right: x + self.area.width as i32, bottom: y + self.area.height as i32 }
    }

    /// Window opacity for the fade in and out, or None once fully faded out.
    fn opacity(&self) -> Option<u8> {
        let fade_in = ease_out(self.started.elapsed().as_secs_f32() / FADE_IN);
        let fade_out = match self.closing {
            Some(at) => 1.0 - at.elapsed().as_secs_f32() / FADE_OUT,
            None => 1.0,
        };
        (fade_out > 0.0).then_some((fade_in * fade_out * 255.0) as u8)
    }

    /// Hit-test code of the title bar control under a client point, if any.
    fn control_at(&self, x: i32, y: i32) -> Option<u32> {
        if y < 0 || y >= self.titlebar_h() {
            return None;
        }
        let w = (CONTROL_W * self.scale) as i32;
        let right = self.client.right;
        [HTCLOSE, HTMAXBUTTON, HTMINBUTTON]
            .into_iter()
            .enumerate()
            .find(|(i, _)| x >= right - w * (*i as i32 + 1) && x < right - w * *i as i32)
            .map(|(_, hit)| hit)
    }

    unsafe fn render_area(&mut self) {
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
        let (distance, glow) = (&self.distance, &self.glow);
        let pixels = std::slice::from_raw_parts_mut(self.area.bits, self.area.width * self.area.height);
        for (i, px) in pixels.iter_mut().enumerate() {
            let r = distance[i];
            let mut ring = 0.0;
            for &(radius, alpha) in &rings {
                let d = (r - radius) / ring_width;
                ring += alpha * (-d * d).exp();
            }
            ring *= glow[i].sqrt();
            let light = (glow[i] * breath + ring).min(1.0);
            *px = pack(mix(mix(BACKGROUND, GLOW, light), ACCENT, ring));
        }

        self.draw_icon(t);
        self.draw_bar(t);

        let _ = GdiFlush();
        let (w, h) = (self.area.width as i32, self.area.height as i32);
        let mut text: Vec<u16> = "Capcove".encode_utf16().collect();
        let mut rect = RECT { left: 0, top: (h as f32 / 2.0 + 58.0 * s) as i32, right: w, bottom: h };
        SetTextColor(self.area.dc, colorref(mix(BACKGROUND, TEXT, ease_out((t - 0.15) / 0.5))));
        DrawTextW(self.area.dc, &mut text, &mut rect, DT_CENTER | DT_TOP | DT_SINGLELINE);
    }

    fn draw_icon(&mut self, t: f32) {
        let Some(icon) = &self.icon else { return };
        let grow = ease_out(t / 0.5);
        let zoom = 0.86 + 0.14 * grow;
        let size = icon.size as f32 * zoom;
        let (width, height) = (self.area.width, self.area.height);
        let cx = width as f32 / 2.0;
        let cy = Self::icon_center_y(height, self.scale);
        let (x0, y0) = ((cx - size / 2.0).floor() as i32, (cy - size / 2.0).floor() as i32);
        let (x1, y1) = ((cx + size / 2.0).ceil() as i32, (cy + size / 2.0).ceil() as i32);
        // A light band sweeps across every 2.4s.
        let sweep = ((t - 0.45) / 2.4).fract() * 2.4 / 0.9;
        let band = -0.3 + sweep * 1.6;
        let n = icon.size as f32;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.area.bits, width * height) };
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
        let (width, height) = (self.area.width, self.area.height);
        let track_w = 160.0 * s;
        let thick = 3.0 * s;
        let left = width as f32 / 2.0 - track_w / 2.0;
        let mid = height as f32 / 2.0 + 112.0 * s;
        let head = ease_in_out(((t - 0.3) / 1.3).fract()) * 1.5 - 0.25;
        let seg = 0.35;
        let pad = 8.0 * s;
        let pixels = self.area.pixels();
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

    /// Redraws the title bar: logo, name and the window controls.
    unsafe fn render_titlebar(&mut self, maximized: bool) {
        let s = self.scale;
        let width = (self.client.right - self.client.left).max(1) as usize;
        let height = self.titlebar_h().max(1) as usize;
        if self.titlebar.as_ref().is_none_or(|c| c.width != width || c.height != height) {
            self.titlebar = Canvas::new(width, height, self.brand_font);
        }
        let (hover, pressed) = (self.hover, self.pressed);
        let control_w = CONTROL_W * s;
        let Some(canvas) = self.titlebar.as_mut() else { return };
        let line = pack(mix(BACKGROUND, WHITE, 0.06));
        let bg = pack(BACKGROUND);
        for (y, row) in canvas.pixels().chunks_mut(width).enumerate() {
            row.fill(if y + 1 == height { line } else { bg });
        }

        // Logo, as in the gallery's title bar.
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

        // Minimize, maximize or restore, and close.
        let controls = [(HTMINBUTTON, 2.0), (HTMAXBUTTON, 1.0), (HTCLOSE, 0.0)];
        for (hit, slot) in controls {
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
            // Icons use a 12x12 box like the gallery's SVGs.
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
        let left = (54.0 * s) as i32;
        let mut rect = RECT { left, top: 0, right: width as i32, bottom: height as i32 - 1 };
        DrawTextW(canvas.dc, &mut text, &mut rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let maximized = IsZoomed(hwnd).as_bool();
    SPLASH.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(splash) = slot.as_mut() else { return };
        let _ = GetClientRect(hwnd, &mut splash.client);
        splash.render_area();
        let a = splash.area_rect();
        let _ = BitBlt(hdc, a.left, a.top, a.right - a.left, a.bottom - a.top, splash.area.dc, 0, 0, SRCCOPY);
        ExcludeClipRect(hdc, a.left, a.top, a.right, a.bottom);
        splash.render_titlebar(maximized);
        if let Some(bar) = &splash.titlebar {
            let _ = BitBlt(hdc, 0, 0, bar.width as i32, bar.height as i32, bar.dc, 0, 0, SRCCOPY);
            ExcludeClipRect(hdc, 0, 0, bar.width as i32, bar.height as i32);
        }
    });
    let brush = CreateSolidBrush(colorref(BACKGROUND));
    FillRect(hdc, &ps.rcPaint, brush);
    let _ = DeleteObject(brush);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn tick(hwnd: HWND) {
    let state = SPLASH.with(|slot| slot.borrow().as_ref().map(|s| (s.opacity(), s.area_rect())));
    match state {
        Some((Some(alpha), area)) => {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            if !IsIconic(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, Some(&area), false);
            }
        }
        _ => {
            let _ = KillTimer(hwnd, 1);
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe fn hit_test(hwnd: HWND, lparam: LPARAM) -> u32 {
    let mut p = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
    let _ = ScreenToClient(hwnd, &mut p);
    let maximized = IsZoomed(hwnd).as_bool();
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    SPLASH.with(|slot| {
        let slot = slot.borrow();
        let Some(splash) = slot.as_ref() else { return HTCLIENT };
        if !maximized {
            let e = (RESIZE_EDGE * splash.scale) as i32;
            let (left, right) = (p.x < e, p.x >= client.right - e);
            let (top, bottom) = (p.y < e, p.y >= client.bottom - e);
            match (top, bottom, left, right) {
                (true, _, true, _) => return HTTOPLEFT,
                (true, _, _, true) => return HTTOPRIGHT,
                (_, true, true, _) => return HTBOTTOMLEFT,
                (_, true, _, true) => return HTBOTTOMRIGHT,
                (true, ..) => return HTTOP,
                (_, true, ..) => return HTBOTTOM,
                (_, _, true, _) => return HTLEFT,
                (_, _, _, true) => return HTRIGHT,
                _ => {}
            }
        }
        if let Some(hit) = splash.control_at(p.x, p.y) {
            return hit;
        }
        if p.y < splash.titlebar_h() { HTCAPTION } else { HTCLIENT }
    })
}

unsafe fn set_hover(hwnd: HWND, hover: u32, pressed: Option<u32>) {
    let height = SPLASH.with(|slot| {
        let mut slot = slot.borrow_mut();
        let splash = slot.as_mut()?;
        let changed = splash.hover != hover || pressed.is_some_and(|p| p != splash.pressed);
        splash.hover = hover;
        if let Some(p) = pressed {
            splash.pressed = p;
        }
        changed.then(|| splash.titlebar_h())
    });
    if let Some(height) = height {
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        rect.bottom = height;
        let _ = InvalidateRect(hwnd, Some(&rect), false);
    }
}

unsafe fn begin_close(hwnd: HWND) {
    let fading = SPLASH.with(|slot| slot.borrow_mut().as_mut().map(|s| s.closing.get_or_insert_with(Instant::now)).is_some());
    if !fading {
        let _ = DestroyWindow(hwnd);
    }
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
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            tick(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(hit_test(hwnd, lparam) as isize),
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
            let pressed = SPLASH.with(|slot| slot.borrow().as_ref().map(|s| s.pressed)).unwrap_or(0);
            set_hover(hwnd, hit, Some(0));
            if pressed == hit {
                match hit {
                    HTMINBUTTON => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    HTMAXBUTTON => toggle_maximize(hwnd),
                    _ => {
                        DISMISSED.store(true, Ordering::Release);
                        WINDOW.store(0, Ordering::Release);
                        begin_close(hwnd);
                    }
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
            let scale = GetDpiForSystem() as f32 / 96.0;
            info.ptMinTrackSize = POINT { x: (MIN_W * scale) as i32, y: (MIN_H * scale) as i32 };
            // Maximize to the work area, not over the taskbar.
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                let (work, full) = (mi.rcWork, mi.rcMonitor);
                info.ptMaxPosition = POINT { x: work.left - full.left, y: work.top - full.top };
                info.ptMaxSize = POINT { x: work.right - work.left, y: work.bottom - work.top };
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            begin_close(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
