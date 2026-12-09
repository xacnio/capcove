//! Manual Drive transfers from the gallery: upload, download and delete.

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
}

const TOAST_FOR: Duration = Duration::from_secs(5);
const PARALLEL_TRANSFERS: usize = 2;

static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Limits how many transfers run at once; the rest wait their turn.
struct Slot;

impl Slot {
    fn acquire() -> Slot {
        let (count, freed) = &RUNNING;
        let mut running = freed.wait_while(count.lock().unwrap(), |n| *n >= PARALLEL_TRANSFERS).unwrap();
        *running += 1;
        Slot
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let (count, freed) = &RUNNING;
        *count.lock().unwrap() -= 1;
        freed.notify_one();
    }
}

impl CapcoveApp {
    pub(super) fn drive_folder_name(&self) -> String {
        self.str_at(&[], "drive_folder_name").unwrap_or_else(|| "Capcove".into())
    }

    pub(super) fn show_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let shown = Instant::now();
        self.toast = Some((text.into(), shown));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_FOR).await;
            this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|(_, at)| *at == shown) {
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
                let _slot = Slot::acquire();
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
                        Err(err) => this.show_toast(err.clone(), cx),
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
        let (text, _) = self.toast.as_ref()?;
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
                        .child(icon("warning", 14., RED_400))
                        .child(div().min_w(px(0.)).child(text.clone())),
                )
                .into_any_element(),
        )
    }
}
