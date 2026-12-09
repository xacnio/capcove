//! Settings → YouTube Streaming page.

use crate::i18n::t;
use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, KeyDownEvent, SharedString, Window};
use serde_json::Value;

use super::menus::edit_text;
use super::settings::{card, row, SelectOption};
use super::settings_capture::RESOLUTIONS;
use super::{icon, CapcoveApp};
use crate::theme::*;

const YT: &[&str] = &["video", "youtube_live"];
const DEFAULT_TITLE: &str = "{game} — {date} {time}";

/// (resolution, AV1/HEVC min, AV1/HEVC max, H.264 recommended) in Mbps.
const BITRATE_TABLE: [(&str, u32, u32, u32); 8] = [
    ("4K / 2160p @60fps", 10, 40, 35),
    ("4K / 2160p @30fps", 8, 35, 30),
    ("1440p @60fps", 6, 30, 24),
    ("1440p @30fps", 5, 25, 15),
    ("1080p @60fps", 4, 10, 12),
    ("1080p @30fps", 3, 8, 10),
    ("720p @60fps", 3, 8, 6),
    ("240p-720p @30fps", 3, 8, 4),
];

/// Whole numbers stay integers in the JSON, like the web settings write them.
fn number(value: f64) -> Value {
    if value.fract() == 0. { Value::from(value as i64) } else { Value::from(value) }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn title_preview(template: &str) -> String {
    let now = chrono::Local::now();
    let date = now.format("%Y-%m-%d").to_string();
    let time = now.format("%H:%M").to_string();
    let template = if template.is_empty() { DEFAULT_TITLE } else { template };
    template
        .replace("{game}", "Valorant")
        .replace("{datetime}", &format!("{date} {time}"))
        .replace("{date}", &date)
        .replace("{time}", &time)
}

impl CapcoveApp {
    /// Select bound to `video.youtube_live.<key>`.
    fn yt_select(&self, key: &'static str, default: Value, options: Vec<(String, Value)>, cx: &mut Context<Self>) -> AnyElement {
        let current = self.value_at(YT, key).cloned().unwrap_or(default);
        let label = options
            .iter()
            .find(|(_, value)| same(value, &current))
            .map_or_else(String::new, |(label, _)| label.clone());
        let list: Vec<SelectOption> = options
            .into_iter()
            .map(|(label, value)| {
                let selected = same(&value, &current);
                let pick: Rc<dyn Fn(&mut CapcoveApp)> =
                    Rc::new(move |this| this.set_setting(&["video", "youtube_live", key], value.clone()));
                (SharedString::from(label), selected, pick)
            })
            .collect();
        self.select(SharedString::from(format!("yt-{key}")), 220., label.into(), list, cx)
    }

    fn title_template_field(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let template = self.str_at(YT, "title_template").unwrap_or_default();
        let focused = self.yt_title_focus.is_focused(window);
        div()
            .py(px(12.))
            .child(div().mb(px(4.)).text_size(px(14.)).text_color(c(STONE_200)).child(t("Broadcast title")))
            .child(
                div()
                    .id("yt-title")
                    .track_focus(&self.yt_title_focus)
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
                    .bg(a(WHITE, 0.08))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(14.))
                    .cursor_text()
                    .when(template.is_empty(), |s| s.child(div().text_color(c(STONE_500)).child(DEFAULT_TITLE)))
                    .when(!template.is_empty(), |s| s.child(div().text_color(c(STONE_100)).child(template.clone())))
                    .when(focused, |s| s.child(div().w(px(1.)).h(px(16.)).bg(c(STONE_100))))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.yt_title_focus);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let mut text = template.clone();
                        if edit_text(&mut text, event, window, cx) {
                            this.set_setting(&["video", "youtube_live", "title_template"], Value::from(text));
                            cx.stop_propagation();
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(12.))
                    .text_color(c(STONE_500))
                    .child(t("Placeholders: {game} (the detected game, or \"Capcove\"), {date}, {time}, {datetime}.")),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(11.))
                    .text_color(c(STONE_600))
                    .child(format!("{}: {}", t("Preview"), title_preview(&self.str_at(YT, "title_template").unwrap_or_default()))),
            )
            .into_any_element()
    }

    fn bitrate_table(&self) -> AnyElement {
        let cell = |text: String, first: bool| {
            let base = div().px(px(10.)).py(px(6.));
            if first { base.flex_1().min_w(px(0.)) } else { base.w(px(120.)).flex_none().text_center() }.child(text)
        };
        let header = div()
            .flex()
            .border_b_1()
            .border_color(a(WHITE, 0.07))
            .bg(a(BLACK, 0.2))
            .text_color(c(STONE_500))
            .font_weight(FontWeight::MEDIUM)
            .child(cell(t("Resolution / Frame Rate").into(), true))
            .child(cell("AV1/HEVC min".into(), false))
            .child(cell(t("AV1/HEVC max").into(), false))
            .child(cell(t("H.264 recommended").into(), false));
        let rows = BITRATE_TABLE.iter().enumerate().map(|(ix, &(res, min, max, h264))| {
            div()
                .flex()
                .when(ix + 1 < BITRATE_TABLE.len(), |s| s.border_b_1().border_color(a(WHITE, 0.07)))
                .child(div().flex_1().min_w(px(0.)).px(px(10.)).py(px(6.)).text_color(c(STONE_300)).child(res))
                .children([min, max, h264].map(|mbps| {
                    div()
                        .w(px(120.))
                        .flex_none()
                        .text_center()
                        .px(px(10.))
                        .py(px(6.))
                        .text_color(c(STONE_500))
                        .child(format!("{mbps} Mbps"))
                }))
        });
        div()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(a(WHITE, 0.07))
            .text_size(px(11.))
            .whitespace_nowrap()
            .child(header)
            .children(rows)
            .into_any_element()
    }

    pub(super) fn youtube_page(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let open = self.yt_advanced_open;
        let notice = div()
            .mt(px(12.))
            .flex()
            .items_start()
            .gap(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(a(0x0ea5e9, 0.25))
            .bg(a(0x0ea5e9, 0.05))
            .px(px(12.))
            .py(px(10.))
            .text_size(px(12.))
            .line_height(px(19.))
            .text_color(a(0xbae6fd, 0.9))
            .child(div().mt(px(2.)).child(icon("info-outline", 15., 0x38bdf8)))
            .child(div().flex_1().min_w(px(0.)).child(
                t("Streaming also saves a full local recording of the same session, at your normal recording settings — everything below only caps the separate feed sent to YouTube."),
            ))
            .into_any_element();

        let mut rows = vec![
            notice,
            self.title_template_field(window, cx),
            row(
                t("Visibility"),
                Some(t("Applies to every broadcast this creates, whether started from the wheel or Full Session.")),
                vec![self.yt_select(
                    "privacy",
                    Value::from("private"),
                    [
                        ("private", t("Private — only you")),
                        ("unlisted", t("Unlisted — anyone with the link")),
                        ("public", t("Public — listed on your channel")),
                    ]
                    .map(|(v, l)| (l.to_owned(), Value::from(v)))
                    .into(),
                    cx,
                )],
            ),
            row(
                t("Max stream resolution"),
                Some(t("Caps only the live feed — your local recording still uses the resolution set above.")),
                vec![self.yt_select(
                    "max_resolution",
                    Value::from("p1080"),
                    RESOLUTIONS.iter().map(|(v, l)| (l.to_string(), Value::from(*v))).collect(),
                    cx,
                )],
            ),
            row(
                t("Max stream bitrate"),
                Some(t("Caps only the live feed. YouTube's ingest enforces its own ceiling per resolution (e.g. ~10 Mbps at 1080p60 for AV1/HEVC) — going over it doesn't improve quality, it makes the broadcast stutter or freeze.")),
                vec![self.yt_select(
                    "max_bitrate_kbps",
                    Value::from(8000),
                    [3000, 4000, 5000, 6000, 8000, 10000, 12000]
                        .map(|kbps| (format!("{} Mbps", kbps / 1000), Value::from(kbps)))
                        .into(),
                    cx,
                )],
            ),
            row(
                t("Max stream framerate"),
                Some(t("Caps only the live feed — your local recording still uses the fps set above. YouTube's ingest tops out at 60.")),
                vec![self.yt_select(
                    "max_fps",
                    Value::from(60),
                    [30, 60].map(|fps| (format!("{fps} FPS"), Value::from(fps))).into(),
                    cx,
                )],
            ),
        ];

        let mut advanced = div().py(px(12.)).child(
            div()
                .id("yt-advanced")
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .text_size(px(14.))
                .text_color(c(STONE_200))
                .child(div().flex().items_center().gap(px(6.)).child(icon("tune", 14., STONE_500)).child(t("Advanced")))
                .child(icon(if open { "chevron-up" } else { "chevron-down" }, 16., STONE_500))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.yt_advanced_open = !this.yt_advanced_open;
                    cx.notify();
                })),
        );
        if open {
            let inner = vec![
                row(
                    t("Keyframe interval"),
                    Some(t("How often the live feed forces a keyframe. YouTube recommends 2 seconds and warns against going past 4.")),
                    vec![self.yt_select(
                        "keyframe_interval_secs",
                        Value::from(2),
                        [1, 2, 3, 4].map(|s| (format!("{s}s"), Value::from(s))).into(),
                        cx,
                    )],
                ),
                row(
                    t("CBR buffer"),
                    Some("A real trade-off, not a free parameter: this app always sets one (CBR only means anything with a bucket size to define \"constant\" against — most encoders drift into VBR-like behavior without one). Bigger smooths quality through complex scenes but can add up to that many seconds of encode-side latency; smaller is lower-latency but flattens quality harder in action-heavy moments. 1s leans toward low latency, matching the \"ultraLow\" preference this app already requests from YouTube."),
                    vec![self.yt_select(
                        "cbr_buffer_secs",
                        Value::from(1),
                        [0.5, 1., 1.5, 2.].map(|s| (format!("{s}s"), number(s))).into(),
                        cx,
                    )],
                ),
                row(
                    t("Stream audio codec"),
                    Some(t("YouTube's ingest only lists AAC or MP3 — never Opus/FLAC, even if that's what your local recording uses.")),
                    vec![self.yt_select(
                        "audio_codec",
                        Value::from("aac"),
                        [("aac", "AAC"), ("mp3", "MP3")].map(|(v, l)| (l.to_owned(), Value::from(v))).into(),
                        cx,
                    )],
                ),
                row(
                    t("Stream audio sample rate"),
                    Some(t("44.1 kHz is YouTube's recommendation for stereo; 48 kHz also works and is what most sources already capture at.")),
                    vec![self.yt_select(
                        "audio_sample_rate",
                        Value::from(48000),
                        [44100, 48000].map(|r| (format!("{:.1} kHz", r as f64 / 1000.), Value::from(r))).into(),
                        cx,
                    )],
                ),
                div()
                    .py(px(12.))
                    .child(
                        div()
                            .mb(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_500))
                            .child(icon("youtube", 12., RED_500))
                            .child("YOUTUBE'S RECOMMENDED SETTINGS"),
                    )
                    .child(self.bitrate_table())
                    .child(
                        div()
                            .mt(px(6.))
                            .text_size(px(11.))
                            .text_color(c(STONE_600))
                            .child(t("This app always encodes the live feed as CBR (constant bitrate), matching YouTube's own recommendation, regardless of what your local recording uses.")),
                    )
                    .into_any_element(),
            ];
            advanced = advanced.child(div().mt(px(8.)).children(inner.into_iter().enumerate().map(|(ix, row)| {
                div().when(ix > 0, |s| s.border_t_1().border_color(a(WHITE, 0.07))).child(row)
            })));
        }
        rows.push(advanced.into_any_element());
        vec![card(Some(t("YouTube Streaming")), rows).into_any_element()]
    }
}
