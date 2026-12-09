use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("icons/", $name, ".svg")))),*
        ];
    };
}

icons!(
    "arrow-up", "arrow-up-down", "check", "chevron-down", "chevron-up", "chevron-left", "chevron-right",
    "cloud", "crop", "crop-free", "donut", "film-plus", "folder", "folders", "fullscreen",
    "gear", "grid-large", "grid-small", "grid-xl", "grid-xxl", "hard-drive", "layout-grid",
    "monitor", "more-vertical", "pencil", "play", "refresh", "rows", "search", "star",
    "star-fill", "tag", "win-close", "win-max", "win-min", "win-restore", "window", "youtube",
    "zap", "info", "x",
);

pub const LOGO: &[u8] = include_bytes!("../../assets/logo.png");

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}
