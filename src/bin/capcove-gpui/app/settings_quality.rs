//! Settings → Recording Quality page.

use crate::i18n::{t, t_owned, upper};
use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, SharedString};
use serde_json::Value;

use super::settings::{card, row, SelectOption};
use super::settings_capture::{
    bitrate_label, builtin_has_encoder, option_list, uses_bitrate, uses_quality, AUDIO_CODECS, BITRATES, CONTAINERS, ENCODERS,
    FPS_OPTIONS, QUALITIES, RATE_CONTROLS, RESOLUTIONS,
};
use super::{icon, CapcoveApp};
use crate::theme::*;

const VIDEO: &[&str] = &["video"];

/// (id, label, description, fps, bitrate kbps)
const PRESETS: [(&str, &str, &str, u64, u64); 3] = [
    ("low", "Low", "Lighter on your PC, smaller files", 24, 6000),
    ("standard", "Standard", "Balanced quality and performance", 30, 12000),
    ("high", "High", "Best quality, bigger files", 60, 20000),
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum GuideTab {
    #[default]
    Encoder,
    Container,
    Audio,
}

struct GuideRow {
    value: &'static str,
    tag: Option<&'static str>,
    recommended: bool,
    scores: [u8; 3],
    tip: String,
}

const ENCODER_SCORES: [(&str, &str, &str, &str, [u8; 3]); 13] = [
    ("nvenc_h264", "gpu", "nvenc", "h264", [10, 4, 10]),
    ("nvenc_hevc", "gpu", "nvenc", "hevc", [10, 7, 6]),
    ("nvenc_av1", "gpu", "nvenc", "av1", [10, 9, 5]),
    ("amf_h264", "gpu", "amf", "h264", [10, 4, 10]),
    ("amf_hevc", "gpu", "amf", "hevc", [10, 7, 6]),
    ("amf_av1", "gpu", "amf", "av1", [10, 9, 5]),
    ("qsv_h264", "gpu", "qsv", "h264", [10, 4, 10]),
    ("qsv_hevc", "gpu", "qsv", "hevc", [10, 7, 6]),
    ("qsv_av1", "gpu", "qsv", "av1", [10, 9, 5]),
    ("x264_software", "cpu", "x264", "h264", [6, 4, 10]),
    ("x265_software", "cpu", "x265", "hevc", [3, 7, 6]),
    ("svt_av1", "cpu", "svt", "av1", [3, 9, 5]),
    ("aom_av1", "cpu", "aom", "av1", [1, 9, 5]),
];

const AUTO_TIP: &str = "Tries the hardware encoders in order (NVENC → AMF → QSV) and uses the first one that works; falls back to software x264 if none do.";

fn vendor_tip(vendor: &str) -> &'static str {
    match vendor {
        "nvenc" => t("NVIDIA graphics cards' built-in encoder — recording barely affects game performance."),
        "amf" => t("AMD graphics cards' built-in encoder — recording barely affects game performance."),
        "qsv" => t("Intel chips' built-in encoder — light on the system, great on Intel-powered laptops."),
        "x264" => t("The classic software encoder. Runs on the CPU, so it works on any PC but can cost FPS while gaming."),
        "x265" => t("Software HEVC encoding on the CPU — heavy; only worth it without a hardware encoder."),
        "svt" => t("Fast software AV1 encoder on the CPU — the practical choice for AV1 without a new GPU."),
        _ => t("The reference AV1 encoder — highest CPU cost of all; prefer SVT-AV1 for live recording."),
    }
}

fn codec_tip(codec: &str) -> &'static str {
    match codec {
        "h264" => t("H.264 video plays everywhere; the safest choice for sharing."),
        "hevc" => t("HEVC video is ~30% smaller at the same quality, but some older apps and devices can't play it."),
        _ => t("AV1 video gives the smallest files at a given quality. On a hardware encoder it costs no more game FPS than H.264/HEVC — the real trade-off is that playback support, while growing fast, is still behind. On a software (CPU) encoder it's a much heavier hit than H.264."),
    }
}

const CONTAINER_SCORES: [(&str, bool, [u8; 3], &str); 5] = [
    ("mp4", false, [10, 3, 9], "Opens everywhere — phones, editors, upload sites. The safe default."),
    ("mkv", false, [6, 9, 6], "Survives crashes: if recording is interrupted, the file stays playable. Holds any codec, but some apps and phones won't open it."),
    ("mov", false, [6, 3, 9], "Apple's format — best for macOS/iOS and editing apps like Final Cut."),
    ("mp4_fragmented", true, [8, 9, 7], "A regular .mp4 that also survives crashes, unlike the plain option — same wide compatibility, just muxed in small self-contained chunks. A few older/strict tools may have trouble with it."),
    ("mov_fragmented", false, [7, 9, 7], "Same idea as Fragmented MP4 — survives crashes — for Apple's format instead."),
];

const AUDIO_SCORES: [(&str, bool, [u8; 3], &str); 4] = [
    ("aac", true, [7, 8, 10], "The standard — good quality, plays everywhere."),
    ("opus", false, [9, 8, 6], "Better quality than AAC at the same size; very modern, some old players skip it."),
    ("mp3", false, [4, 8, 10], "The old universal format — fine, but no advantage over AAC today."),
    ("flac", false, [10, 2, 6], "Lossless — perfect audio, much bigger files. Pairs best with MKV."),
];

fn label_of(table: &[(&str, &str)], value: &str) -> String {
    table.iter().find(|(v, _)| *v == value).map_or(value, |(_, label)| label).to_owned()
}

fn section_label(text: &'static str) -> AnyElement {
    div()
        .mt(px(16.))
        .mb(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(STONE_500))
                .child(upper(t(text))),
        )
        .child(div().flex_1().h(px(1.)).bg(a(WHITE, 0.08)))
        .into_any_element()
}

fn meter(score: u8) -> AnyElement {
    let (bg, fg) = match score {
        8.. => (EMERALD_500, 0x6ee7b7),
        5..=7 => (AMBER_500, 0xfcd34d),
        _ => (RED_500, 0xfca5a5),
    };
    div()
        .rounded(px(4.))
        .px(px(6.))
        .py(px(2.))
        .bg(a(bg, 0.15))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(fg))
        .child(format!("{score}/10"))
        .into_any_element()
}

fn disclosure(id: &'static str, icon_name: &'static str, label: &'static str, open: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .rounded(px(12.))
        .border_1()
        .border_color(a(WHITE, 0.07))
        .bg(a(BLACK, 0.2))
        .px(px(12.))
        .py(px(10.))
        .cursor_pointer()
        .hover(|s| s.border_color(c(STONE_600)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(STONE_300))
                .child(icon(icon_name, 15., ACCENT_400))
                .child(t(label)),
        )
        .child(icon(if open { "chevron-up" } else { "chevron-down" }, 14., STONE_500))
}

impl CapcoveApp {
    /// Whether the built-in engine is picked.
    pub(super) fn builtin_engine(&self) -> bool {
        self.str_at(VIDEO, "recording_engine").as_deref() == Some("builtin")
    }

    /// The encoders the picked engine offers.
    pub(super) fn offered_encoders(&self) -> Vec<(&'static str, &'static str)> {
        let builtin = self.builtin_engine();
        ENCODERS.into_iter().filter(|(id, _)| !builtin || builtin_has_encoder(id)).collect()
    }

    fn video_str(&self, key: &str, default: &str) -> String {
        self.str_at(VIDEO, key).unwrap_or_else(|| default.to_owned())
    }

    fn video_num(&self, key: &str, default: f64) -> f64 {
        self.num_at(VIDEO, key).unwrap_or(default)
    }

    /// Tile showing a video setting that opens a picker on click.
    #[allow(clippy::too_many_arguments)]
    fn stat_tile(
        &self,
        key: &'static str,
        label: &'static str,
        display: String,
        unit: Option<&'static str>,
        big: bool,
        options: Vec<(String, Value)>,
        current: Value,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list: Vec<SelectOption> = options
            .into_iter()
            .map(|(label, value)| {
                let selected = value == current;
                let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this| this.set_setting(&["video", key], value.clone()));
                (SharedString::from(label), selected, pick)
            })
            .collect();
        let id = SharedString::from(format!("stat-{key}"));
        let entity = cx.entity();
        self.popover(
            id.clone(),
            move |_| {
                div()
                    .id(id.clone())
                    .group(id.clone())
                    .relative()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(a(WHITE, 0.07))
                    .bg(a(BLACK, 0.28))
                    .px(px(12.))
                    .py(px(10.))
                    .cursor_pointer()
                    .hover(|s| s.border_color(c(STONE_600)))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_500))
                            .child(upper(t(label))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(4.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(STONE_100))
                            .text_size(px(if big { 18. } else { 14. }))
                            .line_height(px(if big { 28. } else { 24. }))
                            .child(div().truncate().child(t_owned(&display)))
                            .when_some(unit, |s, unit| {
                                s.child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(STONE_500))
                                        .child(unit),
                                )
                            }),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(10.))
                            .right(px(8.))
                            .child(icon("unfold-more", 14., STONE_700).group_hover(id.clone(), |s| s.text_color(c(STONE_400)))),
                    )
            },
            move || option_list(entity, list, 200.),
            cx,
        )
    }

    fn preset_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let fps = self.video_num("fps", 30.) as u64;
        let bitrate = self.video_num("bitrate_kbps", 12000.) as u64;
        let active = PRESETS.iter().find(|p| p.3 == fps && p.4 == bitrate);
        let pills = PRESETS.iter().map(|&(id, label, _, fps, bitrate)| {
            let on = active.is_some_and(|p| p.0 == id);
            div()
                .id(id)
                .rounded(px(6.))
                .px(px(12.))
                .py(px(6.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .when(on, |s| s.bg(a(WHITE, 0.14)).text_color(c(STONE_100)))
                .when(!on, |s| s.text_color(c(STONE_500)).hover(|s| s.text_color(c(STONE_300))))
                .child(t(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_setting(&["video", "fps"], Value::from(fps));
                    this.set_setting(&["video", "bitrate_kbps"], Value::from(bitrate));
                    cx.notify();
                }))
                .into_any_element()
        });
        let custom = active.is_none();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .bg(a(BLACK, 0.28))
                    .p(px(2.))
                    .children(pills)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .rounded(px(6.))
                            .px(px(12.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(custom, |s| s.bg(a(ACCENT_500, 0.2)).text_color(c(ACCENT_300)))
                            .when(!custom, |s| s.text_color(c(STONE_600)))
                            .child(icon("tune", 13., if custom { ACCENT_300 } else { STONE_600 }))
                            .child(t("Custom")),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c(STONE_500))
                    .child(active.map_or(t("Your own mix of settings"), |p| t(p.2))),
            )
            .into_any_element()
    }

    pub(super) fn quality_tiles(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let resolution = self.video_str("resolution", "native");
        let fps = self.video_num("fps", 30.) as u64;
        let encoder = self.video_str("encoder", "auto");
        let rate_control = self.video_str("rate_control", "cbr");
        let bitrate = self.video_num("bitrate_kbps", 12000.) as u64;
        let quality = self.video_num("quality", 23.) as u64;
        let container = self.video_str("container", "mp4");
        let audio = self.video_str("audio_codec", "aac");
        let pairs = |items: &[(&str, &str)]| -> Vec<(String, Value)> {
            items.iter().map(|(value, label)| (label.to_string(), Value::from(*value))).collect()
        };
        let with_current = |items: &[u64], current: u64| {
            let mut all = items.to_vec();
            if !all.contains(&current) {
                all.push(current);
                all.sort_unstable();
            }
            all
        };
        let audio_pairs: Vec<(&str, &str)> = AUDIO_CODECS.iter().map(|(v, l, _)| (*v, *l)).collect();

        let video = div()
            .grid()
            .grid_cols(2)
            .gap(px(8.))
            .child(self.stat_tile(
                "resolution",
                t("Resolution"),
                label_of(&RESOLUTIONS, &resolution),
                None,
                true,
                pairs(&RESOLUTIONS),
                Value::from(resolution.as_str()),
                cx,
            ))
            .child(self.stat_tile(
                "fps",
                t("Frame rate"),
                fps.to_string(),
                Some("FPS"),
                true,
                FPS_OPTIONS.iter().map(|f| (f.to_string(), Value::from(*f))).collect(),
                Value::from(fps),
                cx,
            ));

        let mut encoding = vec![
            self.stat_tile(
                "encoder",
                t("Encoder"),
                label_of(&ENCODERS, &encoder),
                None,
                false,
                pairs(&self.offered_encoders()),
                Value::from(encoder.as_str()),
                cx,
            ),
            self.stat_tile(
                "rate_control",
                t("Rate control"),
                label_of(&RATE_CONTROLS, &rate_control),
                None,
                false,
                pairs(&RATE_CONTROLS),
                Value::from(rate_control.as_str()),
                cx,
            ),
        ];
        if uses_bitrate(&rate_control) {
            encoding.push(self.stat_tile(
                "bitrate_kbps",
                bitrate_label(&rate_control),
                (bitrate / 1000).to_string(),
                Some("Mbps"),
                true,
                with_current(&BITRATES, bitrate)
                    .into_iter()
                    .map(|b| (format!("{}M", b / 1000), Value::from(b)))
                    .collect(),
                Value::from(bitrate),
                cx,
            ));
        }
        if uses_quality(&rate_control) {
            encoding.push(self.stat_tile(
                "quality",
                t("Quality"),
                quality.to_string(),
                None,
                false,
                with_current(&QUALITIES, quality)
                    .into_iter()
                    .map(|q| (q.to_string(), Value::from(q)))
                    .collect(),
                Value::from(quality),
                cx,
            ));
        }

        let output = div()
            .grid()
            .grid_cols(2)
            .gap(px(8.))
            .child(self.stat_tile(
                "container",
                "Format",
                label_of(&CONTAINERS, &container),
                None,
                false,
                pairs(&CONTAINERS),
                Value::from(container.as_str()),
                cx,
            ))
            .child(self.stat_tile(
                "audio_codec",
                t("Audio"),
                label_of(&audio_pairs, &audio),
                None,
                false,
                pairs(&audio_pairs),
                Value::from(audio.as_str()),
                cx,
            ));

        vec![
            section_label(t("Video")),
            video.into_any_element(),
            section_label(t("Encoding")),
            div().grid().grid_cols(3).gap(px(8.)).children(encoding).into_any_element(),
            section_label(t("Output")),
            output.into_any_element(),
        ]
    }

    fn codec_guide(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.guide_tab;
        let (key, current, columns): (&'static str, String, [&str; 3]) = match tab {
            GuideTab::Encoder => ("encoder", self.video_str("encoder", "auto"), [t("Game FPS"), t("Small files"), t("Compatibility")]),
            GuideTab::Container => ("container", self.video_str("container", "mp4"), [t("Compatibility"), t("Crash-proof"), t("Editing")]),
            GuideTab::Audio => ("audio_codec", self.video_str("audio_codec", "aac"), [t("Quality"), t("Small files"), t("Compatibility")]),
        };
        let rows: Vec<(String, GuideRow)> = match tab {
            GuideTab::Encoder => std::iter::once((
                t("Auto").to_owned(),
                GuideRow { value: "auto", tag: None, recommended: true, scores: [10, 4, 10], tip: AUTO_TIP.into() },
            ))
            .chain(ENCODER_SCORES.iter().filter(|e| !self.builtin_engine() || builtin_has_encoder(e.0)).map(|&(value, tag, vendor, codec, scores)| {
                (
                    label_of(&ENCODERS, value),
                    GuideRow {
                        value,
                        tag: Some(tag),
                        recommended: false,
                        scores,
                        tip: format!("{} {}", vendor_tip(vendor), codec_tip(codec)),
                    },
                )
            }))
            .collect(),
            GuideTab::Container => CONTAINER_SCORES
                .iter()
                .map(|&(value, recommended, scores, tip)| {
                    (label_of(&CONTAINERS, value), GuideRow { value, tag: None, recommended, scores, tip: tip.into() })
                })
                .collect(),
            GuideTab::Audio => AUDIO_SCORES
                .iter()
                .map(|&(value, recommended, scores, tip)| {
                    let label = AUDIO_CODECS.iter().find(|(v, ..)| *v == value).map_or(value, |(_, l, _)| l);
                    (label.to_string(), GuideRow { value, tag: None, recommended, scores, tip: tip.into() })
                })
                .collect(),
        };

        let name_col = |content: gpui::Div| content.flex_grow().flex_basis(px(0.)).min_w(px(150.));
        let score_col = || div().w(px(84.)).flex_none().flex().justify_center();
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(4.))
            .pt(px(2.))
            .child(name_col(div()))
            .children(columns.iter().map(|label| {
                score_col().child(
                    div()
                        .text_size(px(9.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(STONE_500))
                        .child(label.to_uppercase()),
                )
            }));

        let tabs = [(GuideTab::Encoder, t("Encoder")), (GuideTab::Container, "Format"), (GuideTab::Audio, t("Audio"))];
        div()
            .mt(px(16.))
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(a(WHITE, 0.07))
            .bg(a(BLACK, 0.2))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(a(WHITE, 0.07))
                    .px(px(12.))
                    .py(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_300))
                            .child(t("Which should I pick?")),
                    )
                    .child(div().flex().items_center().rounded(px(8.)).bg(a(WHITE, 0.05)).p(px(2.)).children(
                        tabs.into_iter().map(|(id, label)| {
                            let on = id == tab;
                            div()
                                .id(label)
                                .rounded(px(6.))
                                .px(px(10.))
                                .py(px(4.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .when(on, |s| s.bg(a(WHITE, 0.14)).text_color(c(STONE_100)))
                                .when(!on, |s| s.text_color(c(STONE_500)).hover(|s| s.text_color(c(STONE_300))))
                                .child(t(label))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.guide_tab = id;
                                    cx.notify();
                                }))
                        }),
                    )),
            )
            .child(div().p(px(6.)).child(header).child(div().flex().flex_col().gap(px(2.)).children(
                rows.into_iter().map(|(name, row)| {
                    let selected = row.value == current;
                    let value = row.value;
                    let line = div()
                        .id(SharedString::from(format!("guide-{value}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .cursor_pointer()
                        .when(selected, |s| s.bg(a(ACCENT_500, 0.1)).border_1().border_color(a(ACCENT_500, 0.4)))
                        .when(!selected, |s| s.hover(|s| s.bg(a(WHITE, 0.06))))
                        .child(name_col(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c(if selected { ACCENT_300 } else { STONE_200 }))
                                        .child(name),
                                )
                                .when_some(row.tag, |s, tag| {
                                    let (bg, fg) = if tag == "gpu" { (EMERALD_500, 0x6ee7b7) } else { (0x0ea5e9, 0x7dd3fc) };
                                    s.child(
                                        div()
                                            .flex_none()
                                            .rounded(px(4.))
                                            .px(px(4.))
                                            .bg(a(bg, 0.1))
                                            .text_size(px(8.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c(fg))
                                            .child(tag.to_uppercase()),
                                    )
                                })
                                .when(row.recommended, |s| {
                                    s.child(
                                        div()
                                            .flex_none()
                                            .rounded(px(4.))
                                            .px(px(4.))
                                            .bg(a(ACCENT_500, 0.15))
                                            .text_size(px(8.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c(ACCENT_300))
                                            .child("BEST"),
                                    )
                                }),
                        ))
                        .children(row.scores.iter().map(|score| score_col().child(meter(*score))))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_setting(&["video", key], Value::from(value));
                            cx.notify();
                        }));
                    div().flex().flex_col().gap(px(2.)).child(line).when(selected, |s| {
                        s.child(
                            div()
                                .mb(px(4.))
                                .ml(px(12.))
                                .mr(px(4.))
                                .mt(px(4.))
                                .rounded_r(px(6.))
                                .border_l_2()
                                .border_color(a(ACCENT_500, 0.6))
                                .bg(a(WHITE, 0.04))
                                .px(px(10.))
                                .py(px(6.))
                                .text_size(px(11.))
                                .line_height(px(17.))
                                .text_color(c(STONE_400))
                                .child(row.tip),
                        )
                    })
                }),
            )))
            .into_any_element()
    }

    fn capture_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        const MINIMIZED: [(&str, &str); 4] = [
            ("branded", "Capcove screen (logo)"),
            ("black", "Plain black screen"),
            ("freeze", "Freeze last frame"),
            ("pause", "Pause recording (video doesn't grow)"),
        ];
        const ENGINES: [(&str, &str); 2] = [("ffmpeg", "ffmpeg"), ("builtin", "Built-in (experimental)")];
        let engine = self.video_str("recording_engine", "ffmpeg");
        let engine_options: Vec<SelectOption> = ENGINES
            .iter()
            .map(|&(value, label)| {
                let pick: Rc<dyn Fn(&mut CapcoveApp)> =
                    Rc::new(move |this| {
                        this.set_setting(&["video", "recording_engine"], Value::from(value));
                        let current = this.str_at(VIDEO, "encoder");
                        if value == "builtin" && current.as_deref().is_some_and(|id| !builtin_has_encoder(id)) {
                            let same_codec = if current.as_deref() == Some("aom_av1") && builtin_has_encoder("svt_av1") { "svt_av1" } else { "auto" };
                            this.set_setting(&["video", "encoder"], Value::from(same_codec));
                        }
                    });
                (SharedString::from(label), value == engine, pick)
            })
            .collect();
        let minimized = self.video_str("minimized_behavior", "branded");
        let options: Vec<SelectOption> = MINIMIZED
            .iter()
            .map(|&(value, label)| {
                let pick: Rc<dyn Fn(&mut CapcoveApp)> =
                    Rc::new(move |this| this.set_setting(&["video", "minimized_behavior"], Value::from(value)));
                (SharedString::from(label), value == minimized, pick)
            })
            .collect();
        let rows = vec![
            row(
                t("Recording engine"),
                Some(match capcove_engine::recording::builtin::SOFTWARE_ENCODERS {
                    true => t("Built-in records, streams, buffers replays and exports clips in Capcove itself, without ffmpeg: on the GPU, or on the CPU with x264, x265 and SVT-AV1."),
                    false => t("Built-in records, streams, buffers replays and exports clips in Capcove itself on the GPU, without ffmpeg. It has no software encoders."),
                }),
                vec![self.select("recording-engine".into(), 260., label_of(&ENGINES, &engine).into(), engine_options, cx)],
            ),
            row(
                t("Lookahead"),
                Some(t("Built-in engine on NVIDIA. Looks 8 frames ahead to spend bits where scenes get hard: noticeably better fast motion at the same file size, for a little more GPU work.")),
                vec![self.toggle(&["video", "encoder_lookahead"], true, cx)],
            ),
            row(t("Capture cursor"), None, vec![self.toggle(&["video", "capture_cursor"], true, cx)]),
            row(
                t("Exclude overlay windows"),
                Some(t("Window recordings only. Hides overlays that render as their own separate window — overlays hooked directly into the game's own rendering (most in-game HUD notifications) can't be filtered out this way.")),
                vec![self.toggle(&["video", "exclude_overlay_windows"], false, cx)],
            ),
            row(
                t("Crop title bar"),
                Some(t("Window recordings only. Crops the OS title bar off the top of the capture — has no effect on borderless/fullscreen windows, which don't have one.")),
                vec![self.toggle(&["video", "crop_titlebar"], true, cx)],
            ),
            row(
                t("When the window is minimized"),
                Some(t("A minimized window can't be captured at all — pick what the recording shows instead")),
                vec![self.select("minimized-behavior".into(), 260., label_of(&MINIMIZED, &minimized).into(), options, cx)],
            ),
            row(
                t("Hide overlays from other capture software"),
                Some(t("Keeps the wheel, notifications, and recording indicator out of OBS/Discord/Zoom/etc. too, not just your own recording. Turn off if you want them visible on your own stream.")),
                vec![self.toggle(&["hide_overlays_from_capture"], true, cx)],
            ),
        ];
        div()
            .mt(px(4.))
            .children(rows.into_iter().enumerate().map(|(ix, row)| {
                div().when(ix > 0, |s| s.border_t_1().border_color(a(WHITE, 0.07))).child(row)
            }))
            .into_any_element()
    }

    pub(super) fn quality_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let guide_open = self.quality_guide_open;
        let capture_open = self.quality_capture_open;
        let body = div()
            .py(px(12.))
            .child(self.preset_bar(cx))
            .children(self.quality_tiles(cx))
            .child(
                div()
                    .mt(px(16.))
                    .child(disclosure("guide-toggle", "info-outline", t("Compare encoders & formats"), guide_open).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.quality_guide_open = !this.quality_guide_open;
                            cx.notify();
                        }),
                    ))
                    .when(guide_open, |s| s.child(self.codec_guide(cx))),
            )
            .into_any_element();
        let capture = div()
            .py(px(12.))
            .child(disclosure("capture-toggle", "desktop-windows", t("Capture & behavior"), capture_open).on_click(
                cx.listener(|this, _, _, cx| {
                    this.quality_capture_open = !this.quality_capture_open;
                    cx.notify();
                }),
            ))
            .when(capture_open, |s| s.child(self.capture_rows(cx)))
            .into_any_element();
        let tools = div()
            .mb(px(4.))
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(
                div()
                    .id("open-wizard")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(a(ACCENT_500, 0.15))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(ACCENT_400))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(ACCENT_500, 0.25)))
                    .child(icon("auto-awesome", 14., ACCENT_400))
                    .child(t("Quality Wizard"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_quality_wizard(window, cx))),
            )
            .child(
                div()
                    .id("open-size-calc")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(a(WHITE, 0.05))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_400))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.07)).text_color(c(STONE_200)))
                    .child(icon("calculate", 14., STONE_400))
                    .child(t("Size Calculator"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_size_calculator(window, cx))),
            )
            .into_any_element();
        vec![tools, card(Some(t("Recording Quality")), vec![body, capture]).into_any_element()]
    }
}
