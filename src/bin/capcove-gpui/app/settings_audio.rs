//! Settings → Recording Audio page.

use crate::i18n::{t, upper};
use std::rc::Rc;
use std::time::Duration;

use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, KeyDownEvent, SharedString, Stateful, Window};
use serde_json::{Map, Value};

use super::menus::edit_text;
use super::settings::{card_with, Page, SelectOption};
use super::settings_capture::option_list;
use super::{icon, CapcoveApp, View};
use crate::audio_devices::{self, Device};
use crate::theme::*;

const SOURCES: &[&str] = &["video", "audio", "sources"];
const MIX_HINT: &str = "Mix = the first audio track — what a YouTube live stream and an uploaded video's players actually play. Sources without the Mix tag still get their own separate track, they just stay out of the first one.";

fn text(source: &Value, key: &str) -> String {
    source.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn flag(source: &Value, key: &str) -> bool {
    source.get(key).and_then(Value::as_bool).unwrap_or(true)
}

fn kind(source: &Value) -> String {
    text(source, "kind")
}

/// A renamed track keeps its name when the device changes; a default one follows the device.
fn label_for_switch(existing: &str, previous_device: Option<&str>, new_device: Option<&str>) -> String {
    let customized = !existing.is_empty() && existing != previous_device.unwrap_or_default();
    if customized { existing.to_owned() } else { new_device.unwrap_or_default().to_owned() }
}

fn checkbox(checked: bool) -> Div {
    div()
        .mt(px(2.))
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .when(checked, |s| s.bg(c(ACCENT_500)).border_color(c(ACCENT_500)).child(icon("check", 12., WHITE)))
        .when(!checked, |s| s.border_color(c(STONE_600)).bg(a(WHITE, 0.05)))
}

fn mix_chip(id: SharedString, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .rounded_full()
        .border_1()
        .px(px(8.))
        .py(px(2.))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .when(on, |s| s.border_color(a(ACCENT_500, 0.5)).bg(a(ACCENT_500, 0.15)).text_color(c(ACCENT_300)))
        .when(!on, |s| {
            s.border_color(a(WHITE, 0.12)).bg(a(WHITE, 0.05)).text_color(c(STONE_600)).hover(|s| s.border_color(c(STONE_600)))
        })
        .child(t("Mix"))
}

fn info_box() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .rounded(px(8.))
        .border_1()
        .border_color(a(WHITE, 0.07))
        .bg(a(BLACK, 0.2))
        .px(px(12.))
        .py(px(10.))
}

impl CapcoveApp {
    /// Loads the device lists and keeps the app list fresh while the Audio page is shown.
    pub(super) fn start_audio_poll(&mut self, cx: &mut Context<Self>) {
        self.audio_poll = cx.spawn(async move |this, cx| {
            let devices = cx
                .background_spawn(async { (audio_devices::list(false), audio_devices::list(true)) })
                .await;
            if this
                .update(cx, |this, cx| {
                    (this.audio_outputs, this.audio_inputs) = devices;
                    this.audio_loaded = true;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            loop {
                let apps = cx.background_spawn(async { audio_devices::active_apps() }).await;
                let keep = this.update(cx, |this, cx| {
                    for exe in apps {
                        if !this.audio_apps.iter().any(|seen| seen.eq_ignore_ascii_case(&exe)) {
                            this.audio_apps.push(exe);
                            cx.notify();
                        }
                    }
                    this.view == View::Settings && this.settings_page == Page::Audio
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(4)).await;
            }
        });
    }

    fn audio_sources(&self) -> Vec<Value> {
        self.settings.get(SOURCES).and_then(Value::as_array).cloned().unwrap_or_default()
    }

    fn set_audio_sources(&mut self, sources: Vec<Value>) {
        self.set_setting(SOURCES, Value::Array(sources));
    }

    fn edit_source(&mut self, ix: usize, change: impl FnOnce(&mut Map<String, Value>)) {
        let mut sources = self.audio_sources();
        if let Some(Value::Object(source)) = sources.get_mut(ix) {
            change(source);
            self.set_audio_sources(sources);
        }
    }

    fn devices_for(&self, kind: &str) -> &[Device] {
        if kind == "microphone" { &self.audio_inputs } else { &self.audio_outputs }
    }

    fn device_label(&self, kind: &str, id: &str) -> Option<String> {
        self.devices_for(kind).iter().find(|d| d.id == id).map(|d| d.label.clone())
    }

    fn set_primary_device(&mut self, kind: &str, device_id: &str) {
        let mut sources = self.audio_sources();
        let ix = sources.iter().position(|s| self::kind(s) == kind);
        let existing = ix.and_then(|ix| sources.get(ix)).cloned();
        let previous = existing.as_ref().and_then(|s| self.device_label(kind, &text(s, "device_id")));
        let label = label_for_switch(
            &existing.as_ref().map(|s| text(s, "label")).unwrap_or_default(),
            previous.as_deref(),
            self.device_label(kind, device_id).as_deref(),
        );
        let mut entry = existing.and_then(|s| s.as_object().cloned()).unwrap_or_default();
        entry.insert("kind".into(), Value::from(kind));
        entry.insert("device_id".into(), Value::from(device_id));
        entry.insert("label".into(), Value::from(label));
        entry.insert("enabled".into(), Value::Bool(true));
        match ix {
            Some(ix) => sources[ix] = Value::Object(entry),
            None => sources.push(Value::Object(entry)),
        }
        self.set_audio_sources(sources);
    }

    fn set_extra_device(&mut self, ix: usize, device_id: &str) {
        let Some(source) = self.audio_sources().get(ix).cloned() else { return };
        let kind = kind(&source);
        let previous = self.device_label(&kind, &text(&source, "device_id"));
        let label = label_for_switch(&text(&source, "label"), previous.as_deref(), self.device_label(&kind, device_id).as_deref());
        self.edit_source(ix, |s| {
            s.insert("device_id".into(), Value::from(device_id));
            s.insert("label".into(), Value::from(label));
        });
    }

    fn toggle_app(&mut self, exe: &str, name: &str) {
        let mut sources = self.audio_sources();
        let found = sources
            .iter()
            .position(|s| kind(s) == "application" && text(s, "exe").eq_ignore_ascii_case(exe));
        match found {
            Some(ix) => {
                sources.remove(ix);
            }
            None => {
                let mut entry = Map::new();
                entry.insert("kind".into(), Value::from("application"));
                entry.insert("exe".into(), Value::from(exe));
                entry.insert("label".into(), Value::from(name));
                entry.insert("enabled".into(), Value::Bool(true));
                sources.push(Value::Object(entry));
            }
        }
        self.set_audio_sources(sources);
    }

    /// Inline, borderless field renaming the track of source `ix`.
    fn track_name(&self, ix: usize, value: String, placeholder: String, enabled: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = enabled && self.audio_label_target == Some(ix) && self.audio_label_focus.is_focused(window);
        div()
            .id(SharedString::from(format!("track-name-{ix}")))
            .when(focused, |s| s.track_focus(&self.audio_label_focus))
            .flex()
            .items_center()
            .min_w(px(0.))
            .text_size(px(14.))
            .when(enabled, |s| s.cursor_text())
            .child(
                div()
                    .truncate()
                    .when(value.is_empty(), |s| s.text_color(c(STONE_500)).child(placeholder))
                    .when(!value.is_empty(), |s| {
                        s.when(enabled, |s| s.font_weight(FontWeight::MEDIUM).text_color(c(STONE_100)))
                            .when(!enabled, |s| s.text_color(c(STONE_400)))
                            .child(value.clone())
                    }),
            )
            .when(focused, |s| s.child(div().flex_none().w(px(1.)).h(px(16.)).bg(c(STONE_100))))
            .when(enabled, |s| {
                s.on_click(cx.listener(move |this, _, window, cx| {
                    this.audio_label_target = Some(ix);
                    window.focus(&this.audio_label_focus);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if this.audio_label_target != Some(ix) {
                        return;
                    }
                    let mut text = value.clone();
                    if event.keystroke.key == "enter" {
                        window.blur();
                    } else if edit_text(&mut text, event, window, cx) {
                        this.edit_source(ix, |s| {
                            s.insert("label".into(), Value::from(text));
                        });
                    } else {
                        return;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    fn device_picker(&self, id: SharedString, current: String, options: Vec<SelectOption>, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let popover_id = id.clone();
        let trigger = move |open: bool| {
            div()
                .id(id.clone())
                .mt(px(4.))
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(if open { c(ACCENT_500) } else { a(WHITE, 0.12) })
                .bg(a(WHITE, 0.08))
                .px(px(12.))
                .py(px(4.))
                .text_size(px(12.))
                .text_color(c(STONE_500))
                .when(enabled, |s| s.cursor_pointer())
                .when(!enabled, |s| s.opacity(0.4))
                .child(div().min_w(px(0.)).truncate().child(current.clone()))
                .child(icon("chevron-down", 12., STONE_500))
        };
        if !enabled {
            return trigger(false).into_any_element();
        }
        div()
            .w_full()
            .child(self.popover(popover_id, trigger, move || option_list(entity, options, 320.), cx))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn device_row(
        &self,
        icon_name: &'static str,
        ix: Option<usize>,
        on: bool,
        name: String,
        placeholder: String,
        picker: AnyElement,
        trailing: Vec<AnyElement>,
        toggle: Rc<dyn Fn(&mut CapcoveApp)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name_element = match ix {
            Some(ix) => self.track_name(ix, name, placeholder, on, window, cx),
            None => div()
                .truncate()
                .text_size(px(14.))
                .text_color(c(STONE_500))
                .child(placeholder)
                .into_any_element(),
        };
        div()
            .flex()
            .items_start()
            .gap(px(12.))
            .rounded(px(8.))
            .px(px(12.))
            .py(px(10.))
            .bg(if on { a(BLACK, 0.3) } else { a(BLACK, 0.16) })
            .child(
                div()
                    .id(SharedString::from(format!("device-check-{icon_name}-{}", ix.map_or(-1, |ix| ix as i64))))
                    .cursor_pointer()
                    .child(checkbox(on))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        toggle(this);
                        cx.notify();
                    })),
            )
            .child(div().mt(px(2.)).child(icon(icon_name, 16., if on { STONE_300 } else { STONE_600 })))
            .child(div().flex_1().min_w(px(0.)).child(name_element).child(picker))
            .children(trailing)
            .into_any_element()
    }

    pub(super) fn primary_row(&self, kind: &'static str, label: &'static str, icon_name: &'static str, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let sources = self.audio_sources();
        let ix = sources.iter().position(|s| self::kind(s) == kind);
        let source = ix.map(|ix| &sources[ix]);
        let on = source.is_some();
        let current_id = source.map(|s| text(s, "device_id")).unwrap_or_default();
        let devices = self.devices_for(kind);
        let default_label = match devices.iter().find(|d| d.is_default) {
            Some(device) => format!("{} ({})", t("Default device"), device.label),
            None => t("Default device").to_owned(),
        };
        let current = if current_id.is_empty() {
            default_label.clone()
        } else {
            self.device_label(kind, &current_id).unwrap_or_else(|| current_id.clone())
        };
        let mut options: Vec<SelectOption> = vec![(
            default_label.into(),
            current_id.is_empty(),
            Rc::new(move |this: &mut CapcoveApp| this.set_primary_device(kind, "")),
        )];
        options.extend(devices.iter().map(|device| {
            let id = device.id.clone();
            let selected = device.id == current_id;
            let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| this.set_primary_device(kind, &id));
            (SharedString::from(device.label.clone()), selected, pick)
        }));
        let picker = self.device_picker(SharedString::from(format!("device-{kind}")), current, options, on, cx);
        let separate = self.settings.bool(&["video", "audio", "separate_tracks"], true);
        let mut trailing = Vec::new();
        if let (Some(ix), true) = (ix, separate) {
            let mix = source.is_none_or(|s| flag(s, "main_mix"));
            trailing.push(
                mix_chip(SharedString::from(format!("mix-{kind}")), mix)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_source(ix, |s| {
                            s.insert("main_mix".into(), Value::Bool(!mix));
                        });
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let toggle: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| match ix {
            Some(ix) => {
                let mut sources = this.audio_sources();
                sources.remove(ix);
                this.set_audio_sources(sources);
            }
            None => this.set_primary_device(kind, ""),
        });
        let name = source.map(|s| text(s, "label")).unwrap_or_default();
        self.device_row(icon_name, ix, on, name, t(label).into(), picker, trailing, toggle, window, cx)
    }

    fn extra_rows(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sources = self.audio_sources();
        let separate = self.settings.bool(&["video", "audio", "separate_tracks"], true);
        let first = |k: &str| sources.iter().position(|s| kind(s) == k);
        sources
            .iter()
            .enumerate()
            .filter(|(ix, s)| {
                let k = kind(s);
                (k == "system_output" || k == "microphone") && Some(*ix) != first(&k)
            })
            .map(|(ix, source)| {
                let k = kind(source);
                let on = flag(source, "enabled");
                let device_id = text(source, "device_id");
                let devices = self.devices_for(&k);
                let current = devices
                    .iter()
                    .find(|d| d.id == device_id)
                    .map(|d| d.label.clone())
                    .unwrap_or_else(|| Some(text(source, "label")).filter(|l| !l.is_empty()).unwrap_or(device_id.clone()));
                let options: Vec<SelectOption> = devices
                    .iter()
                    .map(|device| {
                        let id = device.id.clone();
                        let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| this.set_extra_device(ix, &id));
                        (SharedString::from(device.label.clone()), device.id == device_id, pick)
                    })
                    .collect();
                let picker = self.device_picker(SharedString::from(format!("device-extra-{ix}")), current, options, true, cx);
                let mut trailing = Vec::new();
                if on && separate {
                    let mix = flag(source, "main_mix");
                    trailing.push(
                        mix_chip(SharedString::from(format!("mix-extra-{ix}")), mix)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_source(ix, |s| {
                                    s.insert("main_mix".into(), Value::Bool(!mix));
                                });
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
                trailing.push(
                    div()
                        .id(SharedString::from(format!("remove-extra-{ix}")))
                        .mt(px(2.))
                        .flex_none()
                        .rounded(px(4.))
                        .p(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(a(WHITE, 0.07)))
                        .child(icon("close", 14., STONE_600))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut sources = this.audio_sources();
                            sources.remove(ix);
                            this.set_audio_sources(sources);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
                let toggle: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| {
                    this.edit_source(ix, |s| {
                        s.insert("enabled".into(), Value::Bool(!on));
                    })
                });
                let icon_name = if k == "microphone" { "mic" } else { "desktop-windows" };
                self.device_row(icon_name, Some(ix), on, text(source, "label"), device_id.clone(), picker, trailing, toggle, window, cx)
            })
            .collect()
    }

    fn add_device_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let devices = self
            .audio_outputs
            .iter()
            .map(|d| ("system_output", d))
            .chain(self.audio_inputs.iter().map(|d| ("microphone", d)));
        div()
            .rounded(px(8.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(a(WHITE, 0.08))
            .p(px(4.))
            .child(div().px(px(8.)).py(px(4.)).text_size(px(12.)).text_color(c(STONE_500)).child(t("Pick a device…")))
            .children(devices.enumerate().map(|(n, (kind, device))| {
                let (id, label) = (device.id.clone(), device.label.clone());
                div()
                    .id(("add-device", n))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(13.))
                    .text_color(c(STONE_200))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.14)))
                    .child(icon(if kind == "microphone" { "mic" } else { "volume-up" }, 14., STONE_400))
                    .child(div().truncate().child(device.label.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut sources = this.audio_sources();
                        let mut entry = Map::new();
                        entry.insert("kind".into(), Value::from(kind));
                        entry.insert("device_id".into(), Value::from(id.clone()));
                        entry.insert("label".into(), Value::from(label.clone()));
                        entry.insert("enabled".into(), Value::Bool(true));
                        sources.push(Value::Object(entry));
                        this.set_audio_sources(sources);
                        this.audio_adding = false;
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    fn app_rows(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sources = self.audio_sources();
        let separate = self.settings.bool(&["video", "audio", "separate_tracks"], true);
        let find = |exe: &str| {
            sources
                .iter()
                .position(|s| kind(s) == "application" && text(s, "exe").eq_ignore_ascii_case(exe))
        };
        let mut rows: Vec<(String, String, bool)> = self
            .audio_apps
            .iter()
            .map(|exe| {
                let name = find(exe).map(|ix| text(&sources[ix], "label")).filter(|l| !l.is_empty()).unwrap_or(exe.clone());
                (exe.clone(), name, true)
            })
            .collect();
        for source in sources.iter().filter(|s| kind(s) == "application") {
            let exe = text(source, "exe");
            if !self.audio_apps.iter().any(|running| running.eq_ignore_ascii_case(&exe)) {
                let label = text(source, "label");
                rows.push((exe.clone(), if label.is_empty() { exe } else { label }, false));
            }
        }
        rows.into_iter()
            .map(|(exe, name, running)| {
                let ix = find(&exe);
                let checked = ix.is_some();
                let toggle_exe = exe.clone();
                let toggle_name = name.clone();
                let label = match ix {
                    Some(ix) => self.track_name(ix, name.clone(), exe.clone(), true, window, cx),
                    None => div().truncate().text_size(px(14.)).text_color(c(STONE_400)).child(name.clone()).into_any_element(),
                };
                let mix = ix.is_some_and(|ix| flag(&sources[ix], "main_mix"));
                div()
                    .id(SharedString::from(format!("app-{}", exe.to_lowercase())))
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .rounded(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .cursor_pointer()
                    .bg(if checked { a(BLACK, 0.3) } else { a(BLACK, 0.16) })
                    .when(!checked, |s| s.hover(|s| s.bg(a(WHITE, 0.06))))
                    .when(!running, |s| s.opacity(0.6))
                    .child(checkbox(checked))
                    .child(div().mt(px(2.)).child(icon("apps", 17., if checked { STONE_300 } else { STONE_600 })))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(label)
                            .child(div().truncate().text_size(px(11.)).text_color(c(STONE_600)).child(exe.clone())),
                    )
                    .when_some(ix.filter(|_| separate), |s, ix| {
                        s.child(mix_chip(SharedString::from(format!("mix-app-{ix}")), mix).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.edit_source(ix, |s| {
                                    s.insert("main_mix".into(), Value::Bool(!mix));
                                });
                                cx.stop_propagation();
                                cx.notify();
                            },
                        )))
                    })
                    .when(!running, |s| {
                        s.child(
                            div()
                                .flex_none()
                                .rounded(px(4.))
                                .bg(a(WHITE, 0.08))
                                .px(px(6.))
                                .py(px(2.))
                                .text_size(px(10.))
                                .text_color(c(STONE_500))
                                .child(t("not running")),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_app(&toggle_exe, &toggle_name);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn audio_page(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let separate = self.settings.bool(&["video", "audio", "separate_tracks"], true);
        let game_mix = self.settings.bool(&["video", "audio", "game_track_main_mix"], true);
        let sources = self.audio_sources();

        let refresh = div()
            .id("audio-refresh")
            .rounded(px(4.))
            .bg(a(WHITE, 0.08))
            .px(px(8.))
            .py(px(4.))
            .text_size(px(12.))
            .font_weight(FontWeight::NORMAL)
            .text_color(c(STONE_300))
            .cursor_pointer()
            .hover(|s| s.bg(a(WHITE, 0.14)))
            .child(if self.audio_loaded { t("Refresh") } else { "…" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio_loaded = false;
                this.start_audio_poll(cx);
                cx.notify();
            }))
            .into_any_element();

        let separate_box = info_box()
            .child(
                div()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(14.))
                            .text_color(c(STONE_200))
                            .child(icon("sports-esports", 15., STONE_400))
                            .child(t("Separate audio tracks")),
                    )
                    .child(div().mt(px(2.)).text_size(px(12.)).text_color(c(STONE_500)).child(if separate {
                        t("Each source gets its own track and the first track is your Mix. Game sessions also get a dedicated Game track, removed from System Audio so nothing doubles (default output device only).")
                    } else {
                        t("Everything is mixed into a single audio track.")
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(separate, |s| {
                        s.child(mix_chip("mix-game".into(), game_mix).on_click(cx.listener(move |this, _, _, cx| {
                            this.set_setting(&["video", "audio", "game_track_main_mix"], Value::Bool(!game_mix));
                            cx.notify();
                        })))
                    })
                    .child(self.toggle(&["video", "audio", "separate_tracks"], true, cx)),
            );

        let game_only = info_box()
            .child(
                div()
                    .min_w(px(0.))
                    .child(div().text_size(px(14.)).text_color(c(STONE_200)).child(t("Game audio only (in game sessions)")))
                    .child(div().mt(px(2.)).text_size(px(12.)).text_color(c(STONE_500)).child(
                        t("While recording a game, the game's sound is captured straight from its process and takes System Audio's spot in the Mix track — prevents doubled game audio on virtual-device setups (Voicemeeter, Sonar, ...). With separate tracks on, System Audio still gets its own track, just left out of the Mix; with separate tracks off it's skipped entirely. Desktop recordings are unaffected."),
                    )),
            )
            .child(self.toggle(&["video", "audio", "game_audio_only"], false, cx));

        let devices = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .py(px(12.))
            .child(separate_box)
            .child(game_only)
            .child(self.primary_row("system_output", "System Audio", "desktop-windows", window, cx))
            .child(self.primary_row("microphone", "Microphone", "mic", window, cx))
            .children(self.extra_rows(window, cx))
            .when(self.audio_adding, |s| s.child(self.add_device_list(cx)))
            .child(
                div()
                    .id("add-device")
                    .px(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(ACCENT_400))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c(ACCENT_300)))
                    .child(format!("+ {}", t("Add device")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.audio_adding = !this.audio_adding;
                        cx.notify();
                    })),
            )
            .when(separate, |s| s.child(div().px(px(4.)).text_size(px(11.)).text_color(c(STONE_600)).child(t(MIX_HINT))))
            .into_any_element();

        let app_rows = self.app_rows(window, cx);
        let apps = div()
            .py(px(12.))
            .child(div().mb(px(6.)).text_size(px(12.)).text_color(c(STONE_500)).child(upper(t("Application audio"))))
            .child(div().flex().flex_col().gap(px(6.)).children(app_rows.is_empty().then(|| {
                div().text_size(px(12.)).text_color(c(STONE_600)).child(t("No apps are playing audio right now")).into_any_element()
            })).children(app_rows))
            .child(div().mt(px(8.)).text_size(px(11.)).text_color(c(STONE_600)).child(
                t("Apps appear here when they start playing audio while Capcove is running — each checked app is recorded to its own separate track"),
            ))
            .into_any_element();

        let mut rows = vec![devices, apps];
        let container = self.str_at(&["video"], "container").unwrap_or_default();
        if sources.len() > 1 && (container == "mp4" || container == "mp4_fragmented") {
            rows.push(
                div()
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(c(0xfacc15))
                    .child(t("Multiple audio tracks work more reliably in MKV than MP4 — consider switching the container above"))
                    .into_any_element(),
            );
        }
        if sources.is_empty() {
            rows.push(
                div()
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(c(STONE_500))
                    .child(t("No audio sources selected — recordings will be silent"))
                    .into_any_element(),
            );
        }
        vec![card_with(Some(t("Recording Audio")), Some(refresh), rows).into_any_element()]
    }
}

