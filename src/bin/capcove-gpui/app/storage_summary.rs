//! Startup storage summary: recordings auto-deleted since the last ack, and an over-limit warning.

use crate::i18n::t;
use std::path::Path;

use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight};
use serde_json::Value;

use super::settings::{button, Page};
use super::{icon, CapcoveApp, View};
use crate::theme::*;

struct Deletion {
    name: String,
    size: u64,
}

pub(super) struct StorageSummary {
    deletions: Vec<Deletion>,
    /// (used, limit) bytes when over the limit with auto-delete off.
    over_limit: Option<(u64, u64)>,
    recycle_bin: bool,
}

fn fmt_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn deletions_since(acked_at: i64) -> Vec<Deletion> {
    let entries: Vec<Value> = std::env::var_os("APPDATA")
        .map(|dir| Path::new(&dir).join("dev.xacnio.capcove").join("deletion_log.json"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    entries
        .iter()
        .filter(|entry| entry.get("deleted_at").and_then(Value::as_i64).unwrap_or_default() > acked_at)
        .filter_map(|entry| {
            Some(Deletion {
                name: entry.get("name")?.as_str()?.to_owned(),
                size: entry.get("size").and_then(Value::as_u64).unwrap_or_default(),
            })
        })
        .collect()
}

impl CapcoveApp {
    /// Builds the summary once, after the first library load.
    pub(super) fn check_storage_summary(&mut self) {
        if self.storage_summary_checked {
            return;
        }
        let Some(library) = &self.library else { return };
        self.storage_summary_checked = true;
        let get = |key: &str| self.settings.get(&[key]).cloned();
        let acked_at = get("deletion_summary_acked_at").and_then(|v| v.as_i64()).unwrap_or_default();
        let deletions = deletions_since(acked_at);
        let auto_delete = get("auto_delete_oldest").and_then(|v| v.as_bool()).unwrap_or(false);
        let over_limit = library.storage_limit_bytes.filter(|_| !auto_delete).and_then(|limit| {
            let used: u64 = library.local_bytes();
            (used > limit).then_some((used, limit))
        });
        if deletions.is_empty() && over_limit.is_none() {
            return;
        }
        self.storage_summary = Some(StorageSummary {
            deletions,
            over_limit,
            recycle_bin: get("use_recycle_bin").and_then(|v| v.as_bool()).unwrap_or(true),
        });
    }

    fn ack_storage_summary(&mut self, cx: &mut Context<Self>) {
        self.set_setting(&["deletion_summary_acked_at"], chrono::Utc::now().timestamp().into());
        self.storage_summary = None;
        cx.notify();
    }

    fn deletions_section(state: &StorageSummary, cx: &mut Context<Self>) -> AnyElement {
        let count = state.deletions.len();
        let freed: u64 = state.deletions.iter().map(|d| d.size).sum();
        let list = div()
            .id("storage-summary-list")
            .mt(px(10.))
            .max_h(px(160.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(c(STONE_800))
            .bg(a(STONE_900, 0.6))
            .children(state.deletions.iter().enumerate().map(|(i, entry)| {
                let file = entry.name.rsplit('/').next().unwrap_or(&entry.name).to_owned();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .when(i > 0, |s| s.border_t_1().border_color(a(STONE_800, 0.7)))
                    .child(div().min_w(px(0.)).truncate().text_color(c(STONE_300)).child(file))
                    .child(div().flex_none().text_color(c(STONE_500)).child(fmt_bytes(entry.size)))
            }));
        let note = if state.recycle_bin {
            t("These went to the Recycle Bin — you can still restore them from there.")
        } else {
            t("The Recycle Bin was off, so these are gone for good.")
        };
        section(
            icon("cleaning", 24., ACCENT_400),
            t("Storage cleanup"),
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .mt(px(4.))
                        .text_size(px(14.))
                        .text_color(c(STONE_300))
                        .child(format!(
                            "{count} recording{} auto-deleted · {} freed",
                            if count == 1 { "" } else { "s" },
                            fmt_bytes(freed)
                        )),
                )
                .child(list)
                .child(div().mt(px(10.)).text_size(px(12.)).text_color(c(STONE_500)).child(t(note)))
                .when(state.recycle_bin, |s| {
                    s.child(div().mt(px(8.)).flex().child(
                        div()
                            .id("open-recycle-bin")
                            .rounded(px(8.))
                            .border_1()
                            .border_color(c(STONE_700))
                            .px(px(12.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_300))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(STONE_800)))
                            .child(t("Open Recycle Bin"))
                            .on_click(cx.listener(|_, _, _, _| {
                                let _ = std::process::Command::new("explorer.exe").arg("shell:RecycleBinFolder").spawn();
                            })),
                    ))
                }),
        )
    }

    pub(super) fn storage_summary_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.storage_summary.as_ref()?;
        let over_limit = state.over_limit.map(|(used, limit)| {
            section(
                icon("warning", 24., AMBER_400),
                t("Over your storage limit"),
                div().mt(px(4.)).text_size(px(14.)).text_color(c(STONE_300)).child(format!(
                    "Using {} of your {} limit, and auto-delete is off — nothing will be cleaned up automatically.",
                    fmt_bytes(used),
                    fmt_bytes(limit)
                )),
            )
        });
        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .px(px(24.))
            .pt(px(4.))
            .pb(px(24.))
            .when(state.over_limit.is_some(), |s| {
                s.child(
                    div()
                        .id("storage-summary-settings")
                        .rounded(px(8.))
                        .px(px(14.))
                        .py(px(8.))
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(STONE_300))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(STONE_800)))
                        .child(t("Storage settings"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.storage_summary = None;
                            this.view = View::Settings;
                            this.settings_page = Page::Storage;
                            cx.notify();
                        })),
                )
            })
            .child(button("storage-summary-close", t("Got it"), true).on_click(cx.listener(|this, _, _, cx| this.ack_storage_summary(cx))));
        let dialog = div()
            .id("storage-summary")
            .w(px(480.))
            .max_w_full()
            .flex()
            .flex_col()
            .rounded(px(16.))
            .border_1()
            .border_color(a(STONE_700, 0.6))
            .bg(c(STONE_950))
            .shadow_2xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(16.))
                    .when(!state.deletions.is_empty(), |s| s.child(Self::deletions_section(state, cx)))
                    .children(over_limit),
            )
            .child(footer);
        Some(
            div()
                .id("storage-summary-backdrop")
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

fn section(glyph: impl IntoElement, title: &'static str, body: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .child(div().mt(px(2.)).flex_none().child(glyph))
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .flex()
                .flex_col()
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(t(title)))
                .child(body),
        )
        .into_any_element()
}
