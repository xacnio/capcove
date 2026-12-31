use std::path::PathBuf;
use std::sync::Arc;

use crate::host::{AppHandle, Manager};

use crate::recording::audio_capture::{list_devices, AudioDeviceInfo, AudioFlow};
use crate::recording::encoder::{cached_available_encoders as list_encoders, EncoderInfo};
use crate::recording::replay_buffer::{self, PendingClipState, ReplayBufferManager, ReplayBufferStatus, ReplayCrashRecoveryState};
use crate::recording::{self, RecordingManager, RecordingSession};

pub async fn start_window_recording(
    app: AppHandle,
    hwnd: u32,
    title: String,
    app_name: String,
) -> Result<RecordingSession, String> {
    recording::start_window_recording(&app, hwnd, title, app_name).await
}

// Blocks on capture and writer thread joins, so it runs in `spawn_blocking`.
pub async fn stop_recording(app: AppHandle) -> Result<PathBuf, String> {
    crate::host::async_runtime::spawn_blocking(move || recording::stop_recording(&app))
        .await
        .map_err(|e| e.to_string())?
}

pub async fn cancel_recording(app: AppHandle) -> Result<(), String> {
    crate::host::async_runtime::spawn_blocking(move || recording::cancel_recording(&app))
        .await
        .map_err(|e| e.to_string())?
}

pub fn get_recording_status(app: AppHandle) -> Option<RecordingSession> {
    app.state::<Arc<RecordingManager>>().current_session()
}

/// Result of `recording::check_crash_recovery`, for a UI that missed the startup event.
/// `None` once fetched or if nothing needed recovering.
pub fn get_crash_recovery_result(app: AppHandle) -> Option<serde_json::Value> {
    app.state::<Arc<recording::CrashRecoveryState>>().take()
}

/// Result of `replay_buffer::stage_replay_buffer_crash_recovery`; same startup race.
pub fn get_replay_crash_recovery_result(app: AppHandle) -> Option<serde_json::Value> {
    app.state::<Arc<ReplayCrashRecoveryState>>().take()
}

// Blocks on an ffmpeg subprocess, so it runs in `spawn_blocking`.
pub async fn recover_replay_buffer_crash(app: AppHandle) -> Result<PathBuf, String> {
    replay_buffer::recover_replay_buffer_crash(&app).await
}

pub fn discard_replay_buffer_crash(app: AppHandle) -> Result<(), String> {
    replay_buffer::discard_replay_buffer_crash(&app)
}

/// Result of `replay_buffer::stop_replay_buffer_for_pending_save`; same startup race.
pub fn get_pending_clip_result(app: AppHandle) -> Option<serde_json::Value> {
    app.state::<Arc<PendingClipState>>().take()
}

// Blocks on an ffmpeg subprocess, so it runs in `spawn_blocking`.
pub async fn confirm_pending_clip(app: AppHandle) -> Result<PathBuf, String> {
    replay_buffer::confirm_pending_clip(&app).await
}

pub fn discard_pending_clip(app: AppHandle) -> Result<(), String> {
    replay_buffer::discard_pending_clip(&app)
}

/// Pauses/resumes the active recording; video and audio skip in lockstep so the output has no gap.
pub fn pause_recording(app: AppHandle, paused: bool) -> Result<(), String> {
    if app.state::<Arc<RecordingManager>>().set_paused(paused) {
        Ok(())
    } else {
        Err("No recording in progress".into())
    }
}

pub fn get_recording_paused(app: AppHandle) -> bool {
    app.state::<Arc<RecordingManager>>().is_paused()
}

/// Turns the local file on/off independently of the live stream. Returns the new state.
pub async fn toggle_local_recording(app: AppHandle) -> Result<bool, String> {
    recording::toggle_local_recording(&app).await
}

/// Turns the live feed on/off independently of the local file.
pub async fn toggle_live_streaming(app: AppHandle) -> Result<bool, String> {
    recording::toggle_live_streaming(&app).await
}

pub async fn list_available_encoders(app: AppHandle) -> Vec<EncoderInfo> {
    list_encoders(&app).await
}

/// What "Auto" resolves to on this machine (cached per run), shown next to the Auto option.
pub async fn resolve_auto_encoder(app: AppHandle) -> crate::config::EncoderChoice {
    recording::resolve_encoder(&app, &crate::config::EncoderChoice::Auto).await
}

#[derive(serde::Serialize)]
pub struct AudioDeviceLists {
    pub outputs: Vec<AudioDeviceInfo>,
    pub inputs: Vec<AudioDeviceInfo>,
}

pub async fn list_audio_devices() -> Result<AudioDeviceLists, String> {
    crate::host::async_runtime::spawn_blocking(|| {
        Ok(AudioDeviceLists {
            outputs: list_devices(AudioFlow::Render)?,
            inputs: list_devices(AudioFlow::Capture)?,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(serde::Serialize)]
pub struct AudioAppEntry {
    pub exe: String,
    /// The catalog title for a known game, the exe stem otherwise.
    pub name: String,
    /// `data:image/png;base64,...` icon extracted from the process's executable.
    pub icon: Option<String>,
}

/// Per-exe icon memo; extraction reads the icon resource from disk.
fn cached_exe_icon(exe_lower: &str, exe_path: Option<&str>) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    // Capped so a long session with many audio apps doesn't grow it forever; clearing only costs
    // a re-extraction.
    const MAX_ENTRIES: usize = 500;
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(exe_lower) {
        return hit.clone();
    }
    use base64::Engine;
    let icon = exe_path
        .and_then(crate::icon_cache::extract_png_from_exe_path)
        .map(|png| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)));
    let mut guard = cache.lock().unwrap();
    if guard.len() >= MAX_ENTRIES {
        guard.clear();
    }
    guard.insert(exe_lower.to_string(), icon.clone());
    icon
}

/// Best-effort lookup of the installed voice chat client (stable, then PTB/Canary); the newest
/// `app-*` folder is the installed version.
fn installed_discord() -> Option<(String, String)> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    for flavor in ["Discord", "DiscordPTB", "DiscordCanary"] {
        let root = std::path::Path::new(&local).join(flavor);
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        let mut apps: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("app-")))
            .collect();
        apps.sort();
        for app_dir in apps.iter().rev() {
            let exe = app_dir.join(format!("{flavor}.exe"));
            if exe.exists() {
                return Some((flavor.to_string(), exe.to_string_lossy().into_owned()));
            }
        }
    }
    None
}

/// Apps with an active audio session (per-app track candidates), plus the voice chat client
/// whenever it's installed, even if silent.
pub async fn list_audio_apps(app: AppHandle) -> Result<Vec<AudioAppEntry>, String> {
    let games = app.state::<Arc<crate::games_db::GamesDb>>().inner().clone();
    crate::host::async_runtime::spawn_blocking(move || {
        let apps = crate::recording::audio_capture::list_audio_apps()?;
        // Hide the detected game: the main capture already records it, so listing it invites double tracks.
        let current_game = games.current_game().map(|g| g.to_lowercase());
        let mut out: Vec<AudioAppEntry> = apps
            .into_iter()
            .filter_map(|a| {
                // Name lookup only; an unresolved stem just shows the exe name.
                let name = games.lookup(&a.exe, None).map(|e| e.name).unwrap_or_else(|| a.exe.clone());
                if current_game.as_deref() == Some(name.to_lowercase().as_str()) {
                    return None;
                }
                let path = crate::capture::exe_path_for_pid(a.pid);
                let icon = cached_exe_icon(&a.exe.to_ascii_lowercase(), path.as_deref());
                Some(AudioAppEntry { exe: a.exe, name, icon })
            })
            .collect();
        if !out.iter().any(|e| e.exe.to_ascii_lowercase().starts_with("discord")) {
            if let Some((flavor, exe_path)) = installed_discord() {
                let icon = cached_exe_icon(&flavor.to_ascii_lowercase(), Some(&exe_path));
                out.push(AudioAppEntry { exe: flavor, name: "Discord".into(), icon });
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn start_replay_buffer(app: AppHandle) -> Result<(), String> {
    replay_buffer::start_replay_buffer(&app).await
}

pub async fn stop_replay_buffer(app: AppHandle) -> Result<(), String> {
    crate::host::async_runtime::spawn_blocking(move || replay_buffer::stop_replay_buffer(&app))
        .await
        .map_err(|e| e.to_string())?
}

// Blocks on a thread join and the ffmpeg concat, so it runs in `spawn_blocking`.
pub async fn save_replay(app: AppHandle) -> Result<PathBuf, String> {
    crate::host::async_runtime::spawn_blocking(move || replay_buffer::save_replay(&app, None))
        .await
        .map_err(|e| e.to_string())?
}

pub fn get_replay_buffer_status(app: AppHandle) -> ReplayBufferStatus {
    app.state::<Arc<ReplayBufferManager>>().status()
}
