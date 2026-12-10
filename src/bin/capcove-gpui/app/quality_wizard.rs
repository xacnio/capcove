//! Guided alternative to the raw encoder, bitrate and CRF controls.

use crate::i18n::{t, upper};
use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, KeyDownEvent, Window};
use serde_json::Value;

use super::settings_capture::{ENCODERS, RATE_CONTROLS, RESOLUTIONS};
use super::{icon, CapcoveApp};
use crate::theme::*;

/// "auto" only ever resolves to H.264, so Quality and Small File pick explicitly, most efficient first.
const EFFICIENT_RANKING: [&str; 13] = [
    "nvenc_av1", "amf_av1", "qsv_av1", "nvenc_hevc", "amf_hevc", "qsv_hevc", "svt_av1", "aom_av1",
    "x265_software", "nvenc_h264", "amf_h264", "qsv_h264", "x264_software",
];

const VIOLET_400: u32 = 0xa78bfa;
const VIOLET_500: u32 = 0x8b5cf6;
const ROSE_400: u32 = 0xfb7185;
const ROSE_500: u32 = 0xf43f5e;
const EMERALD_400: u32 = 0x34d399;

#[derive(Clone, Copy)]
enum Tint {
    Amber,
    Accent,
    Emerald,
    Violet,
    Rose,
    Stone,
}

impl Tint {
    /// (text color, base color for tinted fills and borders)
    fn colors(self) -> (u32, u32) {
        match self {
            Tint::Amber => (AMBER_400, AMBER_500),
            Tint::Accent => (ACCENT_400, ACCENT_500),
            Tint::Emerald => (EMERALD_400, EMERALD_500),
            Tint::Violet => (VIOLET_400, VIOLET_500),
            Tint::Rose => (ROSE_400, ROSE_500),
            Tint::Stone => (STONE_400, STONE_500),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Priority,
    Content,
    Resolution,
    Audio,
    Presets,
    Review,
}

struct Choice {
    id: &'static str,
    icon: &'static str,
    tint: Tint,
    popular: bool,
    label: &'static str,
    desc: &'static str,
}

const fn choice(id: &'static str, icon: &'static str, tint: Tint, popular: bool, label: &'static str, desc: &'static str) -> Choice {
    Choice { id, icon, tint, popular, label, desc }
}

const PRIORITIES: [Choice; 3] = [
    choice("quality", "md-star", Tint::Amber, false, "Quality", "I want it to look as good as possible"),
    choice("balanced", "balance", Tint::Accent, true, "Balanced", "Good quality without huge files"),
    choice("small", "compress", Tint::Emerald, false, "File size", "Keep recordings small"),
];
const CONTENTS: [Choice; 5] = [
    choice("competitive", "gps-fixed", Tint::Rose, false, "Competitive shooters", "Valorant, CS2, Fortnite, Apex Legends — fast, precise motion"),
    choice("moba", "groups", Tint::Amber, false, "MOBA / team strategy", "League of Legends, Dota 2, Overwatch 2"),
    choice("openworld", "explore", Tint::Accent, true, "Open-world / story games", "GTA V, Elden Ring, Red Dead Redemption 2, Cyberpunk 2077"),
    choice("strategy", "apartment", Tint::Emerald, false, "Strategy / builder / sim", "Civilization, Cities: Skylines, The Sims — slower-paced"),
    choice("variety", "chat", Tint::Stone, false, "Variety / just chatting", "Browsing, apps, IRL — mostly static image"),
];
const RESOLUTION_CHOICES: [Choice; 3] = [
    choice("native", "md-fullscreen", Tint::Accent, true, "Native", "Same as your screen — sharpest option"),
    choice("p1080", "high-quality", Tint::Emerald, false, "1080p", "Smaller files, still sharp"),
    choice("p720", "aspect-ratio", Tint::Stone, false, "720p", "Smallest files, good for quick clips"),
];
const AUDIO_CHOICES: [Choice; 2] = [
    choice("best", "graphic-eq", Tint::Violet, false, "Best quality", "Lossless audio, bigger files"),
    choice("standard", "volume-up", Tint::Accent, true, "Standard", "Great quality, much smaller files"),
];
const PRESETS: [Choice; 4] = [
    choice("quality", "md-star", Tint::Amber, false, "Best Quality", "Highest fidelity, larger files"),
    choice("balanced", "balance", Tint::Accent, true, "Balanced", "Good quality, reasonable size"),
    choice("small", "compress", Tint::Emerald, false, "Small File", "Saves space, capped at 1080p"),
    choice("lossless", "workspace-premium", Tint::Violet, false, "Lossless", "Nothing thrown away — huge files"),
];

#[derive(Clone, Default)]
struct Patch {
    rate_control: &'static str,
    quality: Option<i64>,
    bitrate_kbps: Option<i64>,
    fps: Option<u64>,
    encoder: &'static str,
    audio_codec: &'static str,
    resolution: Option<&'static str>,
    container: Option<&'static str>,
}

fn best_encoder(priority: &str, available: &[&str]) -> &'static str {
    if priority == "balanced" {
        return "auto";
    }
    EFFICIENT_RANKING.into_iter().find(|id| available.contains(id)).unwrap_or("auto")
}

fn priority_base(priority: &str) -> Patch {
    match priority {
        "quality" => Patch { rate_control: "vbr_cq", quality: Some(18), bitrate_kbps: Some(20000), ..Default::default() },
        "small" => Patch { rate_control: "vbr", bitrate_kbps: Some(6000), ..Default::default() },
        _ => Patch { rate_control: "vbr", bitrate_kbps: Some(12000), ..Default::default() },
    }
}

/// (fps, bitrate multiplier, CRF/QP delta) for the motion level of a content type.
fn content_adjust(content: &str) -> (u64, f64, i64) {
    match content {
        "competitive" | "moba" => (60, 1.3, -2),
        "openworld" => (30, 1., 0),
        _ => (30, 0.8, 2),
    }
}

fn wizard_result(priority: &str, content: &str, resolution: &str, audio: &str, available: &[&str]) -> Patch {
    let (fps, mult, delta) = content_adjust(content);
    let base = priority_base(priority);
    Patch {
        fps: Some(fps),
        encoder: best_encoder(priority, available),
        audio_codec: if audio == "best" { "flac" } else { "aac" },
        resolution: (resolution != "native").then_some(match resolution {
            "p720" => "p720",
            _ => "p1080",
        }),
        bitrate_kbps: base.bitrate_kbps.map(|kbps| ((kbps as f64 * mult / 100.).round() as i64 * 100).max(1000)),
        quality: base.quality.map(|q| (q + delta).clamp(10, 45)),
        ..base
    }
}

fn preset_result(id: &str, available: &[&str]) -> Patch {
    if id == "lossless" {
        // Hardware "lossless" modes are only their lowest QP; x264 is bit-exact.
        return Patch {
            rate_control: "lossless",
            encoder: "x264_software",
            container: Some("mkv"),
            audio_codec: "flac",
            ..Default::default()
        };
    }
    let (audio_codec, resolution) = match id {
        "quality" => ("flac", None),
        "small" => ("opus", Some("p1080")),
        _ => ("aac", None),
    };
    Patch { fps: Some(30), encoder: best_encoder(id, available), audio_codec, resolution, ..priority_base(id) }
}

pub(super) struct QualityWizard {
    step: Step,
    priority: Option<&'static str>,
    content: Option<&'static str>,
    resolution: Option<&'static str>,
    from_presets: bool,
    patch: Option<Patch>,
}

fn label_of(table: &[(&str, &str)], value: &str) -> String {
    table.iter().find(|(v, _)| *v == value).map_or(value, |(_, l)| l).to_owned()
}

fn badge(text: &'static str, tint: Tint) -> Div {
    let (fg, base) = tint.colors();
    div()
        .rounded_full()
        .px(px(8.))
        .py(px(2.))
        .text_size(px(9.))
        .font_weight(FontWeight::BOLD)
        .bg(a(base, 0.15))
        .text_color(c(fg))
        .child(text.to_uppercase())
}

fn stat_chip(icon_name: &'static str, label: &'static str, value: String) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(a(WHITE, 0.05))
        .bg(a(WHITE, 0.02))
        .px(px(12.))
        .py(px(10.))
        .child(icon(icon_name, 15., STONE_500))
        .child(
            div()
                .min_w(px(0.))
                .child(
                    div()
                        .text_size(px(9.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(STONE_600))
                        .child(label.to_uppercase()),
                )
                .child(div().truncate().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_200)).child(value)),
        )
}

/// Lays cards out in rows of `columns`, padding the last row so widths stay equal.
fn grid(columns: usize, cards: Vec<AnyElement>) -> Div {
    let mut rows = Vec::new();
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut row: Vec<AnyElement> = cards.by_ref().take(columns).collect();
        while row.len() < columns {
            row.push(div().flex_1().flex_basis(px(0.)).min_w(px(0.)).into_any_element());
        }
        rows.push(div().flex().gap(px(12.)).children(row));
    }
    div().flex().flex_col().gap(px(12.)).children(rows)
}

impl CapcoveApp {
    pub(super) fn open_quality_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wizard = Some(QualityWizard {
            step: Step::Priority,
            priority: None,
            content: None,
            resolution: None,
            from_presets: false,
            patch: None,
        });
        window.focus(&self.wizard_focus);
        if self.encoders.is_none() {
            self._encoder_probe = cx.spawn(async move |this, cx| {
                let available = cx.background_spawn(async { crate::encoders::available() }).await;
                this.update(cx, |this, cx| {
                    this.encoders = Some(available);
                    cx.notify();
                })
                .ok();
            });
        }
        cx.notify();
    }

    fn close_wizard(&mut self, cx: &mut Context<Self>) {
        self.wizard = None;
        cx.notify();
    }

    fn wizard_pick(&mut self, id: &'static str) {
        let available = self.encoders.unwrap_or_default();
        let Some(wizard) = &mut self.wizard else { return };
        match wizard.step {
            Step::Priority => {
                wizard.priority = Some(id);
                wizard.from_presets = false;
                wizard.step = Step::Content;
            }
            Step::Content => {
                wizard.content = Some(id);
                wizard.step = Step::Resolution;
            }
            Step::Resolution => {
                wizard.resolution = Some(id);
                wizard.step = Step::Audio;
            }
            Step::Audio => {
                let (Some(priority), Some(content), Some(resolution)) = (wizard.priority, wizard.content, wizard.resolution)
                else {
                    return;
                };
                wizard.patch = Some(wizard_result(priority, content, resolution, id, available));
                wizard.step = Step::Review;
            }
            Step::Presets => {
                wizard.patch = Some(preset_result(id, available));
                wizard.step = Step::Review;
            }
            Step::Review => {}
        }
    }

    fn wizard_back(&mut self) {
        let Some(wizard) = &mut self.wizard else { return };
        wizard.step = match wizard.step {
            Step::Review if wizard.from_presets => Step::Presets,
            Step::Review => Step::Audio,
            Step::Audio => Step::Resolution,
            Step::Resolution => Step::Content,
            Step::Content | Step::Presets | Step::Priority => Step::Priority,
        };
    }

    fn wizard_apply(&mut self, cx: &mut Context<Self>) {
        let Some(patch) = self.wizard.as_ref().and_then(|w| w.patch.clone()) else { return };
        let mut set = |key: &str, value: Value| self.set_setting(&["video", key], value);
        set("rate_control", Value::from(patch.rate_control));
        set("encoder", Value::from(patch.encoder));
        set("audio_codec", Value::from(patch.audio_codec));
        let optional = [
            ("quality", patch.quality.map(Value::from)),
            ("bitrate_kbps", patch.bitrate_kbps.map(Value::from)),
            ("fps", patch.fps.map(Value::from)),
            ("resolution", patch.resolution.map(Value::from)),
            ("container", patch.container.map(Value::from)),
        ];
        for (key, value) in optional {
            if let Some(value) = value {
                set(key, value);
            }
        }
        self.close_wizard(cx);
    }

    fn option_card(&self, item: &'static Choice, selected: bool, preset: bool, cx: &mut Context<Self>) -> AnyElement {
        let (fg, base) = item.tint.colors();
        let card = div()
            .id(item.id)
            .group(item.id)
            .relative()
            .flex_1()
            .flex_basis(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(16.))
            .border_1()
            .cursor_pointer()
            .when(selected, |s| s.border_color(a(base, 0.5)).bg(a(base, 0.1)))
            .when(!selected, |s| {
                s.border_color(a(WHITE, 0.1))
                    .bg(a(WHITE, 0.03))
                    .hover(|s| s.border_color(a(WHITE, 0.2)).bg(a(WHITE, 0.06)))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.wizard_pick(item.id);
                cx.notify();
            }));
        let desc = div().w_full().text_size(px(11.)).line_height(px(15.)).text_color(c(STONE_500)).child(t(item.desc));
        if preset {
            return card
                .p(px(16.))
                .when(item.popular, |s| s.child(div().absolute().top(px(12.)).right(px(12.)).child(badge(t("Popular"), item.tint))))
                .child(
                    div()
                        .size(px(36.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(12.))
                        .bg(a(base, 0.1))
                        .child(icon(item.icon, 18., fg)),
                )
                .child(div().text_size(px(14.)).font_weight(FontWeight::BOLD).text_color(c(STONE_100)).child(t(item.label)))
                .child(desc)
                .into_any_element();
        }
        card.items_center()
            .px(px(16.))
            .py(px(20.))
            .text_center()
            .when(item.popular, |s| {
                s.child(div().absolute().top(px(-10.)).left_0().right_0().flex().justify_center().child(badge(t("Popular"), item.tint)))
            })
            .child(
                icon(item.icon, 24., if selected { fg } else { STONE_500 })
                    .when(!selected, |s| s.group_hover(item.id, |s| s.text_color(c(STONE_300)))),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(if selected { STONE_100 } else { STONE_300 }))
                    .child(t(item.label)),
            )
            .child(desc)
            .into_any_element()
    }

    fn question(&self, prompt: &'static str, choices: &'static [Choice], selected: Option<&str>, columns: usize, cx: &mut Context<Self>) -> Div {
        let cards = choices.iter().map(|item| self.option_card(item, selected == Some(item.id), false, cx)).collect();
        div()
            .child(div().mb(px(16.)).text_size(px(15.)).font_weight(FontWeight::MEDIUM).text_color(c(STONE_200)).child(prompt))
            .child(grid(columns, cards).pt(px(10.)))
    }

    fn review(&self, patch: &Patch, cx: &mut Context<Self>) -> Div {
        let video = |key: &str| self.str_at(&["video"], key);
        let resolution = patch.resolution.map(str::to_owned).or_else(|| video("resolution")).unwrap_or_else(|| "native".into());
        let fps = patch.fps.or_else(|| self.num_at(&["video"], "fps").map(|f| f as u64)).unwrap_or(30);
        let rate_control = label_of(&RATE_CONTROLS, patch.rate_control);
        let rate_control = match patch.quality {
            Some(q) => format!("{rate_control} · CRF/QP {q}"),
            None => rate_control,
        };
        let bitrate = patch.bitrate_kbps.map_or("—".into(), |kbps| format!("~{:.0} Mbps", kbps as f64 / 1000.));
        let note = if patch.encoder == "x264_software" {
            Some(t("Pinned to software x264 — it's the one encoder here that's genuinely bit-exact lossless, not just a very-high-quality approximation."))
        } else if patch.encoder.contains("hevc") || patch.encoder.contains("av1") {
            Some(t("This device has a more efficient encoder than plain H.264, so it's picked explicitly — \"Automatic\" never reaches for it on its own."))
        } else {
            None
        };
        let pair = |left: Div, right: Div| div().flex().gap(px(8.)).child(left).child(right);
        div()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(pair(
                        stat_chip("aspect-ratio", t("Resolution"), label_of(&RESOLUTIONS, &resolution)),
                        stat_chip("speed", "Frame rate", format!("{fps} FPS")),
                    ))
                    .child(pair(stat_chip("graphic-eq", t("Rate control"), rate_control), stat_chip("tune", t("Bitrate"), bitrate)))
                    .child(pair(
                        stat_chip("memory", t("Encoder"), label_of(&ENCODERS, patch.encoder)),
                        stat_chip("verified", t("Audio codec"), patch.audio_codec.to_uppercase()),
                    )),
            )
            .when_some(note, |s, note| {
                s.child(
                    div()
                        .mt(px(12.))
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .rounded(px(12.))
                        .bg(a(WHITE, 0.03))
                        .px(px(12.))
                        .py(px(10.))
                        .text_size(px(11.))
                        .line_height(px(17.))
                        .text_color(c(STONE_500))
                        .child(icon("auto-awesome", 13., ACCENT_500).mt(px(2.)))
                        .child(div().flex_1().min_w(px(0.)).child(t(note))),
                )
            })
            .when(patch.rate_control == "lossless", |s| {
                s.child(div().mt(px(12.)).text_size(px(11.)).line_height(px(17.)).text_color(c(STONE_600)).child(
                    t("Lossless files are enormous (can run into hundreds of Mbps) and need a capable CPU — only use this if you specifically need pixel-perfect footage."),
                ))
            })
            .child(
                div()
                    .mt(px(16.))
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("wizard-cancel")
                            .rounded(px(12.))
                            .px(px(16.))
                            .py(px(12.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_500))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(STONE_300)))
                            .child(t("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.close_wizard(cx))),
                    )
                    .child(
                        div()
                            .id("wizard-apply")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.))
                            .rounded(px(12.))
                            .bg(c(ACCENT_500))
                            .py(px(12.))
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(STONE_950))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(ACCENT_400)))
                            .child(icon("md-check", 18., STONE_950))
                            .child(t("Apply these settings"))
                            .on_click(cx.listener(|this, _, _, cx| this.wizard_apply(cx))),
                    ),
            )
    }

    pub(super) fn quality_wizard_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let wizard = self.wizard.as_ref()?;
        let step = wizard.step;
        let title = match step {
            Step::Priority => t("Question 1 of 4"),
            Step::Content => t("Question 2 of 4"),
            Step::Resolution => t("Question 3 of 4"),
            Step::Audio => t("Question 4 of 4"),
            Step::Review => t("All set — review and apply"),
            Step::Presets => t("Or just pick a preset"),
        };
        let progress = match step {
            Step::Priority => 0.2,
            Step::Content => 0.4,
            Step::Resolution => 0.6,
            Step::Audio => 0.8,
            Step::Review => 1.,
            Step::Presets => 0.,
        };
        let body = match step {
            Step::Priority => self
                .question(t("What matters most to you?"), &PRIORITIES, wizard.priority, 3, cx)
                .child(
                    div()
                        .id("wizard-presets")
                        .mt(px(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .rounded(px(12.))
                        .border_1()
                        .border_dashed()
                        .border_color(a(WHITE, 0.15))
                        .py(px(12.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(STONE_400))
                        .cursor_pointer()
                        .hover(|s| s.border_color(a(ACCENT_500, 0.4)).text_color(c(ACCENT_300)))
                        .child(icon("workspace-premium", 14., STONE_400))
                        .child(t("Already know what you want? Jump to ready-made presets"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(wizard) = &mut this.wizard {
                                wizard.from_presets = true;
                                wizard.step = Step::Presets;
                            }
                            cx.notify();
                        })),
                ),
            Step::Content => self.question(t("Which games do you mostly play?"), &CONTENTS, wizard.content, 3, cx),
            Step::Resolution => {
                self.question(t("What resolution should recordings be?"), &RESOLUTION_CHOICES, wizard.resolution, 3, cx)
            }
            Step::Audio => self.question(t("How important is audio quality?"), &AUDIO_CHOICES, None, 2, cx),
            Step::Presets => grid(2, PRESETS.iter().map(|item| self.option_card(item, false, true, cx)).collect()),
            Step::Review => match &wizard.patch {
                Some(patch) => self.review(patch, cx),
                None => div(),
            },
        };
        let dialog = div()
            .id("quality-wizard")
            .w(px(672.))
            .max_w_full()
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
                    .mx(px(24.))
                    .mt(px(14.))
                    .h(px(3.))
                    .flex_none()
                    .rounded_full()
                    .bg(a(WHITE, 0.05))
                    .child(div().h_full().rounded_full().w(gpui::relative(progress)).bg(c(ACCENT_500))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(24.))
                    .pt(px(12.))
                    .pb(px(16.))
                    .when(step != Step::Priority, |s| {
                        s.child(
                            div()
                                .id("wizard-back")
                                .rounded_full()
                                .p(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(a(WHITE, 0.1)))
                                .child(icon("arrow-back", 16., STONE_500))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.wizard_back();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c(ACCENT_500))
                                    .child(icon("auto-awesome", 12., ACCENT_500))
                                    .child(upper(t("Wizard"))),
                            )
                            .child(
                                div()
                                    .mt(px(2.))
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c(0xfafaf9))
                                    .child(t(title)),
                            ),
                    )
                    .child(
                        div()
                            .id("wizard-close")
                            .rounded_full()
                            .p(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.1)))
                            .child(icon("close", 18., STONE_500))
                            .on_click(cx.listener(|this, _, _, cx| this.close_wizard(cx))),
                    ),
            )
            .child(body.px(px(24.)).pb(px(24.)));
        Some(
            div()
                .id("quality-wizard-backdrop")
                .track_focus(&self.wizard_focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(32.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| this.close_wizard(cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_wizard(cx);
                    }
                }))
                .into_any_element(),
        )
    }
}
