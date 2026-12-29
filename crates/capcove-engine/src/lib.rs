//! Recording, replay buffer, game detection and Drive sync, without any UI.

pub mod autostart;
pub mod capture;
pub mod commands;
pub mod config;
pub mod deletion_log;
pub mod drive;
pub mod folder_icon;
pub mod games_db;
pub mod host;
pub mod hud_native;
pub mod icon_cache;
pub mod integrity;
pub mod library;
pub mod logging;
pub mod meta;
pub mod recorder_frame;
pub mod recording;
pub mod shared_json;
pub mod shortcuts;
pub mod sound;
pub mod store_detect;
pub mod sync;
pub mod tag;
pub mod toast;
pub mod toast_native;
pub mod translate;
pub mod tray;
pub mod video_thumb;
pub mod win_util;

pub use host::AppHandle;
/// The built-in recording engine, for the app's own exports.
pub use telecine;

/// Config and cache folder name, shared with every earlier release.
pub const IDENTIFIER: &str = "dev.xacnio.capcove";

#[derive(Clone)]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub scale: f32,
}

/// Generic notices; always shown, in the corner toast.
pub(crate) fn notify(app: &AppHandle, title: &str, body: &str) {
    toast::show(app, "info", toast::ToastCategory::General, title, body);
}

/// Sets a file's modified time; failures are ignored.
pub(crate) fn set_mtime(path: &std::path::Path, time: std::time::SystemTime) {
    let _ = std::fs::File::options().write(true).open(path).and_then(|file| file.set_modified(time));
}

pub fn notify_error(app: &AppHandle, body: &str) {
    toast::show(app, "error", toast::ToastCategory::General, "Capcove — Error", body);
}

/// Loads every store and starts the background work: sync, game detection,
/// the replay buffer when enabled, crash recovery and encoder probing.
/// Call once, after `win_util::acquire_single_instance` succeeded.
pub fn start(paths: host::Paths) -> AppHandle {
    use host::Manager;
    use std::sync::Arc;

    let app = AppHandle::new(paths);
    win_util::disable_power_throttling(None);
    let config_dir = app.path().app_config_dir().expect("config dir");
    let store = Arc::new(config::ConfigStore::load(config_dir.clone()));
    app.manage(store.clone());
    // The Store shortcut cannot carry a "run as administrator" flag, so ask here.
    #[cfg(not(debug_assertions))]
    if win_util::is_packaged() && store.get().run_as_admin && !win_util::is_elevated() {
        win_util::restart_as_admin();
    }
    #[cfg(debug_assertions)]
    let drive = Arc::new(if app.paths().isolated {
        drive::DriveClient::new_isolated(config_dir.clone())
    } else {
        drive::DriveClient::new(config_dir.clone())
    });
    #[cfg(not(debug_assertions))]
    let drive = Arc::new(drive::DriveClient::new(config_dir.clone()));
    app.manage(drive.clone());
    app.manage(Arc::new(sync::SyncState::load(config_dir.clone())));
    app.manage(Arc::new(meta::MetaStore::load(config_dir.clone())));
    app.manage(Arc::new(tag::TagStore::load(config_dir.clone())));
    app.manage(Arc::new(deletion_log::DeletionLogStore::load(config_dir.clone())));
    app.manage(Arc::new(video_thumb::StorageSummaryState::default()));
    app.manage(Arc::new(video_thumb::VideoListCache::default()));
    app.manage(Arc::new(games_db::GamesDb::load(config_dir.clone())));
    app.manage(Arc::new(icon_cache::IconCache::new(&config_dir)));
    app.manage(library::LibraryCache::default());
    app.manage(Arc::new(recording::RecordingManager::default()));
    app.manage(Arc::new(recording::replay_buffer::ReplayBufferManager::default()));
    app.manage(recording::encoder::AutoEncoderCache::default());
    app.manage(recording::encoder::EncoderListCache::default());
    app.manage(Arc::new(recording::CrashRecoveryState::default()));
    app.manage(Arc::new(recording::replay_buffer::ReplayCrashRecoveryState::default()));
    app.manage(Arc::new(recording::replay_buffer::PendingClipState::default()));

    win_util::start_single_instance_listener(app.clone());
    {
        let drive = drive.clone();
        let settings = store.get();
        let id = settings.effective_google_client_id().to_string();
        let secret = settings.effective_google_client_secret().to_string();
        host::async_runtime::spawn(async move { drive.validate_on_startup(&id, &secret).await });
    }
    sync::start(&app);
    toast::preload(&app);
    // The built-in engine needs neither ffmpeg nor its encoder probes.
    let ffmpeg_engine = store.get().video.recording_engine == config::RecordingEngine::Ffmpeg;
    if ffmpeg_engine && integrity::ffmpeg_sidecar(&app).is_err() {
        notify_error(&app, "ffmpeg/ffprobe failed an integrity check — recording and export are disabled until you reinstall Capcove.");
    }
    host::async_runtime::spawn_blocking(|| win_util::capability_status(win_util::CapabilityKind::BorderlessCapture));
    if ffmpeg_engine {
        let app = app.clone();
        host::async_runtime::spawn(async move {
            // The probes start the GPU driver in several ffmpeg runs; wait
            // until the app's own window is up so they don't slow it down.
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            let _ = recording::encoder::cached_available_encoders(&app).await;
            let _ = recording::resolve_encoder(&app, &config::EncoderChoice::Auto).await;
        });
    }
    recording::check_crash_recovery(&app);
    // Must run before the buffer starts: starting wipes the segment folder.
    recording::replay_buffer::stage_replay_buffer_crash_recovery(&app);
    if store.get().video.replay_buffer.enabled {
        let app = app.clone();
        host::async_runtime::spawn(async move {
            if let Err(e) = recording::replay_buffer::start_replay_buffer(&app).await {
                log::warn!("failed to auto-start replay buffer: {e}");
            }
        });
    }
    autostart::apply(&app);
    games_db::spawn_refresh(&app);
    recording::game_detect::spawn_detection_loop(&app);
    recording::audio_capture::spawn_session_watcher();
    app
}

/// Finishes an active recording so its file is complete; call before exit.
/// Encoders still running afterwards end with the process.
pub fn shutdown(app: &AppHandle) {
    use host::Manager;
    use std::sync::Arc;
    if app.state::<Arc<recording::RecordingManager>>().is_recording() {
        if let Err(e) = recording::stop_recording(app) {
            log::warn!("stopping the recording on exit failed: {e}");
        }
    }
}
