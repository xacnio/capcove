//! Games settings: catalog listing, per-game toggles, custom games, catalog and icon sync,
//! and lazy per-row icons.

use std::sync::Arc;

use serde::Serialize;
use crate::host::{AppHandle, State};

use crate::games_db::{self, GameRow, GamesDb};

pub fn list_games(db: State<Arc<GamesDb>>) -> Vec<GameRow> {
    db.list_games()
}

/// Display name of the game currently detected in the foreground, if any.
pub fn get_current_game(db: State<Arc<GamesDb>>) -> Option<String> {
    db.current_game()
}

/// Rows group every exe of a game, so the toggle flips them all at once.
pub fn set_game_enabled(db: State<Arc<GamesDb>>, exes: Vec<String>, enabled: bool) {
    db.set_enabled(&exes, enabled);
}

#[derive(serde::Deserialize)]
pub struct SkuRef {
    pub distributor: String,
    pub id: String,
}

/// SKU counterpart of `set_game_enabled`: toggles store-SKU detection per id or all at once.
pub fn set_skus_enabled(db: State<Arc<GamesDb>>, skus: Vec<SkuRef>, enabled: bool) {
    let pairs: Vec<(String, String)> = skus.into_iter().map(|s| (s.distributor, s.id)).collect();
    db.set_skus_enabled(&pairs, enabled);
}

/// Per-store detection master switches.
pub fn get_store_detection(db: State<Arc<GamesDb>>) -> games_db::StoreDetection {
    db.store_detection()
}

pub fn set_store_detection(db: State<Arc<GamesDb>>, steam: bool, epic: bool, xbox: bool) {
    db.set_store_detection(games_db::StoreDetection { steam, epic, xbox });
}

/// Per-game capture overrides (all-default clears the entry).
pub fn set_game_overrides(db: State<Arc<GamesDb>>, name: String, overrides: crate::config::GameOverrides) {
    db.set_overrides(&name, overrides);
}

/// One game's overrides without loading the whole catalog through `list_games`.
pub fn get_game_overrides(db: State<Arc<GamesDb>>, name: String) -> crate::config::GameOverrides {
    db.overrides_for(&name).unwrap_or_default()
}

/// `icon` is an optional data URL from `inspect_exe_file`, cached under the display name so
/// `get_app_icon` finds it before the game is ever detected.
pub fn add_custom_game(
    db: State<Arc<GamesDb>>,
    icons: State<Arc<crate::icon_cache::IconCache>>,
    exe: String,
    name: String,
    icon: Option<String>,
) {
    let effective_name = db.add_custom(&exe, &name);
    let Some(data_url) = icon else { return };
    let Some(b64) = data_url.strip_prefix("data:image/png;base64,") else { return };
    use base64::Engine;
    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
        icons.store_png(&effective_name, &bytes);
    }
}

/// A picked `.exe` path's normalized stem (as `add_custom_game` stores it), suggested display
/// name and icon as a data URL.
#[derive(Serialize)]
pub struct InspectedExe {
    pub exe_stem: String,
    pub suggested_name: String,
    pub icon: Option<String>,
}

pub fn inspect_exe_file(path: String) -> InspectedExe {
    let exe_stem = games_db::exe_stem(&path);
    let suggested_name = std::path::Path::new(&path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| exe_stem.clone());
    let icon = crate::icon_cache::extract_png_from_exe_path(&path).map(|bytes| {
        use base64::Engine;
        format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
    });
    InspectedExe { exe_stem, suggested_name, icon }
}

pub fn remove_custom_game(db: State<Arc<GamesDb>>, exe: String) {
    db.remove_custom(&exe);
}

/// Deletes a whole custom game (every exe under its name); `remove_custom_game` drops a single exe.
pub fn remove_custom_game_group(db: State<Arc<GamesDb>>, name: String) {
    db.remove_custom_group(&name);
}

#[derive(Serialize)]
pub struct SyncResult {
    pub games: usize,
    pub icons_downloaded: usize,
}

/// Force-refreshes the catalog and mirrors missing icons locally. Progress goes out as `games-sync-progress`.
pub async fn sync_games(app: AppHandle) -> Result<SyncResult, String> {
    let (games, icons_downloaded) = games_db::sync(&app).await?;
    Ok(SyncResult { games, icons_downloaded })
}

/// Downloads and caches one game's icon on demand, returning base64 PNG bytes.
pub async fn fetch_game_icon(app: AppHandle, exe: String) -> Result<String, String> {
    games_db::fetch_icon(&app, exe).await
}

/// Wide cover art for a row backdrop, like `fetch_game_icon`; cached under `<name>__cover`.
pub async fn fetch_game_cover(app: AppHandle, exe: String) -> Result<String, String> {
    games_db::fetch_cover(&app, exe).await
}
