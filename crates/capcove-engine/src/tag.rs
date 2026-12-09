use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use crate::shared_json::SharedJson;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: String,
}

pub struct TagStore {
    store: SharedJson<Vec<Tag>>,
}

impl TagStore {
    pub fn load(config_dir: PathBuf) -> Self {
        Self { store: SharedJson::load(config_dir.join("tags.json")) }
    }

    pub fn get_all(&self) -> Vec<Tag> {
        self.store.read(Clone::clone)
    }

    pub fn edit_json(&self, f: impl FnOnce(&mut serde_json::Value)) -> std::io::Result<serde_json::Value> {
        self.store.edit_json(f)
    }

    pub fn save(&self, tags: Vec<Tag>) {
        self.store.edit(|store| *store = tags);
    }
}
