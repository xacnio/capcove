//! Settings → Shortcuts page.

use crate::i18n::t;
use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, KeyDownEvent, SharedString, Window};
use serde_json::{Map, Value};

use super::menus::edit_text;
use super::settings::{card_with, switch};
use super::{icon, CapcoveApp};
use crate::theme::*;

/// (kind, icon, label, hint)
const KINDS: [(&str, &str, &str, &str); 5] = [
    (
        "record_window",
        "window",
        "Record Window",
        "Pick a window to start recording it. Press the shortcut again to stop.",
    ),
    (
        "record_area",
        "crop",
        "Record Area",
        "Drag a rectangle to start recording that area. Press the shortcut again to stop.",
    ),
    (
        "record_monitor",
        "monitor",
        "Record Screen",
        "Starts recording the primary monitor immediately. Press the shortcut again to stop.",
    ),
    ("save_replay", "replay", "Save Replay", "Saves the last few minutes from the running replay buffer."),
    ("open_wheel", "layout-grid", "Shortcut Wheel", "Opens the on-screen radial wheel with all capture actions."),
];

/// Icon keys stored in settings and the asset each one shows.
const ICONS: [(&str, &str); 19] = [
    ("crop", "crop"),
    ("window", "window"),
    ("monitor", "monitor"),
    ("replay", "replay"),
    ("folder", "folder"),
    ("link", "link"),
    ("cloud", "cloud"),
    ("pencil", "pencil"),
    ("tag", "tag"),
    ("gear", "gear"),
    ("refresh", "refresh"),
    ("upload", "upload"),
    ("external", "external"),
    ("search", "search"),
    ("copy", "copy"),
    ("check", "check"),
    ("calendar", "calendar"),
    ("harddrive", "hard-drive"),
    ("layoutgrid", "layout-grid"),
];

const MENU_WIDTH: f32 = 288.;

/// Clip lengths a Save Replay shortcut can be limited to, in seconds; `None` saves the whole buffer.
const CLIP_SECONDS: [Option<u32>; 9] = [None, Some(30), Some(60), Some(120), Some(300), Some(600), Some(900), Some(1800), Some(3600)];

fn clip_seconds(slot: &Map<String, Value>) -> Option<u32> {
    slot.get("clip_seconds").and_then(Value::as_u64).map(|s| s as u32)
}

fn clip_label(seconds: Option<u32>) -> String {
    match seconds {
        Some(s) => capcove_engine::shortcuts::clip_length_label(s, t("min"), t("s")),
        None => t("All").to_owned(),
    }
}

fn slot_kind(slot: &Map<String, Value>) -> &str {
    let actions = slot.get("actions").and_then(Value::as_array);
    let has = |name: &str| actions.is_some_and(|list| list.iter().any(|a| a.as_str() == Some(name)));
    if has("save_replay") {
        "save_replay"
    } else if has("open_wheel") {
        "open_wheel"
    } else {
        slot.get("capture").and_then(Value::as_str).unwrap_or("record_window")
    }
}

fn set_kind(slot: &mut Map<String, Value>, kind: &str) {
    if matches!(kind, "save_replay" | "open_wheel") {
        slot.insert("actions".into(), Value::Array(vec![Value::from(kind)]));
    } else {
        slot.insert("capture".into(), Value::from(kind));
        slot.insert("actions".into(), Value::Array(Vec::new()));
    }
}

fn kind_info(kind: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    KINDS.iter().copied().find(|k| k.0 == kind).unwrap_or(KINDS[0])
}

fn default_icon(kind: &str) -> &'static str {
    match kind {
        "record_area" => "crop",
        "record_monitor" => "monitor",
        "save_replay" => "replay",
        "open_wheel" => "layoutgrid",
        _ => "window",
    }
}

/// Combo string in the format the backend parses, e.g. "Ctrl+Shift+R".
fn combo_from(event: &KeyDownEvent) -> Option<String> {
    let keystroke = &event.keystroke;
    let key = keystroke.key.as_str();
    if matches!(key, "shift" | "control" | "alt" | "platform" | "function" | "capslock") {
        return None;
    }
    let name = match key {
        "space" => "Space".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        _ if key.chars().count() == 1 => key.to_uppercase(),
        _ if key.len() > 1 && key.starts_with('f') && key[1..].chars().all(|c| c.is_ascii_digit()) => key.to_uppercase(),
        _ => {
            let mut chars = key.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    };
    let modifiers = &keystroke.modifiers;
    let mut parts: Vec<String> = Vec::new();
    if modifiers.control {
        parts.push("Ctrl".into());
    }
    if modifiers.alt {
        parts.push("Alt".into());
    }
    if modifiers.shift {
        parts.push("Shift".into());
    }
    if modifiers.platform {
        parts.push("Super".into());
    }
    parts.push(name);
    Some(parts.join("+"))
}

fn new_slot_id() -> String {
    fn base36(mut n: u128) -> String {
        const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut out = Vec::new();
        loop {
            out.push(DIGITS[(n % 36) as usize]);
            n /= 36;
            if n == 0 {
                break;
            }
        }
        out.reverse();
        String::from_utf8(out).unwrap_or_default()
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let random = base36(u128::from(now.subsec_nanos()).wrapping_mul(2_654_435_761) % 36u128.pow(5));
    format!("{}{random:0>5}", base36(now.as_millis()))
}

impl CapcoveApp {
    fn shortcut_slots(&self) -> Vec<Value> {
        self.settings.get(&["shortcuts"]).and_then(Value::as_array).cloned().unwrap_or_default()
    }

    fn update_shortcut(&mut self, id: &str, change: impl FnOnce(&mut Map<String, Value>)) {
        let mut slots = self.shortcut_slots();
        if let Some(Value::Object(slot)) =
            slots.iter_mut().find(|slot| slot.get("id").and_then(Value::as_str) == Some(id))
        {
            change(slot);
            self.set_setting(&["shortcuts"], Value::Array(slots));
        }
    }

    fn add_shortcut(&mut self) {
        let mut slots = self.shortcut_slots();
        let mut slot = Map::new();
        slot.insert("id".into(), Value::from(new_slot_id()));
        slot.insert("combo".into(), Value::from(""));
        slot.insert("capture".into(), Value::from("record_window"));
        slot.insert("actions".into(), Value::Array(Vec::new()));
        slot.insert("show_in_menu".into(), Value::Bool(false));
        slot.insert("label".into(), Value::from(""));
        slots.push(Value::Object(slot));
        self.set_setting(&["shortcuts"], Value::Array(slots));
    }

    fn remove_shortcut(&mut self, id: &str) {
        let slots: Vec<Value> = self
            .shortcut_slots()
            .into_iter()
            .filter(|slot| slot.get("id").and_then(Value::as_str) != Some(id))
            .collect();
        self.set_setting(&["shortcuts"], Value::Array(slots));
    }

    fn hotkey_field(&self, id: &str, combo: &str, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.hotkey_slot.as_deref() == Some(id) && self.hotkey_focus.is_focused(window);
        let slot_id = id.to_owned();
        let key_id = id.to_owned();
        let empty = combo.is_empty();
        div()
            .id(SharedString::from(format!("hotkey-{id}")))
            .when(editing, |s| s.track_focus(&self.hotkey_focus))
            .w(px(112.))
            .flex_none()
            .rounded(px(8.))
            .border_1()
            .border_color(if editing { c(ACCENT_500) } else { a(WHITE, 0.12) })
            .bg(a(WHITE, if editing { 0.14 } else { 0.08 }))
            .px(px(12.))
            .py(px(6.))
            .text_size(px(14.))
            .text_center()
            .cursor_pointer()
            .child(
                div()
                    .truncate()
                    .text_color(c(if empty { STONE_500 } else { STONE_100 }))
                    .child(if empty {
                        t("Click a shortcut field and press keys. Backspace to clear.").to_owned()
                    } else {
                        combo.to_owned()
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.hotkey_slot = Some(slot_id.clone());
                window.focus(&this.hotkey_focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if this.hotkey_slot.as_deref() != Some(key_id.as_str()) {
                    return;
                }
                cx.stop_propagation();
                let combo = match event.keystroke.key.as_str() {
                    "escape" => None,
                    "backspace" | "delete" => Some(String::new()),
                    _ => match combo_from(event) {
                        Some(combo) => Some(combo),
                        None => return,
                    },
                };
                if let Some(combo) = combo {
                    this.update_shortcut(&key_id, |slot| {
                        slot.insert("combo".into(), Value::from(combo));
                    });
                }
                this.hotkey_slot = None;
                window.blur();
                cx.notify();
            }))
            .into_any_element()
    }

    fn shortcut_menu(&self, slot: &Map<String, Value>, id: &str, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let kind = slot_kind(slot);
        let current_icon = slot
            .get("icon")
            .and_then(Value::as_str)
            .filter(|icon| !icon.is_empty())
            .unwrap_or(default_icon(kind))
            .to_owned();
        let show_in_menu = slot.get("show_in_menu").and_then(Value::as_bool).unwrap_or(false);
        let multi_monitor = slot.get("multi_monitor").and_then(Value::as_bool).unwrap_or(true);
        let label = slot.get("label").and_then(Value::as_str).unwrap_or_default().to_owned();
        let auto_label = kind_info(kind).2;
        let label_focused = self.shortcut_label_focus.is_focused(window);

        let toggle_row = |name: &'static str, key: &'static str, checked: bool, cx: &mut Context<Self>| {
            let slot_id = id.to_owned();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .py(px(10.))
                .border_t_1()
                .border_color(a(WHITE, 0.07))
                .child(div().text_size(px(14.)).text_color(c(STONE_200)).child(name))
                .child(switch(SharedString::from(format!("{key}-{id}")), checked).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.update_shortcut(&slot_id, |slot| {
                            slot.insert(key.into(), Value::Bool(!checked));
                        });
                        cx.notify();
                    },
                )))
                .into_any_element()
        };

        let icons: Vec<_> = ICONS.iter().map(|&(key, asset)| {
            let active = current_icon == key;
            let slot_id = id.to_owned();
            div()
                .id(SharedString::from(format!("icon-{key}")))
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .cursor_pointer()
                .when(active, |s| s.border_color(a(ACCENT_500, 0.6)).bg(a(ACCENT_500, 0.2)))
                .when(!active, |s| s.border_color(a(WHITE, 0.12)).bg(a(WHITE, 0.08)).hover(|s| s.border_color(c(STONE_500))))
                .child(icon(asset, 14., if active { ACCENT_400 } else { STONE_400 }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_shortcut(&slot_id, |slot| {
                        slot.insert("icon".into(), Value::from(key));
                    });
                    cx.notify();
                }))
        }).collect();

        let mut rows = vec![div()
            .py(px(10.))
            .child(div().mb(px(6.)).text_size(px(14.)).text_color(c(STONE_200)).child(t("Icon")))
            .child(div().flex().flex_wrap().gap(px(4.)).children(icons))
            .into_any_element()];
        if kind == "record_window" {
            rows.push(toggle_row(t("Multi-monitor"), "multi_monitor", multi_monitor, cx));
        }
        if kind == "save_replay" {
            let current = clip_seconds(slot);
            let chips: Vec<_> = CLIP_SECONDS.iter().map(|&seconds| {
                let active = current == seconds;
                let slot_id = id.to_owned();
                div()
                    .id(SharedString::from(format!("clip-{}", seconds.unwrap_or(0))))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(active, |s| s.border_color(a(ACCENT_500, 0.6)).bg(a(ACCENT_500, 0.2)).text_color(c(ACCENT_300)))
                    .when(!active, |s| {
                        s.border_color(a(WHITE, 0.12)).bg(a(WHITE, 0.08)).text_color(c(STONE_300)).hover(|s| s.border_color(c(STONE_500)))
                    })
                    .child(clip_label(seconds))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_shortcut(&slot_id, |slot| {
                            slot.insert("clip_seconds".into(), seconds.map_or(Value::Null, Value::from));
                        });
                        cx.notify();
                    }))
            }).collect();
            rows.push(
                div()
                    .py(px(10.))
                    .border_t_1()
                    .border_color(a(WHITE, 0.07))
                    .child(div().mb(px(2.)).text_size(px(14.)).text_color(c(STONE_200)).child(t("Clip Length")))
                    .child(div().mb(px(6.)).text_size(px(12.)).text_color(c(STONE_500)).child(t("How much of the buffer to save, counted back from now")))
                    .child(div().flex().flex_wrap().gap(px(4.)).children(chips))
                    .into_any_element(),
            );
        }
        rows.push(toggle_row(t("Show in tray menu"), "show_in_menu", show_in_menu, cx));
        if show_in_menu {
            let slot_id = id.to_owned();
            rows.push(
                div()
                    .py(px(10.))
                    .child(
                        div()
                            .id("shortcut-label")
                            .track_focus(&self.shortcut_label_focus)
                            .rounded(px(8.))
                            .border_1()
                            .border_color(if label_focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
                            .bg(a(WHITE, 0.08))
                            .px(px(12.))
                            .py(px(6.))
                            .text_size(px(14.))
                            .cursor_text()
                            .flex()
                            .items_center()
                            .when(label.is_empty(), |s| s.child(div().text_color(c(STONE_500)).child(auto_label)))
                            .when(!label.is_empty(), |s| s.child(div().text_color(c(STONE_100)).child(label.clone())))
                            .when(label_focused, |s| s.child(div().w(px(1.)).h(px(16.)).bg(c(STONE_100))))
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.shortcut_label_focus);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                                let mut text = label.clone();
                                if edit_text(&mut text, event, window, cx) {
                                    this.update_shortcut(&slot_id, |slot| {
                                        slot.insert("label".into(), Value::from(text));
                                    });
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            })),
                    )
                    .into_any_element(),
            );
        }

        let remove_id = id.to_owned();
        div()
            .w(px(MENU_WIDTH))
            .p(px(4.))
            .child(div().px(px(8.)).children(rows))
            .child(
                div()
                    .id("shortcut-remove")
                    .mt(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(a(RED_400, 0.8))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(RED_400, 0.1)).text_color(c(RED_400)))
                    .child(icon("delete-outline", 14., RED_400))
                    .child(t("Remove"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_shortcut(&remove_id);
                        this.settings_popover = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn shortcut_card(&self, slot: &Map<String, Value>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let id = slot.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let kind = slot_kind(slot).to_owned();
        let combo = slot.get("combo").and_then(Value::as_str).unwrap_or_default();

        let kinds: Vec<_> = KINDS.iter().map(|&(value, asset, _, _)| {
            let active = kind == value;
            let slot_id = id.clone();
            div()
                .id(SharedString::from(format!("kind-{id}-{value}")))
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(ACCENT_500)))
                .when(!active, |s| s.hover(|s| s.bg(a(WHITE, 0.07))))
                .child(icon(asset, 15., if active { STONE_950 } else { STONE_500 }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_shortcut(&slot_id, |slot| set_kind(slot, value));
                    cx.notify();
                }))
        }).collect();

        let menu_id = SharedString::from(format!("shortcut-menu-{id}"));
        let open = self.settings_popover.as_ref() == Some(&menu_id);
        let menu = open.then(|| self.shortcut_menu(slot, &id, window, cx));
        let menu_button = self.popover(
            menu_id.clone(),
            move |open| {
                div()
                    .id(menu_id.clone())
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .border_1()
                    .cursor_pointer()
                    .when(open, |s| s.border_color(c(STONE_500)).bg(a(WHITE, 0.08)))
                    .when(!open, |s| s.border_color(a(WHITE, 0.12)).bg(a(WHITE, 0.08)).hover(|s| s.border_color(c(STONE_500))))
                    .child(icon("tune", 15., if open { STONE_200 } else { STONE_400 }))
            },
            move || menu.unwrap_or_else(|| div().into_any_element()),
            cx,
        );

        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(12.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(a(WHITE, 0.04))
            .p(px(10.))
            .child(div().flex_none().flex().gap(px(2.)).rounded(px(8.)).bg(a(BLACK, 0.2)).p(px(2.)).children(kinds))
            .child(self.hotkey_field(&id, combo, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(c(STONE_500))
                    .child(match clip_seconds(slot).filter(|_| kind == "save_replay") {
                        Some(seconds) => t("Saves the last {} from the running replay buffer.").replace("{}", &clip_label(Some(seconds))),
                        None => t(kind_info(&kind).3).to_owned(),
                    }),
            )
            .child(menu_button)
            .into_any_element()
    }

    pub(super) fn shortcuts_page(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let slots = self.shortcut_slots();
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .id("add-shortcut")
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(ACCENT_400))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(ACCENT_300)))
                    .child(format!("+ {}", t("Add Shortcut")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.add_shortcut();
                        cx.notify();
                    })),
            )
            .child(self.toggle(&["hotkeys_enabled"], true, cx))
            .into_any_element();
        let body = if slots.is_empty() {
            div()
                .py(px(16.))
                .text_center()
                .text_size(px(12.))
                .text_color(c(STONE_600))
                .child(t("No shortcuts defined. Click Add Shortcut to create one."))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .py(px(8.))
                .children(slots.iter().filter_map(Value::as_object).map(|slot| self.shortcut_card(slot, window, cx)))
                .into_any_element()
        };
        vec![card_with(Some(t("Shortcuts")), Some(header), vec![body]).into_any_element()]
    }
}
