//! Settings → Alerts: recording indicator, notifications and sound effects.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, PathPromptOptions, SharedString};
use serde_json::{json, Value};

use super::settings::{card, row, switch, SelectOption};
use super::{icon, CapcoveApp};
use crate::sound::{self, PRESETS};
use crate::theme::*;

const CORNERS: [(&str, bool, bool); 4] = [
    ("top_left", true, true),
    ("top_right", true, false),
    ("bottom_left", false, true),
    ("bottom_right", false, false),
];

struct Badge {
    label: &'static str,
    hint: &'static str,
    enabled: &'static [&'static str],
    icon: &'static [&'static str],
    default_icon: &'static str,
    choices: &'static [&'static str],
}

const BADGES: [Badge; 3] = [
    Badge {
        label: "Recording",
        hint: "Shown on screen while a recording is in progress",
        enabled: &["video", "hud_badges", "recording_enabled"],
        icon: &["video", "hud_badges", "recording_icon"],
        default_icon: "dot",
        choices: &[
            "dot", "camera", "square", "controller", "flame", "target", "star", "heart", "crown",
            "shield", "trophy", "skull", "ghost", "swords",
        ],
    },
    Badge {
        label: "Instant Replay",
        hint: "Shown on screen while the replay buffer is running",
        enabled: &["video", "hud_badges", "buffer_enabled"],
        icon: &["video", "hud_badges", "buffer_icon"],
        default_icon: "history",
        choices: &["history", "rewind", "bolt", "sparkle", "hourglass", "star", "rocket", "diamond"],
    },
    Badge {
        label: "Microphone",
        hint: "Shown on screen while your microphone is being recorded",
        enabled: &["video", "hud_badges", "mic_enabled"],
        icon: &["video", "hud_badges", "mic_icon"],
        default_icon: "mic",
        choices: &["mic", "mic_alt", "speaker", "headset"],
    },
];

const TOASTS: [(&str, &str, &[&str]); 5] = [
    ("Recording", "Screen/monitor/area recording started, stopped, discarded", &["video", "toast_categories", "recording"]),
    ("Session", "Recording of a specific game/app window started, stopped, discarded", &["video", "toast_categories", "session"]),
    ("Stream", "YouTube live stream started/ended", &["video", "toast_categories", "stream"]),
    ("Instant Replay", "Replay buffer started/stopped", &["video", "toast_categories", "buffer"]),
    ("Clips", "A clip was saved from the replay buffer", &["video", "toast_categories", "clip"]),
];

const SOUND_EVENTS: [(&str, &str, &str); 5] = [
    ("recording_started", "Recording started", "Plays when a recording begins"),
    ("recording_stopped", "Recording stopped", "Plays when a recording ends and is saved"),
    ("buffer_started", "Instant Replay started", "Plays when the replay buffer starts running"),
    ("buffer_stopped", "Instant Replay stopped", "Plays when the replay buffer stops running"),
    ("clip_saved", "Clip saved", "Plays when a replay buffer clip is saved"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum SoundKind {
    Preset,
    Windows,
    Custom,
}

fn hud_icon(key: &str) -> SharedString {
    SharedString::from(format!("hud-{}", key.replace('_', "-")))
}

/// Settings value for one sound event, with the desktop app's defaults filled in.
fn sound_setting(value: Option<&Value>) -> Value {
    let mut setting = value.cloned().unwrap_or_else(|| json!({}));
    if !setting.is_object() {
        setting = json!({});
    }
    if setting.get("enabled").and_then(Value::as_bool).is_none() {
        setting["enabled"] = Value::Bool(true);
    }
    if !setting.get("source").is_some_and(Value::is_object) {
        setting["source"] = json!({ "kind": "preset", "preset": "soft_ping" });
    }
    setting
}

impl CapcoveApp {
    fn corner_picker(&self, path: &'static [&'static str], cx: &mut Context<Self>) -> AnyElement {
        let current = self.settings.str(path).unwrap_or("top_right").to_owned();
        div()
            .relative()
            .w(px(80.))
            .h(px(56.))
            .flex_none()
            .rounded(px(6.))
            .border_1()
            .border_color(c(STONE_700))
            .bg(a(STONE_800, 0.4))
            .children(CORNERS.iter().map(|&(corner, top, left)| {
                let selected = current == corner;
                let offset = px(if selected { 2. } else { 4. });
                div()
                    .id(SharedString::from(format!("{}-{corner}", path.join("."))))
                    .absolute()
                    .when(top, |s| s.top(offset))
                    .when(!top, |s| s.bottom(offset))
                    .when(left, |s| s.left(offset))
                    .when(!left, |s| s.right(offset))
                    .size(px(if selected { 14. } else { 10. }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .when(selected, |s| {
                        s.bg(a(ACCENT_400, 0.4))
                            .child(div().size(px(10.)).rounded_full().bg(c(ACCENT_400)))
                    })
                    .when(!selected, |s| s.bg(c(STONE_600)).hover(|s| s.bg(c(STONE_400))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_setting(path, Value::String(corner.to_owned()));
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    fn icon_picker(&self, badge: &'static Badge, cx: &mut Context<Self>) -> AnyElement {
        let current = self.settings.str(badge.icon).unwrap_or(badge.default_icon).to_owned();
        let id = SharedString::from(badge.icon.join("."));
        let entity = cx.entity();
        let trigger_icon = hud_icon(&current);
        let popup_current = current.clone();
        self.popover(
            id.clone(),
            move |open| {
                div()
                    .id(id)
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .cursor_pointer()
                    .when(open, |s| s.border_color(c(ACCENT_400)).bg(c(STONE_800)))
                    .when(!open, |s| {
                        s.border_color(c(STONE_700)).bg(c(STONE_900)).hover(|s| s.border_color(c(STONE_600)))
                    })
                    .child(icon(&trigger_icon, 16., STONE_100))
            },
            move || {
                div()
                    .w(px(222.))
                    .p(px(8.))
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .children(badge.choices.iter().map(|&key| {
                        let selected = popup_current == key;
                        let entity = entity.clone();
                        div()
                            .id(key)
                            .size(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .cursor_pointer()
                            .when(selected, |s| s.bg(a(ACCENT_500, 0.2)).border_color(a(ACCENT_500, 0.5)))
                            .when(!selected, |s| s.border_color(gpui::transparent_black()).hover(|s| s.bg(c(STONE_800))))
                            .child(icon(&hud_icon(key), 14., if selected { ACCENT_300 } else { STONE_400 }))
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| {
                                    this.set_setting(badge.icon, Value::String(key.to_owned()));
                                    this.settings_popover = None;
                                    cx.notify();
                                });
                            })
                    }))
                    .into_any_element()
            },
            cx,
        )
    }

    pub(super) fn indicator_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = vec![row(
            "Recording indicator",
            Some("Corner of the screen for the on-screen \"recording\" dot"),
            vec![self.corner_picker(&["video", "hud_corner"], cx)],
        )];
        for badge in &BADGES {
            rows.push(row(
                badge.label,
                Some(badge.hint),
                vec![div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(self.icon_picker(badge, cx))
                    .child(self.toggle(badge.enabled, true, cx))
                    .into_any_element()],
            ));
        }
        vec![card(Some("Recording Indicator"), rows).into_any_element()]
    }

    pub(super) fn notifications_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = vec![row(
            "Notifications",
            Some("Corner of the screen for on-screen notifications (recording started/stopped, errors)"),
            vec![self.corner_picker(&["video", "toast_corner"], cx)],
        )];
        for &(label, hint, path) in &TOASTS {
            rows.push(row(label, Some(hint), vec![self.toggle(path, true, cx)]));
        }
        vec![card(Some("Notifications"), rows).into_any_element()]
    }

    fn sound_row(&self, key: &'static str, label: &'static str, hint: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let setting = sound_setting(self.settings.get(&["sound_effects", key]));
        let source = setting["source"].clone();
        let enabled = setting["enabled"].as_bool().unwrap_or(true);
        let path = source.get("path").and_then(Value::as_str).unwrap_or_default().to_owned();
        let windows_dir = self
            .windows_sounds
            .first()
            .and_then(|(_, file)| file.parent())
            .map(|dir| dir.to_string_lossy().to_lowercase());
        let kind = match source.get("kind").and_then(Value::as_str) {
            Some("custom") if windows_dir.as_ref().is_some_and(|dir| !path.is_empty() && path.to_lowercase().starts_with(dir.as_str())) => SoundKind::Windows,
            Some("custom") => SoundKind::Custom,
            _ => SoundKind::Preset,
        };

        let write = move |this: &mut CapcoveApp, enabled: bool, source: Value| {
            this.set_setting(&["sound_effects", key], json!({ "enabled": enabled, "source": source }));
        };

        let first_windows = self.windows_sounds.first().map(|(_, file)| file.to_string_lossy().into_owned());
        let mut kinds: Vec<SelectOption> = vec![(
            "Preset".into(),
            kind == SoundKind::Preset,
            Rc::new(move |this: &mut CapcoveApp| write(this, enabled, json!({ "kind": "preset", "preset": PRESETS[0].0 }))),
        )];
        if let Some(first) = first_windows {
            kinds.push((
                "Windows sound".into(),
                kind == SoundKind::Windows,
                Rc::new(move |this: &mut CapcoveApp| write(this, enabled, json!({ "kind": "custom", "path": first }))),
            ));
        }
        kinds.push((
            "Custom file…".into(),
            kind == SoundKind::Custom,
            Rc::new(move |this: &mut CapcoveApp| write(this, enabled, json!({ "kind": "custom", "path": "" }))),
        ));
        let kind_label = match kind {
            SoundKind::Preset => "Preset",
            SoundKind::Windows => "Windows sound",
            SoundKind::Custom => "Custom file…",
        };
        let kind_select = self.select(SharedString::from(format!("sound-kind-{key}")), 128., kind_label.into(), kinds, cx);

        let detail = match kind {
            SoundKind::Preset => {
                let preset = source.get("preset").and_then(Value::as_str).unwrap_or("soft_ping").to_owned();
                let current = PRESETS.iter().find(|(id, _)| *id == preset).map_or("Soft Ping", |(_, name)| name);
                let options = PRESETS
                    .iter()
                    .map(|&(id, name)| {
                        let pick: Rc<dyn Fn(&mut CapcoveApp)> =
                            Rc::new(move |this: &mut CapcoveApp| write(this, enabled, json!({ "kind": "preset", "preset": id })));
                        (SharedString::from(name), id == preset, pick)
                    })
                    .collect();
                self.select(SharedString::from(format!("sound-preset-{key}")), 176., current.into(), options, cx)
            }
            SoundKind::Windows => {
                let current = self
                    .windows_sounds
                    .iter()
                    .find(|(_, file)| file.to_string_lossy().eq_ignore_ascii_case(&path))
                    .map_or_else(|| path.clone(), |(name, _)| name.clone());
                let options = self
                    .windows_sounds
                    .iter()
                    .map(|(name, file)| {
                        let file = file.to_string_lossy().into_owned();
                        let selected = file.eq_ignore_ascii_case(&path);
                        let pick: Rc<dyn Fn(&mut CapcoveApp)> =
                            Rc::new(move |this: &mut CapcoveApp| write(this, enabled, json!({ "kind": "custom", "path": file })));
                        (SharedString::from(name.clone()), selected, pick)
                    })
                    .collect();
                self.select(SharedString::from(format!("sound-windows-{key}")), 176., current.into(), options, cx)
            }
            SoundKind::Custom => {
                let name = PathBuf::from(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .filter(|_| !path.is_empty())
                    .unwrap_or_else(|| "Browse".into());
                div()
                    .id(SharedString::from(format!("sound-browse-{key}")))
                    .w(px(176.))
                    .flex_none()
                    .rounded(px(8.))
                    .px(px(14.))
                    .py(px(6.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_200))
                    .bg(c(STONE_800))
                    .hover(|s| s.bg(c(STONE_700)))
                    .cursor_pointer()
                    .child(div().truncate().child(name))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let picked = cx.prompt_for_paths(PathPromptOptions {
                            files: true,
                            directories: false,
                            multiple: false,
                            prompt: None,
                        });
                        cx.spawn(async move |this, cx| {
                            let Ok(Ok(Some(paths))) = picked.await else { return };
                            let Some(file) = paths.into_iter().next() else { return };
                            let file = file.to_string_lossy().into_owned();
                            this.update(cx, |this, cx| {
                                write(this, enabled, json!({ "kind": "custom", "path": file }));
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    }))
                    .into_any_element()
            }
        };

        let preview_source = source.clone();
        let preview = div()
            .id(SharedString::from(format!("sound-preview-{key}")))
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(c(STONE_800))
            .cursor_pointer()
            .hover(|s| s.bg(c(STONE_700)))
            .child(icon("play-arrow", 16., STONE_300))
            .on_click(move |_, _, _| {
                match preview_source.get("kind").and_then(Value::as_str) {
                    Some("custom") => {
                        if let Some(file) = preview_source.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
                            sound::preview(sound::Source::File(file.into()));
                        }
                    }
                    _ => {
                        let preset = preview_source.get("preset").and_then(Value::as_str).unwrap_or("soft_ping");
                        sound::preview(sound::Source::Preset(preset.to_owned()));
                    }
                }
            })
            .into_any_element();

        let toggle = switch(SharedString::from(format!("sound-enabled-{key}")), enabled)
            .on_click(cx.listener(move |this, _, _, cx| {
                write(this, !enabled, source.clone());
                cx.notify();
            }))
            .into_any_element();

        row(label, Some(hint), vec![kind_select, detail, preview, toggle])
    }

    pub(super) fn sounds_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = SOUND_EVENTS
            .iter()
            .map(|&(key, label, hint)| self.sound_row(key, label, hint, cx))
            .collect();
        vec![card(Some("Sound Effects"), rows).into_any_element()]
    }
}
