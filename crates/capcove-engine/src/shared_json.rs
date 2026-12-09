//! JSON stores in the config folder that the UI also edits.
//!
//! Writes are atomic (temp file + rename) and keep the previous file as
//! `.bak`. Before every read or edit the file is reloaded when its mtime
//! changed, so edits made elsewhere are seen and never overwritten with a
//! stale copy. A file that exists but does not parse is copied aside and
//! never treated as empty data to save over.

use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// Replaces `path` atomically, keeping the old file as `<name>.bak`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let _ = std::fs::copy(path, sibling(path, "bak"));
    }
    let tmp = sibling(path, &format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn sibling(path: &Path, ext: &str) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.{ext}"))
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

enum Read<T> {
    Missing,
    Parsed(T),
    Corrupt,
}

/// Retries briefly in case another writer is mid-write.
fn read<T: DeserializeOwned>(path: &Path) -> Read<T> {
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Read::Missing,
            Err(_) => continue,
        };
        if let Ok(value) = serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            return Read::Parsed(value);
        }
    }
    Read::Corrupt
}

/// Reads `path`, copying an unparseable file aside before falling back to default.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    match read(path) {
        Read::Parsed(value) => value,
        Read::Missing => T::default(),
        Read::Corrupt => {
            let stamp = chrono::Utc::now().timestamp();
            let aside = sibling(path, &format!("corrupt-{stamp}"));
            let _ = std::fs::copy(path, &aside);
            log::error!("{} could not be parsed, kept a copy at {}", path.display(), aside.display());
            T::default()
        }
    }
}

struct Inner<T> {
    value: T,
    stamp: Option<SystemTime>,
}

pub struct SharedJson<T> {
    path: PathBuf,
    inner: Mutex<Inner<T>>,
}

impl<T: Serialize + DeserializeOwned + Default> SharedJson<T> {
    pub fn load(path: PathBuf) -> Self {
        let stamp = mtime(&path);
        let value = load(&path);
        Self { path, inner: Mutex::new(Inner { value, stamp }) }
    }

    /// Same as `load` but runs `migrate` on the loaded value.
    pub fn load_with(path: PathBuf, migrate: impl FnOnce(&mut T)) -> Self {
        let store = Self::load(path);
        migrate(&mut store.inner.lock().unwrap().value);
        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn refresh(&self, inner: &mut Inner<T>) {
        let stamp = mtime(&self.path);
        if stamp.is_none() || stamp == inner.stamp {
            return;
        }
        // A corrupt or vanished file keeps the in-memory copy.
        if let Read::Parsed(value) = read(&self.path) {
            inner.value = value;
        }
        inner.stamp = stamp;
    }

    /// Latest contents, held until the guard drops.
    pub fn lock(&self) -> Guard<'_, T> {
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner);
        Guard { inner, store: self, save: false }
    }

    /// Like `lock`, and saves when the guard drops.
    pub fn lock_mut(&self) -> Guard<'_, T> {
        let mut guard = self.lock();
        guard.save = true;
        guard
    }

    fn save(&self, inner: &mut Inner<T>) -> std::io::Result<()> {
        let saved = serde_json::to_vec_pretty(&inner.value)
            .map_err(std::io::Error::other)
            .and_then(|bytes| write_atomic(&self.path, &bytes));
        match &saved {
            Ok(()) => inner.stamp = mtime(&self.path),
            Err(e) => log::error!("saving {} failed: {e}", self.path.display()),
        }
        saved
    }

    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner);
        f(&inner.value)
    }

    /// Applies `f` on top of the file's latest contents and saves.
    pub fn edit<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.try_edit(f).0
    }

    /// Latest contents as JSON.
    pub fn read_json(&self) -> std::io::Result<serde_json::Value> {
        self.read(|value| serde_json::to_value(value).map_err(std::io::Error::other))
    }

    /// Edits the latest contents as JSON and saves. Nothing changes when the
    /// result no longer fits the stored type. Returns the saved contents.
    pub fn edit_json(&self, f: impl FnOnce(&mut serde_json::Value)) -> std::io::Result<serde_json::Value> {
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner);
        let mut json = serde_json::to_value(&inner.value).map_err(std::io::Error::other)?;
        f(&mut json);
        inner.value = serde_json::from_value(json).map_err(std::io::Error::other)?;
        self.save(&mut inner)?;
        serde_json::to_value(&inner.value).map_err(std::io::Error::other)
    }

    pub fn try_edit<R>(&self, f: impl FnOnce(&mut T) -> R) -> (R, std::io::Result<()>) {
        let mut inner = self.inner.lock().unwrap();
        self.refresh(&mut inner);
        let out = f(&mut inner.value);
        let saved = self.save(&mut inner);
        (out, saved)
    }
}

pub struct Guard<'a, T: Serialize + DeserializeOwned + Default> {
    inner: std::sync::MutexGuard<'a, Inner<T>>,
    store: &'a SharedJson<T>,
    save: bool,
}

impl<T: Serialize + DeserializeOwned + Default> std::ops::Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner.value
    }
}

impl<T: Serialize + DeserializeOwned + Default> std::ops::DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner.value
    }
}

impl<T: Serialize + DeserializeOwned + Default> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        if self.save {
            let _ = self.store.save(&mut self.inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("capcove-shared-json-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn external_edits_survive_a_local_edit() {
        let path = temp("external.json");
        let store: SharedJson<HashMap<String, i32>> = SharedJson::load(path.clone());
        store.edit(|m| m.insert("a".into(), 1));
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&path, r#"{"a":1,"b":2}"#).unwrap();
        store.edit(|m| m.insert("c".into(), 3));
        let saved: HashMap<String, i32> = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.len(), 3);
    }

    #[test]
    fn json_edit_keeps_the_file_when_it_no_longer_fits() {
        let path = temp("json-edit.json");
        let store: SharedJson<HashMap<String, i32>> = SharedJson::load(path.clone());
        store.edit_json(|v| v["a"] = 1.into()).unwrap();
        assert!(store.edit_json(|v| v["b"] = "text".into()).is_err());
        let saved: HashMap<String, i32> = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, HashMap::from([("a".to_string(), 1)]));
        assert_eq!(store.read(|m| m.len()), 1);
    }

    #[test]
    fn corrupt_file_is_copied_aside() {
        let path = temp("corrupt.json");
        std::fs::write(&path, "{\"a\":").unwrap();
        let value: HashMap<String, i32> = load(&path);
        assert!(value.is_empty());
        let dir = path.parent().unwrap();
        let kept = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("corrupt.json.corrupt-"));
        assert!(kept);
    }
}
