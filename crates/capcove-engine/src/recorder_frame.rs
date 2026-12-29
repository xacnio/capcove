//! The recorder's dashed frame: a layered window whose see-through middle
//! passes clicks on. In area mode its border moves and resizes it, and while
//! recording only moves it, taking the recorded area along; while tracking a
//! window it ignores the mouse entirely.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::host::AppHandle;

const CLASS_NAME: PCWSTR = w!("CapcoveRecorderFrame");
/// Logical px of the drawn border.
pub const BORDER: f32 = 6.;
/// Logical px of the grabbable ring.
const RING: f32 = 14.;
/// Logical px of a resize handle.
const HANDLE: f32 = 18.;
const MIN: f32 = 60.;

struct Frame {
    hwnd: isize,
    /// Area mode: the border can be dragged.
    area: bool,
    recording: bool,
}

impl Frame {
    fn interactive(&self) -> bool {
        self.area
    }
}

static FRAME: Mutex<Option<Frame>> = Mutex::new(None);
/// For moving a recording along with the frame.
static APP: Mutex<Option<AppHandle>> = Mutex::new(None);
/// The user is dragging the frame.
static MOVING: AtomicBool = AtomicBool::new(false);
/// A window that moves along with the frame while it is dragged.
static COMPANION: AtomicIsize = AtomicIsize::new(0);
/// The frame's rect when it last moved during a drag.
static LAST: Mutex<Option<RECT>> = Mutex::new(None);
/// Bumped on every mode change so an older tracking loop stops.
static EPOCH: AtomicU64 = AtomicU64::new(0);

fn hwnd() -> Option<HWND> {
    FRAME.lock().unwrap().as_ref().map(|f| HWND(f.hwnd as *mut _))
}

fn scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1. } else { dpi as f32 / 96. }
}

fn rect_of(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(rect)
}

/// Outer rect in physical px, when the frame is visible.
pub fn rect() -> Option<(i32, i32, u32, u32)> {
    let hwnd = hwnd()?;
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return None;
    }
    let r = rect_of(hwnd)?;
    Some((r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32))
}

/// The area inside the drawn border, in physical px.
pub fn interior() -> Option<(i32, i32, u32, u32)> {
    let hwnd = hwnd()?;
    let (x, y, w, h) = rect()?;
    let b = (BORDER * scale(hwnd)).round() as i32;
    Some((x + b, y + b, (w as i32 - 2 * b).max(2) as u32, (h as i32 - 2 * b).max(2) as u32))
}

fn paint(hwnd: HWND, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let (interactive, recording) = FRAME
        .lock()
        .unwrap()
        .as_ref()
        .map_or((false, false), |f| (f.interactive(), f.recording));
    let s = scale(hwnd);
    let border = (BORDER * s).round().max(1.) as i32;
    let ring = (RING * s).round() as i32;
    let dash = (border * 3).max(6);
    // Premultiplied BGRA.
    let color: [u8; 4] = if recording { [0x44, 0x44, 0xef, 0xff] } else { [0xee, 0xd3, 0x22, 0xff] };
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let edge = x.min(y).min(w - 1 - x).min(h - 1 - y);
            let index = ((y * w + x) * 4) as usize;
            if edge < border {
                // Dashes run along the edge; corners stay solid.
                let along = if x < border || x >= w - border { y } else { x };
                if (along / dash) % 2 == 0 || x.min(w - 1 - x) < border && y.min(h - 1 - y) < border {
                    pixels[index..index + 4].copy_from_slice(&color);
                    continue;
                }
            }
            if interactive && edge < ring {
                // Nearly invisible, but enough to catch the mouse.
                pixels[index + 3] = 1;
            }
        }
    }
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(screen);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        if let Ok(bitmap) = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
            }
            let old = SelectObject(memory, HGDIOBJ(bitmap.0));
            let size = SIZE { cx: w, cy: h };
            let origin = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(hwnd, screen, None, Some(&size), memory, Some(&origin), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(memory, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
    }
}

fn repaint(hwnd: HWND) {
    if let Some(r) = rect_of(hwnd) {
        paint(hwnd, r.right - r.left, r.bottom - r.top);
    }
}

fn hit_test(hwnd: HWND, lparam: LPARAM) -> u32 {
    let Some(r) = rect_of(hwnd) else { return HTTRANSPARENT as u32 };
    let x = (lparam.0 & 0xffff) as i16 as i32 - r.left;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32 - r.top;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let s = scale(hwnd);
    let ring = (RING * s).round() as i32;
    let handle = (HANDLE * s).round() as i32;
    if x.min(y).min(w - 1 - x).min(h - 1 - y) >= ring {
        return HTTRANSPARENT as u32;
    }
    // The recording's size is fixed.
    if FRAME.lock().unwrap().as_ref().is_some_and(|f| f.recording) {
        return HTCAPTION;
    }
    let left = x < handle;
    let right = x >= w - handle;
    let top = y < handle;
    let bottom = y >= h - handle;
    let mid_x = (x - w / 2).abs() < handle / 2;
    let mid_y = (y - h / 2).abs() < handle / 2;
    match () {
        _ if top && left => HTTOPLEFT,
        _ if top && right => HTTOPRIGHT,
        _ if bottom && left => HTBOTTOMLEFT,
        _ if bottom && right => HTBOTTOMRIGHT,
        _ if y < ring && mid_x => HTTOP,
        _ if y >= h - ring && mid_x => HTBOTTOM,
        _ if x < ring && mid_y => HTLEFT,
        _ if x >= w - ring && mid_y => HTRIGHT,
        _ => HTCAPTION,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(hit_test(hwnd, lparam) as isize),
        WM_SETCURSOR if (lparam.0 & 0xffff) as u32 == HTCAPTION => {
            if let Ok(cursor) = LoadCursorW(None, IDC_SIZEALL) {
                SetCursor(cursor);
            }
            LRESULT(1)
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let min = (MIN * scale(hwnd)).round() as i32;
            info.ptMinTrackSize = POINT { x: min, y: min };
            LRESULT(0)
        }
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lparam.0 as *mut WINDOWPOS);
            let recording = FRAME.lock().unwrap().as_ref().is_some_and(|f| f.recording && f.area);
            let app = APP.lock().unwrap().clone();
            if let (true, Some(app), 0) = (recording, app, pos.flags.0 & SWP_NOMOVE.0) {
                // The recording follows the inside of the frame and stays on its monitor.
                let b = (BORDER * scale(hwnd)).round() as i32;
                if let Some((x, y)) = crate::recording::move_area(&app, pos.x + b, pos.y + b) {
                    (pos.x, pos.y) = (x - b, y - b);
                }
                pos.flags |= SWP_NOSIZE;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ENTERSIZEMOVE => {
            MOVING.store(true, Ordering::SeqCst);
            *LAST.lock().unwrap() = rect_of(hwnd);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_EXITSIZEMOVE => {
            MOVING.store(false, Ordering::SeqCst);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_WINDOWPOSCHANGED => {
            let pos = &*(lparam.0 as *const WINDOWPOS);
            if pos.flags.0 & SWP_NOSIZE.0 == 0 {
                paint(hwnd, pos.cx, pos.cy);
            }
            if MOVING.load(Ordering::SeqCst) {
                drag_companion(hwnd);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            repaint(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Moves the companion by as much as a dragged frame moved, keeping their gap.
fn drag_companion(hwnd: HWND) {
    let Some(now) = rect_of(hwnd) else { return };
    let Some(last) = LAST.lock().unwrap().replace(now) else { return };
    let companion = HWND(COMPANION.load(Ordering::SeqCst) as *mut _);
    let resized = now.right - now.left != last.right - last.left || now.bottom - now.top != last.bottom - last.top;
    if companion.is_invalid() || resized {
        return;
    }
    let (dx, dy) = (now.left - last.left, now.top - last.top);
    let Some(at) = rect_of(companion).filter(|_| (dx, dy) != (0, 0)) else { return };
    unsafe {
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        let _ = SetWindowPos(companion, None, at.left + dx, at.top + dy, 0, 0, flags);
    }
}

/// Sets the window that follows the frame while it is dragged; 0 for none.
pub fn set_companion(hwnd: isize) {
    COMPANION.store(hwnd, Ordering::SeqCst);
}

/// The user is dragging the frame.
pub fn moving() -> bool {
    MOVING.load(Ordering::SeqCst)
}

fn create() -> Option<HWND> {
    if let Some(hwnd) = hwnd() {
        return Some(hwnd);
    }
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(style, CLASS_NAME, w!("Capcove"), WS_POPUP, 0, 0, 1, 1, None, None, instance, None).ok()?;
        let id = hwnd.0 as usize as u32;
        crate::win_util::make_overlay_ghost(id);
        // Chrome around the recording; never part of it.
        crate::win_util::set_capture_hidden(id, true);
        *FRAME.lock().unwrap() = Some(Frame { hwnd: hwnd.0 as isize, area: false, recording: false });
        Some(hwnd)
    }
}

/// Updates the frame's state, then its mouse handling and look.
fn update(hwnd: HWND, change: impl FnOnce(&mut Frame)) {
    let interactive = {
        let mut frame = FRAME.lock().unwrap();
        let Some(frame) = frame.as_mut() else { return };
        change(frame);
        frame.interactive()
    };
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let transparent = WS_EX_TRANSPARENT.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, if interactive { ex & !transparent } else { ex | transparent });
    }
    repaint(hwnd);
}

fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Shows the frame as a movable capture area. `rect` is physical px; `None`
/// keeps the last place, or centres a 640x360 area on the primary monitor.
pub fn show_area(app: &AppHandle, rect: Option<(i32, i32, u32, u32)>) {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    *APP.lock().unwrap() = Some(app.clone());
    let monitor = app.primary_monitor().ok().flatten();
    let _ = app.run_on_main_thread(move || {
        let fresh = hwnd().is_none();
        let Some(hwnd) = create() else { return };
        let rect = rect.or_else(|| {
            if !fresh {
                let r = rect_of(hwnd)?;
                if r.right - r.left > 1 {
                    return Some((r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32));
                }
            }
            let m = monitor.as_ref()?;
            let s = m.scale_factor() as f32;
            let (w, h) = ((640. * s) as u32, (360. * s) as u32);
            let (mx, my) = (m.position().x, m.position().y);
            let (mw, mh) = (m.size().width, m.size().height);
            Some((mx + (mw as i32 - w as i32) / 2, my + (mh as i32 - h as i32) / 2, w, h))
        });
        if let Some((x, y, w, h)) = rect {
            place(hwnd, x, y, w as i32, h as i32);
        }
        update(hwnd, |frame| frame.area = true);
    });
}

/// Shows the frame over `target` and keeps it there until the mode changes.
pub fn track_window(app: &AppHandle, target: u32) {
    let epoch = EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = app.run_on_main_thread(move || {
        let Some(hwnd) = create() else { return };
        update(hwnd, |frame| frame.area = false);
    });
    crate::host::async_runtime::spawn(async move {
        let mut misses = 0;
        while EPOCH.load(Ordering::SeqCst) == epoch {
            match crate::capture::window_frame_rect(target) {
                Some((x, y, w, h)) => {
                    misses = 0;
                    if let Some(hwnd) = hwnd() {
                        place(hwnd, x, y, w as i32, h as i32);
                    }
                }
                // Right after a restore the rect can be briefly missing.
                None => {
                    misses += 1;
                    if misses > 10 {
                        return;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
    });
}

/// Moves the frame's top left corner to `x`, `y` (physical px), keeping its size.
pub fn move_to(app: &AppHandle, x: i32, y: i32) {
    let _ = app.run_on_main_thread(move || {
        if let Some(hwnd) = hwnd() {
            unsafe {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    });
}

pub fn hide(app: &AppHandle) {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let _ = app.run_on_main_thread(|| {
        if let Some(hwnd) = hwnd() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    });
}

/// Lets screen captures see the frame, for screenshots of the app itself.
pub fn reveal() {
    if let Some(hwnd) = hwnd() {
        crate::win_util::set_capture_hidden(hwnd.0 as usize as u32, false);
    }
}

pub fn close(app: &AppHandle) {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let _ = app.run_on_main_thread(|| {
        // Destroying sends messages that read the frame, so the lock is let go first.
        let frame = FRAME.lock().unwrap().take();
        if let Some(frame) = frame {
            unsafe {
                let _ = DestroyWindow(HWND(frame.hwnd as *mut _));
            }
        }
    });
}

/// Red while recording, and then only moves.
pub fn set_recording(app: &AppHandle, recording: bool) {
    let _ = app.run_on_main_thread(move || {
        if let Some(hwnd) = hwnd() {
            update(hwnd, |frame| frame.recording = recording);
        }
    });
}
