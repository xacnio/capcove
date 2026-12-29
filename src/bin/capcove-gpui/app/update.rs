//! Update check: status in Settings → About and the "update available" modal.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::i18n::{t, t_message, tf};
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
    Downloading(Arc<AtomicU8>),
    Installing,
}

impl UpdateStatus {
    fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading(_) | Self::Installing)
    }

    /// Progress text while an update is being fetched or started.
    fn progress(&self) -> Option<String> {
        match self {
            Self::Downloading(done) => Some(tf("Downloading update… {}%", &[&done.load(Ordering::Relaxed).to_string()])),
            Self::Installing => Some(t("Starting the installer…").into()),
            _ => None,
        }
    }
}

/// What the main update button says.
fn action_label(update: &Update) -> String {
    if update.package.is_some() {
        t("Download & Install").into()
    } else {
        t("Open download page").into()
    }
}

fn check_button(cx: &mut Context<CapcoveApp>) -> AnyElement {
    div()
        .id("check-updates")
        .w_full()
        .flex()
        .justify_center()
        .rounded(px(10.))
        .border_1()
        .border_color(a(WHITE, 0.12))
        .bg(a(WHITE, 0.06))
        .px(px(12.))
        .py(px(9.))
        .text_size(px(13.))
        .text_color(c(STONE_200))
        .cursor_pointer()
        .hover(|s| s.bg(a(WHITE, 0.12)).text_color(c(STONE_100)))
        .child(t("Check for updates"))
        .on_click(cx.listener(|this, _, _, cx| this.check_for_update(false, cx)))
        .into_any_element()
}

impl CapcoveApp {
    /// `startup` shows the modal when a newer version exists.
    pub(super) fn check_for_update(&mut self, startup: bool, cx: &mut Context<Self>) {
        // Store installs are updated by the Store.
        if self.update_status.busy() || capcove_engine::win_util::is_packaged() {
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

    /// Installs when the feed has a package for this copy, otherwise opens the release page.
    fn run_update(&mut self, update: Update, cx: &mut Context<Self>) {
        let Some(package) = update.package.clone() else {
            cx.open_url(&releases::release_page(&update.version));
            self.update_modal = None;
            cx.notify();
            return;
        };
        if self.update_status.busy() {
            return;
        }
        let done = Arc::new(AtomicU8::new(0));
        self.update_status = UpdateStatus::Downloading(done.clone());
        cx.notify();
        self.update_task = cx.spawn(async move |this, cx| {
            let download = cx.background_spawn({
                let (package, done) = (package.clone(), done.clone());
                async move { crate::updater::download(&package, &done) }
            });
            let ticker = cx.spawn({
                let this = this.clone();
                async move |cx| loop {
                    cx.background_executor().timer(Duration::from_millis(200)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            });
            let result = download.await;
            drop(ticker);
            let result = match result {
                Ok(data) => {
                    this.update(cx, |this, cx| {
                        this.update_status = UpdateStatus::Installing;
                        cx.notify();
                    })
                    .ok();
                    cx.background_spawn(async move { crate::updater::install(&package, &data) }).await
                }
                Err(err) => Err(err),
            };
            this.update(cx, |this, cx| match result {
                Ok(()) => cx.quit(),
                Err(err) => {
                    log::error!("update failed: {err}");
                    this.update_status = UpdateStatus::Error(err.into());
                    this.update_modal = None;
                    cx.notify();
                }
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
                .child(line(t_message(&format!("Couldn't check for updates: {err}")), RED_400))
                .child(check_button(cx))
                .into_any_element(),
            UpdateStatus::Downloading(_) | UpdateStatus::Installing => {
                line(self.update_status.progress().unwrap_or_default(), ACCENT_400).into_any_element()
            }
            UpdateStatus::Available(update) => {
                let target = update.clone();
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
                            .child(action_label(update))
                            .on_click(cx.listener(move |this, _, _, cx| this.run_update(target.clone(), cx))),
                    )
                    .into_any_element()
            }
        };
        body
    }

    pub(super) fn update_modal_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let update = self.update_modal.as_ref()?;
        let target = update.clone();
        let progress = self.update_status.progress();
        let busy = progress.is_some();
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
                    .border_color(a(WHITE, 0.08))
                    .child(
                        div()
                            .id("update-later")
                            .flex_1()
                            .flex()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(a(WHITE, 0.12))
                            .bg(a(WHITE, 0.06))
                            .px(px(14.))
                            .py(px(8.))
                            .text_size(px(14.))
                            .text_color(c(STONE_300))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_100)))
                            .child(t("Later"))
                            .when(!busy, |s| s.on_click(close)),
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
                            .child(progress.unwrap_or_else(|| action_label(update)))
                            .when(!busy, |s| s.on_click(cx.listener(move |this, _, _, cx| this.run_update(target.clone(), cx)))),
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
                .bg(a(BLACK, 0.55))
                .p(px(16.))
                .child(dialog)
                .into_any_element(),
        )
    }
}
