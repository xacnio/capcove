//! Game catalog, per-game preferences and bundled game art, read from the
//! same files the recorder uses.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value};

fn config_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("dev.xacnio.capcove"))
}

/// Bundled resource file next to the executable, or in the source tree for dev builds.
fn resource(name: &str) -> Option<PathBuf> {
    let bundled = std::env::current_exe().ok()?.parent()?.join("resources").join(name);
    if bundled.is_file() {
        return Some(bundled);
    }
    #[cfg(debug_assertions)]
    {
        let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/resources")).join(name);
        if dev.is_file() {
            return Some(dev);
        }
    }
    None
}

/// "grand theft auto v/gta5.exe" -> "gta5"
pub fn exe_stem(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    last.trim_start_matches('>').trim_end_matches(".exe").trim_end_matches(".EXE").to_ascii_lowercase()
}

fn sku_key(distributor: &str, id: &str) -> String {
    format!("{}:{}", distributor.to_ascii_lowercase(), id.to_ascii_uppercase())
}

#[derive(Deserialize)]
struct DetectableApp {
    name: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    executables: Vec<Executable>,
    #[serde(default)]
    third_party_skus: Vec<Sku>,
    #[serde(default)]
    icon_hash: Option<String>,
}

#[derive(Deserialize)]
struct Executable {
    #[serde(default)]
    is_launcher: bool,
    name: String,
    #[serde(default)]
    os: Option<String>,
}

#[derive(Deserialize)]
struct Sku {
    #[serde(default)]
    distributor: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Clone)]
struct Entry {
    name: String,
    created_ms: Option<i64>,
}

#[derive(Default)]
pub struct Catalog {
    by_exe: HashMap<String, Vec<Entry>>,
    by_sku: HashMap<(String, String), Entry>,
}

impl Catalog {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let apps: Vec<DetectableApp> = serde_json::from_slice(bytes).ok()?;
        let mut catalog = Catalog::default();
        for app in apps {
            // Discord snowflake ids carry their creation time.
            let created_ms = app.id.as_deref().and_then(|id| id.parse::<u64>().ok()).map(|id| ((id >> 22) + 1_420_070_400_000) as i64);
            let entry = Entry { name: app.name, created_ms };
            for sku in &app.third_party_skus {
                if let (Some(dist), Some(id)) = (&sku.distributor, &sku.id) {
                    if !dist.is_empty() && !id.is_empty() {
                        catalog.by_sku.insert((dist.to_ascii_lowercase(), id.to_ascii_uppercase()), entry.clone());
                    }
                }
            }
            for exe in &app.executables {
                if exe.is_launcher || exe.os.as_deref().is_some_and(|os| os != "win32") {
                    continue;
                }
                let stem = exe_stem(&exe.name);
                if !stem.is_empty() {
                    catalog.by_exe.entry(stem).or_default().push(entry.clone());
                }
            }
        }
        (!catalog.by_exe.is_empty()).then_some(catalog)
    }

    /// The downloaded catalog if present, otherwise the bundled snapshot.
    pub fn load() -> Self {
        config_dir()
            .and_then(|dir| std::fs::read(dir.join("cache").join("games_db.json")).ok())
            .and_then(|bytes| Self::parse(&bytes))
            .or_else(|| Self::parse(capcove_engine::games_db::EMBEDDED_CATALOG))
            .unwrap_or_default()
    }
}

const CATALOG_URL: &str = "https://discord.com/api/v9/applications/detectable";

/// Downloads the catalog, then every icon missing from the bundled pack and
/// the catalog cache. Reports (done, total) icon progress; returns (games, icons).
pub fn sync(progress: impl Fn(usize, usize) + Sync) -> Result<(usize, usize), String> {
    let get = |url: &str| -> Option<Vec<u8>> {
        let resp = ureq::get(url).timeout(std::time::Duration::from_secs(30)).call().ok()?;
        let mut bytes = Vec::new();
        resp.into_reader().take(64 << 20).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    let bytes = get(CATALOG_URL).ok_or("Catalog download failed")?;
    let apps: Vec<DetectableApp> = serde_json::from_slice(&bytes).map_err(|_| "Catalog response did not parse")?;
    let games = Catalog::parse(&bytes).ok_or("Catalog response did not parse")?.by_exe.len();
    let dir = config_dir().ok_or("No config folder")?;
    let _ = std::fs::create_dir_all(dir.join("cache"));
    let _ = capcove_engine::shared_json::write_atomic(&dir.join("cache").join("games_db.json"), &bytes);

    let icons_dir = dir.join("icon_cache_catalog");
    let _ = std::fs::create_dir_all(&icons_dir);
    let mut seen = HashSet::new();
    let missing: Vec<(PathBuf, String)> = apps
        .iter()
        .filter(|app| app.executables.iter().any(|e| !e.is_launcher && e.os.as_deref().is_none_or(|os| os == "win32")))
        .filter_map(|app| Some((app.name.as_str(), app.id.as_deref()?, app.icon_hash.as_deref()?)))
        .filter(|(name, _, _)| seen.insert(*name))
        .map(|(name, id, hash)| {
            (icons_dir.join(format!("{}.png", cache_key(name))), format!("https://cdn.discordapp.com/app-icons/{id}/{hash}.png?size=64"), name)
        })
        .filter(|(path, _, name)| !path.exists() && art(name, false).is_none())
        .map(|(path, url, _)| (path, url))
        .collect();

    let total = missing.len();
    let mut done = 0;
    let mut downloaded = 0;
    progress(0, total);
    for chunk in missing.chunks(8) {
        downloaded += std::thread::scope(|s| {
            let get = &get;
            let jobs: Vec<_> =
                chunk.iter().map(|(path, url)| s.spawn(move || get(url).is_some_and(|b| std::fs::write(path, b).is_ok()))).collect();
            jobs.into_iter().filter_map(|job| job.join().ok()).filter(|ok| *ok).count()
        });
        done += chunk.len();
        progress(done, total);
    }
    Ok((games, downloaded))
}

#[derive(Clone)]
pub struct Game {
    pub name: String,
    pub exes: Vec<(String, bool)>,
    /// (distributor, id, enabled)
    pub skus: Vec<(String, String, bool)>,
    pub enabled: bool,
    pub custom: bool,
    /// Unix seconds.
    pub last_played: Option<i64>,
    created: Option<i64>,
}

impl Game {
    fn new(name: &str, custom: bool, created: Option<i64>) -> Self {
        Game { name: name.to_owned(), exes: Vec::new(), skus: Vec::new(), enabled: false, custom, last_played: None, created }
    }
}

/// `games_prefs.json`, kept as raw JSON so fields this UI doesn't touch survive a save.
pub struct Prefs {
    path: Option<PathBuf>,
    value: Map<String, Value>,
}

impl Prefs {
    pub fn load() -> Self {
        let path = config_dir().map(|dir| dir.join("games_prefs.json"));
        let value = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
            .unwrap_or_default();
        Prefs { path, value }
    }

    /// Re-reads the file before a change so the recorder's edits since load
    /// are kept; fails instead of starting from empty when it can't be parsed.
    fn reload(&mut self) -> std::io::Result<()> {
        if let Some(games) = crate::engine::store::<capcove_engine::games_db::GamesDb>() {
            self.value = games.prefs_json()?.as_object().cloned().unwrap_or_default();
        } else if let Some(path) = &self.path {
            self.value = crate::jsonfile::read_object(path)?;
        }
        Ok(())
    }

    fn save(&mut self) -> std::io::Result<()> {
        if let Some(games) = crate::engine::store::<capcove_engine::games_db::GamesDb>() {
            let value = Value::Object(self.value.clone());
            self.value = games.edit_prefs_json(|json| *json = value)?.as_object().cloned().unwrap_or_default();
            return Ok(());
        }
        let Some(path) = &self.path else { return Ok(()) };
        crate::jsonfile::write(path, &Value::Object(self.value.clone()))
    }

    fn set(&self, key: &str) -> HashSet<String> {
        self.value
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn put_set(&mut self, key: &str, set: HashSet<String>) {
        let mut items: Vec<String> = set.into_iter().collect();
        items.sort();
        self.value.insert(key.to_owned(), Value::from(items));
    }

    fn custom(&self) -> Vec<(String, String)> {
        self.value
            .get("custom")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|c| Some((c.get("exe")?.as_str()?.to_owned(), c.get("name")?.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn last_played(&self, key: &str) -> Option<i64> {
        self.value.get("last_played")?.get(key)?.as_i64()
    }

    pub fn store_detection(&self, store: &str) -> bool {
        self.value.get("store_detection").and_then(|s| s.get(store)).and_then(Value::as_bool).unwrap_or(true)
    }

    pub fn set_store_detection(&mut self, store: &str, on: bool) -> std::io::Result<()> {
        self.reload()?;
        let mut stores = Map::new();
        for key in ["steam", "epic", "xbox"] {
            stores.insert(key.to_owned(), Value::Bool(if key == store { on } else { self.store_detection(key) }));
        }
        self.value.insert("store_detection".into(), Value::Object(stores));
        self.save()
    }

    pub fn set_exes_enabled(&mut self, exes: &[String], enabled: bool) -> std::io::Result<()> {
        self.reload()?;
        let mut disabled = self.set("disabled");
        for exe in exes {
            let key = exe.to_ascii_lowercase();
            if enabled {
                disabled.remove(&key);
            } else {
                disabled.insert(key);
            }
        }
        self.put_set("disabled", disabled);
        self.save()
    }

    pub fn set_skus_enabled(&mut self, skus: &[(String, String)], enabled: bool) -> std::io::Result<()> {
        self.reload()?;
        let mut disabled = self.set("disabled_skus");
        for (dist, id) in skus {
            let key = sku_key(dist, id);
            if enabled {
                disabled.remove(&key);
            } else {
                disabled.insert(key);
            }
        }
        self.put_set("disabled_skus", disabled);
        self.save()
    }

    pub fn overrides(&self, name: &str) -> Option<&Map<String, Value>> {
        self.value.get("overrides")?.get(name.to_lowercase())?.as_object()
    }

    /// Sets one override field (inside `replay_buffer_video` when `buffer`);
    /// a game whose fields are all unset loses its entry.
    pub fn set_override(&mut self, name: &str, buffer: bool, key: &str, value: Value) -> std::io::Result<()> {
        self.reload()?;
        let mut entry = empty_overrides();
        if let Some(current) = self.overrides(name) {
            merge(&mut entry, current);
        }
        let target = if buffer { entry.get_mut("replay_buffer_video").and_then(Value::as_object_mut) } else { Some(&mut entry) };
        if let Some(target) = target {
            target.insert(key.to_owned(), value);
        }
        self.put_overrides(name, (!is_unset(&Value::Object(entry.clone()))).then_some(entry))
    }

    pub fn reset_overrides(&mut self, name: &str) -> std::io::Result<()> {
        self.reload()?;
        self.put_overrides(name, None)
    }

    fn put_overrides(&mut self, name: &str, entry: Option<Map<String, Value>>) -> std::io::Result<()> {
        let all = self.value.entry("overrides").or_insert_with(|| Value::Object(Map::new()));
        if let Some(all) = all.as_object_mut() {
            match entry {
                Some(entry) => all.insert(name.to_lowercase(), Value::Object(entry)),
                None => all.remove(&name.to_lowercase()),
            };
        }
        self.save()
    }

    fn put_custom(&mut self, custom: Vec<(String, String)>) -> std::io::Result<()> {
        let items: Vec<Value> = custom
            .into_iter()
            .map(|(exe, name)| serde_json::json!({ "exe": exe, "name": name }))
            .collect();
        self.value.insert("custom".into(), Value::Array(items));
        self.save()
    }

    pub fn add_custom(&mut self, exe: &str, name: &str) -> std::io::Result<()> {
        self.reload()?;
        let stem = exe_stem(exe);
        if stem.is_empty() {
            return Ok(());
        }
        let name = if name.trim().is_empty() { exe.trim() } else { name.trim() };
        let mut custom = self.custom();
        custom.retain(|(e, _)| !e.eq_ignore_ascii_case(&stem));
        custom.push((stem, name.to_owned()));
        self.put_custom(custom)
    }

    pub fn remove_custom_exe(&mut self, exe: &str) -> std::io::Result<()> {
        self.reload()?;
        let mut custom = self.custom();
        custom.retain(|(e, _)| !e.eq_ignore_ascii_case(exe));
        self.put_custom(custom)
    }

    pub fn remove_custom_game(&mut self, name: &str) -> std::io::Result<()> {
        self.reload()?;
        let mut custom = self.custom();
        custom.retain(|(_, n)| !n.eq_ignore_ascii_case(name));
        self.put_custom(custom)
    }

    /// Catalog and custom games grouped into one row per game: recently played
    /// first, then newest catalog additions, then alphabetical.
    pub fn rows(&self, catalog: &Catalog) -> Vec<Game> {
        let disabled = self.set("disabled");
        let disabled_skus = self.set("disabled_skus");
        let custom = self.custom();
        let mut rows = Vec::new();

        let mut custom_groups: HashMap<String, Game> = HashMap::new();
        for (exe, name) in &custom {
            let key = exe.to_ascii_lowercase();
            let enabled = !disabled.contains(&key);
            let row = custom_groups.entry(name.to_lowercase()).or_insert_with(|| Game::new(name, true, None));
            row.exes.push((exe.clone(), enabled));
            row.enabled |= enabled;
            row.last_played = row.last_played.max(self.last_played(&key));
        }
        rows.extend(custom_groups.into_values());

        let mut groups: HashMap<String, Game> = HashMap::new();
        for (exe, entries) in &catalog.by_exe {
            if custom.iter().any(|(c, _)| c.eq_ignore_ascii_case(exe)) {
                continue;
            }
            let enabled = !disabled.contains(exe);
            let played = self.last_played(exe);
            for entry in entries {
                let row = groups.entry(entry.name.clone()).or_insert_with(|| Game::new(&entry.name, false, entry.created_ms));
                if !row.exes.iter().any(|(e, _)| e == exe) {
                    row.exes.push((exe.clone(), enabled));
                }
                row.enabled |= enabled;
                row.last_played = row.last_played.max(played);
                row.created = row.created.max(entry.created_ms);
            }
        }
        for ((dist, id), entry) in &catalog.by_sku {
            if custom.iter().any(|(_, name)| name.eq_ignore_ascii_case(&entry.name)) {
                continue;
            }
            let enabled = !disabled_skus.contains(&sku_key(dist, id));
            let row = groups.entry(entry.name.clone()).or_insert_with(|| Game::new(&entry.name, false, entry.created_ms));
            if !row.skus.iter().any(|(d, i, _)| d == dist && i == id) {
                row.skus.push((dist.clone(), id.clone(), enabled));
            }
            row.enabled |= enabled;
            row.created = row.created.max(entry.created_ms);
            row.last_played = row.last_played.max(self.last_played(&entry.name.to_lowercase()));
        }
        rows.extend(groups.into_values());
        for row in &mut rows {
            row.exes.sort();
            row.skus.sort();
        }
        rows.sort_by(|a, b| {
            b.last_played
                .unwrap_or(0)
                .cmp(&a.last_played.unwrap_or(0))
                .then_with(|| b.created.unwrap_or(0).cmp(&a.created.unwrap_or(0)))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        rows
    }
}

/// Every override field present and unset, the shape the recorder writes.
fn empty_overrides() -> Map<String, Value> {
    let fields = |keys: &[&str]| keys.iter().map(|k| (k.to_string(), Value::Null)).collect::<Map<String, Value>>();
    let mut entry = fields(&[
        "game_detect_mode", "fps", "bitrate_kbps", "encoder", "container", "audio_codec", "resolution", "youtube_live",
        "folder_id",
    ]);
    entry.insert(
        "replay_buffer_video".into(),
        Value::Object(fields(&["fps", "bitrate_kbps", "encoder", "rate_control", "quality", "container", "audio_codec", "resolution"])),
    );
    entry
}

fn merge(into: &mut Map<String, Value>, from: &Map<String, Value>) {
    for (key, value) in from {
        match (into.get_mut(key), value) {
            (Some(Value::Object(inner)), Value::Object(from_inner)) => merge(inner, from_inner),
            _ => {
                into.insert(key.clone(), value.clone());
            }
        }
    }
}

fn is_unset(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.values().all(is_unset),
        _ => false,
    }
}

/// `[u32 LE index length][index JSON {name: [offset, len]}][blobs]`
struct ArtPack {
    path: PathBuf,
    blob_start: u64,
    index: HashMap<String, (u32, u32)>,
}

impl ArtPack {
    fn open(name: &str) -> Option<Self> {
        let path = resource(name)?;
        let mut file = File::open(&path).ok()?;
        let mut header = [0u8; 4];
        file.read_exact(&mut header).ok()?;
        let len = u32::from_le_bytes(header) as usize;
        let mut index = vec![0u8; len];
        file.read_exact(&mut index).ok()?;
        Some(ArtPack { path, blob_start: 4 + len as u64, index: serde_json::from_slice(&index).ok()? })
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (offset, len) = *self.index.get(name)?;
        let mut file = File::open(&self.path).ok()?;
        file.seek(SeekFrom::Start(self.blob_start + offset as u64)).ok()?;
        let mut bytes = vec![0u8; len as usize];
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
}

fn cache_key(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// (bytes, is_webp) for a game's square icon or box-art cover.
pub fn art(name: &str, cover: bool) -> Option<(Vec<u8>, bool)> {
    static ICONS: OnceLock<Option<ArtPack>> = OnceLock::new();
    static COVERS: OnceLock<Option<ArtPack>> = OnceLock::new();
    let pack = if cover {
        COVERS.get_or_init(|| ArtPack::open("game_covers.pack"))
    } else {
        ICONS.get_or_init(|| ArtPack::open("game_icons.pack"))
    };
    if let Some(bytes) = pack.as_ref().and_then(|p| p.read(name)) {
        return Some((bytes, true));
    }
    let dir = config_dir()?;
    let key = cache_key(&if cover { format!("{name}__cover") } else { name.to_owned() });
    ["icon_cache", "icon_cache_catalog"]
        .iter()
        .find_map(|sub| std::fs::read(dir.join(sub).join(format!("{key}.png"))).ok())
        .map(|bytes| (bytes, false))
}

/// Stores a custom game's icon where the recorder looks it up by display name.
pub fn save_icon(name: &str, png: &[u8]) {
    if let Some(dir) = config_dir().map(|d| d.join("icon_cache")) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("{}.png", cache_key(name))), png);
    }
}

/// The 32×32 icon of an executable, as PNG bytes.
pub fn exe_icon_png(path: &str) -> Option<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, PrivateExtractIconsW, HICON};

    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SHGetFileInfoW can come back empty; reading the PE resource directly is the fallback.
    let hicon = unsafe {
        let mut info: SHFILEINFOW = std::mem::zeroed();
        let found = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON,
        );
        if found != 0 && !info.hIcon.is_invalid() {
            Some(info.hIcon)
        } else {
            let mut icons = [HICON::default()];
            let mut buffer = [0u16; 260];
            let len = wide.len().min(259);
            buffer[..len].copy_from_slice(&wide[..len]);
            let got = PrivateExtractIconsW(&buffer, 0, 32, 32, Some(&mut icons), None, 0);
            (got >= 1 && !icons[0].is_invalid()).then_some(icons[0])
        }
    }?;
    let png = render_icon(hicon, 32);
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    png
}

fn render_icon(hicon: windows::Win32::UI::WindowsAndMessaging::HICON, size: i32) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
        DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, HGDIOBJ(bitmap.0));
        let _ = DrawIconEx(dc, 0, 0, hicon, size, size, 0, None, DI_NORMAL);
        let count = (size * size) as usize;
        let bgra = if bits.is_null() { &[][..] } else { std::slice::from_raw_parts(bits as *const u8, count * 4) };
        // Legacy icons have no alpha channel at all.
        let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
        let rgba: Vec<u8> = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| [px[2], px[1], px[0], if has_alpha { px[3] } else { 255 }])
            .collect();
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        let image = image::RgbaImage::from_raw(size as u32, size as u32, rgba)?;
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
        Some(png)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_catalog_parses() {
        assert!(super::Catalog::parse(capcove_engine::games_db::EMBEDDED_CATALOG).is_some());
    }
}
