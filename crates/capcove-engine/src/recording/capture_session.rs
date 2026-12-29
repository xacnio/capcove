//! Windows Graphics Capture frame source for a single window or monitor,
//! with optional per-frame cropping for area recording. Frames arrive on a
//! dedicated thread that must never block, so `FrameMailbox` is single-slot
//! and always overwrites unconsumed frames.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

pub struct FrameMsg {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    /// NV12 already at the mailbox's target size; otherwise BGRA.
    pub nv12: bool,
}

pub enum PopResult {
    Frame(FrameMsg),
    TimedOut,
    Closed,
}

pub struct FrameMailbox {
    slot: Mutex<Option<FrameMsg>>,
    cond: Condvar,
    closed: AtomicBool,
    target: Mutex<Option<(u32, u32)>>,
}

impl FrameMailbox {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { slot: Mutex::new(None), cond: Condvar::new(), closed: AtomicBool::new(false), target: Mutex::new(None) })
    }

    /// The encoder's frame size, once known. From then on the capture
    /// thread delivers NV12 frames of exactly this size when it can.
    pub fn set_target(&self, size: (u32, u32)) {
        *self.target.lock().unwrap() = Some(size);
    }

    fn target(&self) -> Option<(u32, u32)> {
        *self.target.lock().unwrap()
    }

    fn push(&self, msg: FrameMsg) {
        let mut slot = self.slot.lock().unwrap();
        *slot = Some(msg);
        self.cond.notify_one();
    }

    /// Like `pop`, but gives up after `timeout`, so writer loops notice a quiet source (e.g. minimized)
    /// and write placeholder frames to keep video and audio in sync.
    pub fn pop_timeout(&self, timeout: Duration) -> PopResult {
        let deadline = std::time::Instant::now() + timeout;
        let mut slot = self.slot.lock().unwrap();
        loop {
            if let Some(msg) = slot.take() {
                return PopResult::Frame(msg);
            }
            if self.closed.load(Ordering::Acquire) {
                return PopResult::Closed;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return PopResult::TimedOut;
            }
            let (guard, _) = self.cond.wait_timeout(slot, deadline - now).unwrap();
            slot = guard;
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.cond.notify_all();
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// `(x, y, w, h)` in the captured surface's own pixel coordinates.
pub type CropRect = (u32, u32, u32, u32);

pub struct FrameSourceFlags {
    pub mailbox: Arc<FrameMailbox>,
    pub crop: Option<CropRect>,
    /// Where the crop starts now, once moved; see [`area_origin`].
    pub moved: Option<Arc<AtomicU64>>,
}

/// Packs a moved crop's origin; `u64::MAX` means not moved.
pub fn area_origin(x: u32, y: u32) -> u64 {
    (x as u64) << 32 | y as u64
}

pub struct FrameSource {
    mailbox: Arc<FrameMailbox>,
    crop: Option<CropRect>,
    moved: Option<Arc<AtomicU64>>,
    gpu: Option<super::nv12::GpuConverter>,
    gpu_failed: bool,
}

impl GraphicsCaptureApiHandler for FrameSource {
    type Flags = FrameSourceFlags;
    type Error = BoxError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        // Runs on the capture thread, which also delivers every frame.
        crate::win_util::raise_current_thread_priority();
        Ok(Self { mailbox: ctx.flags.mailbox, crop: ctx.flags.crop, moved: ctx.flags.moved, gpu: None, gpu_failed: false })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let full_w = frame.width();
        let full_h = frame.height();
        // `Window::title_bar_height()` double-applies DPI scaling for a per-monitor-aware caller and can
        // wrap to a huge `u32`, so skip a title bar crop of half the frame or more.
        let crop = self.crop.filter(|&(_, cy, cw, _)| cw != u32::MAX || cy < full_h / 2);
        let moved = self.moved.as_ref().map(|m| m.load(Ordering::Relaxed)).filter(|&v| v != u64::MAX);
        let crop = match (crop, moved) {
            (Some((_, _, cw, ch)), Some(at)) => Some(((at >> 32) as u32, at as u32, cw, ch)),
            (crop, _) => crop,
        };

        if let Some(target) = self.mailbox.target().filter(|_| !self.gpu_failed) {
            let (cx, cy, cw, ch) = crop.unwrap_or((0, 0, full_w, full_h));
            let cx = cx.min(full_w.saturating_sub(1));
            let cy = cy.min(full_h.saturating_sub(1));
            let region = (cx, cy, cw.min(full_w - cx).max(1), ch.min(full_h - cy).max(1));
            match self.convert_on_gpu(frame, region, target) {
                Ok(pixels) => {
                    self.mailbox.push(FrameMsg { width: target.0, height: target.1, pixels, nv12: true });
                    return Ok(());
                }
                Err(e) => {
                    log::warn!("GPU frame conversion unavailable, converting on the CPU: {e}");
                    self.gpu_failed = true;
                    self.gpu = None;
                }
            }
        }

        let mut buffer = frame.buffer()?;
        let data = buffer.as_nopadding_buffer()?;

        if let Some((cx, cy, cw, ch)) = crop {
            let cx = cx.min(full_w.saturating_sub(1));
            let cy = cy.min(full_h.saturating_sub(1));
            let cw = cw.min(full_w.saturating_sub(cx)).max(1);
            let ch = ch.min(full_h.saturating_sub(cy)).max(1);
            let stride = (full_w * 4) as usize;
            let mut out = Vec::with_capacity((cw * ch * 4) as usize);
            for row in 0..ch {
                let src_y = (cy + row) as usize;
                let start = src_y * stride + (cx * 4) as usize;
                let end = start + (cw * 4) as usize;
                out.extend_from_slice(&data[start..end]);
            }
            self.mailbox.push(FrameMsg { width: cw, height: ch, pixels: out, nv12: false });
        } else {
            self.mailbox.push(FrameMsg { width: full_w, height: full_h, pixels: data.to_vec(), nv12: false });
        }
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.mailbox.close();
        Ok(())
    }
}

impl FrameSource {
    fn convert_on_gpu(&mut self, frame: &Frame, region: CropRect, target: (u32, u32)) -> windows::core::Result<Vec<u8>> {
        use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
        use windows::core::Interface as _;
        use windows_core_capture::Interface as _;
        // The capture crate uses a newer windows-rs; hand the COM pointer over.
        let raw = unsafe { frame.as_raw_texture() }.as_raw();
        let texture = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
        let device: ID3D11Device = unsafe { texture.GetDevice()? };
        let source = (region.2, region.3);
        if !self.gpu.as_ref().is_some_and(|gpu| gpu.fits(&device, source, target)) {
            self.gpu = Some(super::nv12::GpuConverter::new(&device, source, target)?);
        }
        self.gpu.as_mut().expect("just made").convert(texture, region)
    }
}

pub type CaptureHandle = windows_capture::capture::CaptureControl<FrameSource, BoxError>;

/// `WithoutBorder` only when granted, otherwise it fails the session on a packaged build.
/// `Default` always starts (see `borderless_capture_granted`).
fn border_settings() -> DrawBorderSettings {
    if crate::win_util::borderless_capture_granted() {
        DrawBorderSettings::WithoutBorder
    } else {
        DrawBorderSettings::Default
    }
}

/// Starts capturing `hwnd` on a dedicated thread. `fps` caps the frame rate; it is a ceiling,
/// since frames never arrive faster than the window redraws.
pub fn start_window_capture(
    hwnd: u32,
    fps: u32,
    capture_cursor: bool,
    exclude_overlay_windows: bool,
    crop_titlebar: bool,
    mailbox: Arc<FrameMailbox>,
) -> Result<CaptureHandle, String> {
    let window = Window::from_raw_hwnd(hwnd as usize as *mut std::ffi::c_void);
    let cursor = if capture_cursor { CursorCaptureSettings::WithCursor } else { CursorCaptureSettings::WithoutCursor };
    // "Secondary" windows are ones layered on the captured window; some
    // overlays render this way, so excluding them keeps them out of frame.
    let secondary = if exclude_overlay_windows { SecondaryWindowSettings::Exclude } else { SecondaryWindowSettings::Default };
    // Crop off the OS title bar so window recordings show just the app
    // content; computed once since it only changes with DPI, not a resize.
    let title_bar_h = if crop_titlebar { window.title_bar_height().unwrap_or(0) } else { 0 };
    let crop = (title_bar_h > 0).then_some((0, title_bar_h, u32::MAX, u32::MAX));
    let settings = Settings::new(
        window,
        cursor,
        border_settings(),
        secondary,
        MinimumUpdateIntervalSettings::Custom(Duration::from_millis(1000 / fps.max(1) as u64)),
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        FrameSourceFlags { mailbox, crop, moved: None },
    );
    FrameSource::start_free_threaded(settings).map_err(|e| e.to_string())
}

/// Starts capturing a monitor. `index` is 1-based; `None` captures the
/// primary monitor directly. `crop`, if set, is applied per-frame for area
/// recording, starting where `moved` says once it is set.
pub fn start_monitor_capture(
    index: Option<usize>,
    fps: u32,
    capture_cursor: bool,
    crop: Option<CropRect>,
    moved: Option<Arc<AtomicU64>>,
    mailbox: Arc<FrameMailbox>,
) -> Result<CaptureHandle, String> {
    let monitor = match index {
        Some(i) => Monitor::from_index(i).map_err(|e| e.to_string())?,
        None => Monitor::primary().map_err(|e| e.to_string())?,
    };
    let cursor = if capture_cursor { CursorCaptureSettings::WithCursor } else { CursorCaptureSettings::WithoutCursor };
    let settings = Settings::new(
        monitor,
        cursor,
        border_settings(),
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Custom(Duration::from_millis(1000 / fps.max(1) as u64)),
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        FrameSourceFlags { mailbox, crop, moved },
    );
    FrameSource::start_free_threaded(settings).map_err(|e| e.to_string())
}

/// 1-based monitor index and physical-pixel origin of the display containing `(x, y)`. Matches by
/// `HMONITOR` because enumeration order may differ from `capture::list_monitors()`.
pub fn monitor_index_and_origin_at(x: i32, y: i32) -> Result<(usize, i32, i32), String> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};

    let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
    for (i, mon) in monitors.iter().enumerate() {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let hmon = HMONITOR(mon.as_raw_hmonitor());
        if !unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
            continue;
        }
        let r = info.rcMonitor;
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            return Ok((i + 1, r.left, r.top)); // from_index is 1-based
        }
    }
    Err("no monitor contains that point".into())
}


