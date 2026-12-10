//! Settings → Recording Mode and Storage pages.

use crate::i18n::{t, tf};
use std::path::Path;
use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, PathPromptOptions, SharedString};
use serde_json::Value;

use super::settings::{button, card, row, Page, SelectOption};
use super::{icon, CapcoveApp};
use crate::library::Kind;
use crate::theme::*;

const MODES: [(&str, &str, &str, &str); 3] = [
    (
        "clips",
        "bolt",
        "Replay Buffer",
        "When a fullscreen game is detected, the replay buffer starts so your clip hotkeys work; nothing is saved unless you press them",
    ),
    (
        "full_session",
        "record-dot",
        "Full Session",
        "A full recording starts as soon as a fullscreen game is detected and is saved when the game closes",
    ),
    ("off", "block", "Off", "Nothing starts automatically — recordings and clipping are manual only"),
];

const MODE_PATH: &[&str] = &["video", "replay_buffer", "game_detect_mode"];

const LIMIT_PRESETS_MB: [u64; 15] = [
    100, 250, 500, 750, 5 << 10, 10 << 10, 25 << 10, 50 << 10, 100 << 10, 250 << 10, 500 << 10,
    750 << 10, 1000 << 10, 2000 << 10, 5000 << 10,
];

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
        format!("{value:.2} {}", UNITS[unit])
    }
}

fn limit_label(mb: u64) -> String {
    let trim = |v: f64| if v.fract() == 0. { format!("{v:.0}") } else { format!("{v:.1}") };
    if mb < 1024 {
        format!("{mb} MB")
    } else if mb < 1000 << 10 {
        format!("{} GB", trim(mb as f64 / 1024.))
    } else {
        format!("{} TB", trim(mb as f64 / 1024. / 1000.))
    }
}

/// (free, total) bytes of the volume holding `path`.
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut free = 0u64;
    let mut total = 0u64;
    let dir = path.ancestors().find(|dir| dir.exists())?;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), Some(&mut total), None) }.ok()?;
    Some((free, total))
}

fn legend(color: u32, label: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(div().size(px(8.)).rounded_full().bg(c(color)))
        .child(label)
        .into_any_element()
}

struct DeletionEntry {
    name: String,
    size: u64,
    reason: Value,
    deleted_at: i64,
}

fn deletion_log() -> Vec<DeletionEntry> {
    let entries: Vec<Value> = std::env::var_os("APPDATA")
        .map(|dir| Path::new(&dir).join("dev.xacnio.capcove").join("deletion_log.json"))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|entry| {
            Some(DeletionEntry {
                name: entry.get("name")?.as_str()?.to_owned(),
                size: entry.get("size").and_then(Value::as_u64).unwrap_or_default(),
                reason: entry.get("reason").cloned().unwrap_or(Value::Null),
                deleted_at: entry.get("deleted_at").and_then(Value::as_i64).unwrap_or_default(),
            })
        })
        .collect()
}

impl CapcoveApp {
    pub(super) fn mode_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mode = self.settings.str(MODE_PATH).unwrap_or("off").to_owned();
        let desc = MODES.iter().find(|(id, ..)| *id == mode).map_or(MODES[2].3, |m| m.3);

        let tabs = div()
            .flex()
            .gap(px(4.))
            .rounded(px(12.))
            .bg(a(BLACK, 0.28))
            .p(px(4.))
            .children(MODES.iter().map(|&(id, icon_name, label, _)| {
                let selected = mode == id;
                div()
                    .id(id)
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .px(px(8.))
                    .py(px(12.))
                    .cursor_pointer()
                    .when(selected, |s| s.bg(a(WHITE, 0.08)).border_color(a(WHITE, 0.12)))
                    .when(!selected, |s| s.border_color(gpui::transparent_black()).hover(|s| s.bg(a(WHITE, 0.06))))
                    .child(icon(icon_name, 18., if selected { ACCENT_400 } else { STONE_600 }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(if selected { STONE_100 } else { STONE_500 }))
                            .child(t(label)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_setting(MODE_PATH, Value::String(id.to_owned()));
                        cx.notify();
                    }))
            }));

        let info = div()
            .mt(px(12.))
            .flex()
            .items_start()
            .gap(px(8.))
            .rounded(px(8.))
            .bg(a(WHITE, 0.04))
            .px(px(12.))
            .py(px(10.))
            .child(div().mt(px(2.)).child(icon("info-outline", 14., STONE_600)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .line_height(px(19.))
                    .text_color(c(STONE_400))
                    .child(t(desc)),
            );

        let youtube = (mode == "full_session").then(|| {
            div()
                .mt(px(8.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .rounded(px(8.))
                .border_1()
                .border_color(a(WHITE, 0.07))
                .bg(a(BLACK, 0.2))
                .px(px(12.))
                .py(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(14.))
                                .text_color(c(STONE_200))
                                .child(icon("youtube", 14., RED_500))
                                .child(t("Also stream the session to YouTube")),
                        )
                        .child(
                            div()
                                .mt(px(2.))
                                .text_size(px(12.))
                                .text_color(c(STONE_500))
                                .child(t("Sends the session to your channel as a live broadcast over RTMP (visibility set below) and ends it when the game closes. Needs a connected Google account — any encoder works, including HEVC/AV1.")),
                        ),
                )
                .child(self.toggle(&["video", "replay_buffer", "full_session_youtube_live"], false, cx))
        });

        vec![card(
            Some(t("Recording Mode")),
            vec![div().py(px(12.)).child(tabs).child(info).children(youtube).into_any_element()],
        )
        .into_any_element()]
    }

    pub(super) fn storage_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            self.local_storage_card(cx),
            self.cleanup_rules_card(cx),
            self.deletion_log_card(),
        ]
    }

    fn local_storage_card(&self, cx: &mut Context<Self>) -> AnyElement {
        #[allow(unused_mut)]
        let mut root = self.library.as_ref().map(|library| library.root.clone());
        #[cfg(debug_assertions)]
        if let Some(path) = super::store_shots::demo_storage_path() {
            root = Some(path.into());
        }
        let folder = div()
            .py(px(12.))
            .child(div().mb(px(4.)).text_size(px(14.)).text_color(c(STONE_200)).child(t("Recordings folder")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(a(WHITE, 0.12))
                            .bg(a(WHITE, 0.08))
                            .px(px(12.))
                            .py(px(6.))
                            .text_size(px(14.))
                            .text_color(c(if root.is_some() { STONE_100 } else { STONE_600 }))
                            .child(div().truncate().child(
                                root.as_ref().map_or_else(|| t("Loading…").to_owned(), |root| root.display().to_string()),
                            )),
                    )
                    .child(button("browse-recordings", t("Browse"), false).on_click(cx.listener(|_, _, _, cx| {
                        let picked = cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: None,
                        });
                        cx.spawn(async move |this, cx| {
                            let Ok(Ok(Some(paths))) = picked.await else { return };
                            let Some(dir) = paths.into_iter().next() else { return };
                            this.update(cx, |this, cx| {
                                this.set_setting(
                                    &["video", "recordings_dir"],
                                    Value::String(dir.to_string_lossy().into_owned()),
                                );
                                this._load = Self::load(cx);
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    }))),
            )
            .into_any_element();

        let limit_mb = self.settings.get(&["storage_limit_mb"]).and_then(Value::as_u64);
        let mut options: Vec<SelectOption> = vec![(
            t("Unlimited").into(),
            limit_mb.is_none(),
            Rc::new(|this: &mut CapcoveApp| this.set_storage_limit(Value::Null)),
        )];
        options.extend(LIMIT_PRESETS_MB.iter().map(|&mb| {
            let pick: Rc<dyn Fn(&mut CapcoveApp)> = Rc::new(move |this: &mut CapcoveApp| this.set_storage_limit(mb.into()));
            (SharedString::from(limit_label(mb)), limit_mb == Some(mb), pick)
        }));
        let limit_select = self.select(
            "storage-limit".into(),
            120.,
            limit_mb.map_or_else(|| t("Unlimited").into(), |mb| limit_label(mb).into()),
            options,
            cx,
        );

        let (clips, recordings) = self.library.as_ref().map_or((0, 0), |library| {
            library.items.iter().filter(|item| item.hosted.is_none()).fold((0u64, 0u64), |(clips, recordings), item| match item.kind {
                Kind::Clip => (clips + item.size, recordings),
                Kind::Video => (clips, recordings + item.size),
            })
        });
        let local = clips + recordings;
        let disk = root.as_deref().and_then(disk_space);
        let limit_bytes = limit_mb.map(|mb| mb * 1024 * 1024);

        let mut segments = vec![(clips, ACCENT_400), (recordings, ACCENT_700)];
        let mut legends = vec![
            legend(ACCENT_400, format!("{} {}", t("Clips"), fmt_bytes(clips))),
            legend(ACCENT_700, format!("{} {}", t("Recordings"), fmt_bytes(recordings))),
        ];
        let bar_total = match (limit_bytes, disk) {
            (Some(limit), _) => {
                segments.push((limit.saturating_sub(local), STONE_800));
                legends.push(if local > limit {
                    div().text_color(c(RED_400)).child(tf("over by {}", &[&fmt_bytes(local - limit)])).into_any_element()
                } else {
                    div().child(format!("{} / {}", fmt_bytes(local), fmt_bytes(limit))).into_any_element()
                });
                limit.max(local).max(1)
            }
            (None, Some((free, total))) => {
                let other = total.saturating_sub(free).saturating_sub(local);
                segments.push((other, STONE_600));
                segments.push((free, STONE_800));
                legends.push(legend(STONE_600, format!("{} {}", t("Other"), fmt_bytes(other))));
                legends.push(div().child(tf("{} free of {}", &[&fmt_bytes(free), &fmt_bytes(total)])).into_any_element());
                total.max(1)
            }
            (None, None) => local.max(1),
        };
        let drive_letter = root
            .as_ref()
            .and_then(|root| root.to_str())
            .and_then(|root| root.chars().next().filter(|ch| ch.is_ascii_alphabetic() && root[1..].starts_with(':')))
            .map(|ch| ch.to_ascii_uppercase());

        let usage = div()
            .py(px(12.))
            .child(
                div()
                    .mb(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().text_size(px(14.)).text_color(c(STONE_200)).child(t("Usage")))
                    .child(limit_select),
            )
            .when_some(drive_letter, |s, letter| {
                s.child(div().mb(px(4.)).text_size(px(12.)).text_color(c(STONE_500)).child(tf("Drive {}", &[&letter])))
            })
            .child(
                div()
                    .h(px(8.))
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .rounded_full()
                    .bg(a(WHITE, 0.08))
                    .children(segments.into_iter().filter(|(bytes, _)| *bytes > 0).map(|(bytes, color)| {
                        div().h_full().flex_none().w(gpui::relative(bytes as f32 / bar_total as f32)).bg(c(color))
                    })),
            )
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(16.))
                    .gap_y(px(4.))
                    .text_size(px(11.))
                    .text_color(c(STONE_500))
                    .children(legends),
            )
            .into_any_element();

        let drive = row(
            t("Google Drive backup"),
            Some(t("Manage automatic uploads and your connected account from Drive settings.")),
            vec![button("open-drive", t("Open Drive Settings"), false)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_page = Page::Drive;
                    cx.notify();
                }))
                .into_any_element()],
        );

        card(Some(t("Local Storage")), vec![folder, usage, drive]).into_any_element()
    }

    fn set_storage_limit(&mut self, value: Value) {
        if let Some(library) = &mut self.library {
            library.storage_limit_bytes = value.as_u64().map(|mb| mb * 1024 * 1024);
        }
        self.set_setting(&["storage_limit_mb"], value);
    }

    fn cleanup_rules_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_limit = self.settings.get(&["storage_limit_mb"]).is_some_and(|v| !v.is_null());
        let set_limit_hint = t("Set a limit above to enable this.");
        let auto_delete_hint = if !has_limit {
            set_limit_hint
        } else if self.settings.bool(&["auto_delete_oldest"], false) && !self.settings.bool(&["use_recycle_bin"], true) {
            t("Recycle Bin is off below — deleted files won't be recoverable.")
        } else {
            t("Removes the oldest local files first, without asking, until usage drops back under the limit.")
        };
        card(
            Some(t("Automatic Cleanup")),
            vec![
                row(
                    t("Delete oldest recordings when over the limit"),
                    Some(auto_delete_hint),
                    vec![self.toggle(&["auto_delete_oldest"], false, cx)],
                ),
                row(
                    t("Skip clips when cleaning up"),
                    Some(if has_limit {
                        t("Automatic cleanup removes full recordings only; clips are never touched.")
                    } else {
                        set_limit_hint
                    }),
                    vec![self.toggle(&["only_delete_long_recordings"], false, cx)],
                ),
                row(
                    t("Send deleted videos to Recycle Bin"),
                    Some(t("Applies to manual deletes too, not just automatic cleanup.")),
                    vec![self.toggle(&["use_recycle_bin"], true, cx)],
                ),
                row(
                    t("Never auto-delete favorites"),
                    Some(t("Applies to this limit cleanup and every folder's own auto-delete-after-days rule alike.")),
                    vec![self.toggle(&["keep_favorites"], false, cx)],
                ),
            ],
        )
        .into_any_element()
    }

    fn deletion_log_card(&self) -> AnyElement {
        let entries = deletion_log();
        let body = if entries.is_empty() {
            div()
                .py(px(16.))
                .text_size(px(12.))
                .text_color(c(STONE_600))
                .child(t("Nothing auto-deleted yet."))
                .into_any_element()
        } else {
            div()
                .id("deletion-log")
                .py(px(8.))
                .max_h(px(224.))
                .overflow_y_scroll()
                .children(entries.into_iter().enumerate().map(|(ix, entry)| {
                    let reason = match entry.reason.get("kind").and_then(Value::as_str) {
                        Some("folder_age") => format!(
                            "\"{}\" — older than {}d",
                            entry.reason.get("folder").and_then(Value::as_str).unwrap_or_default(),
                            entry.reason.get("days").and_then(Value::as_u64).unwrap_or_default()
                        ),
                        _ => t("Over storage limit").to_owned(),
                    };
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .py(px(8.))
                        .when(ix > 0, |s| s.border_t_1().border_color(a(WHITE, 0.07)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(c(STONE_300))
                                        .child(entry.name.rsplit('/').next().unwrap_or_default().to_owned()),
                                )
                                .child(div().mt(px(2.)).truncate().text_size(px(11.)).text_color(c(STONE_500)).child(reason)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_col()
                                .items_end()
                                .text_size(px(11.))
                                .text_color(c(STONE_500))
                                .child(fmt_bytes(entry.size))
                                .child(crate::format::relative(entry.deleted_at * 1000)),
                        )
                }))
                .into_any_element()
        };
        card(Some(t("Auto-delete log")), vec![body]).into_any_element()
    }
}
