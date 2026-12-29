//! Known-game executable catalog from a public game-detection endpoint. Detection checks
//! the foreground exe against it first and falls back to the fullscreen heuristic.
//! Cached on disk, refreshed at most weekly.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use crate::host::{AppHandle, Manager};

const URL: &str = "https://discord.com/api/v9/applications/detectable";
const REFRESH_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);

/// Build-time snapshot so a fresh install has the full list offline. Superseded by the
/// disk cache once one is written.
pub const EMBEDDED_CATALOG: &[u8] = include_bytes!("../resources/games_catalog.json");

/// Format of `game_icons.pack`/`game_covers.pack`: `[u32 LE index length][index JSON
/// {name: [offset, len]}][blob bytes]`. Shipped as resource files; each lookup reads one entry.
struct ArtPack {
    path: PathBuf,
    blob_start: u64,
    index: HashMap<String, (u32, u32)>,
}

fn open_art_pack(app: &AppHandle, resource_rel_path: &str) -> Option<ArtPack> {
    use std::io::Read;
    if !crate::integrity::resource_trusted(app, resource_rel_path) {
        log::error!("{resource_rel_path} failed its integrity check — treating it as unavailable");
        return None;
    }
    let path = app.path().resolve(resource_rel_path, crate::host::path::BaseDirectory::Resource).ok()?;
    let mut f = std::fs::File::open(&path).ok()?;
    let mut hdr = [0u8; 4];
    f.read_exact(&mut hdr).ok()?;
    let ilen = u32::from_le_bytes(hdr) as usize;
    let mut ibuf = vec![0u8; ilen];
    f.read_exact(&mut ibuf).ok()?;
    let index = serde_json::from_slice(&ibuf).ok()?;
    Some(ArtPack { path, blob_start: (4 + ilen) as u64, index })
}

fn read_art_pack_entry(pack: &ArtPack, name: &str) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let (offset, len) = *pack.index.get(name)?;
    let mut f = std::fs::File::open(&pack.path).ok()?;
    f.seek(SeekFrom::Start(pack.blob_start + offset as u64)).ok()?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

static ICON_PACK: std::sync::OnceLock<Option<ArtPack>> = std::sync::OnceLock::new();

fn icon_pack(app: &AppHandle) -> Option<&'static ArtPack> {
    ICON_PACK
        .get_or_init(|| {
            let pack = open_art_pack(app, "resources/game_icons.pack");
            if pack.is_none() {
                log::info!("game icon pack not available (resources/game_icons.pack)");
            }
            pack
        })
        .as_ref()
}

/// The packed WebP icon for a game display name, if the pack has it.
pub fn embedded_icon(app: &AppHandle, name: &str) -> Option<Vec<u8>> {
    read_art_pack_entry(icon_pack(app)?, name)
}

/// Best available icon bytes for a game, decodable by `image::load_from_memory`.
/// Priority: embedded pack, synced cache, catalog cache.
pub fn best_icon_bytes(app: &AppHandle, icons: &crate::icon_cache::IconCache, name: &str) -> Option<Vec<u8>> {
    embedded_icon(app, name)
        .or_else(|| icons.get_bytes(name))
        .or_else(|| icons.get_catalog_bytes(name))
}

/// Same, as a ready-to-render data URL.
pub fn embedded_icon_data_url(app: &AppHandle, name: &str) -> Option<String> {
    use base64::Engine;
    let bytes = embedded_icon(app, name)?;
    Some(format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
}

static COVER_PACK: std::sync::OnceLock<Option<ArtPack>> = std::sync::OnceLock::new();

fn cover_pack(app: &AppHandle) -> Option<&'static ArtPack> {
    COVER_PACK
        .get_or_init(|| {
            let pack = open_art_pack(app, "resources/game_covers.pack");
            if pack.is_none() {
                log::info!("game cover pack not available (resources/game_covers.pack)");
            }
            pack
        })
        .as_ref()
}

/// Cover art for a game: packed, or fetched from the catalog.
pub fn cover_bytes(app: &AppHandle, name: &str) -> Option<Vec<u8>> {
    cover_pack(app)
        .and_then(|pack| read_art_pack_entry(pack, name))
        .or_else(|| app.state::<std::sync::Arc<crate::icon_cache::IconCache>>().get_catalog_bytes(&format!("{name}__cover")))
}

/// Packed square cover art for a game, as a data URL.
pub fn packed_cover_data_url(app: &AppHandle, name: &str) -> Option<String> {
    use base64::Engine;
    let bytes = read_art_pack_entry(cover_pack(app)?, name)?;
    Some(format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
}

/// One catalog hit: display name plus CDN URLs of the icon and wide cover, when present.
#[derive(Clone)]
pub struct GameEntry {
    pub name: String,
    pub icon_url: Option<String>,
    pub cover_url: Option<String>,
    /// When the game was added to the catalog, unix ms, decoded from the snowflake app id.
    pub created_ms: Option<i64>,
}

/// One executable under a stem. Entries are a bare file name or path-qualified, which
/// disambiguates generic binaries like "launcher.exe".
struct CatalogHit {
    /// Lowercased forward-slash suffix the process path must end with; `None` for bare names.
    path_suffix: Option<Box<str>>,
    game: u32,
}

/// A catalog game stored once; URLs are built on demand.
struct CatalogGame {
    name: Box<str>,
    id: Option<Box<str>>,
    icon_hash: Option<Box<str>>,
    cover_hash: Option<Box<str>>,
}

impl CatalogGame {
    fn icon_url(&self) -> Option<String> {
        Some(format!("https://cdn.discordapp.com/app-icons/{}/{}.png?size=64", self.id.as_deref()?, self.icon_hash.as_deref()?))
    }

    fn cover_url(&self) -> Option<String> {
        Some(format!("https://cdn.discordapp.com/app-icons/{}/{}.png?size=512", self.id.as_deref()?, self.cover_hash.as_deref()?))
    }

    fn has_icon(&self) -> bool {
        self.id.is_some() && self.icon_hash.is_some()
    }

    fn has_cover(&self) -> bool {
        self.id.is_some() && self.cover_hash.is_some()
    }

    fn entry(&self) -> GameEntry {
        GameEntry {
            name: self.name.to_string(),
            icon_url: self.icon_url(),
            cover_url: self.cover_url(),
            created_ms: self.id.as_deref().and_then(snowflake_ms),
        }
    }
}

#[derive(Default)]
struct Catalog {
    games: Vec<CatalogGame>,
    /// exe stem (lowercase, no path, no ".exe") -> every entry sharing it.
    by_exe: HashMap<Box<str>, Vec<CatalogHit>>,
    /// `sku_key` -> game.
    by_sku: HashMap<Box<str>, u32>,
}

impl Catalog {
    fn game(&self, index: u32) -> &CatalogGame {
        &self.games[index as usize]
    }

    fn exe_games(&self) -> impl Iterator<Item = &CatalogGame> {
        self.by_exe.values().flatten().map(|hit| self.game(hit.game))
    }
}

/// Snowflake id -> unix ms of creation (epoch 2015-01-01).
fn snowflake_ms(id: &str) -> Option<i64> {
    id.parse::<u64>().ok().map(|id| ((id >> 22) + 1_420_070_400_000) as i64)
}

/// Canonical SKU key `distributor:id` (distributor lowercased, id uppercased) so ids
/// compare case-insensitively.
fn sku_key(distributor: &str, id: &str) -> String {
    format!("{}:{}", distributor.to_ascii_lowercase(), id.to_ascii_uppercase())
}

/// User-managed per-game preferences, persisted to `games_prefs.json`.
#[derive(Default, Serialize, Deserialize)]
struct GamePrefs {
    /// Exe stems (lowercase) the user disabled; detection ignores them.
    #[serde(default)]
    disabled: HashSet<String>,
    /// Store SKUs (`sku_key`) the user disabled, so a store-only game can be turned off.
    #[serde(default)]
    disabled_skus: HashSet<String>,
    /// Manually added games (exes the catalog doesn't know).
    #[serde(default)]
    custom: Vec<CustomGame>,
    /// exe stem (lowercase) -> unix seconds of the last detection.
    #[serde(default)]
    last_played: HashMap<String, i64>,
    /// display name (lowercase) -> per-game capture overrides.
    #[serde(default)]
    overrides: HashMap<String, crate::config::GameOverrides>,
    /// Per-store on/off for the store-SKU detection fallback. All on by default.
    #[serde(default)]
    store_detection: StoreDetection,
}

/// Per-store master switches for SKU detection. Off skips that store entirely.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoreDetection {
    pub steam: bool,
    pub epic: bool,
    pub xbox: bool,
}

impl Default for StoreDetection {
    fn default() -> Self {
        Self { steam: true, epic: true, xbox: true }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct CustomGame {
    exe: String,
    name: String,
}

/// One executable of a grouped game row, individually toggleable.
#[derive(Clone, Serialize)]
pub struct ExeStatus {
    pub exe: String,
    pub enabled: bool,
}

/// One store SKU of a game row, individually toggleable. The only detection vector for
/// a store-only entry.
#[derive(Clone, Serialize)]
pub struct SkuStatus {
    pub distributor: String,
    pub id: String,
    pub enabled: bool,
}

/// One row of the Games settings page: one game, possibly with several executables.
#[derive(Clone, Serialize)]
pub struct GameRow {
    /// Every exe stem the catalog maps to this game.
    pub exes: Vec<ExeStatus>,
    /// Store SKUs mapped to this game; the only vector for a store-only entry (empty `exes`).
    pub skus: Vec<SkuStatus>,
    pub name: String,
    /// On while any exe isn't disabled; toggling flips all.
    pub enabled: bool,
    pub custom: bool,
    pub last_played: Option<i64>,
    /// Catalog-addition time (unix ms), the newest-first sort key for unplayed games.
    pub created: Option<i64>,
    pub has_icon_url: bool,
    /// Whether the catalog has wide cover art, so rows without one skip the cover fetch.
    pub has_cover_url: bool,
    /// Per-game capture overrides, when any are set.
    pub overrides: Option<crate::config::GameOverrides>,
}

/// Window handle/title of the game `GamesDb::current_game()` names, kept in sync by the
/// detection loop so callers can target the current game without re-detecting.
#[derive(Clone, Serialize)]
pub struct CurrentGameTarget {
    pub hwnd: u32,
    pub title: String,
    pub app: String,
}

pub struct GamesDb {
    /// Exe and store-SKU indexes (see `lookup` / `lookup_by_sku`).
    catalog: RwLock<Catalog>,
    cache_path: PathBuf,
    prefs: crate::shared_json::SharedJson<GamePrefs>,
    /// Display name of the game detected in the foreground, kept fresh by the detection loop.
    current: RwLock<Option<String>>,
    /// Same lifecycle as `current`, with enough detail to target the window.
    current_target: RwLock<Option<CurrentGameTarget>>,
}

#[derive(Deserialize)]
struct DetectableApp {
    name: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    icon_hash: Option<String>,
    #[serde(default)]
    cover_image_hash: Option<String>,
    #[serde(default)]
    executables: Vec<Executable>,
    /// Store SKUs (Steam AppID / Epic CatalogItemId), the fallback when the exe name isn't
    /// in `executables` but its install folder resolves to one (see `crate::store_detect`).
    #[serde(default)]
    third_party_skus: Vec<Sku>,
}

#[derive(Deserialize)]
struct Sku {
    #[serde(default)]
    distributor: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
struct Executable {
    #[serde(default)]
    is_launcher: bool,
    name: String,
    #[serde(default)]
    os: Option<String>,
}

/// "grand theft auto v/gta5.exe" -> "gta5"; also strips the catalog's ">" prefix.
pub(crate) fn exe_stem(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    last.trim_start_matches('>')
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .to_ascii_lowercase()
}

impl GamesDb {
    pub fn load(config_dir: PathBuf) -> Self {
        let cache_path = config_dir.join("cache").join("games_db.json");
        let prefs_path = config_dir.join("games_prefs.json");
        let prefs = crate::shared_json::SharedJson::load(prefs_path);
        let db = Self { catalog: RwLock::default(), cache_path, prefs, current: RwLock::new(None), current_target: RwLock::new(None) };
        let from_cache = std::fs::read(&db.cache_path).map(|bytes| db.ingest(&bytes)).unwrap_or(0);
        if from_cache > 0 {
            log::info!("games db: loaded {from_cache} known game executables from cache");
        } else {
            // No usable disk cache: fall back to the embedded snapshot.
            let n = db.ingest(EMBEDDED_CATALOG);
            log::info!("games db: loaded {n} known game executables from the embedded snapshot");
        }
        db
    }

    /// `games_prefs.json` as JSON, for callers that edit its raw form.
    pub fn prefs_json(&self) -> std::io::Result<serde_json::Value> {
        self.prefs.read_json()
    }

    pub fn edit_prefs_json(&self, f: impl FnOnce(&mut serde_json::Value)) -> std::io::Result<serde_json::Value> {
        self.prefs.edit_json(f)
    }

    pub fn is_disabled(&self, exe: &str) -> bool {
        self.prefs.lock().disabled.contains(&exe.to_ascii_lowercase())
    }

    pub fn is_sku_disabled(&self, distributor: &str, id: &str) -> bool {
        self.prefs.lock().disabled_skus.contains(&sku_key(distributor, id))
    }

    /// Whether store-SKU detection is on for `distributor`. Unknown distributors are off.
    pub fn store_detection_enabled(&self, distributor: &str) -> bool {
        let sd = &self.prefs.lock().store_detection;
        match distributor {
            "steam" => sd.steam,
            "epic" => sd.epic,
            "xbox" => sd.xbox,
            _ => false,
        }
    }

    pub fn store_detection(&self) -> StoreDetection {
        self.prefs.lock().store_detection.clone()
    }

    pub fn set_store_detection(&self, sd: StoreDetection) {
        self.prefs.lock_mut().store_detection = sd;
    }

    /// Sets the enabled state of store SKUs (`(distributor, id)` pairs).
    pub fn set_skus_enabled(&self, skus: &[(String, String)], enabled: bool) {
        {
            let mut prefs = self.prefs.lock_mut();
            for (dist, id) in skus {
                let key = sku_key(dist, id);
                if enabled {
                    prefs.disabled_skus.remove(&key);
                } else {
                    prefs.disabled_skus.insert(key);
                }
            }
        }
    }

    /// Sets every exe of a game row at once.
    pub fn set_enabled(&self, exes: &[String], enabled: bool) {
        {
            let mut prefs = self.prefs.lock_mut();
            for exe in exes {
                let key = exe.to_ascii_lowercase();
                if enabled {
                    prefs.disabled.remove(&key);
                } else {
                    prefs.disabled.insert(key);
                }
            }
        }
    }

    /// Returns the stored display name (`exe` when `name` is blank), which is also the
    /// icon cache key.
    pub fn add_custom(&self, exe: &str, name: &str) -> String {
        let stem = exe_stem(exe);
        if stem.is_empty() {
            return String::new();
        }
        let effective_name = if name.trim().is_empty() { exe.to_string() } else { name.trim().to_string() };
        {
            let mut prefs = self.prefs.lock_mut();
            prefs.custom.retain(|c| !c.exe.eq_ignore_ascii_case(&stem));
            prefs.custom.push(CustomGame { exe: stem, name: effective_name.clone() });
        }
        effective_name
    }

    /// Whether an exe stem already has an entry, catalog or custom. Decides whether a
    /// recorded window gets auto-registered as a custom game.
    pub fn is_known_exe(&self, exe_stem: &str) -> bool {
        let key = exe_stem.to_ascii_lowercase();
        self.catalog.read().unwrap().by_exe.contains_key(key.as_str())
            || self.prefs.lock().custom.iter().any(|c| c.exe.eq_ignore_ascii_case(exe_stem))
    }

    /// Removes one exe from a (possibly multi-exe) custom game.
    pub fn remove_custom(&self, exe: &str) {
        {
            let mut prefs = self.prefs.lock_mut();
            prefs.custom.retain(|c| !c.exe.eq_ignore_ascii_case(exe));
        }
    }

    /// Removes every exe under a custom game's display name (case-insensitive), deleting
    /// the whole game.
    pub fn remove_custom_group(&self, name: &str) {
        {
            let mut prefs = self.prefs.lock_mut();
            prefs.custom.retain(|c| !c.name.eq_ignore_ascii_case(name));
        }
    }

    pub fn set_current_game(&self, name: Option<String>) {
        *self.current.write().unwrap() = name;
    }

    pub fn current_game(&self) -> Option<String> {
        self.current.read().unwrap().clone()
    }

    /// Set and cleared together with `set_current_game` when a window handle is available.
    pub fn set_current_target(&self, target: Option<CurrentGameTarget>) {
        *self.current_target.write().unwrap() = target;
    }

    pub fn current_target(&self) -> Option<CurrentGameTarget> {
        self.current_target.read().unwrap().clone()
    }

    /// Per-game capture overrides for a game's display name, if any are set.
    pub fn overrides_for(&self, display_name: &str) -> Option<crate::config::GameOverrides> {
        self.prefs.lock().overrides.get(&display_name.to_lowercase()).cloned()
    }

    /// Stores a game's overrides, or clears them when everything is default.
    pub fn set_overrides(&self, display_name: &str, ov: crate::config::GameOverrides) {
        {
            let mut prefs = self.prefs.lock_mut();
            let key = display_name.to_lowercase();
            if ov.is_empty() {
                prefs.overrides.remove(&key);
            } else {
                prefs.overrides.insert(key, ov);
            }
        }
    }

    /// Stamps "played now" for the recently-played sort, under both the exe stem and the
    /// display name (store-only rows have no exe).
    pub fn touch_played(&self, exe: &str, name: &str) {
        {
            let now = chrono::Utc::now().timestamp();
            let mut prefs = self.prefs.lock_mut();
            prefs.last_played.insert(exe.to_ascii_lowercase(), now);
            prefs.last_played.insert(name.to_ascii_lowercase(), now);
        }
    }

    /// Catalog and custom games merged into rows grouped by display name, recently played
    /// first, then alphabetical.
    pub fn list_games(&self) -> Vec<GameRow> {
        let prefs = self.prefs.lock();
        let catalog = self.catalog.read().unwrap();

        let mut rows: Vec<GameRow> = Vec::with_capacity(prefs.custom.len() + 64);
        // Grouped by display name (case-insensitive) so a multi-exe custom game is one row.
        let mut custom_groups: HashMap<String, GameRow> = HashMap::new();
        for c in &prefs.custom {
            let key = c.exe.to_ascii_lowercase();
            let enabled = !prefs.disabled.contains(&key);
            let name_key = c.name.to_lowercase();
            let row = custom_groups.entry(name_key.clone()).or_insert_with(|| GameRow {
                exes: Vec::new(),
                skus: Vec::new(),
                name: c.name.clone(),
                enabled: false,
                custom: true,
                last_played: None,
                created: None,
                has_icon_url: false,
                has_cover_url: false,
                overrides: prefs.overrides.get(&name_key).cloned(),
            });
            row.exes.push(ExeStatus { exe: c.exe.clone(), enabled });
            row.enabled |= enabled;
            row.last_played = row.last_played.max(prefs.last_played.get(&key).copied());
        }
        for mut row in custom_groups.into_values() {
            row.exes.sort_by(|a, b| a.exe.cmp(&b.exe));
            rows.push(row);
        }

        let mut groups: HashMap<String, GameRow> = HashMap::new();
        let new_row = |game: &CatalogGame, prefs: &GamePrefs| GameRow {
            exes: Vec::new(),
            skus: Vec::new(),
            name: game.name.to_string(),
            enabled: false,
            custom: false,
            last_played: None,
            created: game.id.as_deref().and_then(snowflake_ms),
            has_icon_url: game.has_icon(),
            has_cover_url: game.has_cover(),
            overrides: prefs.overrides.get(&game.name.to_lowercase()).cloned(),
        };
        for (exe, hits) in catalog.by_exe.iter() {
            if prefs.custom.iter().any(|c| c.exe.eq_ignore_ascii_case(exe)) {
                continue; // custom entry overrides the catalog one
            }
            let enabled = !prefs.disabled.contains(&**exe);
            let played = prefs.last_played.get(&**exe).copied();
            // One stem can belong to several games (generic names disambiguated by path), so it
            // is listed under each.
            for hit in hits {
                let game = catalog.game(hit.game);
                let row = groups.entry(game.name.to_string()).or_insert_with(|| new_row(game, &prefs));
                // The same binary often appears bare and path-qualified; list it once.
                if !row.exes.iter().any(|e| *e.exe == **exe) {
                    row.exes.push(ExeStatus { exe: exe.to_string(), enabled });
                }
                row.enabled |= enabled;
                row.last_played = row.last_played.max(played);
                row.created = row.created.max(game.id.as_deref().and_then(snowflake_ms));
                row.has_icon_url |= game.has_icon();
                row.has_cover_url |= game.has_cover();
            }
        }

        // Store SKUs attach to the matching game's row, or create a store-only row for a
        // catalog entry with `third_party_skus` but no `executables`.
        for (key, &index) in catalog.by_sku.iter() {
            let game = catalog.game(index);
            if prefs.custom.iter().any(|c| c.name.eq_ignore_ascii_case(&game.name)) {
                continue;
            }
            let Some((dist, id)) = key.split_once(':') else { continue };
            let enabled = !prefs.disabled_skus.contains(&**key);
            let row = groups.entry(game.name.to_string()).or_insert_with(|| new_row(game, &prefs));
            if !row.skus.iter().any(|s| s.distributor == dist && s.id == id) {
                row.skus.push(SkuStatus { distributor: dist.to_string(), id: id.to_string(), enabled });
            }
            row.enabled |= enabled;
            row.created = row.created.max(game.id.as_deref().and_then(snowflake_ms));
            row.has_icon_url |= game.has_icon();
            row.has_cover_url |= game.has_cover();
            // Store-only rows have no exe, so their played stamp is keyed by display name.
            row.last_played = row.last_played.max(prefs.last_played.get(&game.name.to_lowercase()).copied());
        }
        drop(catalog);
        for mut row in groups.into_values() {
            row.exes.sort_by(|a, b| a.exe.cmp(&b.exe));
            row.skus.sort_by(|a, b| (&a.distributor, &a.id).cmp(&(&b.distributor, &b.id)));
            rows.push(row);
        }

        // Recently played first, then catalog newcomers newest first, then alphabetical.
        rows.sort_by(|a, b| {
            b.last_played.unwrap_or(0).cmp(&a.last_played.unwrap_or(0))
                .then_with(|| b.created.unwrap_or(0).cmp(&a.created.unwrap_or(0)))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        rows
    }

    /// (display name, icon_url) for every catalog game with art, deduped by name.
    pub fn all_icon_urls(&self) -> Vec<(String, String)> {
        self.catalog
            .read()
            .unwrap()
            .exe_games()
            .filter_map(|game| game.icon_url().map(|u| (game.name.to_string(), u)))
            .collect::<HashMap<_, _>>()
            .into_iter()
            .collect()
    }

    /// Every catalog game's display name, to tell catalog icons from custom ones sharing
    /// a cache key.
    pub fn all_catalog_names(&self) -> HashSet<String> {
        self.catalog.read().unwrap().exe_games().map(|game| game.name.to_string()).collect()
    }

    /// Parses the catalog JSON into the lookup map. Returns how many executables were
    /// indexed (0 = parse failure, map untouched).
    fn ingest(&self, bytes: &[u8]) -> usize {
        let Ok(apps) = serde_json::from_slice::<Vec<DetectableApp>>(bytes) else { return 0 };
        let mut catalog = Catalog::default();
        for app in apps {
            let index = catalog.games.len() as u32;
            let mut used = false;
            for sku in &app.third_party_skus {
                if let (Some(dist), Some(id)) = (&sku.distributor, &sku.id) {
                    if !dist.is_empty() && !id.is_empty() {
                        // Case-insensitive: Epic namespaces differ in case between sources.
                        catalog.by_sku.insert(sku_key(dist, id).into(), index);
                        used = true;
                    }
                }
            }
            for exe in &app.executables {
                if exe.is_launcher {
                    continue;
                }
                if let Some(os) = &exe.os {
                    if os != "win32" {
                        continue;
                    }
                }
                let stem = exe_stem(&exe.name);
                if stem.is_empty() {
                    continue;
                }
                // "dir/name.exe" keeps its qualifier as a path-suffix requirement; bare names match
                // by stem.
                let normalized = exe.name.replace('\\', "/").to_ascii_lowercase();
                let path_suffix = normalized.contains('/').then(|| normalized.into_boxed_str());
                catalog.by_exe.entry(stem.into()).or_default().push(CatalogHit { path_suffix, game: index });
                used = true;
            }
            if used {
                catalog.games.push(CatalogGame {
                    name: app.name.into(),
                    id: app.id.map(Into::into),
                    icon_hash: app.icon_hash.map(Into::into),
                    cover_hash: app.cover_image_hash.map(Into::into),
                });
            }
        }
        let n = catalog.by_exe.len();
        if n > 0 {
            catalog.games.shrink_to_fit();
            catalog.by_exe.shrink_to_fit();
            catalog.by_sku.shrink_to_fit();
            *self.catalog.write().unwrap() = catalog;
        }
        n
    }

    /// Custom games take precedence over the catalog; disabled games are invisible. A stem
    /// whose entries are all path-qualified needs a matching `exe_full_path`.
    pub fn lookup(&self, exe_stem_query: &str, exe_full_path: Option<&str>) -> Option<GameEntry> {
        let key = exe_stem_query.to_ascii_lowercase();
        if self.is_disabled(&key) {
            return None;
        }
        if let Some(c) = self.prefs.lock().custom.iter().find(|c| c.exe.eq_ignore_ascii_case(&key)) {
            return Some(GameEntry { name: c.name.clone(), icon_url: None, cover_url: None, created_ms: None });
        }
        let catalog = self.catalog.read().unwrap();
        let hits = catalog.by_exe.get(key.as_str())?;
        if let Some(path) = exe_full_path {
            let path = path.replace('\\', "/").to_lowercase();
            for h in hits {
                let Some(suffix) = &h.path_suffix else { continue };
                // `ends_with` first guarantees the path is at least as long as the suffix, so the
                // subtraction below can't underflow.
                if !path.ends_with(&**suffix) {
                    continue;
                }
                // Component boundary required: "game/launcher.exe" must not match
                // "othergame/launcher.exe".
                let boundary_ok = path.len() == suffix.len()
                    || path.as_bytes().get(path.len() - suffix.len() - 1) == Some(&b'/');
                if boundary_ok {
                    return Some(catalog.game(h.game).entry());
                }
            }
        }
        hits.iter().find(|h| h.path_suffix.is_none()).map(|h| catalog.game(h.game).entry())
    }

    /// Catalog entry for a store SKU, the fallback when the exe name is unknown but its
    /// install folder resolves to a Steam/Epic SKU. Disabled SKUs match nothing.
    pub fn lookup_by_sku(&self, distributor: &str, id: &str) -> Option<GameEntry> {
        if self.is_sku_disabled(distributor, id) {
            return None;
        }
        let catalog = self.catalog.read().unwrap();
        catalog.by_sku.get(sku_key(distributor, id).as_str()).map(|&index| catalog.game(index).entry())
    }

    /// Whether `folder_segment` matches a known game's sanitized display name, so a game's
    /// own folder isn't treated as a `RecordingFolder`. Case-insensitive, like Windows paths.
    pub fn is_known_game_folder(&self, folder_segment: &str) -> bool {
        self.catalog_name_for_folder(folder_segment).is_some()
    }

    /// Display name whose sanitized form is `folder_segment` (reverse of
    /// `drive::sanitize_filename`), e.g. "Uncharted_ Legacy" -> "Uncharted: Legacy".
    /// Checks the SKU index too, for store-only entries. Case-insensitive.
    pub fn catalog_name_for_folder(&self, folder_segment: &str) -> Option<String> {
        let matches = |name: &str| crate::drive::sanitize_filename(name).eq_ignore_ascii_case(folder_segment);
        if let Some(c) = self.prefs.lock().custom.iter().find(|c| matches(&c.name)) {
            return Some(c.name.clone());
        }
        // Every stored game has an exe or a SKU.
        self.catalog.read().unwrap().games.iter().find(|game| matches(&game.name)).map(|game| game.name.to_string())
    }

    pub fn is_empty(&self) -> bool {
        self.catalog.read().unwrap().by_exe.is_empty()
    }

    /// Entry for an exe stem; when several games share it, prefers one with the wanted art.
    fn catalog_entry(&self, exe: &str, wanted: fn(&CatalogGame) -> bool) -> Option<GameEntry> {
        let catalog = self.catalog.read().unwrap();
        let hits = catalog.by_exe.get(exe.to_ascii_lowercase().as_str())?;
        let hit = hits.iter().find(|h| wanted(catalog.game(h.game))).or_else(|| hits.first())?;
        Some(catalog.game(hit.game).entry())
    }

    fn cache_age(&self) -> Option<Duration> {
        std::fs::metadata(&self.cache_path).ok()?.modified().ok()?.elapsed().ok()
    }
}

/// Downloads and ingests the catalog. Returns the number of indexed executables.
pub async fn refresh_catalog(db: &GamesDb) -> Result<usize, String> {
    let resp = match reqwest::get(URL).await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => return Err(format!("catalog fetch failed with status {}", r.status())),
        Err(e) => return Err(format!("catalog fetch failed: {e}")),
    };
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let n = db.ingest(&bytes);
    if n == 0 {
        return Err("catalog response did not parse".into());
    }
    if let Some(parent) = db.cache_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&db.cache_path, &bytes) {
        log::warn!("games db: failed to write cache: {e}");
    }
    log::info!("games db: refreshed, {n} known game executables");
    Ok(n)
}

/// Refreshes the catalog in the background when the cache is missing or stale.
/// Failures are non-fatal; the next start retries.
pub fn spawn_refresh(app: &AppHandle) {
    let app = app.clone();
    crate::host::async_runtime::spawn(async move {
        let db = app.state::<Arc<GamesDb>>();
        let cache_fresh = db.cache_age().map(|a| a < REFRESH_AFTER).unwrap_or(false);
        if cache_fresh && !db.is_empty() {
            return;
        }
        if let Err(e) = refresh_catalog(&db).await {
            log::warn!("games db: {e}");
        }
    });
}

/// Force-refreshes the catalog, then fetches every missing game icon (8 at a time),
/// emitting `games-sync-progress`.
pub async fn sync(app: &AppHandle) -> Result<(usize, usize), String> {
    use crate::host::Emitter;

    let db = app.state::<Arc<GamesDb>>().inner().clone();
    let games = refresh_catalog(&db).await?;

    let icon_cache = app.state::<Arc<crate::icon_cache::IconCache>>().inner().clone();
    let missing: Vec<(String, String)> = db
        .all_icon_urls()
        .into_iter()
        // Only icons not cached or bundled; stored in the catalog cache, never synced to Drive.
        .filter(|(name, _)| !icon_cache.has_catalog(name) && embedded_icon(app, name).is_none())
        .collect();
    let total = missing.len();
    let mut done = 0usize;
    let mut downloaded = 0usize;

    let client = reqwest::Client::new();
    for chunk in missing.chunks(8) {
        let fetches = chunk.iter().map(|(name, url)| {
            let client = client.clone();
            async move {
                let resp = client.get(url).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let bytes = resp.bytes().await.ok()?;
                Some((name.clone(), bytes))
            }
        });
        for result in futures::future::join_all(fetches).await {
            done += 1;
            if let Some((name, bytes)) = result {
                icon_cache.store_catalog_png(&name, &bytes);
                downloaded += 1;
            }
        }
        let _ = app.emit("games-sync-progress", serde_json::json!({ "done": done, "total": total }));
    }

    log::info!("games sync: {games} games, {downloaded}/{total} icons downloaded");
    Ok((games, downloaded))
}

/// Per-row icon fetch as a data URL: embedded pack, catalog cache, then CDN (cached).
/// Catalog art only, never the synced cache.
pub async fn fetch_icon(app: &AppHandle, exe: String) -> Result<String, String> {
    use base64::Engine;

    let db = app.state::<Arc<GamesDb>>().inner().clone();
    let icon_cache = app.state::<Arc<crate::icon_cache::IconCache>>().inner().clone();
    // Several games may share the stem; prefer one with art.
    let entry = db.catalog_entry(&exe, CatalogGame::has_icon);
    let entry = entry.ok_or("unknown game")?;

    if let Some(data_url) = embedded_icon_data_url(app, &entry.name) {
        return Ok(data_url);
    }
    if let Some(b64) = icon_cache.get_catalog_base64(&entry.name) {
        return Ok(format!("data:image/png;base64,{b64}"));
    }
    let url = entry.icon_url.ok_or("no icon available")?;
    let resp = reqwest::get(&url).await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("icon fetch failed: {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    icon_cache.store_catalog_png(&entry.name, &bytes);
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
}

/// Like `fetch_icon`, for wide cover art cached under `<name>__cover`.
pub async fn fetch_cover(app: &AppHandle, exe: String) -> Result<String, String> {
    use base64::Engine;

    let db = app.state::<Arc<GamesDb>>().inner().clone();
    let icon_cache = app.state::<Arc<crate::icon_cache::IconCache>>().inner().clone();
    let entry = db.catalog_entry(&exe, CatalogGame::has_cover);
    let entry = entry.ok_or("unknown game")?;
    let cover_key = format!("{}__cover", entry.name);

    // Bundled cover pack first: instant and offline-safe.
    if let Some(data_url) = packed_cover_data_url(app, &entry.name) {
        return Ok(data_url);
    }
    if let Some(b64) = icon_cache.get_catalog_base64(&cover_key) {
        return Ok(format!("data:image/png;base64,{b64}"));
    }
    let url = entry.cover_url.ok_or("no cover available")?;
    let resp = reqwest::get(&url).await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("cover fetch failed: {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    icon_cache.store_catalog_png(&cover_key, &bytes);
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with(catalog_json: &str) -> GamesDb {
        let dir = std::env::temp_dir().join(format!("capcove_gdb_test_{}", std::process::id()));
        let db = GamesDb::load(dir);
        assert!(db.ingest(catalog_json.as_bytes()) > 0, "test catalog failed to parse");
        db
    }

    const CATALOG: &str = r#"[
      {"name":"Grand Theft Auto V","executables":[
         {"name":"gta5.exe","os":"win32"},
         {"name":"grand theft auto v/gta5.exe","os":"win32"},
         {"name":"grand theft auto v/gta5_be.exe","os":"win32"}]},
      {"name":"Bloons TD Battles","executables":[
         {"name":"bloons td battles/battles-win.exe","os":"win32"}]},
      {"name":"Some Game","executables":[{"name":"some game/launcher.exe","os":"win32"}]},
      {"name":"Other Game","executables":[{"name":"other game/launcher.exe","os":"win32"}]}
    ]"#;

    #[test]
    fn bare_entry_matches_by_stem_alone() {
        let db = db_with(CATALOG);
        // Mixed-case query without a path must hit the bare "gta5.exe" entry.
        assert_eq!(db.lookup("GTA5", None).unwrap().name, "Grand Theft Auto V");
    }

    #[test]
    fn qualified_entry_matches_full_path_case_insensitively() {
        let db = db_with(CATALOG);
        let entry = db.lookup("GTA5", Some(r"D:\Games\Grand Theft Auto V\GTA5.exe")).unwrap();
        assert_eq!(entry.name, "Grand Theft Auto V");
        let entry = db.lookup("gta5_be", Some(r"C:\GRAND THEFT AUTO V\GTA5_BE.EXE"));
        assert_eq!(entry.unwrap().name, "Grand Theft Auto V");
    }

    #[test]
    fn qualified_only_entry_needs_the_path() {
        let db = db_with(CATALOG);
        // Path matches the required suffix: hit.
        assert_eq!(
            db.lookup("battles-win", Some(r"C:\Games\Bloons TD Battles\battles-win.exe")).unwrap().name,
            "Bloons TD Battles"
        );
        // No path, or a path in the wrong folder: no match.
        assert!(db.lookup("battles-win", None).is_none());
        assert!(db.lookup("battles-win", Some(r"C:\Other\battles-win.exe")).is_none());
    }

    #[test]
    fn generic_launcher_stem_never_matches_the_wrong_game() {
        let db = db_with(CATALOG);
        assert_eq!(db.lookup("launcher", Some(r"C:\x\Other Game\launcher.exe")).unwrap().name, "Other Game");
        assert_eq!(db.lookup("launcher", Some(r"C:\x\Some Game\launcher.exe")).unwrap().name, "Some Game");
        assert!(db.lookup("launcher", Some(r"C:\x\Unrelated\launcher.exe")).is_none());
        assert!(db.lookup("launcher", None).is_none());
    }

    #[test]
    fn suffix_longer_than_path_does_not_panic() {
        let db = db_with(CATALOG);
        // A suffix longer than the process path must not underflow the boundary math.
        assert!(db.lookup("battles-win", Some("battles-win.exe")).is_none());
        assert!(db.lookup("launcher", Some("l")).is_none());
    }

    #[test]
    fn suffix_requires_component_boundary() {
        let db = db_with(CATALOG);
        // Ends with the suffix string but not at a component boundary: no match.
        assert!(db.lookup("launcher", Some(r"C:\notsome game\launcher.exe")).is_none());
    }

    #[test]
    fn sku_and_art_resolve_from_the_shared_entry() {
        let db = db_with(r#"[
          {"name":"Store Game","id":"356875221078245376","icon_hash":"abc","cover_image_hash":"def",
           "executables":[{"name":"store.exe","os":"win32"}],
           "third_party_skus":[{"distributor":"Steam","id":"42"},{"distributor":"epic","id":"ab12"}]},
          {"name":"Unused Game","executables":[]}
        ]"#);
        let entry = db.lookup_by_sku("steam", "42").unwrap();
        assert_eq!(entry.name, "Store Game");
        assert_eq!(entry.icon_url.as_deref(), Some("https://cdn.discordapp.com/app-icons/356875221078245376/abc.png?size=64"));
        assert_eq!(entry.cover_url.as_deref(), Some("https://cdn.discordapp.com/app-icons/356875221078245376/def.png?size=512"));
        assert!(entry.created_ms.is_some());
        assert_eq!(db.lookup_by_sku("EPIC", "AB12").unwrap().name, "Store Game");
        assert_eq!(db.catalog_name_for_folder("store game").as_deref(), Some("Store Game"));
        assert!(db.catalog_name_for_folder("Unused Game").is_none());
        let rows = db.list_games();
        let row = rows.iter().find(|row| row.name == "Store Game").unwrap();
        assert_eq!(row.exes.len(), 1);
        assert_eq!(row.skus.len(), 2);
        assert!(row.has_icon_url && row.has_cover_url);
    }
}
