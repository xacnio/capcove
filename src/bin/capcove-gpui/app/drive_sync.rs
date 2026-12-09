//! Manual Drive transfers from the gallery: upload, download and delete.

use crate::i18n::{t, t_owned};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, SharedString};

use super::{icon, CapcoveApp};
use crate::drive;
use crate::library::Hosted;
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Upload,
    Download,
}

#[derive(Default)]
struct Job {
    started: bool,
    cancelled: bool,
    sent: u64,
    total: u64,
    result: Option<Result<(), String>>,
}

pub(super) struct Transfer {
    pub direction: Direction,
    job: Arc<Mutex<Job>>,
}

impl Transfer {
    /// 0..=1, or `None` before the size is known.
    pub fn fraction(&self) -> Option<f32> {
        let job = self.job.lock().unwrap();
        (job.total > 0).then(|| (job.sent as f32 / job.total as f32).min(1.))
    }

    pub fn started(&self) -> bool {
        self.job.lock().unwrap().started
    }
}

pub(super) struct Finished {
    pub name: String,
    pub direction: Direction,
    pub error: Option<String>,
    pub at: chrono::DateTime<chrono::Local>,
}

const TOAST_FOR: Duration = Duration::from_secs(5);
const PARALLEL_TRANSFERS: usize = 2;
const HISTORY_LEN: usize = 50;
const PANEL_HISTORY: usize = 8;
const THUMB_RETRY: Duration = Duration::from_secs(60);
const CANCELLED: &str = "Cancelled";

struct Queue {
    running: usize,
    paused: bool,
}

static QUEUE: (Mutex<Queue>, Condvar) = (Mutex::new(Queue { running: 0, paused: false }), Condvar::new());

/// Limits how many transfers run at once; the rest wait their turn or while paused.
struct Slot;

impl Slot {
    /// `None` when the job was cancelled while waiting.
    fn acquire(job: &Mutex<Job>) -> Option<Slot> {
        let (queue, changed) = &QUEUE;
        let mut queue = changed
            .wait_while(queue.lock().unwrap(), |q| {
                !job.lock().unwrap().cancelled && (q.paused || q.running >= PARALLEL_TRANSFERS)
            })
            .unwrap();
        let mut job = job.lock().unwrap();
        if job.cancelled {
            return None;
        }
        job.started = true;
        queue.running += 1;
        Some(Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let (queue, changed) = &QUEUE;
        queue.lock().unwrap().running -= 1;
        changed.notify_all();
    }
}

pub(super) fn queue_paused() -> bool {
    QUEUE.0.lock().unwrap().paused
}

impl CapcoveApp {
    pub(super) fn drive_folder_name(&self) -> String {
        self.str_at(&[], "drive_folder_name").unwrap_or_else(|| "Capcove".into())
    }

    pub(super) fn show_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast_with(text.into(), true, cx);
    }

    pub(super) fn show_note(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast_with(text.into(), false, cx);
    }

    pub(super) fn toast_with(&mut self, text: SharedString, error: bool, cx: &mut Context<Self>) {
        let shown = Instant::now();
        self.toast = Some((t_owned(&text).into(), shown, error));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_FOR).await;
            this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|(_, at, _)| *at == shown) {
                    this.toast = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn start_transfer(
        &mut self,
        name: String,
        direction: Direction,
        work: impl FnOnce(&dyn Fn(u64, u64)) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.transfers.contains_key(&name) {
            return;
        }
        let job = Arc::new(Mutex::new(Job::default()));
        self.transfers.insert(name.clone(), Transfer { direction, job: job.clone() });
        std::thread::spawn({
            let job = job.clone();
            move || {
                let Some(_slot) = Slot::acquire(&job) else {
                    job.lock().unwrap().result = Some(Err(CANCELLED.into()));
                    return;
                };
                let report = |sent, total| {
                    let mut job = job.lock().unwrap();
                    job.sent = sent;
                    job.total = total;
                };
                let result = work(&report);
                job.lock().unwrap().result = Some(result);
            }
        });
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let result = job.lock().unwrap().result.take();
            let alive = this.update(cx, |this, cx| {
                if let Some(result) = &result {
                    this.transfers.remove(&name);
                    match result {
                        Ok(()) => this._load = Self::load(cx),
                        Err(err) if err == CANCELLED => {}
                        Err(err) => this.show_toast(err.clone(), cx),
                    }
                    if result.as_ref().err().is_none_or(|err| err != CANCELLED) {
                        this.transfer_history.insert(
                            0,
                            Finished {
                                name: name.clone(),
                                direction,
                                error: result.as_ref().err().cloned(),
                                at: chrono::Local::now(),
                            },
                        );
                        this.transfer_history.truncate(HISTORY_LEN);
                    }
                }
                cx.notify();
            });
            if alive.is_err() || result.is_some() {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    /// Drive makes previews some time after an upload, so missing ones are asked for again.
    pub(super) fn retry_drive_thumbs(cx: &mut Context<Self>) -> gpui::Task<()> {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(THUMB_RETRY).await;
            let Ok((client, ids)) = this.update(cx, |this, _| {
                let ids: Vec<String> = this
                    .library
                    .iter()
                    .flat_map(|library| library.items.iter())
                    .filter(|item| item.hosted == Some(Hosted::Drive) && item.thumb.is_none())
                    .filter_map(|item| item.drive_id.clone())
                    .collect();
                (this.drive_client(), ids)
            }) else {
                return;
            };
            for id in ids {
                let fetched = cx.background_spawn({
                    let (client, id) = (client.clone(), id.clone());
                    async move { crate::library::fetch_drive_thumb(&client, &id) }
                });
                let Some(path) = fetched.await else { continue };
                let alive = this.update(cx, |this, cx| {
                    let items = this.library.iter_mut().flat_map(|library| library.items.iter_mut());
                    for item in items.filter(|item| item.drive_id.as_ref() == Some(&id) && item.hosted.is_some()) {
                        item.thumb = Some(path.clone());
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
    }

    /// Uploads every local recording not on Drive yet; Full mode also downloads Drive-only ones.
    pub(super) fn sync_now(&mut self, cx: &mut Context<Self>) {
        let mode = self.str_at(&[], "sync_mode").unwrap_or_else(|| "local_first".into());
        if !self.settings.bool(&["sync_enabled"], true) || mode == "manual" {
            self.show_note("Sync is set to Manual. Upload recordings from the gallery instead.", cx);
            return;
        }
        if crate::drive::account().is_none() {
            self.show_toast("Connect a Google account first.", cx);
            return;
        }
        let Some(library) = &self.library else { return };
        let blocked = |folder_id: &Option<String>| {
            folder_id
                .as_ref()
                .is_some_and(|id| library.folders.iter().any(|f| &f.id == id && f.never_upload))
        };
        let uploads: Vec<String> = library
            .items
            .iter()
            .filter(|item| item.hosted.is_none() && item.drive_id.is_none() && !blocked(&item.folder_id))
            .map(|item| item.name.clone())
            .collect();
        let downloads: Vec<String> = if mode == "full" {
            library.items.iter().filter(|item| item.hosted == Some(Hosted::Drive)).map(|item| item.name.clone()).collect()
        } else {
            Vec::new()
        };
        if uploads.is_empty() && downloads.is_empty() {
            self.show_note("Everything is already on Drive.", cx);
            return;
        }
        for name in &uploads {
            self.upload_to_drive(name, cx);
        }
        for name in &downloads {
            self.download_from_drive(name, cx);
        }
    }

    pub(super) fn toggle_queue_pause(&mut self, cx: &mut Context<Self>) {
        let (queue, changed) = &QUEUE;
        let mut queue = queue.lock().unwrap();
        queue.paused = !queue.paused;
        changed.notify_all();
        cx.notify();
    }

    /// Drops every transfer that has not started yet.
    pub(super) fn clear_queue(&mut self, cx: &mut Context<Self>) {
        for transfer in self.transfers.values() {
            let mut job = transfer.job.lock().unwrap();
            if !job.started {
                job.cancelled = true;
            }
        }
        QUEUE.1.notify_all();
        cx.notify();
    }

    pub(super) fn upload_to_drive(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(item) = self.library.as_ref().and_then(|l| l.items.iter().find(|i| i.name == name)) else { return };
        if item.hosted.is_some() || item.drive_id.is_some() {
            return;
        }
        let (client, folder, rel, path) = (self.drive_client(), self.drive_folder_name(), item.name.clone(), item.path.clone());
        self.start_transfer(
            name.to_owned(),
            Direction::Upload,
            move |report| drive::upload_file(&client, &folder, &rel, &path, report).map(|_| ()),
            cx,
        );
    }

    pub(super) fn download_from_drive(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(library) = &self.library else { return };
        let Some(item) = library.items.iter().find(|i| i.name == name && i.hosted == Some(Hosted::Drive)) else { return };
        let Some(id) = item.drive_id.clone() else { return };
        let dest = library.root.join(&item.name);
        if dest.exists() {
            self.show_toast("A local file with this name already exists", cx);
            return;
        }
        let (client, modified_ms, rel) = (self.drive_client(), item.modified_ms, item.name.clone());
        self.start_transfer(
            name.to_owned(),
            Direction::Download,
            move |report| {
                drive::download_file(&client, &id, &dest, report)?;
                if let Some(ms) = modified_ms.filter(|ms| *ms > 0) {
                    let time = std::time::UNIX_EPOCH + Duration::from_millis(ms as u64);
                    if let Ok(file) = std::fs::File::options().write(true).open(&dest) {
                        let _ = file.set_modified(time);
                    }
                }
                drive::record_upload(&rel, &id)
            },
            cx,
        );
    }

    /// (name, Drive id) of the items in `names` that have a Drive copy.
    pub(super) fn drive_delete_jobs(&self, names: &[String]) -> Vec<(String, String)> {
        let Some(library) = &self.library else { return Vec::new() };
        names
            .iter()
            .filter_map(|name| {
                let item = library.items.iter().find(|i| &i.name == name)?;
                Some((item.name.clone(), item.drive_id.clone()?))
            })
            .collect()
    }

    pub(super) fn toast_overlay(&self) -> Option<AnyElement> {
        let (text, _, error) = self.toast.as_ref()?;
        Some(
            div()
                .absolute()
                .bottom(px(24.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .max_w(px(520.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(c(STONE_700))
                        .bg(c(STONE_900))
                        .px(px(14.))
                        .py(px(10.))
                        .shadow_2xl()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(STONE_200))
                        .child(if *error { icon("warning", 14., RED_400) } else { icon("info", 14., ACCENT_400) })
                        .child(div().min_w(px(0.)).child(text.clone())),
                )
                .into_any_element(),
        )
    }

    pub(super) fn transfer_panel_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.transfer_panel {
            return None;
        }
        let mut active: Vec<(&String, &Transfer)> = self.transfers.iter().filter(|(_, t)| t.started()).collect();
        let mut waiting: Vec<(&String, &Transfer)> = self.transfers.iter().filter(|(_, t)| !t.started()).collect();
        active.sort_by(|a, b| a.0.cmp(b.0));
        waiting.sort_by(|a, b| a.0.cmp(b.0));
        let paused = queue_paused();
        let done = self.transfer_history.iter().filter(|f| f.error.is_none()).count();
        let failed = self.transfer_history.len() - done;
        let empty = self.transfers.is_empty() && self.transfer_history.is_empty();

        let header_button = |id: &'static str, name: &'static str, hover: u32| {
            div()
                .id(id)
                .group(id)
                .rounded(px(4.))
                .p(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(c(STONE_800)))
                .child(icon(name, 13., STONE_500).group_hover(id, move |s| s.text_color(c(hover))))
        };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(a(STONE_800, 0.6))
            .px(px(12.))
            .py(px(10.))
            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_200)).child(t("Transfer Queue")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(header_button("transfer-refresh", "refresh", STONE_200).on_click(cx.listener(|this, _, _, cx| {
                        this._load = Self::load(cx);
                        cx.notify();
                    })))
                    .when(paused || !self.transfers.is_empty(), |s| {
                        s.child(
                            header_button("transfer-pause", if paused { "play-arrow" } else { "pause" }, STONE_200)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_queue_pause(cx))),
                        )
                    })
                    .when(!waiting.is_empty(), |s| {
                        s.child(
                            header_button("transfer-clear", "hud-square", RED_400)
                                .on_click(cx.listener(|this, _, _, cx| this.clear_queue(cx))),
                        )
                    })
                    .child(header_button("transfer-close", "x", STONE_200).on_click(cx.listener(|this, _, _, cx| {
                        this.transfer_panel = false;
                        cx.notify();
                    }))),
            );

        let summary = (!empty).then(|| {
            let part = |text: String, color: u32| div().text_color(c(color)).child(text);
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(a(STONE_800, 0.4))
                .px(px(12.))
                .py(px(6.))
                .text_size(px(10.))
                .when(paused, |s| s.child(part("Paused".into(), ACCENT_400)))
                .when(!waiting.is_empty(), |s| s.child(part(format!("{} waiting", waiting.len()), STONE_500)))
                .when(done > 0, |s| s.child(part(format!("{done} done"), EMERALD_500)))
                .when(failed > 0, |s| s.child(part(format!("{failed} failed"), RED_400)))
        });

        let mut rows: Vec<AnyElement> = Vec::new();
        for (name, transfer) in active.iter().chain(waiting.iter()) {
            let started = transfer.started();
            rows.push(transfer_row(name, transfer.direction, started.then(|| transfer.fraction()), None, Some(started)));
        }
        for finished in self.transfer_history.iter().take(PANEL_HISTORY) {
            rows.push(transfer_row(&finished.name, finished.direction, None, Some(finished.error.as_deref()), None));
        }
        let body = div()
            .id("transfer-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .map(|s| {
                if empty {
                    s.child(
                        div()
                            .h(px(96.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(c(STONE_600))
                            .child(t("Queue empty")),
                    )
                } else {
                    s.children(rows)
                }
            });

        Some(
            div()
                .id("transfer-panel")
                .occlude()
                .absolute()
                .top(px(52.))
                .right(px(150.))
                .w(px(320.))
                .max_h(px(420.))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(12.))
                .border_1()
                .border_color(c(STONE_800))
                .bg(c(STONE_950))
                .shadow_2xl()
                .child(header)
                .children(summary)
                .child(body)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.transfer_panel = false;
                    this.transfer_panel_closed = Some(Instant::now());
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

/// `progress` is set for running rows, `outcome` for finished ones.
fn transfer_row(
    name: &str,
    direction: Direction,
    progress: Option<Option<f32>>,
    outcome: Option<Option<&str>>,
    started: Option<bool>,
) -> AnyElement {
    let tint = if direction == Direction::Upload { ACCENT_400 } else { SKY_400 };
    let dot = match (started, outcome) {
        (Some(true), _) => tint,
        (_, Some(None)) => EMERALD_400,
        (_, Some(Some(_))) => RED_400,
        _ => STONE_600,
    };
    let fraction = progress.flatten();
    let file = name.rsplit('/').next().unwrap_or(name).to_owned();
    div()
        .border_b_1()
        .border_color(a(STONE_800, 0.4))
        .px(px(12.))
        .py(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(c(dot)))
                .child(icon(if direction == Direction::Upload { "upload" } else { "download" }, 12., tint))
                .child(div().flex_1().min_w(px(0.)).truncate().text_size(px(12.)).text_color(c(STONE_300)).child(file))
                .when_some(fraction, |s, f| {
                    s.child(div().flex_none().text_size(px(10.)).text_color(c(STONE_500)).child(format!("{}%", (f * 100.).round() as u32)))
                })
                .when(outcome == Some(None), |s| s.child(icon("check", 11., EMERALD_400)))
                .when(matches!(outcome, Some(Some(_))), |s| s.child(icon("x", 11., RED_400))),
        )
        .when_some(fraction, |s, f| {
            s.child(
                div()
                    .ml(px(14.))
                    .mt(px(4.))
                    .h(px(2.))
                    .rounded_full()
                    .bg(c(STONE_800))
                    .child(div().h_full().rounded_full().bg(c(tint)).w(gpui::relative(f))),
            )
        })
        .when_some(outcome.flatten(), |s, err| {
            s.child(div().ml(px(14.)).mt(px(2.)).truncate().text_size(px(10.)).text_color(c(RED_400)).child(err.to_owned()))
        })
        .into_any_element()
}
