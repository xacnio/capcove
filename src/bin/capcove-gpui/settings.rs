//! Read/write access to the shared `settings.json`.

use std::path::PathBuf;

use serde_json::{Map, Value};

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

impl Settings {
    pub fn load() -> Self {
        let path = std::env::var_os("APPDATA")
            .map(|dir| PathBuf::from(dir).join("dev.xacnio.capcove").join("settings.json"));
        let values = path.as_ref().map(read).unwrap_or_default();
        Self { path, values }
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.values.get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Value::as_str)
    }

    /// Patches one key on top of the file's current contents so other keys
    /// written meanwhile by the desktop app are kept.
    pub fn set(&mut self, key: &str, value: Value) -> std::io::Result<()> {
        self.values.insert(key.to_owned(), value.clone());
        let Some(path) = &self.path else { return Ok(()) };
        let mut fresh = read(path);
        fresh.insert(key.to_owned(), value);
        let text = serde_json::to_string_pretty(&Value::Object(fresh.clone()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        self.values = fresh;
        Ok(())
    }
}
