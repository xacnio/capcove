//! Read/write access to the shared `settings.json`.

use std::path::PathBuf;

use serde_json::{Map, Value};

/// Bumped on every save so long-lived parts (tray, shortcuts) can refresh.
pub static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub struct Settings {
    path: Option<PathBuf>,
    values: Map<String, Value>,
}

fn read(path: &PathBuf) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

/// Writes `value` at `path`, creating intermediate objects as needed.
/// `null` removes the key, matching how the desktop app omits unset options.
fn insert(map: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut node = map;
    for key in parents {
        let entry = node.entry(*key).or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        node = entry.as_object_mut().expect("just made an object");
    }
    if value.is_null() {
        node.shift_remove(*last);
    } else {
        node.insert((*last).to_owned(), value);
    }
}

impl Settings {
    pub fn load() -> Self {
        let path = std::env::var_os("APPDATA")
            .map(|dir| PathBuf::from(dir).join("dev.xacnio.capcove").join("settings.json"));
        let values = path.as_ref().map(read).unwrap_or_default();
        crate::i18n::set_language(values.get("language").and_then(Value::as_str).unwrap_or("en"));
        Self { path, values }
    }

    pub fn get(&self, path: &[&str]) -> Option<&Value> {
        let (first, rest) = path.split_first()?;
        rest.iter().try_fold(self.values.get(*first)?, |node, key| node.get(key))
    }

    pub fn bool(&self, path: &[&str], default: bool) -> bool {
        self.get(path).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn str(&self, path: &[&str]) -> Option<&str> {
        self.get(path).and_then(Value::as_str)
    }

    /// Patches one value on top of the file's current contents so keys
    /// written meanwhile by the desktop app are kept.
    pub fn set(&mut self, path: &[&str], value: Value) -> std::io::Result<()> {
        if path == ["language"] {
            crate::i18n::set_language(value.as_str().unwrap_or("en"));
        }
        insert(&mut self.values, path, value.clone());
        let Some(file) = &self.path else { return Ok(()) };
        if let Some(store) = crate::engine::store::<capcove_engine::config::ConfigStore>() {
            let saved = store.edit_json(|json| {
                if let Value::Object(map) = json {
                    insert(map, path, value);
                }
            })?;
            self.values = saved.as_object().cloned().unwrap_or_default();
        } else {
            let mut fresh = crate::jsonfile::read_object(file)?;
            insert(&mut fresh, path, value);
            crate::jsonfile::write(file, &Value::Object(fresh.clone()))?;
            self.values = fresh;
        }
        GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}
