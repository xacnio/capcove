//! What's New modal: release notes since the last seen version, or the full history.

use crate::i18n::t;
use gpui::{
    div, prelude::*, px, relative, AnyElement, Context, ElementId, FontWeight, HighlightStyle, InteractiveText,
    SharedString, StyledText,
};

use super::settings::button;
use super::{icon, CapcoveApp};
use crate::releases::{self, Block, Inline, Release, CURRENT};
use crate::theme::*;

pub(super) struct WhatsNew {
    releases: Vec<Release>,
    open: Vec<bool>,
    /// Shown at startup: closing it marks the current version as seen.
    startup: bool,
}

impl WhatsNew {
    fn new(mut releases: Vec<Release>, startup: bool) -> Self {
        releases.sort_by(|a, b| releases::compare(&b.version, &a.version));
        let open = (0..releases.len()).map(|ix| ix == 0).collect();
        Self { releases, open, startup }
    }
}

pub(super) fn rich(id: ElementId, inline: &Inline) -> AnyElement {
    let mut highlights: Vec<_> = inline
        .bold
        .iter()
        .map(|range| {
            (range.clone(), HighlightStyle { color: Some(c(STONE_100)), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() })
        })
        .chain(inline.code.iter().map(|range| {
            (range.clone(), HighlightStyle { color: Some(c(ACCENT_300)), background_color: Some(c(STONE_900)), ..Default::default() })
        }))
        .chain(inline.links.iter().map(|(range, _)| (range.clone(), HighlightStyle { color: Some(c(ACCENT_400)), ..Default::default() })))
        .collect();
    highlights.sort_by_key(|(range, _)| range.start);
    let urls: Vec<String> = inline.links.iter().map(|(_, url)| url.clone()).collect();
    let ranges = inline.links.iter().map(|(range, _)| range.clone()).collect();
    InteractiveText::new(id, StyledText::new(inline.text.clone()).with_highlights(highlights))
        .on_click(ranges, move |ix, _, cx| {
            if let Some(url) = urls.get(ix) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

pub(super) fn notes(version: &str, body: &str) -> AnyElement {
    let blocks = releases::parse(releases::changelog(body));
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_size(px(14.))
        .line_height(relative(1.6))
        .text_color(c(STONE_300))
        .children(blocks.iter().enumerate().map(|(ix, block)| {
            let id = ElementId::Name(SharedString::from(format!("note:{version}:{ix}")));
            match block {
                Block::Heading(inline) => div().pt(px(4.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(rich(id, inline)),
                Block::Paragraph(inline) => div().child(rich(id, inline)),
                Block::Bullet(inline) => div()
                    .flex()
                    .gap(px(8.))
                    .pl(px(4.))
                    .child(div().flex_none().text_color(c(STONE_600)).child("•"))
                    .child(div().flex_1().min_w(px(0.)).child(rich(id, inline))),
            }
            .into_any_element()
        }))
        .into_any_element()
}

impl CapcoveApp {
    /// At startup: shows notes for releases newer than the last seen version.
    pub(super) fn check_whats_new(&mut self, cx: &mut Context<Self>) {
        let last_seen = self.settings.str(&["last_seen_version"]).map(str::to_owned);
        let Some(last_seen) = last_seen.filter(|seen| releases::compare(CURRENT, seen).is_gt()) else {
            if self.settings.str(&["last_seen_version"]) != Some(CURRENT) {
                self.set_setting(&["last_seen_version"], CURRENT.into());
            }
            return;
        };
        self.whats_new_task = cx.spawn(async move |this, cx| {
            let fetched = cx.background_spawn(async { releases::fetch() }).await.unwrap_or_default();
            let pending: Vec<Release> = fetched
                .into_iter()
                .filter(|r| releases::compare(&r.version, &last_seen).is_gt() && releases::compare(&r.version, CURRENT).is_le())
                .collect();
            let _ = this.update(cx, |this, cx| {
                if pending.is_empty() {
                    this.set_setting(&["last_seen_version"], CURRENT.into());
                } else {
                    this.whats_new = Some(WhatsNew::new(pending, true));
                }
                cx.notify();
            });
        });
    }

    pub(super) fn open_release_history(&mut self, cx: &mut Context<Self>) {
        if self.release_history_loading {
            return;
        }
        self.release_history_loading = true;
        cx.notify();
        self.whats_new_task = cx.spawn(async move |this, cx| {
            let fetched = cx.background_spawn(async { releases::fetch() }).await;
            let _ = this.update(cx, |this, cx| {
                this.release_history_loading = false;
                match fetched {
                    Ok(list) => {
                        let list = list.into_iter().filter(|r| releases::compare(&r.version, CURRENT).is_le()).collect();
                        this.whats_new = Some(WhatsNew::new(list, false));
                    }
                    Err(err) => this.settings_error = Some(format!("Release history could not be loaded: {err}").into()),
                }
                cx.notify();
            });
        });
    }

    fn close_whats_new(&mut self, cx: &mut Context<Self>) {
        if self.whats_new.take().is_some_and(|state| state.startup) {
            self.set_setting(&["last_seen_version"], CURRENT.into());
        }
        cx.notify();
    }

    pub(super) fn whats_new_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.whats_new.as_ref()?;
        let entries = state.releases.iter().enumerate().map(|(ix, release)| {
            let open = state.open.get(ix).copied().unwrap_or(false);
            div()
                .when(ix > 0, |s| s.mt(px(12.)).pt(px(12.)).border_t_1().border_color(a(WHITE, 0.08)))
                .child(
                    div()
                        .id(ElementId::NamedInteger("release".into(), ix as u64))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .py(px(4.))
                        .cursor_pointer()
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(STONE_100))
                                .child(release.name.clone().unwrap_or_else(|| release.version.clone())),
                        )
                        .child(icon(if open { "chevron-up" } else { "chevron-down" }, 15., STONE_500))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(open) = this.whats_new.as_mut().and_then(|state| state.open.get_mut(ix)) {
                                *open = !*open;
                            }
                            cx.notify();
                        })),
                )
                .when(open, |s| s.child(div().mt(px(8.)).pl(px(2.)).child(notes(&release.version, &release.body))))
        });
        let dialog = div()
            .id("whats-new")
            .w(px(560.))
            .max_w_full()
            .max_h(relative(0.85))
            .flex()
            .flex_col()
            .rounded(px(20.))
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
                    .justify_between()
                    .px(px(24.))
                    .py(px(16.))
                    .border_b_1()
                    .border_color(a(WHITE, 0.08))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(t("What's New")))
                    .child(
                        div()
                            .id("whats-new-x")
                            .rounded(px(4.))
                            .p(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(icon("x", 16., STONE_500))
                            .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx))),
                    ),
            )
            .child(
                div()
                    .id("whats-new-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(24.))
                    .py(px(16.))
                    .when(state.releases.is_empty(), |s| {
                        s.child(div().text_size(px(13.)).text_color(c(STONE_500)).child(t("No releases found.")))
                    })
                    .children(entries),
            )
            .child(
                div().flex_none().px(px(24.)).py(px(16.)).border_t_1().border_color(a(WHITE, 0.08)).child(
                    button("whats-new-close", t("Got it"), true)
                        .flex()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx))),
                ),
            );
        Some(
            div()
                .id("whats-new-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(16.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx)))
                .into_any_element(),
        )
    }
}
