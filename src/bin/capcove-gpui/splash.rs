//! A plain GDI window shown where the gallery will open, so a launch gives
//! feedback before the GPU device and the first frame are ready.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, SelectObject, SetBkMode,
    SetTextColor, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_SINGLELINE, DT_TOP, FF_DONTCARE,
    FW_SEMIBOLD, OUT_DEFAULT_PRECIS, PAINTSTRUCT, CLEARTYPE_QUALITY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, DrawIconEx, GetClientRect, GetMessageW,
    GetSystemMetrics, LoadImageW, PostMessageW, PostQuitMessage, RegisterClassW, ShowWindow, TranslateMessage,
    DI_NORMAL, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL,
    WM_CLOSE, WM_DESTROY, WM_PAINT, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

static WINDOW: AtomicIsize = AtomicIsize::new(0);

const BACKGROUND: u32 = 0x0f0f0f;
const TEXT: u32 = 0x999999;
const ICON: i32 = 96;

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

fn colorref(hex: u32) -> COLORREF {
    COLORREF(((hex & 0xff) << 16) | (hex & 0xff00) | (hex >> 16))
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
        WS_EX_TOOLWINDOW,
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
    round_corners(hwnd);
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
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

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let brush = CreateSolidBrush(colorref(BACKGROUND));
    FillRect(hdc, &rect, brush);
    let _ = DeleteObject(brush);

    let scale = GetDpiForSystem() as f32 / 96.0;
    let icon = (ICON as f32 * scale) as i32;
    let (cx, cy) = ((rect.right - rect.left) / 2, (rect.bottom - rect.top) / 2);
    if let Ok(module) = GetModuleHandleW(None) {
        // Resource 1 is the app icon embedded by build.rs.
        if let Ok(handle) = LoadImageW(module, PCWSTR(std::ptr::without_provenance(1)), IMAGE_ICON, icon, icon, LR_DEFAULTCOLOR) {
            let _ = DrawIconEx(hdc, cx - icon / 2, cy - icon, HICON(handle.0), icon, icon, 0, None, DI_NORMAL);
            let _ = DestroyIcon(HICON(handle.0));
        }
    }

    let font = CreateFontW(
        -((20.0 * scale) as i32),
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
    let old = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, colorref(TEXT));
    let mut text: Vec<u16> = "Capcove".encode_utf16().collect();
    let mut text_rect = RECT { left: rect.left, top: cy + (16.0 * scale) as i32, right: rect.right, bottom: rect.bottom };
    DrawTextW(hdc, &mut text, &mut text_rect, DT_CENTER | DT_TOP | DT_SINGLELINE);
    SelectObject(hdc, old);
    let _ = DeleteObject(font);
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
