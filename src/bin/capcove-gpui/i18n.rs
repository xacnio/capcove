//! UI text translation. English source strings are the lookup keys.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static TURKISH: AtomicBool = AtomicBool::new(false);
static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();

fn table() -> &'static HashMap<String, String> {
    TABLE.get_or_init(|| {
        let mut map: HashMap<String, String> = serde_json::from_str(include_str!("i18n/tr.json")).unwrap_or_default();
        map.extend(serde_json::from_str::<HashMap<String, String>>(include_str!("i18n/tr_extra.json")).unwrap_or_default());
        map
    })
}

pub fn set_language(code: &str) {
    TURKISH.store(code == "tr", Ordering::Relaxed);
}

/// Translates a fixed UI string, falling back to the English text.
pub fn t(text: &'static str) -> &'static str {
    if !TURKISH.load(Ordering::Relaxed) {
        return text;
    }
    table().get(text).map_or(text, String::as_str)
}

/// Same as [`t`] for runtime strings.
pub fn t_owned(text: &str) -> String {
    if !TURKISH.load(Ordering::Relaxed) {
        return text.to_owned();
    }
    table().get(text).cloned().unwrap_or_else(|| text.to_owned())
}

/// Uppercase with the Turkish dotted capital I when Turkish is active.
pub fn upper(text: &str) -> String {
    if TURKISH.load(Ordering::Relaxed) {
        text.replace('i', "İ").to_uppercase()
    } else {
        text.to_uppercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_parses() {
        assert!(table().len() > 500);
        assert_eq!(table().get("Cancel").map(String::as_str), Some("İptal"));
    }
}
