//! "What-if" file size calculator opened from the Recording Quality page.

use crate::i18n::{t, t_owned};
use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, KeyDownEvent, SharedString};

use super::settings_capture::{
    builtin_has_encoder, dimensions, encoder_efficiency, fmt_size, lossless_kbps, quality_kbps, SetNumber, AUDIO_CODECS, ENCODERS,
    FPS_OPTIONS, RATE_CONTROLS,
};
use super::{icon, CapcoveApp};
use crate::theme::*;

const DURATIONS: [u32; 7] = [1, 5, 15, 30, 60, 120, 240];
const ROWS: [(&str, &str); 5] = [("p480", "480p"), ("p720", "720p"), ("p1080", "1080p"), ("p1440", "1440p"), ("p2160", "4K (2160p)")];
/// (label, bitrate multiplier, CRF/QP for quality-driven modes)
const TIERS: [(&str, f64, f64); 4] = [("Low", 0.5, 32.), ("Recommended", 1., 26.), ("High", 1.5, 20.), ("Ultra", 2., 15.)];
pub(super) type SetEncoder = Rc<dyn Fn(&mut CapcoveApp, &'static str)>;

const ENCODER_GROUPS: [(&str, &[&str]); 5] = [
    ("Auto", &["auto"]),
    ("NVIDIA NVENC", &["nvenc_h264", "nvenc_hevc", "nvenc_av1"]),
    ("AMD AMF", &["amf_h264", "amf_hevc", "amf_av1"]),
    ("Intel QSV", &["qsv_h264", "qsv_hevc", "qsv_av1"]),
    ("Software", &["x264_software", "x265_software", "svt_av1", "aom_av1"]),
];

pub(super) struct SizeCalculator {
    fps: u64,
    encoder: String,
    rate_control: String,
    audio_codec: String,
    audio_tracks: u32,
    minutes: u32,
}

/// Recommended average bitrate for game footage at a resolution, fps and encoder.
fn recommended_kbps(resolution: &str, fps: f64, encoder: &str) -> f64 {
    let (at30, at60) = match resolution {
        "p480" => (2500., 4000.),
        "p720" => (5000., 7500.),
        "p1440" => (16000., 24000.),
        "p2160" => (40000., 60000.),
        _ => (8000., 12000.),
    };
    let (base, bucket) = if fps > 30. { (at60, 60.) } else { (at30, 30.) };
    base * (fps / bucket).powf(0.7) * encoder_efficiency(encoder)
}

fn fmt_duration(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

pub(super) fn label_of(table: &[(&str, &str)], value: &str) -> String {
    table.iter().find(|(v, _)| *v == value).map_or(value, |(_, l)| l).to_owned()
}

pub(super) fn field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(STONE_500))
                .child(label.to_uppercase()),
        )
        .child(control)
}

fn header_cell(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .text_size(px(9.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(color))
        .child(text.into().to_uppercase())
}

fn table() -> Div {
    div().overflow_hidden().rounded(px(16.)).border_1().border_color(a(WHITE, 0.1)).bg(a(BLACK, 0.2))
}

fn section_title(text: &'static str) -> Div {
    div()
        .mb(px(6.))
        .mt(px(20.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(STONE_400))
        .child(text.to_uppercase())
}

impl CapcoveApp {
    pub(super) fn open_size_calculator(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let video = |key: &str| self.str_at(&["video"], key);
        self.size_calc = Some(SizeCalculator {
            fps: self.num_at(&["video"], "fps").unwrap_or(30.) as u64,
            encoder: video("encoder").unwrap_or_else(|| "auto".into()),
            rate_control: video("rate_control").unwrap_or_else(|| "cbr".into()),
            audio_codec: video("audio_codec").unwrap_or_else(|| "aac".into()),
            audio_tracks: 1,
            minutes: 30,
        });
        window.focus(&self.size_calc_focus);
        cx.notify();
    }

    fn calc_update(&mut self, change: impl FnOnce(&mut SizeCalculator)) {
        if let Some(calc) = &mut self.size_calc {
            change(calc);
        }
    }

    fn pills<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        options: Vec<(T, String)>,
        current: T,
        set: fn(&mut SizeCalculator, T),
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex().items_center().gap(px(2.)).rounded_full().bg(a(WHITE, 0.05)).p(px(2.)).children(
            options.into_iter().enumerate().map(|(ix, (value, label))| {
                let active = value == current;
                div()
                    .id((id, ix))
                    .rounded_full()
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(active, |s| s.bg(c(ACCENT_500)).text_color(c(STONE_950)))
                    .when(!active, |s| s.text_color(c(STONE_400)).hover(|s| s.text_color(c(STONE_200))))
                    .child(t_owned(&label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let value = value.clone();
                        this.calc_update(|calc| set(calc, value));
                        cx.notify();
                    }))
            }),
        )
    }

    pub(super) fn encoder_dropdown(
        &self,
        id: &'static str,
        current: &str,
        set: SetEncoder,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = label_of(&ENCODERS, current);
        let current = current.to_owned();
        let builtin = self.builtin_engine();
        let entity = cx.entity();
        self.popover(
            id.into(),
            move |_| {
                div()
                    .id(id)
                    .w(px(160.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(a(WHITE, 0.1))
                    .bg(a(WHITE, 0.05))
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(c(STONE_100))
                    .cursor_pointer()
                    .child(div().truncate().child(t_owned(&label)))
                    .child(icon("unfold-more", 13., STONE_500))
            },
            move || {
                div()
                    .id("encoder-list")
                    .w(px(208.))
                    .max_h(px(256.))
                    .overflow_y_scroll()
                    .p(px(4.))
                    .children(ENCODER_GROUPS.iter().filter(move |(_, options)| !builtin || options.iter().any(|id| builtin_has_encoder(id))).map(move |(group, options)| {
                        div()
                            .child(
                                div()
                                    .px(px(8.))
                                    .pt(px(6.))
                                    .pb(px(2.))
                                    .text_size(px(9.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(STONE_600))
                                    .child(group.to_uppercase()),
                            )
                            .children(options.iter().filter(move |id| !builtin || builtin_has_encoder(id)).map(|&value| {
                                let active = value == current;
                                let entity = entity.clone();
                                let set = set.clone();
                                div()
                                    .id(value)
                                    .truncate()
                                    .rounded(px(6.))
                                    .px(px(8.))
                                    .py(px(6.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .when(active, |s| s.bg(a(ACCENT_500, 0.2)).text_color(c(ACCENT_300)))
                                    .when(!active, |s| s.text_color(c(STONE_300)).hover(|s| s.bg(a(WHITE, 0.05))))
                                    .child(label_of(&ENCODERS, value))
                                    .on_click(move |_, _, cx| {
                                        entity.update(cx, |this, cx| {
                                            set(this, value);
                                            this.settings_popover = None;
                                            cx.notify();
                                        });
                                    })
                            }))
                    }))
                    .into_any_element()
            },
            cx,
        )
    }

    fn calc_toolbar(&self, calc: &SizeCalculator, window: &gpui::Window, cx: &mut Context<Self>) -> AnyElement {
        let set_tracks: SetNumber = Rc::new(|this, value| this.calc_update(|calc| calc.audio_tracks = value as u32));
        let minutes_focused = self.size_calc_minutes_focus.is_focused(window);
        let minutes_input = div()
            .id("calc-minutes")
            .track_focus(&self.size_calc_minutes_focus)
            .w(px(64.))
            .flex()
            .justify_end()
            .rounded(px(8.))
            .border_1()
            .border_color(if minutes_focused { c(ACCENT_500) } else { a(WHITE, 0.1) })
            .bg(a(WHITE, 0.05))
            .px(px(10.))
            .py(px(6.))
            .text_size(px(12.))
            .text_color(c(STONE_100))
            .cursor_text()
            .child(calc.minutes.to_string())
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.size_calc_minutes_focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                if let Some(digit) = key.parse::<u32>().ok().filter(|d| *d < 10 && key.len() == 1) {
                    this.calc_update(|calc| calc.minutes = (calc.minutes * 10 + digit).clamp(1, 99_999));
                } else if key == "backspace" {
                    this.calc_update(|calc| calc.minutes = (calc.minutes / 10).max(1));
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }));

        div()
            .flex()
            .flex_wrap()
            .items_end()
            .gap(px(16.))
            .rounded(px(16.))
            .border_1()
            .border_color(a(WHITE, 0.05))
            .bg(a(BLACK, 0.2))
            .p(px(16.))
            .child(field(
                t("Frame rate"),
                self.pills("calc-fps", FPS_OPTIONS.iter().map(|f| (*f, f.to_string())).collect(), calc.fps, |c, v| c.fps = v, cx),
            ))
            .child(field(
                t("Rate control"),
                self.pills(
                    "calc-rc",
                    RATE_CONTROLS.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect(),
                    calc.rate_control.clone(),
                    |c, v| c.rate_control = v,
                    cx,
                ),
            ))
            .child(field(
                t("Encoder"),
                self.encoder_dropdown(
                    "calc-encoder",
                    &calc.encoder,
                    Rc::new(|this, value| this.calc_update(|calc| calc.encoder = value.to_owned())),
                    cx,
                ),
            ))
            .child(field(
                t("Audio"),
                self.pills(
                    "calc-audio",
                    AUDIO_CODECS.iter().map(|(v, l, _)| (v.to_string(), l.to_string())).collect(),
                    calc.audio_codec.clone(),
                    |c, v| c.audio_codec = v,
                    cx,
                ),
            ))
            .child(field(
                t("Audio tracks"),
                div()
                    .pt(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.slider("calc-tracks", calc.audio_tracks as f64, (0., 6.), 96., set_tracks, cx))
                    .child(
                        div()
                            .w(px(12.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_300))
                            .child(calc.audio_tracks.to_string()),
                    ),
            ))
            .child(field(
                t("Duration"),
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .child(self.pills(
                        "calc-duration",
                        DURATIONS.iter().map(|m| (*m, fmt_duration(*m))).collect(),
                        calc.minutes,
                        |c, v| c.minutes = v,
                        cx,
                    ))
                    .child(minutes_input),
            ))
            .into_any_element()
    }

    fn reference_table() -> AnyElement {
        const FAMILIES: [(&str, &str); 3] = [("H.264", "x264_software"), ("HEVC", "x265_software"), ("AV1", "svt_av1")];
        let value_cell = |text: String, first: bool| {
            div()
                .flex_1()
                .px(px(12.))
                .py(px(8.))
                .text_center()
                .when(first, |s| s.border_l_1().border_color(a(WHITE, 0.05)))
                .child(text)
        };
        let label_cell = || div().w(px(120.)).flex_none().px(px(12.));
        table()
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .border_b_1()
                    .border_color(a(WHITE, 0.1))
                    .child(label_cell())
                    .children([30, 60].map(|fps| {
                        div()
                            .flex_1()
                            .flex()
                            .justify_center()
                            .py(px(6.))
                            .border_l_1()
                            .border_color(a(WHITE, 0.1))
                            .child(header_cell(format!("{fps} FPS"), STONE_500))
                    })),
            )
            .child(
                div()
                    .flex()
                    .border_b_1()
                    .border_color(a(WHITE, 0.1))
                    .child(label_cell().py(px(6.)).child(header_cell(t("Resolution"), STONE_500)))
                    .children([30, 60].map(|_| {
                        div().flex_1().flex().border_l_1().border_color(a(WHITE, 0.1)).children(FAMILIES.map(|(name, _)| {
                            div().flex_1().flex().justify_center().py(px(6.)).child(header_cell(name, STONE_600))
                        }))
                    })),
            )
            .children(ROWS.iter().map(|&(key, label)| {
                div()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(a(WHITE, 0.05))
                    .hover(|s| s.bg(a(WHITE, 0.03)))
                    .child(label_cell().py(px(8.)).font_weight(FontWeight::MEDIUM).text_color(c(STONE_300)).child(t(label)))
                    .children([30., 60.].map(|fps| {
                        div().flex_1().flex().text_color(c(STONE_400)).children(FAMILIES.iter().enumerate().map(
                            |(ix, (_, encoder))| {
                                value_cell(format!("{:.1}M", recommended_kbps(key, fps, encoder) / 1000.), ix == 0)
                            },
                        ))
                    }))
            }))
            .into_any_element()
    }

    fn estimate_table(calc: &SizeCalculator) -> AnyElement {
        let lossless = calc.rate_control == "lossless";
        let quality_driven = calc.rate_control == "cqp";
        let per_track = AUDIO_CODECS.iter().find(|(v, ..)| *v == calc.audio_codec).map_or(192., |(.., k)| *k);
        let audio_kbps = calc.audio_tracks as f64 * per_track;
        let fps = calc.fps as f64;
        let cell = |resolution: &str, tier: (&str, f64, f64)| -> (String, String) {
            let (width, height) = dimensions(resolution);
            let (video_kbps, sub) = if lossless {
                (lossless_kbps(width, height, fps), t("Lossless").to_owned())
            } else if quality_driven {
                (quality_kbps(width, height, fps, tier.2, &calc.encoder), format!("CRF/QP {}", tier.2))
            } else {
                let target = recommended_kbps(resolution, fps, &calc.encoder) * tier.1;
                let kbps = if calc.rate_control == "cbr" { target } else { target * 1.5 };
                (kbps, format!("{:.1} Mbps", target / 1000.))
            };
            let bytes = (video_kbps + audio_kbps) * 1000. / 8. * calc.minutes as f64 * 60.;
            (fmt_size(bytes), sub)
        };
        let tiers: Vec<(&str, f64, f64)> = if lossless { vec![(t("Lossless"), 1., 0.)] } else { TIERS.to_vec() };
        let label_cell = || div().w(px(120.)).flex_none().px(px(12.));
        table()
            .text_size(px(14.))
            .child(
                div()
                    .flex()
                    .border_b_1()
                    .border_color(a(WHITE, 0.1))
                    .child(label_cell().py(px(8.)).child(header_cell(t("Resolution"), STONE_500)))
                    .children(tiers.iter().map(|tier| {
                        div()
                            .flex_1()
                            .flex()
                            .justify_center()
                            .py(px(8.))
                            .child(header_cell(t(tier.0), if tier.0 == "Recommended" { ACCENT_400 } else { STONE_500 }))
                    })),
            )
            .children(ROWS.iter().map(|&(key, label)| {
                div()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(a(WHITE, 0.05))
                    .hover(|s| s.bg(a(WHITE, 0.03)))
                    .child(label_cell().py(px(10.)).font_weight(FontWeight::MEDIUM).text_color(c(STONE_300)).child(t(label)))
                    .children(tiers.iter().map(|&tier| {
                        let (size, sub) = cell(key, tier);
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .items_center()
                            .px(px(12.))
                            .py(px(10.))
                            .when(tier.0 == "Recommended", |s| s.bg(a(ACCENT_500, 0.1)))
                            .child(div().font_weight(FontWeight::BOLD).text_color(c(STONE_100)).child(size))
                            .when(!lossless, |s| s.child(div().text_size(px(10.)).text_color(c(STONE_600)).child(sub)))
                    }))
            }))
            .into_any_element()
    }

    pub(super) fn size_calculator_overlay(&self, window: &gpui::Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let calc = self.size_calc.as_ref()?;
        let rough = calc.rate_control == "cqp" || calc.rate_control == "lossless";
        let close = cx.listener(|this, _, _, cx| {
            this.size_calc = None;
            this.settings_popover = None;
            cx.notify();
        });
        let dialog = div()
            .id("size-calculator")
            .w_full()
            .max_w(px(1024.))
            .max_h(gpui::relative(0.88))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(24.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .shadow_2xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(a(WHITE, 0.1))
                    .bg(gpui::linear_gradient(
                        90.,
                        gpui::linear_color_stop(a(ACCENT_500, 0.1), 0.),
                        gpui::linear_color_stop(a(ACCENT_500, 0.), 1.),
                    ))
                    .px(px(24.))
                    .py(px(16.))
                    .child(
                        div()
                            .size(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(12.))
                            .bg(a(ACCENT_500, 0.15))
                            .child(icon("calculate", 20., ACCENT_400)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c(0xfafaf9))
                                    .child(t("Size Calculator")),
                            )
                            .child(div().mt(px(2.)).text_size(px(12.)).line_height(px(17.)).text_color(c(STONE_500)).child(
                                t("A what-if tool — try any encoder/rate-control/duration combination and compare every resolution and quality tier at once, independent of your actual recording settings."),
                            )),
                    )
                    .child(
                        div()
                            .id("calc-close")
                            .rounded_full()
                            .p(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.1)))
                            .child(icon("close", 18., STONE_500))
                            .on_click(close),
                    ),
            )
            .child(
                div()
                    .id("calc-body")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(24.))
                    .py(px(20.))
                    .child(self.calc_toolbar(calc, window, cx))
                    .child(section_title(t("Recommended bitrate reference")))
                    .child(Self::reference_table())
                    .child(section_title(t("Estimated size")))
                    .child(Self::estimate_table(calc))
                    .child(div().mt(px(12.)).text_size(px(11.)).line_height(px(18.)).text_color(c(STONE_600)).child(if rough {
                        t("Constant Quality and Lossless have no bitrate target at all, so these are rough estimates for typical game-recording content (moderate-to-high motion) — actual size depends heavily on what's on screen.")
                    } else {
                        "\"Recommended\" is a starting point for game-recording content (moderate-to-high motion) — Low/High/Ultra are that same bitrate at 0.5×/1.5×/2×. Every column is only an average target for VBR/VBR + Target Quality, capped around 1.5× higher."
                    })),
            );
        Some(
            div()
                .id("size-calculator-backdrop")
                .track_focus(&self.size_calc_focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(32.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.size_calc = None;
                    this.settings_popover = None;
                    cx.notify();
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.size_calc = None;
                        this.settings_popover = None;
                        cx.notify();
                    }
                }))
                .into_any_element(),
        )
    }
}
