//! Game detection: acts on `replay_buffer.game_detect_mode` when the foreground window is a game.
//! Games are matched by exe name, not fullscreen state. Only the game window closing stops it, not alt-tab.

use std::sync::Arc;
use std::time::Duration;

use crate::host::{AppHandle, Manager};

use crate::config::{ConfigStore, GameDetectMode, ReplayBufferTarget};
use crate::games_db::GamesDb;
use super::replay_buffer::{self, ReplayBufferManager};
use super::RecordingManager;

/// Processes that can legitimately run fullscreen but are never a game.
const EXCLUDED_EXES: &[&str] = &[
    // Safety net when the UWP-app-behind-the-host resolution fails.
    "applicationframehost",
    "capcove", "explorer", "searchhost", "lockapp", "dwm",
    "chrome", "msedge", "firefox", "opera", "opera_gx", "brave", "vivaldi",
    "vlc", "mpc-hc64", "mpc-hc", "wmplayer",
    // Screenshot / region-selection tools run fullscreen overlays that would
    // otherwise look like a borderless game to the heuristic below.
    "snippingtool", "screenclippinghost", "screensketch",
    "sharex", "greenshot", "lightshot", "picpick", "flameshot", "magnify",
];

/// What the loop auto-started, so it knows what to stop when the game exits.
/// The pid is kept because an hwnd alone can be reused (see `is_window_alive`).
#[derive(Clone, Copy, PartialEq)]
enum Started {
    Buffer(u32, u32),
    Recording(u32, u32),
}

impl Started {
    fn hwnd(self) -> u32 {
        match self {
            Started::Buffer(h, _) | Started::Recording(h, _) => h,
        }
    }

    fn pid(self) -> u32 {
        match self {
            Started::Buffer(_, p) | Started::Recording(_, p) => p,
        }
    }
}

/// True if `hwnd_u32` still exists and is owned by `pid`. Windows can reuse a destroyed
/// window's hwnd at once, so `IsWindow` alone would keep a closed game alive.
fn is_window_alive(hwnd_u32: u32, pid: u32) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};
    unsafe {
        let hwnd = HWND(hwnd_u32 as usize as *mut _);
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        let mut owner_pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut owner_pid));
        owner_pid == pid
    }
}

/// `GetWindowRect` fallback: exclusive-fullscreen games can make the DWM frame query fail,
/// and a fullscreen window has no shadow margin to strip.
fn raw_window_rect(hwnd_u32: u32) -> Option<(i32, i32, u32, u32)> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(HWND(hwnd_u32 as usize as *mut _), &mut r).ok()?;
        Some((r.left, r.top, (r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32))
    }
}

/// Launcher splashes and updater windows match the game's exe but are tiny, and the encoder
/// rejects frames that small, failing the capture. Require a plausible game size.
fn is_reasonable_game_window(hwnd_u32: u32) -> bool {
    match crate::capture::window_frame_rect(hwnd_u32).or_else(|| raw_window_rect(hwnd_u32)) {
        Some((_, _, w, h)) => w >= 320 && h >= 240,
        None => false,
    }
}

/// A detected game candidate in the foreground.
struct Detected {
    hwnd: u32,
    pid: u32,
    title: String,
    /// Display name (catalog title when known, exe stem otherwise).
    name: String,
    /// Exe stem, the persistent key for per-game prefs.
    exe: String,
    icon_url: Option<String>,
    cover_url: Option<String>,
}

/// One detection pass with no auto-start side effects, so the UI doesn't show stale state until the next poll.
pub fn refresh_current_now(app: &AppHandle) {
    if crate::capture::is_foreground_own_process() {
        return;
    }
    let games = app.state::<Arc<GamesDb>>();
    match detect_game(&games) {
        Some(d) => {
            games.set_current_game(Some(d.name.clone()));
            games.set_current_target(Some(crate::games_db::CurrentGameTarget {
                hwnd: d.hwnd,
                title: d.title,
                app: d.name,
            }));
        }
        None => {
            games.set_current_game(None);
            games.set_current_target(None);
        }
    }
}

/// The foreground window if it looks like a game; drives auto-recording.
fn detect_game(games: &GamesDb) -> Option<Detected> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let hwnd = unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        hwnd.0 as usize as u32
    };
    detect_game_hwnd(hwnd, games, true)
}

/// The first background window that looks like a game, for activity tracking only.
/// Skips the size check so a minimized fullscreen game still counts.
fn detect_background_game(games: &GamesDb) -> Option<Detected> {
    crate::capture::list_windows()
        .into_iter()
        .find_map(|w| detect_game_hwnd(w.id, games, false))
}

/// Whether `hwnd` looks like a game: catalog exe match, else a store SKU read from its install.
/// Disabled games never match. `require_capturable` adds the minimum-size check.
fn detect_game_hwnd(hwnd: u32, games: &GamesDb, require_capturable: bool) -> Option<Detected> {
    let (title, _) = crate::capture::window_info(hwnd);
    // Use the real app behind an ApplicationFrameHost UWP window, not the host exe.
    let app_pid = crate::capture::app_pid_for_hwnd(hwnd)?;
    let exe = crate::capture::exe_for_pid(app_pid)?;
    if EXCLUDED_EXES.iter().any(|e| exe.eq_ignore_ascii_case(e)) {
        return None;
    }
    if require_capturable && !is_reasonable_game_window(hwnd) {
        return None;
    }

    let exe_path = crate::capture::exe_path_for_pid(app_pid);
    // The visible window is the host's, so hwnd liveness keys off its owner pid.
    let pid = crate::capture::pid_for_hwnd(hwnd)?;
    // Catalog miss: match an on-disk store id via `lookup_by_sku`. A disabled exe doesn't block this path.
    let entry = games.lookup(&exe, exe_path.as_deref()).or_else(|| {
        let path = exe_path.as_deref()?;
        let mut candidates: Vec<(String, String)> = crate::store_detect::sku_for_exe_path(path)
            .into_iter()
            .filter(|(dist, _)| games.store_detection_enabled(dist))
            .collect();
        if candidates.is_empty() && games.store_detection_enabled("xbox") {
            if let Some(store_id) = crate::store_detect::xbox_store_id(path) {
                candidates.push(("xbox".to_string(), store_id));
            }
        }
        candidates.into_iter().find_map(|(dist, id)| games.lookup_by_sku(&dist, &id))
    });
    entry.map(|entry| Detected {
        hwnd,
        pid,
        title: title.unwrap_or_else(|| entry.name.clone()),
        name: entry.name,
        exe,
        icon_url: entry.icon_url,
        cover_url: entry.cover_url,
    })
}

/// Best-effort download of catalog art missing from the embedded packs. Custom games never get here.
fn spawn_icon_fetch(app: &crate::host::AppHandle, game_name: String, icon_url: Option<String>, cover_url: Option<String>) {
    let app = app.clone();
    crate::host::async_runtime::spawn(async move {
        let jobs = [
            (game_name.clone(), icon_url, crate::games_db::embedded_icon_data_url(&app, &game_name).is_some()),
            (format!("{game_name}__cover"), cover_url, crate::games_db::packed_cover_data_url(&app, &game_name).is_some()),
        ];
        for (key, url, already_packed) in jobs {
            if already_packed {
                continue;
            }
            let Some(url) = url else { continue };
            let Ok(resp) = reqwest::get(&url).await else { continue };
            if !resp.status().is_success() {
                continue;
            }
            if let Ok(bytes) = resp.bytes().await {
                app.state::<Arc<crate::icon_cache::IconCache>>().store_catalog_png(&key, &bytes);
            }
        }
    });
}

/// Sets up a live broadcast for a full-session recording when enabled for this game.
/// Shares the account and broadcast logic with `recording::try_start_live_broadcast`.
async fn maybe_create_live_broadcast(
    app: &AppHandle,
    games: &GamesDb,
    game_app: &str,
) -> Option<crate::drive::youtube::LiveBroadcast> {
    let settings = app.state::<Arc<ConfigStore>>().get();
    let overrides = games.overrides_for(game_app);
    // Per-game override beats the global toggle in both directions.
    let enabled = overrides
        .as_ref()
        .and_then(|o| o.youtube_live)
        .unwrap_or(settings.video.replay_buffer.full_session_youtube_live);
    if !enabled {
        return None;
    }
    crate::recording::try_start_live_broadcast(app, Some(game_app)).await
}

/// Spawned once at startup; runs for the app's lifetime.
pub fn spawn_detection_loop(app: &AppHandle) {
    let app = app.clone();
    crate::host::async_runtime::spawn(async move {
        // What this loop auto-started, if anything.
        let mut started: Option<Started> = None;
        // Window the user manually stopped during; not restarted until it closes.
        let mut suppressed: Option<(u32, u32)> = None;
        // Last logged fullscreen candidate, so only transitions are logged.
        let mut last_logged: Option<u32> = None;
        // The game considered running, tracked by window liveness so it survives alt-tab.
        let mut last_game: Option<(String, u32, u32)> = None;

        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;

            let rb_mgr = app.state::<Arc<ReplayBufferManager>>();
            let rec_mgr = app.state::<Arc<RecordingManager>>();

            if let Some(what) = started {
                let (hwnd, pid) = (what.hwnd(), what.pid());
                if !is_window_alive(hwnd, pid) {
                    started = None;
                    last_game = None;
                    last_logged = None;
                    app.state::<Arc<GamesDb>>().set_current_game(None);
                    app.state::<Arc<GamesDb>>().set_current_target(None);
                    match what {
                        Started::Buffer(..) => {
                            if rb_mgr.is_running() {
                                let confirm = app.state::<Arc<ConfigStore>>().get().video.replay_buffer.confirm_save_on_close;
                                if confirm {
                                    replay_buffer::stop_replay_buffer_for_pending_save(&app);
                                } else {
                                    let _ = replay_buffer::stop_replay_buffer(&app);
                                    crate::notify(&app, "Capcove", "Auto clipping stopped (game closed)");
                                }
                            }
                        }
                        Started::Recording(..) => {
                            if rec_mgr.is_recording() {
                                let _ = super::stop_recording(&app);
                            }
                        }
                    }
                    crate::tray::refresh_tray_menu(&app);
                } else {
                    // Still alive: a gap nothing explains is a manual stop, so back off for this window.
                    let manually_stopped = match what {
                        Started::Buffer(..) => !rb_mgr.is_running(),
                        Started::Recording(..) => !rec_mgr.is_recording(),
                    };
                    if manually_stopped {
                        log::info!("game detect: auto capture was stopped manually, suppressing until the game closes");
                        suppressed = Some((hwnd, pid));
                        started = None;
                    }
                }
                continue;
            }

            if let Some((hwnd, pid)) = suppressed {
                if !is_window_alive(hwnd, pid) {
                    suppressed = None;
                } else {
                    continue;
                }
            }

            let rb = app.state::<Arc<ConfigStore>>().get().video.replay_buffer.clone();

            let games = app.state::<Arc<GamesDb>>();
            let Some(found) = detect_game(&games) else {
                // A seen game stays "running" while its window lives (alt-tab).
                let alive_name = last_game.as_ref()
                    .filter(|(_, h, p)| is_window_alive(*h, *p))
                    .map(|(n, _, _)| n.clone());
                if let Some(name) = alive_name {
                    games.set_current_game(Some(name));
                } else if let Some(bg) = detect_background_game(&games) {
                    // A background game that never took focus: activity only.
                    if last_game.as_ref().map(|(n, _, _)| n.as_str()) != Some(bg.name.as_str()) {
                        log::info!("game detect: '{}' running in the background", bg.name);
                        games.touch_played(&bg.exe, &bg.name);
                        spawn_icon_fetch(&app, bg.name.clone(), bg.icon_url.clone(), bg.cover_url.clone());
                    }
                    games.set_current_game(Some(bg.name.clone()));
                    games.set_current_target(Some(crate::games_db::CurrentGameTarget {
                        hwnd: bg.hwnd,
                        title: bg.title.clone(),
                        app: bg.name.clone(),
                    }));
                    last_game = Some((bg.name, bg.hwnd, bg.pid));
                } else if !crate::capture::is_foreground_own_process() {
                    // A real switch away (not an app overlay) drops the badge.
                    last_game = None;
                    last_logged = None;
                    games.set_current_game(None);
                    games.set_current_target(None);
                }
                continue;
            };
            let Detected { hwnd, pid, title, name: game_app, exe, icon_url, cover_url } = found;
            // Keep the "Playing now" badge fresh regardless of auto-start.
            games.set_current_game(Some(game_app.clone()));
            games.set_current_target(Some(crate::games_db::CurrentGameTarget {
                hwnd,
                title: title.clone(),
                app: game_app.clone(),
            }));
            // Update "Played" and art on change only, independent of recording.
            if last_game.as_ref().map(|(n, _, _)| n.as_str()) != Some(game_app.as_str()) {
                games.touch_played(&exe, &game_app);
                spawn_icon_fetch(&app, game_app.clone(), icon_url.clone(), cover_url.clone());
            }
            last_game = Some((game_app.clone(), hwnd, pid));
            // A per-game override beats the global mode, so a game set to Clips still works under global Off.
            let mode = games
                .overrides_for(&game_app)
                .and_then(|o| o.game_detect_mode)
                .unwrap_or(rb.game_detect_mode);
            if mode == GameDetectMode::Off {
                last_logged = None;
                continue;
            }
            if last_logged != Some(hwnd) {
                log::info!("game detect: game candidate '{game_app}' (hwnd {hwnd}, mode {mode:?})");
                last_logged = Some(hwnd);
            }

            match mode {
                GameDetectMode::Clips => {
                    if rb_mgr.is_running() {
                        continue; // buffer already running (e.g. always-on)
                    }
                    let target = ReplayBufferTarget::SpecificWindow { hwnd, title, app: game_app.clone() };
                    match replay_buffer::start_replay_buffer_with_target(&app, Some(target)).await {
                        Ok(()) => {
                            started = Some(Started::Buffer(hwnd, pid));
                            crate::notify(&app, "Capcove", &format!("Auto clipping started: {game_app}"));
                            crate::tray::refresh_tray_menu(&app);
                        }
                        Err(e) => {
                            log::warn!("game detect: failed to start replay buffer for {game_app}: {e}");
                            // Otherwise an uncapturable window is retried every tick while it stays foreground.
                            suppressed = Some((hwnd, pid));
                        }
                    }
                }
                GameDetectMode::FullSession => {
                    if rec_mgr.is_recording() {
                        continue; // one full recording at a time
                    }
                    let live = maybe_create_live_broadcast(&app, &games, &game_app).await;
                    match super::start_window_recording_live(&app, hwnd, title, game_app.clone(), live, None, true, false).await {
                        Ok(_) => {
                            started = Some(Started::Recording(hwnd, pid));
                            crate::tray::refresh_tray_menu(&app);
                        }
                        Err(e) => {
                            log::warn!("game detect: failed to start session recording for {game_app}: {e}");
                            crate::notify_error(&app, &format!("Couldn't start recording {game_app}: {e}"));
                            // Otherwise a failing window is retried every tick, leaking a broadcast and audio threads each time.
                            suppressed = Some((hwnd, pid));
                        }
                    }
                }
                GameDetectMode::Off => {}
            }
        }
    });
}
