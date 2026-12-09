//! Safe read-modify-write for the JSON files shared with the recorder.
//!
//! A file that exists but does not parse is never treated as empty: it may be
//! half written by the recorder, so reads retry briefly and then fail, and the
//! caller skips its write instead of replacing the file with partial data.

use std::io::{Error, Result};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

const ATTEMPTS: u32 = 5;

/// `Ok(None)` when the file is missing.
pub fn read(path: &Path) -> Result<Option<Value>> {
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                last = Some(err);
                continue;
            }
        };
        match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
            Ok(value) => return Ok(Some(value)),
            Err(err) => last = Some(Error::other(err)),
        }
    }
    Err(Error::other(format!("{} is unreadable, left untouched: {}", path.display(), last.map(|e| e.to_string()).unwrap_or_default())))
}

/// Like [`read`] but the top level must be an object; missing gives an empty one.
pub fn read_object(path: &Path) -> Result<serde_json::Map<String, Value>> {
    match read(path)? {
        None => Ok(serde_json::Map::new()),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(Error::other(format!("{} is not an object, left untouched", path.display()))),
    }
}

/// Keeps the previous file as `.bak`, then replaces it atomically.
pub fn write(path: &Path, value: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    if path.exists() {
        let _ = std::fs::copy(path, path.with_extension("json.bak"));
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("capcove-jsonfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn missing_is_empty() {
        assert!(read_object(&temp("missing.json")).unwrap().is_empty());
    }

    #[test]
    fn corrupt_is_an_error_and_untouched() {
        let path = temp("corrupt.json");
        std::fs::write(&path, "{\"a\": 1, ").unwrap();
        assert!(read_object(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\": 1, ");
    }

    #[test]
    fn write_keeps_backup() {
        let path = temp("backup.json");
        write(&path, &serde_json::json!({ "a": 1 })).unwrap();
        write(&path, &serde_json::json!({ "a": 2 })).unwrap();
        assert_eq!(read_object(&path.with_extension("json.bak")).unwrap()["a"], 1);
        assert_eq!(read_object(&path).unwrap()["a"], 2);
    }
}
