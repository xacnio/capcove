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
    "zap", "info", "x", "tune", "keyboard", "info-fill", "videocam", "high-quality", "replay",
    "live-tv", "volume-up", "sports-esports", "record-dot", "bell", "music-note", "storage",
    "shield", "google-drive", "github", "repo", "issue", "play-arrow", "bolt", "block",
    "info-outline", "pause", "replay-10", "forward-10", "volume-off", "volume-down", "md-fullscreen",
    "md-fullscreen-exit", "close", "unfold-more", "desktop-windows", "upload", "download", "cloud-upload", "external", "copy", "link", "calendar", "delete-outline", "mic", "apps", "calculate", "auto-awesome",
    "md-star", "balance", "compress", "workspace-premium", "gps-fixed", "groups", "explore", "apartment", "chat",
    "arrow-back", "md-check", "add", "aspect-ratio", "speed", "graphic-eq", "memory", "verified", "sync", "cleaning", "warning", "content-cut",
    "hud-dot", "hud-camera", "hud-square", "hud-controller", "hud-flame", "hud-target",
    "hud-history", "hud-rewind", "hud-bolt", "hud-sparkle", "hud-hourglass", "hud-mic",
    "hud-mic-alt", "hud-speaker", "hud-headset", "hud-star", "hud-heart", "hud-diamond",
    "hud-crown", "hud-shield", "hud-trophy", "hud-rocket", "hud-skull", "hud-ghost", "hud-swords",
    "wheel-save", "wheel-record", "wheel-stop", "wheel-buffer", "wheel-window", "wheel-area", "wheel-gallery",
    "wheel-settings", "wheel-back", "wheel-cursor", "wheel-speaker", "wheel-mic", "wheel-youtube", "wheel-live",
    "wheel-target", "wheel-gauge", "wheel-signal", "wheel-chip", "wheel-file", "wheel-folder", "wheel-globe",
    "wheel-controller",
);

pub const LOGO: &[u8] = include_bytes!("../../assets/logo.png");
pub const FLAG_GB: &[u8] = include_bytes!("flags/gb.svg");
pub const FLAG_TR: &[u8] = include_bytes!("flags/tr.svg");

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
