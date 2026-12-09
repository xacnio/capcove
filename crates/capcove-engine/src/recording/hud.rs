//! On-screen status badges for recording, replay buffer, and an active
//! microphone track. Purely informational and click-through.
//! Drawn by `crate::hud_native`.

use std::sync::{Arc, Mutex};
use crate::host::{AppHandle, Manager, Monitor};

use crate::config::{AudioSource, ConfigStore};
use super::replay_buffer::ReplayBufferManager;
use super::{RecordTarget, RecordingManager, RecordingSession};
use crate::config::ReplayBufferTarget;

/// Each badge is a fixed-size circle; the window is sized to fit however
/// many badges are visible, laid out side by side with `GAP` — see
/// `compute_size`.
const BADGE: f64 = 28.0;
const GAP: f64 = 6.0;

/// Which capture pipelines (recording, replay buffer) are actually running
/// right now — not gated by the user's per-badge on/off settings, unlike
/// `Badges` below.
#[derive(Default, Clone, Copy)]
struct RawState {
    recording: bool,
    buffer: bool,
}

static RAW: Mutex<RawState> = Mutex::new(RawState { recording: false, buffer: false });

/// The actually-visible state sent to the frontend: `RawState` filtered
/// through the user's enabled/disabled settings, plus each badge's icon.
/// Cached so `get_hud_badges` answers with the window's last-shown state.
#[derive(Default, Clone, serde::Serialize)]
pub struct Badges {
    pub(crate) recording: bool,
    pub(crate) buffer: bool,
    pub(crate) mic: bool,
    pub(crate) recording_icon: String,
    pub(crate) buffer_icon: String,
    pub(crate) mic_icon: String,
}

impl Badges {
    fn count(&self) -> usize {
        [self.recording, self.buffer, self.mic].iter().filter(|v| **v).count()
    }
}

static VISIBLE: Mutex<Option<Badges>> = Mutex::new(None);

/// Returns the current badge state — called by the HUD frontend on load to
/// paint its initial state directly, sidestepping the race where an emitted
/// event fires before the page's listener is registered.
pub fn get_hud_badges() -> Badges {
    VISIBLE.lock().unwrap().clone().unwrap_or_default()
}

/// Whether a microphone track is part of the recording/buffer audio
/// configuration — checks configured sources, not that the device is open.
fn mic_configured(app: &AppHandle) -> bool {
    let audio = app.state::<Arc<ConfigStore>>().get().video.audio;
    !audio.mic_muted && audio.sources.iter().any(|s| matches!(s, AudioSource::Microphone { .. }))
}

/// Picks the monitor to anchor the HUD to: prefers the active recording's
/// target (if any), then the active replay buffer's, then the primary
/// monitor as a last resort.
fn anchor_monitor(app: &AppHandle) -> Option<Monitor> {
    if let Some(session) = app.state::<Arc<RecordingManager>>().current_session() {
        if let Some(m) = target_monitor(app, &session.target) {
            return Some(m);
        }
    }
    if let Some(target) = app.state::<Arc<ReplayBufferManager>>().current_target() {
        let point = match target {
            ReplayBufferTarget::SpecificWindow { hwnd, .. } => crate::capture::window_frame_rect(hwnd).map(|(x, y, _, _)| (x, y)),
            ReplayBufferTarget::PrimaryMonitor => None,
        };
        if let Some((x, y)) = point {
            if let Ok(Some(m)) = app.monitor_from_point(x as f64, y as f64) {
                return Some(m);
            }
        }
    }
    app.primary_monitor().ok().flatten()
}

/// Picks the monitor for a specific recording target: for `Window`/`Area`,
/// the monitor under the region's top-left corner; otherwise the primary
/// monitor. Must run on the main thread — monitor lookups are unreliable off it.
fn target_monitor(app: &AppHandle, target: &RecordTarget) -> Option<Monitor> {
    let point = match target {
        RecordTarget::Window { hwnd, .. } => crate::capture::window_frame_rect(*hwnd).map(|(x, y, _, _)| (x, y)),
        RecordTarget::Area { x, y, .. } => Some((*x, *y)),
        RecordTarget::Monitor => None,
    };
    point
        .and_then(|(x, y)| app.monitor_from_point(x as f64, y as f64).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
}

/// Total window size for `count` visible badges, laid out side by side.
fn compute_size(count: usize) -> (f64, f64) {
    let w = (count as f64) * BADGE + (count.saturating_sub(1).max(0) as f64) * GAP;
    (w.max(BADGE), BADGE)
}

/// Recomputes `Badges` from `RAW` + the current `hud_badges` settings and
/// applies it. Hides once nothing is visible; shows it on the way back up.
fn refresh(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let raw = *RAW.lock().unwrap();
        let cfg = app2.state::<Arc<ConfigStore>>().get().video;
        let hb = cfg.hud_badges;
        let mic = (raw.recording || raw.buffer) && hb.mic_enabled && mic_configured(&app2);
        let badges = Badges {
            recording: raw.recording && hb.recording_enabled,
            buffer: raw.buffer && hb.buffer_enabled,
            mic,
            recording_icon: hb.recording_icon,
            buffer_icon: hb.buffer_icon,
            mic_icon: hb.mic_icon,
        };
        *VISIBLE.lock().unwrap() = Some(badges.clone());
        let count = badges.count();

        if count == 0 {
            crate::hud_native::hide(&app2);
            return;
        }
        let corner = cfg.hud_corner;
        let Some(monitor) = anchor_monitor(&app2) else {
            log::warn!("recording HUD: no monitor found to anchor to");
            return;
        };
        let (w, h) = compute_size(count);
        crate::hud_native::render(&app2, &badges, &monitor, corner, w as i32, h as i32);
    });
}

/// Turns the recording badge on for the duration of `session`.
pub fn show(app: &AppHandle, _session: &RecordingSession) {
    RAW.lock().unwrap().recording = true;
    refresh(app);
}

/// Turns the recording badge off.
pub fn hide(app: &AppHandle) {
    RAW.lock().unwrap().recording = false;
    refresh(app);
}

/// Turns the replay-buffer badge on/off.
pub fn set_buffer(app: &AppHandle, running: bool) {
    RAW.lock().unwrap().buffer = running;
    refresh(app);
}

/// Re-applies `hud_corner`/`hud_badges` to an already-visible HUD, or
/// shows/hides it if enabled state changed — a no-op if nothing should be
/// visible.
pub fn reanchor(app: &AppHandle) {
    refresh(app);
}

/// Re-applies the capture-hidden preference to the HUD window if it's
/// currently on screen — see `wheel::apply_capture_hidden` for why.
pub fn apply_capture_hidden(app: &AppHandle, hidden: bool) {
    crate::hud_native::apply_capture_hidden(app, hidden);
}
