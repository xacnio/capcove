//! Read-only view of the Tauri app's recordings, metadata and caches.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Clip,
}

/// Entries that only exist on YouTube: a live session, or an upload whose local copy was deleted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hosted {
    Live,
    Uploaded,
    /// Backed up on Drive with no local copy.
    Drive,
}

#[derive(Clone)]
pub struct VideoItem {
    /// Path relative to the recordings root, with `/` separators.
    pub name: String,
    pub path: PathBuf,
    pub modified_ms: Option<i64>,
    pub size: u64,
    pub app: Option<String>,
    pub app_icon: Option<PathBuf>,
    pub folder: Option<String>,
    pub folder_id: Option<String>,
    pub kind: Kind,
    pub favorite: bool,
    pub youtube_id: Option<String>,
    pub thumb: Option<PathBuf>,
    pub duration_secs: Option<f64>,
    pub resolution: Option<(u32, u32)>,
    pub tags: Vec<String>,
    pub hosted: Option<Hosted>,
    pub title: Option<String>,
    pub drive_id: Option<String>,
}

pub struct RecordingFolder {
    pub id: String,
    pub name: String,
    pub game: Option<String>,
    pub never_upload: bool,
}

#[derive(Clone)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: Option<u32>,
}

/// Writes `tags.json` in the recorder's format.
pub fn save_tags(tags: &[Tag]) -> std::io::Result<()> {
    let dirs = dirs().ok_or_else(|| std::io::Error::other("no config folder"))?;
    let list: Vec<Value> = tags
        .iter()
        .map(|tag| {
            serde_json::json!({
                "id": tag.id,
                "name": tag.name,
                "color": tag.color.map(|rgb| format!("#{rgb:06x}")).unwrap_or_default(),
            })
        })
        .collect();
    if let Some(store) = crate::engine::store::<capcove_engine::tag::TagStore>() {
        return store.edit_json(|json| *json = Value::Array(list)).map(drop);
    }
    let path = dirs.config.join("tags.json");
    crate::jsonfile::read(&path)?;
    crate::jsonfile::write(&path, &Value::Array(list))
}

/// Applies `change` to `metadata.json` (keyed by relative name) and saves it.
pub fn edit_metadata(change: impl FnOnce(&mut serde_json::Map<String, Value>)) -> std::io::Result<()> {
    if let Some(store) = crate::engine::store::<capcove_engine::meta::MetaStore>() {
        return store
            .edit_json(|json| {
                if let Value::Object(map) = json {
                    change(map);
                }
            })
            .map(drop);
    }
    let dirs = dirs().ok_or_else(|| std::io::Error::other("no config folder"))?;
    let path = dirs.config.join("metadata.json");
    let mut map = crate::jsonfile::read_object(&path)?;
    change(&mut map);
    crate::jsonfile::write(&path, &Value::Object(map))
}

impl VideoItem {
    /// Live sessions have no real file name, so they show their title.
    pub fn file_name(&self) -> &str {
        if self.hosted == Some(Hosted::Live) {
            if let Some(title) = &self.title {
                return title;
            }
        }
        self.name.rsplit('/').next().unwrap_or(&self.name)
    }

    pub fn youtube_url(&self) -> Option<String> {
        self.youtube_id.as_ref().map(|id| format!("https://youtube.com/watch?v={id}"))
    }

    pub fn drive_url(&self) -> Option<String> {
        self.drive_id.as_deref().map(crate::drive::file_url)
    }

    /// Where a card without a local file opens.
    pub fn hosted_url(&self) -> Option<String> {
        match self.hosted? {
            Hosted::Drive => self.drive_url(),
            _ => self.youtube_url(),
        }
    }

    pub fn on_youtube_only(&self) -> bool {
        matches!(self.hosted, Some(Hosted::Live | Hosted::Uploaded))
    }
}

fn drive_thumb_path(id: &str) -> Option<PathBuf> {
    Some(dirs()?.cache.join("drive_video_thumbs").join(format!("{id}.jpg")))
}

/// Caches Drive's preview image for a Drive-only card.
pub fn fetch_drive_thumb(client: &crate::drive::Client, id: &str) -> Option<PathBuf> {
    let path = drive_thumb_path(id)?;
    let bytes = crate::drive::thumbnail(client, id, 480)?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

fn tags_of(meta: Option<&Value>) -> Vec<String> {
    meta.and_then(|m| m.get("tags"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// Game and custom folder of a relative name.
fn locate(folders: &[RecordingFolder], name: &str) -> (Option<String>, Option<(String, String)>) {
    let segments: Vec<&str> = name.split('/').collect();
    let (app, folder) = match segments.as_slice() {
        [game, folder, _] => (Some(game.to_string()), find_folder(folders, folder, Some(game))),
        [first, _] => match find_folder(folders, first, None) {
            Some(folder) => (None, Some(folder)),
            None => (Some(first.to_string()), None),
        },
        _ => (None, None),
    };
    (app, folder.map(|f| (f.id.clone(), f.name.clone())))
}

/// Cards for Drive files that have no local copy or YouTube card.
pub fn drive_only_items(library: &Library, files: Vec<crate::drive::DriveFile>) -> Vec<VideoItem> {
    let dirs = dirs();
    let metadata = dirs
        .as_ref()
        .map(|d| read_json(&d.config.join("metadata.json")))
        .unwrap_or(Value::Null);
    let mut known: std::collections::HashSet<String> = library
        .items
        .iter()
        .map(|item| crate::drive::sanitize_filename(&item.name).to_ascii_lowercase())
        .collect();
    files
        .into_iter()
        .filter(|file| known.insert(crate::drive::sanitize_filename(&file.rel).to_ascii_lowercase()))
        .map(|file| {
            let meta = metadata.get(&file.rel);
            let text = |key: &str| meta.and_then(|m| m.get(key)).and_then(Value::as_str);
            let (app, folder) = locate(&library.folders, &file.rel);
            VideoItem {
                path: PathBuf::new(),
                modified_ms: timestamp_from_name(&file.rel).or(file.created_ms),
                size: file.size.unwrap_or(0),
                app_icon: app_icon(dirs.as_ref(), app.as_deref()),
                app,
                folder_id: folder.as_ref().map(|f| f.0.clone()),
                folder: folder.map(|f| f.1),
                kind: if text("kind") == Some("clip") { Kind::Clip } else { Kind::Video },
                favorite: meta.and_then(|m| m.get("favorite")).and_then(Value::as_bool).unwrap_or(false),
                youtube_id: text("youtube_video_id").map(str::to_string),
                thumb: drive_thumb_path(&file.id).filter(|p| p.is_file()),
                duration_secs: meta.and_then(|m| m.get("duration_secs")).and_then(Value::as_f64).or(file.duration_secs),
                resolution: file.resolution,
                tags: tags_of(meta),
                hosted: Some(Hosted::Drive),
                title: text("title").map(str::to_string),
                drive_id: Some(file.id),
                name: file.rel,
            }
        })
        .collect()
}

fn youtube_thumb_path(id: &str) -> Option<PathBuf> {
    Some(dirs()?.cache.join("yt_thumbs").join(format!("{id}.jpg")))
}

/// Downloads YouTube's own thumbnail into the cache.
pub fn fetch_youtube_thumb(id: &str) -> Option<PathBuf> {
    let path = youtube_thumb_path(id)?;
    let resp = ureq::get(&format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"))
        .timeout(std::time::Duration::from_secs(15))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut bytes).ok()?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

pub struct Library {
    pub root: PathBuf,
    pub items: Vec<VideoItem>,
    pub folders: Vec<RecordingFolder>,
    pub tags: Vec<Tag>,
    pub storage_limit_bytes: Option<u64>,
    pub profile_photo: Option<Vec<u8>>,
    pub account_initial: Option<char>,
}

impl Library {
    /// Bytes of recordings stored on this machine.
    pub fn local_bytes(&self) -> u64 {
        self.items.iter().filter(|item| item.hosted.is_none()).map(|item| item.size).sum()
    }
}

struct Dirs {
    config: PathBuf,
    cache: PathBuf,
}

fn dirs() -> Option<Dirs> {
    let roaming = std::env::var_os("APPDATA")?;
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(Dirs {
        config: PathBuf::from(roaming).join("dev.xacnio.capcove"),
        cache: PathBuf::from(local).join("dev.xacnio.capcove"),
    })
}

fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|child| find_key(child, key))),
        Value::Array(list) => list.iter().find_map(|child| find_key(child, key)),
        _ => None,
    }
}

fn recordings_root(settings: &Value) -> PathBuf {
    match find_key(settings, "recordings_dir").and_then(Value::as_str) {
        Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir.trim()),
        _ => std::env::var_os("USERPROFILE")
            .map(|home| PathBuf::from(home).join("Videos"))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Capcove"),
    }
}

fn recording_folders(settings: &Value) -> Vec<RecordingFolder> {
    find_key(settings, "recording_folders")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|folder| {
            Some(RecordingFolder {
                id: folder.get("id")?.as_str()?.to_string(),
                name: folder.get("name")?.as_str()?.to_string(),
                game: folder.get("game").and_then(Value::as_str).map(str::to_string),
                never_upload: folder.get("never_upload_to_drive").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// A game-scoped folder wins over a global one with the same name.
fn find_folder<'a>(
    folders: &'a [RecordingFolder],
    name: &str,
    game: Option<&str>,
) -> Option<&'a RecordingFolder> {
    let matches = |f: &&RecordingFolder| f.name.eq_ignore_ascii_case(name);
    game.and_then(|g| folders.iter().filter(matches).find(|f| f.game.as_deref() == Some(g)))
        .or_else(|| folders.iter().filter(matches).find(|f| f.game.is_none()))
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mp4" | "mkv" | "mov"))
}

fn collect(dir: &Path, prefix: &str, depth: u8, out: &mut Vec<(String, PathBuf, std::fs::Metadata)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let name = if prefix.is_empty() { file_name } else { format!("{prefix}/{file_name}") };
        let path = entry.path();
        if kind.is_file() && is_video(&path) {
            if let Ok(meta) = entry.metadata() {
                out.push((name, path, meta));
            }
        } else if kind.is_dir() && depth < 2 {
            collect(&path, &name, depth + 1, out);
        }
    }
}

/// Recording names start with a local "YYYY-MM-DD_HH-MM-SS-mmm" stamp.
fn timestamp_from_name(name: &str) -> Option<i64> {
    use chrono::TimeZone;
    let stem = Path::new(name).file_stem()?.to_str()?;
    let stem = stem.strip_prefix("Clip_").unwrap_or(stem);
    let stamp = stem.get(0..23)?;
    let time = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d_%H-%M-%S-%3f").ok()?;
    chrono::Local
        .from_local_datetime(&time)
        .single()
        .map(|time| time.timestamp_millis())
}

fn app_icon(dirs: Option<&Dirs>, app: Option<&str>) -> Option<PathBuf> {
    let icon = dirs?.config.join("icon_cache").join(format!("{}.png", icon_key(app?)));
    icon.is_file().then_some(icon)
}

fn icon_key(app: &str) -> String {
    app.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// The `.dur` sidecar holds "seconds,width,height".
fn read_duration(path: &Path) -> (Option<f64>, Option<(u32, u32)>) {
    let Ok(text) = std::fs::read_to_string(path) else { return (None, None) };
    let mut parts = text.trim().split(',');
    let secs = parts.next().and_then(|v| v.trim().parse().ok());
    let width = parts.next().and_then(|v| v.trim().parse().ok());
    let height = parts.next().and_then(|v| v.trim().parse().ok());
    (secs, width.zip(height))
}

fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let (_, data) = url.split_once("base64,")?;
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for byte in data.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = (acc << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

pub fn load() -> Library {
    let dirs = dirs();
    let settings = dirs
        .as_ref()
        .map(|d| read_json(&d.config.join("settings.json")))
        .unwrap_or(Value::Null);
    let metadata = dirs
        .as_ref()
        .map(|d| read_json(&d.config.join("metadata.json")))
        .unwrap_or(Value::Null);
    let uploaded = dirs
        .as_ref()
        .map(|d| read_json(&d.config.join("uploaded.json")))
        .unwrap_or(Value::Null);
    let root = recordings_root(&settings);
    let folders = recording_folders(&settings);

    let mut files = Vec::new();
    collect(&root, "", 0, &mut files);

    let mut items: Vec<VideoItem> = files
        .into_iter()
        .map(|(name, path, fs_meta)| {
            let meta = metadata.get(&name);
            let text = |key: &str| meta.and_then(|m| m.get(key)).and_then(Value::as_str);
            let (app, folder) = locate(&folders, &name);
            let folder_id = folder.as_ref().map(|f| f.0.clone());
            let folder = folder.map(|f| f.1);
            let drive_id = uploaded
                .get(crate::drive::sanitize_filename(&name))
                .or_else(|| uploaded.get(&name))
                .and_then(Value::as_str)
                .map(str::to_string);
            let app_icon = app_icon(dirs.as_ref(), app.as_deref());
            let cache = dirs.as_ref().map(|d| d.cache.join("video_thumbs").join(&name));
            let thumb = cache
                .as_ref()
                .map(|base| PathBuf::from(format!("{}.jpg", base.display())))
                .filter(|p| p.is_file());
            let (duration_secs, resolution) = cache
                .as_ref()
                .map(|base| read_duration(Path::new(&format!("{}.dur", base.display()))))
                .unwrap_or((None, None));
            let modified_ms = timestamp_from_name(&name).or_else(|| {
                fs_meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
            });
            VideoItem {
                path,
                folder_id,
                modified_ms,
                size: fs_meta.len(),
                app,
                app_icon,
                folder,
                kind: if text("kind") == Some("clip") { Kind::Clip } else { Kind::Video },
                favorite: meta
                    .and_then(|m| m.get("favorite"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                youtube_id: text("youtube_video_id").map(str::to_string),
                thumb,
                duration_secs,
                resolution,
                tags: tags_of(meta),
                hosted: None,
                title: text("title").map(str::to_string),
                drive_id,
                name,
            }
        })
        .collect();
    let local: std::collections::HashSet<String> = items.iter().map(|item| item.name.clone()).collect();
    if let Some(map) = metadata.as_object() {
        items.extend(map.iter().filter(|(name, _)| !local.contains(*name)).filter_map(|(name, meta)| {
            let text = |key: &str| meta.get(key).and_then(Value::as_str);
            let hosted = match text("kind")? {
                "youtube_live" => Hosted::Live,
                "youtube_only" => Hosted::Uploaded,
                _ => return None,
            };
            let id = text("youtube_video_id").or_else(|| name.strip_prefix("yt_"))?.to_owned();
            let app = text("app").map(str::to_string);
            Some(VideoItem {
                name: name.clone(),
                path: PathBuf::new(),
                modified_ms: meta.get("created").and_then(Value::as_i64).map(|secs| secs * 1000),
                size: 0,
                app_icon: app_icon(dirs.as_ref(), app.as_deref()),
                app,
                folder: None,
                folder_id: None,
                kind: Kind::Video,
                favorite: meta.get("favorite").and_then(Value::as_bool).unwrap_or(false),
                thumb: youtube_thumb_path(&id).filter(|p| p.is_file()),
                youtube_id: Some(id),
                duration_secs: meta.get("duration_secs").and_then(Value::as_f64),
                resolution: None,
                tags: tags_of(Some(meta)),
                hosted: Some(hosted),
                title: text("title").map(str::to_string),
                drive_id: None,
            })
        }));
    }

    let storage_limit_bytes = find_key(&settings, "storage_limit_mb")
        .and_then(Value::as_u64)
        .map(|mb| mb * 1024 * 1024);
    let profile_photo = dirs
        .as_ref()
        .and_then(|d| std::fs::read_to_string(d.config.join("profile_photo.cache")).ok())
        .and_then(|url| decode_data_url(&url));
    let account_initial = ["drive_email", "google_email", "email"]
        .iter()
        .find_map(|key| find_key(&settings, key).and_then(Value::as_str))
        .and_then(|email| email.chars().next())
        .map(|c| c.to_ascii_uppercase());

    let tags = dirs
        .as_ref()
        .map(|d| read_json(&d.config.join("tags.json")))
        .and_then(|v| v.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|tag| {
            Some(Tag {
                id: tag.get("id")?.as_str()?.to_string(),
                name: tag.get("name")?.as_str()?.to_string(),
                color: tag
                    .get("color")
                    .and_then(Value::as_str)
                    .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok()),
            })
        })
        .collect();

    Library {
        root,
        items,
        folders,
        tags,
        storage_limit_bytes,
        profile_photo,
        account_initial,
    }
}
