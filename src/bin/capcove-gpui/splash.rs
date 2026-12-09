//! An animated GDI window shown where the gallery will open, so a launch
//! gives feedback before the GPU device and the first frame are ready.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, ExcludeClipRect, FillRect, GdiFlush, InvalidateRect, SelectObject, SetBkMode, SetTextColor,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_TOP, FF_DONTCARE, FW_SEMIBOLD, HBITMAP, HDC, HFONT,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassW, SetLayeredWindowAttributes, SetTimer, ShowWindow,
    TranslateMessage, LWA_ALPHA, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
};

const ICON_PNG: &[u8] = include_bytes!("../../../assets/app/128x128@2x.png");

static WINDOW: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static SPLASH: RefCell<Option<Splash>> = const { RefCell::new(None) };
}

const BACKGROUND: [f32; 3] = [15.0, 15.0, 15.0];
const GLOW: [f32; 3] = [6.0, 182.0, 212.0];
const ACCENT: [f32; 3] = [34.0, 211.0, 238.0];
const TRACK: [f32; 3] = [30.0, 30.0, 30.0];
const TEXT: [f32; 3] = [200.0, 200.0, 200.0];

const FADE_IN: f32 = 0.18;
const FADE_OUT: f32 = 0.15;

/// Shows the splash on its own thread.
pub fn show() {
    std::thread::spawn(|| unsafe { run() });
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

/// Premultiplied RGBA pixels of the icon at its on-screen size.
struct Icon {
    size: usize,
    pixels: Vec<[f32; 4]>,
}

struct Splash {
    started: Instant,
    closing: Option<Instant>,
    scale: f32,
    /// The animated area, centered in the window.
    area: RECT,
    width: usize,
    height: usize,
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    font: HFONT,
    icon: Option<Icon>,
    /// Distance of each pixel from the icon center, and its static glow.
    distance: Vec<f32>,
    glow: Vec<f32>,
}

impl Drop for Splash {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteObject(self.font);
        }
    }
}

fn colorref(rgb: [f32; 3]) -> COLORREF {
    COLORREF(((rgb[2] as u32) << 16) | ((rgb[1] as u32) << 8) | rgb[0] as u32)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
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

fn load_icon(size: usize) -> Option<Icon> {
    let image = image::load_from_memory(ICON_PNG).ok()?.into_rgba8();
    let image = image::imageops::resize(&image, size as u32, size as u32, image::imageops::FilterType::Lanczos3);
    let pixels = image
        .pixels()
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            [p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, a]
        })
        .collect();
    Some(Icon { size, pixels })
}

unsafe fn run() {
    let Ok(module) = GetModuleHandleW(None) else { return };
    let class = w!("CapcoveSplash");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: module.into(),
        lpszClassName: class,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return;
    }
    // Same size and place as the gallery window.
    let scale = GetDpiForSystem() as f32 / 96.0;
    let (w, h) = ((1280.0 * scale) as i32, (800.0 * scale) as i32);
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        class,
        w!("Capcove"),
        WS_POPUP,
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

    let Some(splash) = Splash::new(scale, w, h) else {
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
    unsafe fn new(scale: f32, window_w: i32, window_h: i32) -> Option<Self> {
        let width = (560.0 * scale) as usize;
        let height = (440.0 * scale) as usize;
        let left = (window_w - width as i32) / 2;
        let top = (window_h - height as i32) / 2;
        let area = RECT { left, top, right: left + width as i32, bottom: top + height as i32 };

        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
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
        let font = CreateFontW(
            -((22.0 * scale) as i32),
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        );
        SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT);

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
            started: Instant::now(),
            closing: None,
            scale,
            area,
            width,
            height,
            dc,
            bitmap,
            bits: bits as *mut u32,
            font,
            icon: load_icon((112.0 * scale) as usize),
            distance,
            glow,
        })
    }

    fn icon_center_y(height: usize, scale: f32) -> f32 {
        height as f32 / 2.0 - 36.0 * scale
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

    unsafe fn render(&mut self) {
        let t = self.started.elapsed().as_secs_f32();
        let s = self.scale;
        let (w, h) = (self.width, self.height);
        let pixels = std::slice::from_raw_parts_mut(self.bits, w * h);
        let appear = ease_out(t / 0.6);
        let to_bgr = |c: [f32; 3]| ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;

        // Breathing glow and rings rippling out from the icon.
        let breath = (0.36 + 0.12 * (t * std::f32::consts::TAU / 2.4).sin()) * appear;
        let rings: Vec<(f32, f32)> = (0..2)
            .filter_map(|i| {
                let phase = (t - 0.25 - i as f32 * 1.0) / 2.0;
                if phase < 0.0 {
                    return None;
                }
                let f = phase.fract();
                Some((62.0 * s + f * 160.0 * s, (1.0 - f).powi(2) * 0.32))
            })
            .collect();
        let ring_width = 2.5 * s;
        for (i, px) in pixels.iter_mut().enumerate() {
            let r = self.distance[i];
            let mut light = self.glow[i] * breath;
            let mut ring = 0.0;
            for &(radius, alpha) in &rings {
                let d = (r - radius) / ring_width;
                ring += alpha * (-d * d).exp();
            }
            ring *= self.glow[i].sqrt();
            light = (light + ring).min(1.0);
            let color = mix(mix(BACKGROUND, GLOW, light), ACCENT, ring);
            *px = to_bgr(color);
        }

        self.draw_icon(pixels, t);
        self.draw_bar(pixels, t);

        let _ = GdiFlush();
        let label_top = (h as f32 / 2.0 + 58.0 * s) as i32;
        let mut text: Vec<u16> = "Capcove".encode_utf16().collect();
        let mut rect = RECT { left: 0, top: label_top, right: w as i32, bottom: h as i32 };
        SetTextColor(self.dc, colorref(mix(BACKGROUND, TEXT, ease_out((t - 0.15) / 0.5))));
        DrawTextW(self.dc, &mut text, &mut rect, DT_CENTER | DT_TOP | DT_SINGLELINE);
    }

    fn draw_icon(&self, pixels: &mut [u32], t: f32) {
        let Some(icon) = &self.icon else { return };
        let grow = ease_out(t / 0.5);
        let zoom = 0.86 + 0.14 * grow;
        let fade = grow;
        let size = icon.size as f32 * zoom;
        let cx = self.width as f32 / 2.0;
        let cy = Self::icon_center_y(self.height, self.scale);
        let (x0, y0) = ((cx - size / 2.0).floor() as i32, (cy - size / 2.0).floor() as i32);
        let (x1, y1) = ((cx + size / 2.0).ceil() as i32, (cy + size / 2.0).ceil() as i32);
        // A light band sweeps across every 2.4s.
        let sweep = ((t - 0.45) / 2.4).fract() * 2.4 / 0.9;
        let band = -0.3 + sweep * 1.6;
        let n = icon.size as i32;
        for y in y0.max(0)..y1.min(self.height as i32) {
            for x in x0.max(0)..x1.min(self.width as i32) {
                let u = (x as f32 + 0.5 - (cx - size / 2.0)) / zoom - 0.5;
                let v = (y as f32 + 0.5 - (cy - size / 2.0)) / zoom - 0.5;
                if u < -1.0 || v < -1.0 || u > n as f32 || v > n as f32 {
                    continue;
                }
                let sample = bilinear(icon, u, v);
                let a = sample[3] * fade;
                if a <= 0.0 {
                    continue;
                }
                let i = y as usize * self.width + x as usize;
                let under = pixels[i];
                let base = [((under >> 16) & 0xff) as f32, ((under >> 8) & 0xff) as f32, (under & 0xff) as f32];
                let diag = (u + v) / (2.0 * n as f32);
                let shine = if (0.0..=1.0).contains(&sweep) { (1.0 - ((diag - band).abs() / 0.14)).max(0.0).powi(2) * 0.55 } else { 0.0 };
                let mut out = [0.0; 3];
                for c in 0..3 {
                    let lit = sample[c] + (255.0 * sample[3] - sample[c]) * shine;
                    out[c] = (lit * fade + base[c] * (1.0 - a)).min(255.0);
                }
                pixels[i] = ((out[0] as u32) << 16) | ((out[1] as u32) << 8) | out[2] as u32;
            }
        }
    }

    fn draw_bar(&self, pixels: &mut [u32], t: f32) {
        let s = self.scale;
        let appear = ease_out((t - 0.3) / 0.5);
        if appear <= 0.0 {
            return;
        }
        let track_w = 160.0 * s;
        let thick = 3.0 * s;
        let left = self.width as f32 / 2.0 - track_w / 2.0;
        let mid = self.height as f32 / 2.0 + 112.0 * s;
        let head = ease_in_out(((t - 0.3) / 1.3).fract()) * 1.5 - 0.25;
        let seg = 0.35;
        let pad = 8.0 * s;
        let (y0, y1) = ((mid - pad) as i32, (mid + pad) as i32);
        let (x0, x1) = (left as i32 - 1, (left + track_w) as i32 + 1);
        for y in y0.max(0)..y1.min(self.height as i32) {
            for x in x0.max(0)..x1.min(self.width as i32) {
                let px = x as f32 + 0.5;
                let dy = (y as f32 + 0.5 - mid).abs();
                let along = (px - left) / track_w;
                if !(0.0..=1.0).contains(&along) {
                    continue;
                }
                // Rounded ends and soft edges.
                let end = ((along.min(1.0 - along) * track_w) / (thick / 2.0)).min(1.0);
                let body = (1.0 - smoothstep(thick / 2.0 - 0.5, thick / 2.0 + 0.5, dy)) * end;
                let k = ((along - (head - seg / 2.0)) / seg).clamp(0.0, 1.0);
                let lit = if (0.0..=1.0).contains(&((along - (head - seg / 2.0)) / seg)) { (k * std::f32::consts::PI).sin() } else { 0.0 };
                let halo = lit * 0.35 * (-(dy / (3.0 * s)).powi(2)).exp();
                let i = y as usize * self.width + x as usize;
                let under = pixels[i];
                let base = [((under >> 16) & 0xff) as f32, ((under >> 8) & 0xff) as f32, (under & 0xff) as f32];
                let bar = mix(TRACK, ACCENT, lit);
                let color = mix(mix(base, bar, body * appear), ACCENT, halo * appear);
                pixels[i] = ((color[0] as u32) << 16) | ((color[1] as u32) << 8) | color[2] as u32;
            }
        }
    }
}

fn bilinear(icon: &Icon, u: f32, v: f32) -> [f32; 4] {
    let n = icon.size as i32;
    let (x0, y0) = (u.floor() as i32, v.floor() as i32);
    let (fx, fy) = (u - x0 as f32, v - y0 as f32);
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x >= n || y >= n {
            [0.0; 4]
        } else {
            icon.pixels[(y * n + x) as usize]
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

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    SPLASH.with(|slot| {
        if let Some(splash) = slot.borrow_mut().as_mut() {
            splash.render();
            let a = splash.area;
            let _ = BitBlt(hdc, a.left, a.top, a.right - a.left, a.bottom - a.top, splash.dc, 0, 0, SRCCOPY);
            ExcludeClipRect(hdc, a.left, a.top, a.right, a.bottom);
        }
    });
    let brush = CreateSolidBrush(colorref(BACKGROUND));
    FillRect(hdc, &ps.rcPaint, brush);
    let _ = DeleteObject(brush);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn tick(hwnd: HWND) {
    let state = SPLASH.with(|slot| slot.borrow().as_ref().map(|s| (s.opacity(), s.area)));
    match state {
        Some((Some(alpha), area)) => {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            let _ = InvalidateRect(hwnd, Some(&area), false);
        }
        _ => {
            let _ = KillTimer(hwnd, 1);
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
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
        WM_CLOSE => {
            let fading = SPLASH.with(|slot| {
                slot.borrow_mut().as_mut().map(|s| s.closing.get_or_insert_with(Instant::now)).is_some()
            });
            if !fading {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
