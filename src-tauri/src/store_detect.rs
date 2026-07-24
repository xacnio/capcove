//! Resolves a running game's executable path to a store SKU (Steam AppID / Epic
//! namespace / Xbox StoreId), so detection can recognize a game whose exe name
//! isn't in the catalog's `executables` list but whose install carries a known
//! third-party SKU — the same signal Discord uses to spot store-installed games.
//!
//! All three read a real on-disk id, no registry: Steam from the library's
//! `…\steamapps\appmanifest_<appid>.acf`, Epic from `%ProgramData%\Epic\…\*.item`,
//! Xbox from the GDK game's `MicrosoftGame.config` `<StoreId>`.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Caches the last resolution so the 3s detection loop doesn't re-scan the
/// manifests every tick for the same window. Single-entry — one exe at a time.
static CACHE: Mutex<Option<(String, Vec<(String, String)>, Instant)>> = Mutex::new(None);
const CACHE_TTL: Duration = Duration::from_secs(30);

/// Candidate `(distributor, id)` SKUs owning `exe_path`'s install folder (Steam
/// or Epic), for `lookup_by_sku`. Epic yields several — Discord keys off the
/// namespace, but the catalog-item id follows in case an entry uses that.
pub fn sku_for_exe_path(exe_path: &str) -> Vec<(String, String)> {
    if let Some((path, result, at)) = &*CACHE.lock().unwrap() {
        if path == exe_path && at.elapsed() < CACHE_TTL {
            return result.clone();
        }
    }
    let result = match steam_sku(exe_path) {
        Some(sku) => vec![sku],
        None => epic_skus(exe_path),
    };
    *CACHE.lock().unwrap() = Some((exe_path.to_string(), result.clone(), Instant::now()));
    result
}

static XBOX_CACHE: Mutex<Option<(String, Option<String>, Instant)>> = Mutex::new(None);

/// The Store product id of the Xbox/Game Pass game owning `exe_path`, from the
/// game's `MicrosoftGame.config` `<StoreId>` — the exact id Discord's `xbox` SKU
/// carries. Only GDK titles ship this file, so a plain UWP app resolves to `None`.
pub fn xbox_store_id(exe_path: &str) -> Option<String> {
    if let Some((path, result, at)) = &*XBOX_CACHE.lock().unwrap() {
        if path == exe_path && at.elapsed() < CACHE_TTL {
            return result.clone();
        }
    }
    let result = resolve_xbox_store_id(exe_path);
    *XBOX_CACHE.lock().unwrap() = Some((exe_path.to_string(), result.clone(), Instant::now()));
    result
}

/// Walks up from the exe to the install root, returning the `<StoreId>` of the
/// first `MicrosoftGame.config` found (it sits in the package root / `Content`).
fn resolve_xbox_store_id(exe_path: &str) -> Option<String> {
    let mut dir = Path::new(exe_path).parent();
    for _ in 0..6 {
        let d = dir?;
        if let Ok(text) = std::fs::read_to_string(d.join("MicrosoftGame.config")) {
            if let Some(id) = xml_tag(&text, "StoreId") {
                return Some(id);
            }
        }
        dir = d.parent();
    }
    None
}

/// The text of the first `<tag>…</tag>` in `xml`, trimmed. A minimal reader —
/// `MicrosoftGame.config` is flat and these tags never carry attributes.
fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let start = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = xml[start..].find(&format!("</{tag}>"))? + start;
    let v = xml[start..end].trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// Pulls the string value for a top-level ACF/VDF key (`"key"\t\t"value"`).
fn vdf_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix(&needle) {
            // rest is the whitespace + quoted value; the value is the first
            // quoted token after the key.
            if let Some(v) = rest.split('"').nth(1) {
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// Steam: the exe path holds `…/steamapps/common/<installdir>/…`, so read the
/// sibling `appmanifest_*.acf` whose `installdir` matches to get its `appid`.
fn steam_sku(exe_path: &str) -> Option<(String, String)> {
    let norm = exe_path.replace('\\', "/");
    let marker = "/steamapps/common/";
    let idx = norm.to_ascii_lowercase().find(marker)?;
    let lib_root = &norm[..idx];
    let installdir = norm[idx + marker.len()..].split('/').next()?;

    let steamapps = Path::new(lib_root).join("steamapps");
    for entry in std::fs::read_dir(&steamapps).ok()?.flatten() {
        let path = entry.path();
        let is_manifest = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"));
        if !is_manifest {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let matches = vdf_value(&text, "installdir").is_some_and(|d| d.eq_ignore_ascii_case(installdir));
        if matches {
            if let Some(appid) = vdf_value(&text, "appid") {
                return Some(("steam".into(), appid));
            }
        }
    }
    None
}

static EPIC_CACHE: Mutex<Option<(Vec<(String, Vec<(String, String)>)>, Instant)>> = Mutex::new(None);

/// Epic install locations with their SKU candidates, from
/// `%ProgramData%\Epic\…\Manifests\*.item`, cached so a background window scan
/// doesn't re-read the dir per exe.
fn epic_manifests() -> Vec<(String, Vec<(String, String)>)> {
    if let Some((list, at)) = &*EPIC_CACHE.lock().unwrap() {
        if at.elapsed() < CACHE_TTL {
            return list.clone();
        }
    }
    let mut out = Vec::new();
    if let Ok(program_data) = std::env::var("ProgramData") {
        let manifests = Path::new(&program_data).join("Epic/EpicGamesLauncher/Data/Manifests");
        if let Ok(dir) = std::fs::read_dir(&manifests) {
            for entry in dir.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("item") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                let install = json.get("InstallLocation").and_then(|v| v.as_str()).unwrap_or_default()
                    .replace('\\', "/").to_ascii_lowercase();
                let install = install.trim_end_matches('/').to_string();
                if install.is_empty() {
                    continue;
                }
                // Namespace first (Discord's Epic SKU key), item ids as fallback;
                // `MainGame*` win so a DLC exe resolves to the base game.
                let field = |k: &str| json.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
                let skus: Vec<(String, String)> = ["MainGameCatalogNamespace", "CatalogNamespace", "MainGameCatalogItemId", "CatalogItemId"]
                    .into_iter().filter_map(field).map(|id| ("epic".to_string(), id)).collect();
                if !skus.is_empty() {
                    out.push((install, skus));
                }
            }
        }
    }
    *EPIC_CACHE.lock().unwrap() = Some((out.clone(), Instant::now()));
    out
}

/// The SKU candidates of the Epic game whose install folder contains `exe_path`
/// (component-boundary match, so one game's folder isn't matched by another
/// whose path merely starts the same).
fn epic_skus(exe_path: &str) -> Vec<(String, String)> {
    let target = exe_path.replace('\\', "/").to_ascii_lowercase();
    for (install, skus) in epic_manifests() {
        if target.starts_with(&install) && target.as_bytes().get(install.len()) == Some(&b'/') {
            return skus;
        }
    }
    Vec::new()
}
