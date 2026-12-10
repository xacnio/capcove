//! Window title bar and the left icon rail.

use crate::i18n::t;
use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    canvas, div, img, point, prelude::*, px, AnyElement, Bounds, Context, FontWeight,
    IntoElement, ObjectFit, PathBuilder, Pixels, SharedString, Window, WindowControlArea,
};

use super::glass;
use super::{icon, recorder, CapcoveApp, View};
use crate::format;
use crate::theme::*;

const TITLEBAR_H: f32 = 56.;

impl CapcoveApp {
    pub(super) fn titlebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let maximized = window.is_maximized();
        let wide = window.viewport_size().width >= px(640.);

        let round_button = |id: &'static str, name: &'static str, size: f32| {
            div()
                .id(id)
                .group(id)
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(glass::pane_hover()))
                .child(icon(name, size, STONE_400).group_hover(id, |s| s.text_color(c(STONE_100))))
        };

        let modes = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded_full()
            .bg(glass::pane())
            .border_1()
            .border_color(glass::edge())
            .p(px(2.))
            .children(
                [
                    ("mode-area", "crop-free", recorder::Mode::Area),
                    ("mode-window", "window", recorder::Mode::Window),
                    ("mode-full", "fullscreen", recorder::Mode::Fullscreen),
                ]
                .into_iter()
                .map(|(id, name, mode)| {
                    let active = recorder::mode() == Some(mode);
                    div()
                        .id(id)
                        .group(id)
                        .size(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .cursor_pointer()
                        .when(active, |s| s.bg(glass::lit()))
                        .when(!active, |s| s.hover(|s| s.bg(a(WHITE, 0.08))))
                        .child(if active {
                            icon(name, 17., ACCENT_300)
                        } else {
                            icon(name, 17., STONE_400).group_hover(id, |s| s.text_color(c(STONE_100)))
                        })
                        .on_click(move |_, _, cx| recorder::open_mode(mode, cx))
                }),
            );

        let avatar = div()
            .id("avatar")
            .size(px(36.))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(a(WHITE, 0.16))
            .hover(|s| s.border_color(a(WHITE, 0.32)))
            .cursor_pointer()
            .child(match &self.avatar {
                Some(image) => img(image.clone())
                    .size_full()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => {
                    let initial = self
                        .library
                        .as_ref()
                        .and_then(|l| l.account_initial)
                        .unwrap_or('?');
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(c(STONE_800))
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(c(STONE_600))
                        .child(SharedString::from(initial.to_string()))
                        .into_any_element()
                }
            });

        let control = |id: &'static str, name: &'static str, area: WindowControlArea, danger: bool| {
            div()
                .id(id)
                .group(id)
                .h_full()
                .w(px(46.))
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| {
                    if danger {
                        s.bg(c(RED_500))
                    } else {
                        s.bg(a(WHITE, 0.08))
                    }
                })
                .child(icon(name, 12., STONE_500).group_hover(id, move |s| {
                    s.text_color(c(if danger { WHITE } else { STONE_200 }))
                }))
        };

        div()
            .h(px(TITLEBAR_H))
            .flex_none()
            .flex()
            .items_center()
            .child(
                div()
                    .id("titlebar-brand")
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .window_control_area(WindowControlArea::Drag)
                    .child(img(self.logo.clone()).size(px(28.)))
                    .when(wide, |s| {
                        s.child(
                            div()
                                .ml(px(4.))
                                .text_size(px(12.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c(STONE_500))
                                .child("CAPCOVE"),
                        )
                    }),
            )
            .child(
                div()
                    .h_full()
                    .py(px(6.))
                    .flex()
                    .gap(px(8.))
                    .children(self.session_badges(cx)),
            )
            .child(
                div()
                    .id("titlebar-drag")
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .child(round_button("wheel", "donut", 18.).on_click(cx.listener(|this, _, _, cx| {
                        let recent = this.recent_clips();
                        super::wheel::toggle(recent, cx);
                    })))
                    .child(modes)
                    .child(
                        div()
                            .relative()
                            .child(round_button("transfers", "cloud", 18.).on_click(cx.listener(|this, _, _, cx| {
                                let just_closed = this.transfer_panel_closed.is_some_and(|at| at.elapsed().as_millis() < 300);
                                this.transfer_panel = !this.transfer_panel && !just_closed;
                                cx.notify();
                            })))
                            .when(!self.transfers.is_empty(), |s| {
                                s.child(
                                    div()
                                        .absolute()
                                        .top(px(2.))
                                        .right(px(2.))
                                        .min_w(px(16.))
                                        .h(px(16.))
                                        .px(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .bg(c(ACCENT_500))
                                        .text_size(px(9.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c(STONE_950))
                                        .child(self.transfers.len().to_string()),
                                )
                            }),
                    )
                    .child(avatar),
            )
            .child(
                div()
                    .h_full()
                    .flex()
                    .child(control("win-min", "win-min", WindowControlArea::Min, false))
                    .child(control(
                        "win-max",
                        if maximized { "win-restore" } else { "win-max" },
                        WindowControlArea::Max,
                        false,
                    ))
                    .child(control("win-close", "win-close", WindowControlArea::Close, true)),
            )
            .into_any_element()
    }

    pub(super) fn rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let view = self.view;
        let button = |id: &'static str, name: &'static str, target: Option<View>, cx: &mut Context<Self>| {
            let active = target == Some(view);
            div()
                .id(id)
                .group(id)
                .size(px(44.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .when(active, |s| s.bg(glass::lit()).border_1().border_color(a(ACCENT_400, 0.35)))
                .when(!active, |s| s.hover(|s| s.bg(glass::pane_hover())))
                .child(if active {
                    icon(name, 19., ACCENT_300)
                } else {
                    icon(name, 19., STONE_400).group_hover(id, |s| s.text_color(c(STONE_100)))
                })
                .on_click(cx.listener(move |this, _, _, cx| match target {
                    Some(target) => {
                        this.view = target;
                        cx.notify();
                    }
                    None => {
                        if let Some(library) = &this.library {
                            cx.open_with_system(&library.root);
                        }
                    }
                }))
        };

        div()
            .w(px(58.))
            .ml(px(10.))
            .mb(px(10.))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .py(px(12.))
            .rounded(px(20.))
            .bg(glass::pane())
            .border_1()
            .border_color(glass::edge())
            .shadow_lg()
            .child(button("rail-folders", "folders", Some(View::Folders), cx))
            .child(button("rail-gallery", "layout-grid", Some(View::Gallery), cx))
            .child(div().flex_1())
            .children(self.storage_ring())
            .child(button("rail-open", "folder", None, cx))
            .child(button("rail-settings", "gear", Some(View::Settings), cx))
            .into_any_element()
    }

    fn storage_ring(&self) -> Option<AnyElement> {
        let library = self.library.as_ref()?;
        let used: u64 = library.local_bytes();
        let limit = library.storage_limit_bytes;
        let ratio = limit.map_or(0., |limit| (used as f64 / limit as f64).min(1.) as f32);
        let fill = match limit {
            None => ACCENT_400,
            Some(_) if ratio > 0.9 => RED_500,
            Some(_) if ratio > 0.7 => AMBER_500,
            Some(_) => EMERALD_500,
        };
        let ring = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                let center = bounds.center();
                let radius = 16.;
                let arc = |from: f32, to: f32| {
                    let mut path = PathBuilder::stroke(px(3.5));
                    let steps = ((to - from) / TAU * 96.).ceil().max(1.) as usize;
                    for step in 0..=steps {
                        let angle = from + (to - from) * step as f32 / steps as f32;
                        let p = point(
                            center.x + px(radius * angle.cos()),
                            center.y + px(radius * angle.sin()),
                        );
                        if step == 0 {
                            path.move_to(p);
                        } else {
                            path.line_to(p);
                        }
                    }
                    path.build().ok()
                };
                if let Some(track) = arc(0., TAU) {
                    window.paint_path(track, a(WHITE, 0.12));
                }
                if ratio > 0. {
                    if let Some(progress) = arc(-FRAC_PI_2, -FRAC_PI_2 + TAU * ratio) {
                        window.paint_path(progress, c(fill));
                    }
                }
            },
        )
        .size(px(42.));

        let limit_label = limit.map_or_else(|| t("No limit").to_string(), format::bytes_rail);
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .id("storage")
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(2.))
                        .rounded(px(8.))
                        .py(px(4.))
                        .hover(|s| s.bg(a(WHITE, 0.06)))
                        .child(
                            div()
                                .relative()
                                .size(px(42.))
                                .child(ring)
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon("hard-drive", 15., STONE_400)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(STONE_200))
                                .child(format::bytes_rail(used)),
                        )
                        .child(
                            div()
                                .text_size(px(9.))
                                .text_color(c(STONE_500))
                                .child(limit_label),
                        ),
                )
                .into_any_element(),
        )
    }
}
