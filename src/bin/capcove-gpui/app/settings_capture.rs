//! Settings → Replay Buffer page and the shared video option tables.

use crate::i18n::{t, t_owned, upper};
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, Bounds, Context, Entity, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString,
};
use serde_json::Value;

use super::settings::{card, row, SelectOption};
use super::CapcoveApp;
use crate::theme::*;

pub(super) const FPS_OPTIONS: [u64; 5] = [24, 30, 60, 120, 144];
pub(super) const RESOLUTIONS: [(&str, &str); 6] = [
    ("native", "Native"),
    ("p2160", "4K (2160p)"),
    ("p1440", "1440p"),
    ("p1080", "1080p"),
    ("p720", "720p"),
    ("p480", "480p"),
];
pub(super) const BITRATES: [u64; 8] = [4000, 6000, 8000, 12000, 15000, 20000, 30000, 50000];
pub(super) const QUALITIES: [u64; 10] = [15, 18, 20, 23, 26, 30, 35, 40, 45, 51];
pub(super) const RATE_CONTROLS: [(&str, &str); 5] = [
    ("cbr", "Constant Bitrate"),
    ("vbr", "Variable Bitrate"),
    ("cqp", "Constant Quality"),
    ("vbr_cq", "VBR + Target Quality"),
    ("lossless", "Lossless"),
];
pub(super) const ENCODERS: [(&str, &str); 14] = [
    ("auto", "Auto"),
    ("nvenc_h264", "NVENC H.264"),
    ("nvenc_hevc", "NVENC HEVC"),
    ("nvenc_av1", "NVENC AV1"),
    ("amf_h264", "AMF H.264"),
    ("amf_hevc", "AMF HEVC"),
    ("amf_av1", "AMF AV1"),
    ("qsv_h264", "QSV H.264"),
    ("qsv_hevc", "QSV HEVC"),
    ("qsv_av1", "QSV AV1"),
    ("x264_software", "Software x264"),
    ("x265_software", "Software x265"),
    ("svt_av1", "SVT-AV1"),
    ("aom_av1", "AOM AV1"),
];

/// The encoders that run on the CPU.
pub(super) fn is_software_encoder(id: &str) -> bool {
    matches!(id, "x264_software" | "x265_software" | "svt_av1" | "aom_av1")
}

/// Whether the built-in engine has encoder `id`: every GPU one, and the CPU ones where
/// this build has them, except AOM AV1, which only ffmpeg brings.
pub(super) fn builtin_has_encoder(id: &str) -> bool {
    !is_software_encoder(id) || (capcove_engine::recording::builtin::SOFTWARE_ENCODERS && id != "aom_av1")
}

pub(super) const CONTAINERS: [(&str, &str); 5] = [
    ("mp4", "MP4"),
    ("mkv", "MKV"),
    ("mov", "MOV"),
    ("mp4_fragmented", "MP4 (Fragmented)"),
    ("mov_fragmented", "MOV (Fragmented)"),
];
pub(super) const AUDIO_CODECS: [(&str, &str, f64); 4] =
    [("aac", "AAC", 192.), ("opus", "Opus", 160.), ("mp3", "MP3", 192.), ("flac", "FLAC", 1000.)];

pub(super) fn uses_bitrate(rate_control: &str) -> bool {
    matches!(rate_control, "cbr" | "vbr" | "vbr_cq")
}

pub(super) fn uses_quality(rate_control: &str) -> bool {
    matches!(rate_control, "cqp" | "vbr_cq")
}

pub(super) fn bitrate_label(rate_control: &str) -> &'static str {
    match rate_control {
        "vbr" => "Bitrate (avg, ~1.5× max)",
        "vbr_cq" => "Bitrate (cap only — Quality drives it)",
        _ => t("Bitrate"),
    }
}

pub(super) fn dimensions(resolution: &str) -> (f64, f64) {
    match resolution {
        "p2160" => (3840., 2160.),
        "p1440" => (2560., 1440.),
        "p720" => (1280., 720.),
        "p480" => (854., 480.),
        _ => (1920., 1080.),
    }
}

pub(super) fn encoder_efficiency(encoder: &str) -> f64 {
    if encoder.contains("av1") {
        0.5
    } else if encoder.contains("hevc") || encoder == "x265_software" {
        0.62
    } else {
        1.
    }
}

/// Rough average bitrate of a quality-driven encode, tuned for game footage.
pub(super) fn quality_kbps(width: f64, height: f64, fps: f64, quality: f64, encoder: &str) -> f64 {
    let pixels = width * height / (1920. * 1080.);
    let fps = (fps / 30.).powf(0.7);
    let quality = 2f64.powf((23. - quality) / 6.);
    8000. * pixels * fps * quality * encoder_efficiency(encoder)
}

pub(super) fn lossless_kbps(width: f64, height: f64, fps: f64) -> f64 {
    width * height * fps * 0.5 / 1000.
}

pub(super) fn fmt_size(bytes: f64) -> String {
    if bytes <= 0. {
        return "0 MB".into();
    }
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let (mut value, mut unit) = (bytes, 0);
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit >= 2 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

pub(super) type SetNumber = Rc<dyn Fn(&mut CapcoveApp, f64)>;
pub(super) type SetValue = Rc<dyn Fn(&mut CapcoveApp, Value)>;

const RB: &[&str] = &["video", "replay_buffer"];
const OVERRIDE: &[&str] = &["video", "replay_buffer", "video_override"];

impl CapcoveApp {
    pub(super) fn value_at(&self, base: &[&str], key: &str) -> Option<&Value> {
        let mut path = base.to_vec();
        path.push(key);
        self.settings.get(&path).filter(|value| !value.is_null())
    }

    pub(super) fn str_at(&self, base: &[&str], key: &str) -> Option<String> {
        self.value_at(base, key).and_then(Value::as_str).map(str::to_owned)
    }

    pub(super) fn num_at(&self, base: &[&str], key: &str) -> Option<f64> {
        self.value_at(base, key).and_then(Value::as_f64)
    }

    /// Value of a buffer override when custom video is on, else the main video setting.
    fn effective_str(&self, key: &str, default: &str) -> String {
        let custom = self.settings.bool(&["video", "replay_buffer", "use_custom_video"], false);
        custom
            .then(|| self.str_at(OVERRIDE, key))
            .flatten()
            .or_else(|| self.str_at(&["video"], key))
            .unwrap_or_else(|| default.to_owned())
    }

    fn effective_num(&self, key: &str, default: f64) -> f64 {
        let custom = self.settings.bool(&["video", "replay_buffer", "use_custom_video"], false);
        custom
            .then(|| self.num_at(OVERRIDE, key))
            .flatten()
            .or_else(|| self.num_at(&["video"], key))
            .unwrap_or(default)
    }

    fn audio_track_count(&self) -> usize {
        let muted = |key| self.settings.bool(&["video", "audio", key], false);
        let sources = self
            .settings
            .get(&["video", "audio", "sources"])
            .and_then(Value::as_array)
            .map_or(0, |sources| {
                sources
                    .iter()
                    .filter(|source| source.get("enabled").and_then(Value::as_bool) != Some(false))
                    .filter(|source| match source.get("kind").and_then(Value::as_str) {
                        Some("system_output") => !muted("system_muted"),
                        Some("microphone") => !muted("mic_muted"),
                        _ => true,
                    })
                    .count()
            });
        if sources == 0 {
            0
        } else if self.settings.bool(&["video", "audio", "separate_tracks"], true) {
            sources
        } else {
            1
        }
    }

    fn buffer_estimate(&self) -> String {
        let rate_control = self.effective_str("rate_control", "cbr");
        let bitrate = self.effective_num("bitrate_kbps", 8000.);
        let quality = self.effective_num("quality", 23.);
        let encoder = self.effective_str("encoder", "auto");
        let (width, height) = dimensions(&self.effective_str("resolution", "native"));
        let fps = self.effective_num("fps", 30.);
        let codec = self.effective_str("audio_codec", "aac");
        let per_track = AUDIO_CODECS.iter().find(|(id, ..)| *id == codec).map_or(192., |(.., kbps)| *kbps);
        let tracks = self.audio_track_count();
        let (video_kbps, rough) = match rate_control.as_str() {
            "cbr" => (bitrate, false),
            "cqp" => (quality_kbps(width, height, fps, quality, &encoder), true),
            "lossless" => (lossless_kbps(width, height, fps), true),
            _ => (bitrate * 1.5, false),
        };
        let minutes = self.num_at(RB, "buffer_minutes").unwrap_or(5.);
        let bytes = (video_kbps + tracks as f64 * per_track) * 1000. / 8. * minutes * 60.;
        let memory = self.str_at(RB, "storage").as_deref() == Some("memory");
        let size = fmt_size(bytes);
        let place = if memory { "of RAM" } else { "on disk" };
        let main = if rough {
            format!(
                "≈{size} {place} at this length (rough estimate for typical game footage — this mode has no bitrate target, so actual size depends on content)"
            )
        } else if rate_control != "cbr" {
            format!("up to ≈{size} {place} at this length (actual usage is usually lower)")
        } else {
            format!("≈{size} {place} at this length (current video settings)")
        };
        let audio = if tracks > 0 { format!(" + {tracks}× {per_track:.0}kbps audio") } else { String::new() };
        format!(
            "{main} ({} · {:.1} Mbps video{audio})",
            rate_control.to_uppercase(),
            video_kbps / 1000.
        )
    }

    /// Horizontal slider that writes whole numbers while dragged.
    pub(super) fn slider(
        &self,
        id: &'static str,
        value: f64,
        range: (f64, f64),
        width: f32,
        set: SetNumber,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (min, max) = range;
        let ratio = ((value - min) / (max - min)).clamp(0., 1.) as f32;
        let entity = cx.entity();
        let pick = move |x: Pixels, bounds: Bounds<Pixels>| {
            let ratio = ((x - bounds.origin.x) / bounds.size.width).clamp(0., 1.) as f64;
            (min + ratio * (max - min)).round()
        };
        let apply = move |this: &mut CapcoveApp, next: f64, set: &SetNumber| {
            if next != value {
                set(this, next);
            }
        };
        div()
            .id(id)
            .relative()
            .w(px(width))
            .h(px(20.))
            .flex_none()
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(a(WHITE, 0.14))
                    .child(div().h_full().w(gpui::relative(ratio)).rounded_full().bg(c(ACCENT_500))),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(gpui::relative(ratio))
                    .ml(px(-8.))
                    .size(px(16.))
                    .rounded_full()
                    .bg(c(ACCENT_400))
                    .shadow_sm(),
            )
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        let (down_entity, move_entity, up_entity) = (entity.clone(), entity.clone(), entity.clone());
                        let (down_set, move_set) = (set.clone(), set.clone());
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase.bubble() && event.button == MouseButton::Left && bounds.contains(&event.position) {
                                down_entity.update(cx, |this, cx| {
                                    this.slider_drag = Some(id);
                                    apply(this, pick(event.position.x, bounds), &down_set);
                                    cx.notify();
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if !phase.bubble() || move_entity.read(cx).slider_drag != Some(id) {
                                return;
                            }
                            move_entity.update(cx, |this, cx| {
                                if event.pressed_button == Some(MouseButton::Left) {
                                    apply(this, pick(event.position.x, bounds), &move_set);
                                } else {
                                    this.slider_drag = None;
                                }
                                cx.notify();
                            });
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase.bubble() && up_entity.read(cx).slider_drag == Some(id) {
                                up_entity.update(cx, |this, _| this.slider_drag = None);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    /// Small segmented control writing one of `options` to `path`.
    pub(super) fn segmented(
        &self,
        path: &'static [&'static str],
        current: &str,
        options: &'static [(&'static str, &'static str)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(a(BLACK, 0.28))
            .p(px(2.))
            .children(options.iter().map(|(value, label)| {
                let active = *value == current;
                div()
                    .id(SharedString::from(format!("{}-{value}", path.join("."))))
                    .rounded(px(6.))
                    .px(px(10.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(active, |s| s.bg(a(WHITE, 0.14)).text_color(c(STONE_100)))
                    .when(!active, |s| s.text_color(c(STONE_500)).hover(|s| s.text_color(c(STONE_300))))
                    .child(t(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_setting(path, Value::from(*value));
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    fn override_tile(
        &self,
        key: &'static str,
        label: &'static str,
        options: Vec<(String, Value)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.value_at(OVERRIDE, key).cloned();
        let set: SetValue = Rc::new(move |this, value| {
            this.set_setting(&["video", "replay_buffer", "video_override", key], value);
        });
        self.picker_tile(SharedString::from(format!("override-{key}")), label, current, options, set, cx)
    }

    /// Tile that shows "Default" until an override is picked from its list.
    pub(super) fn picker_tile(
        &self,
        id: SharedString,
        label: &'static str,
        current: Option<Value>,
        options: Vec<(String, Value)>,
        set: SetValue,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let display = current
            .as_ref()
            .and_then(|value| options.iter().find(|(_, v)| v == value))
            .map(|(label, _)| label.clone());
        let mut list: Vec<SelectOption> = vec![(
            t("Default").into(),
            current.is_none(),
            Rc::new({
                let set = set.clone();
                move |this: &mut CapcoveApp| set(this, Value::Null)
            }),
        )];
        list.extend(options.into_iter().map(|(label, value)| {
            let selected = current.as_ref() == Some(&value);
            let set = set.clone();
            let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| set(this, value.clone()));
            (SharedString::from(label), selected, pick)
        }));
        let entity = cx.entity();
        let overridden = display.is_some();
        self.popover(
            id.clone(),
            move |_| {
                div()
                    .id(id.clone())
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(1.))
                    .rounded(px(8.))
                    .border_1()
                    .px(px(8.))
                    .py(px(6.))
                    .cursor_pointer()
                    .when(overridden, |s| s.border_color(a(ACCENT_500, 0.4)).bg(a(ACCENT_500, 0.05)))
                    .when(!overridden, |s| {
                        s.border_color(a(WHITE, 0.07)).bg(a(BLACK, 0.28)).hover(|s| s.border_color(c(STONE_600)))
                    })
                    .child(
                        div()
                            .truncate()
                            .text_size(px(9.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_600))
                            .child(upper(t(label))),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(if overridden { ACCENT_300 } else { STONE_500 }))
                            .child(display.unwrap_or_else(|| t("Default").into())),
                    )
            },
            move || option_list(entity, list, 180.),
            cx,
        )
    }

    fn override_grid(&self, cx: &mut Context<Self>) -> AnyElement {
        let rate_control = self
            .str_at(OVERRIDE, "rate_control")
            .or_else(|| self.str_at(&["video"], "rate_control"))
            .unwrap_or_else(|| "cbr".into());
        let pairs = |items: &[(&str, &str)]| -> Vec<(String, Value)> {
            items.iter().map(|(value, label)| (label.to_string(), Value::from(*value))).collect()
        };
        let mut tiles = vec![
            self.override_tile(
                "fps",
                t("Frame rate"),
                FPS_OPTIONS.iter().map(|fps| (format!("{fps} FPS"), Value::from(*fps))).collect(),
                cx,
            ),
            self.override_tile("resolution", t("Resolution"), pairs(&RESOLUTIONS), cx),
            self.override_tile("rate_control", t("Rate control"), pairs(&RATE_CONTROLS), cx),
        ];
        if uses_bitrate(&rate_control) {
            tiles.push(self.override_tile(
                "bitrate_kbps",
                bitrate_label(&rate_control),
                BITRATES.iter().map(|kbps| (format!("{} Mbps", kbps / 1000), Value::from(*kbps))).collect(),
                cx,
            ));
        }
        if uses_quality(&rate_control) {
            tiles.push(self.override_tile(
                "quality",
                t("Quality"),
                QUALITIES.iter().map(|q| (q.to_string(), Value::from(*q))).collect(),
                cx,
            ));
        }
        tiles.push(self.override_tile("encoder", t("Encoder"), pairs(&ENCODERS), cx));
        tiles.push(self.override_tile("container", "Format", pairs(&CONTAINERS), cx));
        tiles.push(self.override_tile(
            "audio_codec",
            t("Audio"),
            AUDIO_CODECS.iter().map(|(value, label, _)| (label.to_string(), Value::from(*value))).collect(),
            cx,
        ));
        div().py(px(12.)).grid().grid_cols(3).gap(px(8.)).children(tiles).into_any_element()
    }

    pub(super) fn replay_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const STORAGE: &[(&str, &str)] = &[("disk", "Disk"), ("memory", "Memory")];
        let minutes = self.num_at(RB, "buffer_minutes").unwrap_or(5.);
        let storage = self.str_at(RB, "storage").unwrap_or_else(|| "disk".into());
        let custom = self.settings.bool(&["video", "replay_buffer", "use_custom_video"], false);
        let set_minutes: SetNumber = Rc::new(|this, minutes| {
            this.set_setting(&["video", "replay_buffer", "buffer_minutes"], Value::from(minutes as u64));
        });

        let length = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .py(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_size(px(14.)).text_color(c(STONE_200)).child(t("Buffer length")))
                    .child(
                        div()
                            .mt(px(2.))
                            .text_size(px(12.))
                            .text_color(c(STONE_500))
                            .child(div().child(t("How much footage to keep available to save at any time")))
                            .child(div().child(self.buffer_estimate()))
                            .child(div().child(
                                t("Only bitrate, rate control, and audio drive this — fps/resolution/encoder change quality per frame, not the total data rate"),
                            )),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(self.slider("buffer-minutes", minutes, (1., 60.), 176., set_minutes, cx))
                    .child(
                        div()
                            .w(px(64.))
                            .text_right()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_300))
                            .child(format!("{minutes:.0} min")),
                    ),
            )
            .into_any_element();

        let mut rows = vec![
            row(
                t("Also record desktop"),
                Some(t("Keeps the buffer running on the primary monitor even when no game is detected — games are buffered automatically via Recording Mode either way")),
                vec![self.toggle(&["video", "replay_buffer", "enabled"], false, cx)],
            ),
            row(
                t("Hide game while alt-tabbed (privacy)"),
                Some("Off: the game keeps being recorded normally while you're in other apps. On: an \"Alt-tabbed\" card is written instead of the game window's contents"),
                vec![self.toggle(&["video", "replay_buffer", "alt_tab_privacy"], false, cx)],
            ),
            row(
                t("Ask before discarding when the game closes"),
                Some(t("Clips mode only: when the detected game closes, ask whether to keep the last buffered footage as a clip instead of silently discarding it")),
                vec![self.toggle(&["video", "replay_buffer", "confirm_save_on_close"], true, cx)],
            ),
            row(
                t("Buffer storage"),
                Some(t("Disk: rotating segment files in the temp folder. Memory: buffered footage stays in RAM — nothing touches the disk until you save a clip (uses roughly bitrate × buffer length of RAM)")),
                vec![self.segmented(&["video", "replay_buffer", "storage"], &storage, STORAGE, cx)],
            ),
            length,
            row(
                t("Custom video settings for the buffer"),
                Some("Run the buffer's own encode at different quality settings than full recordings (e.g. lighter, so it can't fall behind under heavy game load) — anything left as \"Default\" still follows the main video settings"),
                vec![self.toggle(&["video", "replay_buffer", "use_custom_video"], false, cx)],
            ),
        ];
        if custom {
            rows.push(self.override_grid(cx));
        }
        vec![card(Some(t("Replay Buffer")), rows).into_any_element()]
    }
}

/// Popover list of picks; the selected one is highlighted.
pub(super) fn option_list(entity: Entity<CapcoveApp>, list: Vec<SelectOption>, min_width: f32) -> AnyElement {
    div()
        .id("option-list")
        .min_w(px(min_width))
        .max_h(px(320.))
        .overflow_y_scroll()
        .p(px(6.))
        .children(list.into_iter().enumerate().map(|(ix, (label, selected, pick))| {
            let entity = entity.clone();
            div()
                .id(ix)
                .rounded(px(6.))
                .px(px(8.))
                .py(px(6.))
                .text_size(px(13.))
                .cursor_pointer()
                .when(selected, |s| s.bg(a(ACCENT_500, 0.15)).text_color(c(ACCENT_300)))
                .when(!selected, |s| s.text_color(c(STONE_300)).hover(|s| s.bg(a(WHITE, 0.07))))
                .child(div().whitespace_nowrap().child(t_owned(&label)))
                .on_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| {
                        pick(this);
                        this.settings_popover = None;
                        cx.notify();
                    });
                })
        }))
        .into_any_element()
}
