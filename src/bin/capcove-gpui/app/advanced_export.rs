//! Advanced export for the player's trim range: resolution, encoder, format and rate control for one clip.

use crate::i18n::t;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, KeyDownEvent, SharedString, WeakEntity, Window};

use super::player_view::PlayerView;
use super::settings_capture::{
    bitrate_label, dimensions, fmt_size, lossless_kbps, quality_kbps, uses_bitrate, uses_quality, SetNumber,
    AUDIO_CODECS, RATE_CONTROLS, RESOLUTIONS,
};
use super::size_calculator::field;
use super::{icon, CapcoveApp};
use crate::clip_export;
use crate::library::VideoItem;
use crate::theme::*;

const CONTAINERS: [(&str, &str); 3] = [("mp4", "MP4"), ("mkv", "MKV"), ("mov", "MOV")];

#[derive(Default)]
struct Job {
    progress: f32,
    result: Option<Result<PathBuf, String>>,
}

pub(super) struct AdvancedExport {
    player: WeakEntity<PlayerView>,
    source: VideoItem,
    start_ms: u64,
    end_ms: u64,
    source_size: Option<(u32, u32)>,
    fps: f64,
    resolution: String,
    encoder: String,
    container: String,
    audio_codec: String,
    rate_control: String,
    bitrate_kbps: f64,
    quality: f64,
    job: Option<Arc<Mutex<Job>>>,
    error: Option<SharedString>,
}

impl AdvancedExport {
    fn target_size(&self) -> (f64, f64) {
        let source = self.source_size.map(|(w, h)| (w as f64, h as f64));
        if self.resolution == "native" {
            return source.unwrap_or((1920., 1080.));
        }
        let target = dimensions(&self.resolution);
        match source {
            Some(source) if target.1 > source.1 => source,
            _ => target,
        }
    }

    fn estimated_bytes(&self) -> f64 {
        let (width, height) = self.target_size();
        let audio = AUDIO_CODECS.iter().find(|(v, ..)| *v == self.audio_codec).map_or(192., |(.., k)| *k);
        let video = if self.rate_control == "lossless" {
            lossless_kbps(width, height, self.fps)
        } else {
            let by_quality = uses_quality(&self.rate_control)
                .then(|| quality_kbps(width, height, self.fps, self.quality, &self.encoder));
            match (by_quality, uses_bitrate(&self.rate_control)) {
                (Some(q), true) => q.min(self.bitrate_kbps),
                (Some(q), false) => q,
                _ => self.bitrate_kbps,
            }
        };
        let seconds = self.end_ms.saturating_sub(self.start_ms) as f64 / 1000.;
        (video + audio) * 1000. / 8. * seconds
    }
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

impl CapcoveApp {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_advanced_export(
        &mut self,
        player: WeakEntity<PlayerView>,
        source: VideoItem,
        start_ms: u64,
        end_ms: u64,
        source_size: Option<(u32, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = |key: &str| self.str_at(&["video"], key);
        self.advanced_export = Some(AdvancedExport {
            player,
            source,
            start_ms,
            end_ms,
            source_size,
            fps: self.num_at(&["video"], "fps").unwrap_or(30.),
            resolution: "native".into(),
            encoder: video("encoder").unwrap_or_else(|| "auto".into()),
            container: video("container").map_or_else(|| "mp4".into(), |c| c.replace("_fragmented", "")),
            audio_codec: video("audio_codec").unwrap_or_else(|| "aac".into()),
            rate_control: video("rate_control").unwrap_or_else(|| "cbr".into()),
            bitrate_kbps: self.num_at(&["video"], "bitrate_kbps").unwrap_or(12000.),
            quality: self.num_at(&["video"], "quality").unwrap_or(23.),
            job: None,
            error: None,
        });
        window.focus(&self.advanced_export_focus);
        cx.notify();
    }

    fn close_advanced_export(&mut self, cx: &mut Context<Self>) {
        if self.advanced_export.as_ref().is_some_and(|e| e.job.is_some()) {
            return;
        }
        self.advanced_export = None;
        self.settings_popover = None;
        cx.notify();
    }

    fn export_update(&mut self, change: impl FnOnce(&mut AdvancedExport)) {
        if let Some(export) = &mut self.advanced_export {
            change(export);
        }
    }

    fn run_advanced_export(&mut self, cx: &mut Context<Self>) {
        let Some(export) = &mut self.advanced_export else { return };
        if export.job.is_some() {
            return;
        }
        let job = Arc::new(Mutex::new(Job::default()));
        export.job = Some(job.clone());
        export.error = None;
        self.settings_popover = None;
        let options = clip_export::Options {
            encoder: export.encoder.clone(),
            bitrate_kbps: export.bitrate_kbps as u32,
            rate_control: export.rate_control.clone(),
            quality: export.quality as u32,
            audio_codec: export.audio_codec.clone(),
            container: Some(export.container.clone()),
            height: (export.resolution != "native").then(|| dimensions(&export.resolution).1 as u32),
        };
        let (path, start_ms, end_ms) = (export.source.path.clone(), export.start_ms, export.end_ms);
        cx.background_spawn({
            let job = job.clone();
            async move {
                let result = clip_export::export(&path, start_ms, end_ms, &options, |p| job.lock().unwrap().progress = p);
                job.lock().unwrap().result = Some(result);
            }
        })
        .detach();
        self._advanced_export = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            let result = job.lock().unwrap().result.take();
            let alive = this.update(cx, |this, cx| {
                if let Some(result) = &result {
                    this.finish_advanced_export(result.clone(), cx);
                }
                cx.notify();
            });
            if alive.is_err() || result.is_some() {
                break;
            }
        });
        cx.notify();
    }

    fn finish_advanced_export(&mut self, result: Result<PathBuf, String>, cx: &mut Context<Self>) {
        let Some(export) = &mut self.advanced_export else { return };
        export.job = None;
        match result {
            Ok(path) => {
                let export = self.advanced_export.take().expect("checked above");
                let seconds = export.end_ms.saturating_sub(export.start_ms) as f64 / 1000.;
                export
                    .player
                    .update(cx, |player, cx| player.clip_saved(&export.source, path, seconds, cx))
                    .ok();
            }
            Err(err) => export.error = Some(err.into()),
        }
    }

    fn export_pills(
        &self,
        id: &'static str,
        options: &[(&'static str, &'static str)],
        current: &str,
        set: fn(&mut AdvancedExport, String),
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex().flex_wrap().items_center().gap(px(2.)).rounded(px(16.)).bg(a(WHITE, 0.05)).p(px(2.)).children(
            options.iter().enumerate().map(|(ix, &(value, label))| {
                let active = value == current;
                div()
                    .id((id, ix))
                    .rounded_full()
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(active, |s| s.bg(c(ACCENT_500)).text_color(c(STONE_950)))
                    .when(!active, |s| s.text_color(c(STONE_400)).hover(|s| s.text_color(c(STONE_200))))
                    .child(t(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.export_update(|export| set(export, value.to_owned()));
                        cx.notify();
                    }))
            }),
        )
    }

    fn export_slider(&self, id: &'static str, value: f64, range: (f64, f64), text: String, set: SetNumber, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(self.slider(id, value, range, 316., set, cx))
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_200))
                    .child(text),
            )
    }

    pub(super) fn advanced_export_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let export = self.advanced_export.as_ref()?;
        let progress = export.job.as_ref().map(|job| job.lock().unwrap().progress);
        let busy = progress.is_some();
        let (width, height) = export.target_size();
        let seconds = export.end_ms.saturating_sub(export.start_ms) as f64 / 1000.;
        let rate_controls: Vec<(&'static str, &'static str)> = RATE_CONTROLS.to_vec();
        let set_bitrate: SetNumber = Rc::new(|this, value| {
            this.export_update(|export| export.bitrate_kbps = (value / 250.).round() * 250.)
        });
        let set_quality: SetNumber = Rc::new(|this, value| this.export_update(|export| export.quality = value));

        let body = div()
            .id("export-body")
            .flex()
            .flex_col()
            .gap(px(16.))
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(20.))
            .child(field(
                t("Resolution"),
                self.export_pills("export-res", &RESOLUTIONS, &export.resolution, |e, v| e.resolution = v, cx),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(16.))
                    .gap_y(px(12.))
                    .child(field(
                        t("Encoder"),
                        self.encoder_dropdown(
                            "export-encoder",
                            &export.encoder,
                            Rc::new(|this, value| this.export_update(|e| e.encoder = value.to_owned())),
                            cx,
                        ),
                    ))
                    .child(field(
                        "Format",
                        self.export_pills("export-container", &CONTAINERS, &export.container, |e, v| e.container = v, cx),
                    ))
                    .child(field(
                        t("Audio codec"),
                        self.export_pills(
                            "export-audio",
                            &AUDIO_CODECS.map(|(v, l, _)| (v, l)),
                            &export.audio_codec,
                            |e, v| e.audio_codec = v,
                            cx,
                        ),
                    )),
            )
            .child(field(
                t("Rate control"),
                self.export_pills("export-rc", &rate_controls, &export.rate_control, |e, v| e.rate_control = v, cx),
            ))
            .when(uses_bitrate(&export.rate_control), |s| {
                s.child(field(
                    bitrate_label(&export.rate_control),
                    self.export_slider(
                        "export-bitrate",
                        export.bitrate_kbps,
                        (500., 60000.),
                        format!("{:.1} Mbps", export.bitrate_kbps / 1000.),
                        set_bitrate,
                        cx,
                    ),
                ))
            })
            .when(uses_quality(&export.rate_control), |s| {
                s.child(field(
                    t("Quality"),
                    self.export_slider("export-quality", export.quality, (15., 51.), format!("{}", export.quality), set_quality, cx),
                ))
            })
            .child(
                div()
                    .rounded(px(16.))
                    .border_1()
                    .border_color(a(WHITE, 0.1))
                    .bg(a(BLACK, 0.2))
                    .p(px(16.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_500))
                            .child("ESTIMATED SIZE"),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(24.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(0xfafaf9))
                            .child(fmt_size(export.estimated_bytes())),
                    )
                    .child(
                        div()
                            .mt(px(2.))
                            .text_size(px(12.))
                            .text_color(c(STONE_500))
                            .child(format!("{}×{} · {}", width as u32, height as u32, clock(seconds))),
                    ),
            )
            .when_some(export.error.clone(), |s, err| s.child(div().text_size(px(12.)).text_color(c(RED_400)).child(err)))
            .when_some(progress, |s, p| {
                s.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .h(px(6.))
                                .overflow_hidden()
                                .rounded_full()
                                .bg(a(WHITE, 0.1))
                                .child(div().h_full().w(gpui::relative(p)).rounded_full().bg(c(ACCENT_500))),
                        )
                        .child(
                            div()
                                .w(px(36.))
                                .flex()
                                .justify_end()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(STONE_300))
                                .child(format!("{}%", (p * 100.).round() as u32)),
                        ),
                )
            });

        let header = div()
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
            .px(px(20.))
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
                    .child(icon("tune", 20., ACCENT_400)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(c(0xfafaf9)).child(t("Advanced Export")))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(c(STONE_500))
                            .child(t("Pick resolution, encoder, format, and bitrate for this clip")),
                    ),
            )
            .child(
                div()
                    .id("export-close")
                    .rounded_full()
                    .p(px(8.))
                    .when(busy, |s| s.opacity(0.4))
                    .when(!busy, |s| s.cursor_pointer().hover(|s| s.bg(a(WHITE, 0.1))))
                    .child(icon("close", 18., STONE_500))
                    .on_click(cx.listener(|this, _, _, cx| this.close_advanced_export(cx))),
            );

        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .border_t_1()
            .border_color(a(WHITE, 0.1))
            .px(px(20.))
            .py(px(16.))
            .child(
                div()
                    .id("export-cancel")
                    .rounded_full()
                    .px(px(16.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_400))
                    .when(busy, |s| s.opacity(0.4))
                    .when(!busy, |s| s.cursor_pointer().hover(|s| s.text_color(c(STONE_200))))
                    .child(t("Cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_advanced_export(cx))),
            )
            .child(
                div()
                    .id("export-run")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded_full()
                    .bg(c(ACCENT_500))
                    .px(px(16.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_950))
                    .when(busy, |s| s.opacity(0.6))
                    .when(!busy, |s| s.cursor_pointer().hover(|s| s.bg(c(ACCENT_400))))
                    .child(if busy { t("Exporting…") } else { t("Export") })
                    .on_click(cx.listener(|this, _, _, cx| this.run_advanced_export(cx))),
            );

        let dialog = div()
            .id("advanced-export")
            .w_full()
            .max_w(px(448.))
            .max_h(gpui::relative(0.85))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(24.))
            .border_1()
            .border_color(a(WHITE, 0.1))
            .bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(c(STONE_900), 0.),
                gpui::linear_color_stop(c(STONE_950), 1.),
            ))
            .shadow_2xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .child(footer);

        Some(
            div()
                .id("advanced-export-backdrop")
                .track_focus(&self.advanced_export_focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.7))
                .p(px(16.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| this.close_advanced_export(cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_advanced_export(cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element(),
        )
    }
}
