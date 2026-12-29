//! Terms, privacy policy and license shown in-app from the repo's own files.

use crate::i18n::t;
use gpui::{div, prelude::*, px, relative, AnyElement, Context, ElementId, FontWeight, KeyDownEvent, SharedString};

use super::whats_new::rich;
use super::{icon, CapcoveApp};
use crate::releases::{self, Block};
use crate::theme::*;

const TERMS: &str = include_str!("../../../../TERMS.md");
const PRIVACY: &str = include_str!("../../../../PRIVACY.md");
const LICENSE: &str = include_str!("../../../../LICENSE");
/// The bundled programs that come under their own license.
const THIRD_PARTY: &str = "Third-party software\n\nThe installer ships ffmpeg.exe and ffprobe.exe from FFmpeg (https://ffmpeg.org),\nbuild N-129746-g840e827cc0 by BtbN/FFmpeg-Builds, with x264 and x265. They are\nseparate programs that Capcove runs, licensed under the GNU General Public\nLicense version 3 (https://www.gnu.org/licenses/gpl-3.0.html), not under the\nMIT license above.\n\nFFmpeg source: https://github.com/FFmpeg/FFmpeg/tree/840e827cc0\nBuild scripts and library versions: https://github.com/BtbN/FFmpeg-Builds";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LegalDoc {
    Terms,
    Privacy,
    License,
}

impl LegalDoc {
    fn title(self) -> &'static str {
        match self {
            LegalDoc::Terms => t("Terms of Service"),
            LegalDoc::Privacy => t("Privacy Policy"),
            LegalDoc::License => t("License"),
        }
    }
}

/// Markdown body without its H1 and trailing date line, plus that date.
fn split_markdown(raw: &str) -> (&str, Option<&str>) {
    let body = raw.trim();
    let body = match body.strip_prefix('#') {
        Some(rest) if !rest.starts_with('#') => rest.split_once('\n').map_or("", |(_, rest)| rest),
        _ => body,
    };
    let Some(marker) = body.rfind("*Last updated:") else { return (body.trim(), None) };
    let updated = body[marker + "*Last updated:".len()..].trim().trim_end_matches('*').trim();
    let body = body[..marker].trim_end();
    let body = body.strip_suffix("---").unwrap_or(body);
    (body.trim(), Some(updated))
}

fn markdown(doc: LegalDoc, body: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .text_size(px(14.))
        .line_height(relative(1.6))
        .text_color(c(STONE_300))
        .children(releases::parse(body).iter().enumerate().map(|(ix, block)| {
            let id = ElementId::Name(SharedString::from(format!("legal:{}:{ix}", doc as u8)));
            match block {
                Block::Heading(inline) => div()
                    .when(ix > 0, |s| s.mt(px(12.)))
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_100))
                    .child(rich(id, inline)),
                Block::Paragraph(inline) => div().child(rich(id, inline)),
                Block::Bullet(inline) => div()
                    .flex()
                    .gap(px(8.))
                    .pl(px(8.))
                    .child(div().flex_none().text_color(c(STONE_500)).child("•"))
                    .child(div().flex_1().min_w(px(0.)).child(rich(id, inline))),
            }
            .into_any_element()
        }))
        .into_any_element()
}

fn plain(text: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .font_family("Consolas")
        .text_size(px(12.))
        .line_height(relative(1.5))
        .text_color(c(STONE_400))
        .children(text.trim().lines().map(|line| div().min_h(px(18.)).child(line.to_owned())))
        .into_any_element()
}

/// Matches the recorder's `accepted_legal_version` format.
pub(super) fn legal_version() -> String {
    format!("{}|{}", split_markdown(TERMS).1.unwrap_or_default(), split_markdown(PRIVACY).1.unwrap_or_default())
}

impl CapcoveApp {
    /// Asks for re-acceptance when either doc changed. Returns true when the modal is shown.
    pub(super) fn check_legal_update(&mut self) -> bool {
        if !self.settings.bool(&["onboarded"], false) {
            return false;
        }
        let version = legal_version();
        if self.settings.str(&["accepted_legal_version"]) == Some(version.as_str()) {
            return false;
        }
        self.legal_update = Some(LegalDoc::Terms);
        true
    }

    fn accept_legal_update(&mut self, cx: &mut Context<Self>) {
        self.set_setting(&["accepted_legal_version"], legal_version().into());
        self.legal_update = None;
        self.check_whats_new(cx);
        cx.notify();
    }

    pub(super) fn legal_update_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.legal_update?;
        let (body, updated) = split_markdown(if tab == LegalDoc::Privacy { PRIVACY } else { TERMS });
        let tab_button = |doc: LegalDoc| {
            let active = doc == tab;
            div()
                .id(ElementId::Name(SharedString::from(format!("legal-update-tab:{}", doc as u8))))
                .rounded(px(8.))
                .px(px(12.))
                .py(px(6.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(active, |s| s.bg(c(ACCENT_500)).text_color(c(STONE_950)))
                .when(!active, |s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_400)).hover(|s| s.bg(a(WHITE, 0.08))))
                .child(doc.title())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.legal_update = Some(doc);
                    cx.notify();
                }))
        };

        let dialog = div()
            .id("legal-update")
            .w_full()
            .max_w(px(560.))
            .max_h(relative(0.85))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .shadow_2xl()
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(12.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_100))
                            .child(t("Terms & Privacy Policy updated")),
                    )
                    .child(div().mt(px(4.)).text_size(px(14.)).text_color(c(STONE_400)).child(
                        t("Capcove's Terms of Service and/or Privacy Policy have changed since you last accepted them. Please review and accept to continue."),
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(6.))
                    .px(px(24.))
                    .child(tab_button(LegalDoc::Terms))
                    .child(tab_button(LegalDoc::Privacy)),
            )
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("legal-update-body:{}", tab as u8))))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(24.))
                    .py(px(16.))
                    .when_some(updated, |s, updated| {
                        s.child(div().mb(px(12.)).text_size(px(12.)).text_color(c(STONE_500)).child(updated.to_owned()))
                    })
                    .child(markdown(tab, body)),
            )
            .child(
                div().flex_none().px(px(24.)).py(px(16.)).border_t_1().border_color(a(WHITE, 0.08)).child(
                    div()
                        .id("legal-update-accept")
                        .w_full()
                        .flex()
                        .justify_center()
                        .rounded(px(8.))
                        .px(px(14.))
                        .py(px(8.))
                        .bg(c(ACCENT_400))
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(STONE_950))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(ACCENT_300)))
                        .child(t("I Agree, Continue"))
                        .on_click(cx.listener(|this, _, _, cx| this.accept_legal_update(cx))),
                ),
            );

        Some(
            div()
                .id("legal-update-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(16.))
                .child(dialog)
                .into_any_element(),
        )
    }

    pub(super) fn open_legal_doc(&mut self, doc: LegalDoc, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.legal_doc = Some(doc);
        window.focus(&self.legal_doc_focus);
        cx.notify();
    }

    fn close_legal_doc(&mut self, cx: &mut Context<Self>) {
        self.legal_doc = None;
        cx.notify();
    }

    pub(super) fn legal_doc_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.legal_doc?;
        let (body, updated) = match doc {
            LegalDoc::Terms => {
                let (body, updated) = split_markdown(TERMS);
                (markdown(doc, body), updated)
            }
            LegalDoc::Privacy => {
                let (body, updated) = split_markdown(PRIVACY);
                (markdown(doc, body), updated)
            }
            LegalDoc::License => (plain(&format!("{}\n\n{THIRD_PARTY}", LICENSE.trim())), None),
        };

        let dialog = div()
            .id("legal-doc")
            .w_full()
            .max_w(px(560.))
            .max_h(relative(0.85))
            .flex()
            .flex_col()
            .overflow_hidden()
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
                    .child(
                        div()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(STONE_100))
                                    .child(doc.title()),
                            )
                            .when_some(updated, |s, updated| {
                                s.child(div().mt(px(2.)).text_size(px(12.)).text_color(c(STONE_500)).child(updated.to_owned()))
                            }),
                    )
                    .child(
                        div()
                            .id("legal-close")
                            .rounded_full()
                            .p(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.1)))
                            .child(icon("close", 18., STONE_500))
                            .on_click(cx.listener(|this, _, _, cx| this.close_legal_doc(cx))),
                    ),
            )
            .child(div().id("legal-body").flex_1().min_h(px(0.)).overflow_y_scroll().px(px(24.)).py(px(16.)).child(body));

        Some(
            div()
                .id("legal-doc-backdrop")
                .track_focus(&self.legal_doc_focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(16.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| this.close_legal_doc(cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_legal_doc(cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_title_and_date() {
        let (body, updated) = split_markdown("# Terms\n\nHello\n\n---\n*Last updated: July 9, 2026*\n");
        assert_eq!(body, "Hello");
        assert_eq!(updated, Some("July 9, 2026"));
    }

    #[test]
    fn legal_version_has_both_dates() {
        let version = legal_version();
        let (terms, privacy) = version.split_once('|').unwrap();
        assert!(!terms.is_empty() && !privacy.is_empty());
    }
}
