//! Update check: status in Settings → About and the "update available" modal.

use crate::i18n::{t, tf};
use gpui::{div, prelude::*, px, relative, AnyElement, Context, FontWeight, SharedString};

use super::whats_new::notes;
use super::CapcoveApp;
use crate::releases::{self, Update};
use crate::theme::*;

#[derive(Default)]
pub(super) enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Error(SharedString),
    Available(Update),
}

fn check_button(cx: &mut Context<CapcoveApp>) -> AnyElement {
    div()
        .id("check-updates")
        .w_full()
        .flex()
        .justify_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(STONE_700))
        .bg(a(STONE_800, 0.6))
        .px(px(12.))
        .py(px(8.))
        .text_size(px(12.))
        .text_color(c(STONE_300))
        .cursor_pointer()
        .hover(|s| s.bg(a(STONE_700, 0.6)).text_color(c(STONE_100)))
        .child(t("Check for updates"))
        .on_click(cx.listener(|this, _, _, cx| this.check_for_update(false, cx)))
        .into_any_element()
}

impl CapcoveApp {
    /// `startup` shows the modal when a newer version exists.
    pub(super) fn check_for_update(&mut self, startup: bool, cx: &mut Context<Self>) {
        if matches!(self.update_status, UpdateStatus::Checking) {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        cx.notify();
        self.update_task = cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { releases::check_update() }).await;
            this.update(cx, |this, cx| {
                this.update_status = match result {
                    Ok(Some(update)) => {
                        if startup {
                            this.update_modal = Some(update.clone());
                        }
                        UpdateStatus::Available(update)
                    }
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(err) => UpdateStatus::Error(err.into()),
                };
                cx.notify();
            })
            .ok();
        });
    }

    pub(super) fn update_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let line = |text: String, color: u32| div().text_size(px(12.)).text_color(c(color)).child(text);
        let body = match &self.update_status {
            UpdateStatus::Idle => check_button(cx),
            UpdateStatus::Checking => line(t("Checking for updates…").into(), STONE_500).into_any_element(),
            UpdateStatus::UpToDate => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(line(t("You're up to date").into(), EMERALD_500))
                .child(check_button(cx))
                .into_any_element(),
            UpdateStatus::Error(err) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(line(format!("Couldn't check for updates: {err}"), RED_400))
                .child(check_button(cx))
                .into_any_element(),
            UpdateStatus::Available(update) => {
                let version = update.version.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(line(tf("Version {} is available", &[&update.version]), ACCENT_400))
                    .when(!update.notes.is_empty(), |s| {
                        s.child(
                            div()
                                .id("update-notes")
                                .max_h(px(96.))
                                .overflow_y_scroll()
                                .text_size(px(11.))
                                .text_color(c(STONE_500))
                                .child(update.notes.clone()),
                        )
                    })
                    .child(
                        div()
                            .id("update-download")
                            .w_full()
                            .flex()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(a(ACCENT_700, 0.5))
                            .bg(a(ACCENT_700, 0.2))
                            .px(px(12.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(c(ACCENT_400))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(ACCENT_700, 0.3)).text_color(c(ACCENT_300)))
                            .child(t("Open download page"))
                            .on_click(move |_, _, cx| cx.open_url(&releases::release_page(&version))),
                    )
                    .into_any_element()
            }
        };
        div().px(px(16.)).py(px(12.)).border_b_1().border_color(c(STONE_800)).child(body).into_any_element()
    }

    pub(super) fn update_modal_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let update = self.update_modal.as_ref()?;
        let version = update.version.clone();
        let close = cx.listener(|this, _, _, cx| {
            this.update_modal = None;
            cx.notify();
        });
        let dialog = div()
            .id("update-modal")
            .w_full()
            .max_w(px(480.))
            .max_h(relative(0.85))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.))
            .border_1()
            .border_color(a(STONE_700, 0.6))
            .bg(c(STONE_950))
            .shadow_2xl()
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(12.))
                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(t("Update available")))
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(14.))
                            .text_color(c(ACCENT_400))
                            .child(tf("Version {} is available", &[&update.version])),
                    ),
            )
            .child(
                div()
                    .id("update-modal-notes")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(24.))
                    .py(px(16.))
                    .child(notes(&update.version, &update.notes)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(8.))
                    .px(px(24.))
                    .py(px(16.))
                    .border_t_1()
                    .border_color(a(STONE_800, 0.6))
                    .child(
                        div()
                            .id("update-later")
                            .flex_1()
                            .flex()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(c(STONE_700))
                            .bg(a(STONE_800, 0.6))
                            .px(px(14.))
                            .py(px(8.))
                            .text_size(px(14.))
                            .text_color(c(STONE_300))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(STONE_700, 0.6)).text_color(c(STONE_100)))
                            .child(t("Later"))
                            .on_click(close),
                    )
                    .child(
                        div()
                            .id("update-open")
                            .flex_1()
                            .flex()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(c(ACCENT_500))
                            .px(px(14.))
                            .py(px(8.))
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_950))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(ACCENT_400)))
                            .child(t("Open download page"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.open_url(&releases::release_page(&version));
                                this.update_modal = None;
                                cx.notify();
                            })),
                    ),
            );
        Some(
            div()
                .id("update-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.85))
                .p(px(16.))
                .child(dialog)
                .into_any_element(),
        )
    }
}
