//! Full-size video player shown over the gallery.

use crate::i18n::{t, t_message};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    anchored, canvas, deferred, div, img, linear_color_stop, linear_gradient, point, prelude::*, px,
    AnyElement, Bounds, Context, Corner, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, RenderImage, SharedString, Task, WeakEntity, Window,
};

use super::{icon, CapcoveApp};
use crate::clip_export;
use crate::format;
use crate::library::{self, Kind, VideoItem};
use crate::player::{self, Player};
use crate::theme::*;

const WAVEFORM_COLUMNS: usize = 2000;
const SEEK_STEP: Duration = Duration::from_secs(10);
const MIN_TRIM_GAP: f32 = 0.3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    Seek,
    Volume,
    TrimStart,
    TrimEnd,
}

pub struct TagInfo {
    pub name: String,
    pub color: Option<u32>,
}

pub struct PlayerView {
    app: WeakEntity<CapcoveApp>,
    items: Vec<VideoItem>,
    index: usize,
    tags: Vec<Vec<TagInfo>>,
    player: Option<Result<Player, SharedString>>,
    shown: Option<Arc<RenderImage>>,
    shown_seq: u64,
    retired: Vec<Arc<RenderImage>>,
    pub(super) volume: f32,
    pub(super) muted: bool,
    focus: FocusHandle,
    waveform: Option<Vec<f32>>,
    seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    volume_bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
    drag_moved: bool,
    original_size: bool,
    pub(super) fullscreen: bool,
    trim_start: f32,
    trim_end: Option<f32>,
    play_selection: bool,
    saving: Option<Arc<Mutex<f32>>>,
    save_error: Option<SharedString>,
    save_menu_open: bool,
    audio_menu_open: bool,
    _open: Task<()>,
    _save: Task<()>,
    _ticker: Task<()>,
}

impl PlayerView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: WeakEntity<CapcoveApp>,
        items: Vec<VideoItem>,
        index: usize,
        tags: Vec<Vec<TagInfo>>,
        volume: f32,
        muted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let ticker = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            let alive = this.update(cx, |this, cx| {
                let changed = this.saving.is_some()
                    || this.player.as_ref().and_then(|p| p.as_ref().ok()).is_some_and(|player| {
                        player.playing() || player.frame().0 != this.shown_seq
                    });
                if changed {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        });
        let mut view = Self {
            app,
            items,
            index,
            tags,
            player: None,
            shown: None,
            shown_seq: 0,
            retired: Vec::new(),
            volume,
            muted,
            focus,
            waveform: None,
            seek_bounds: Rc::default(),
            volume_bounds: Rc::default(),
            drag: None,
            drag_moved: false,
            original_size: false,
            fullscreen: false,
            trim_start: 0.,
            trim_end: None,
            play_selection: false,
            saving: None,
            save_error: None,
            save_menu_open: false,
            audio_menu_open: false,
            _open: Task::ready(()),
            _save: Task::ready(()),
            _ticker: ticker,
        };
        view.open_current(cx);
        view
    }

    fn item(&self) -> &VideoItem {
        &self.items[self.index]
    }

    fn effective_volume(&self) -> f32 {
        if self.muted { 0. } else { self.volume }
    }

    fn open_current(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.shown.take() {
            self.retired.push(old);
        }
        self.player = None;
        self.waveform = None;
        self.shown_seq = 0;
        self.trim_start = 0.;
        self.trim_end = None;
        self.play_selection = false;
        self.save_error = None;
        self.audio_menu_open = false;
        let path = self.item().path.clone();
        let volume = self.effective_volume();
        let hardware = crate::settings::Settings::load().bool(&["hardware_video_decoding"], true);
        self._open = cx.spawn(async move |this, cx| {
            let opened = cx
                .background_spawn({
                    let path = path.clone();
                    async move { Player::open(&path, volume, hardware) }
                })
                .await
                .map_err(|err| SharedString::from(format!("Couldn't play this video: {err}")));
            let ok = this
                .update(cx, |this, cx| {
                    if let Ok(player) = &opened {
                        player.play();
                    }
                    this.player = Some(opened);
                    cx.notify();
                })
                .is_ok();
            if !ok {
                return;
            }
            let peaks = cx
                .background_spawn(async move { player::waveform(&path, WAVEFORM_COLUMNS) })
                .await;
            this.update(cx, |this, cx| {
                this.waveform = peaks.ok();
                cx.notify();
            })
            .ok();
        });
    }

    fn player(&self) -> Option<&Player> {
        self.player.as_ref().and_then(|p| p.as_ref().ok())
    }

    fn player_mut(&mut self) -> Option<&mut Player> {
        self.player.as_mut().and_then(|p| p.as_mut().ok())
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        let (start, end) = (self.trim_start, self.trim_end());
        if let Some(player) = self.player() {
            if player.playing() {
                player.pause();
            } else {
                let now = player.position().as_secs_f32();
                if self.play_selection && (now < start || now >= end - 0.05) {
                    player.seek(Duration::from_secs_f32(start));
                }
                player.play();
            }
        }
        cx.notify();
    }

    fn duration(&self) -> f32 {
        self.player().map_or(0., |p| p.duration().as_secs_f32())
    }

    fn trim_end(&self) -> f32 {
        self.trim_end.unwrap_or_else(|| self.duration())
    }

    fn is_trimmed(&self) -> bool {
        let duration = self.duration();
        duration > 0. && (self.trim_start > 0.05 || self.trim_end() < duration - 0.05)
    }

    fn time_from_x(&self, x: Pixels) -> f32 {
        let bounds = self.seek_bounds.get();
        if bounds.size.width <= px(0.) {
            return 0.;
        }
        ((x - bounds.origin.x) / bounds.size.width).clamp(0., 1.) * self.duration()
    }

    fn set_trim_start(&mut self, time: f32) {
        self.trim_start = time.min(self.trim_end() - MIN_TRIM_GAP).max(0.);
    }

    fn set_trim_end(&mut self, time: f32) {
        self.trim_end = Some(time.max(self.trim_start + MIN_TRIM_GAP).min(self.duration()));
    }

    fn drag_trim(&mut self, x: Pixels) {
        let time = self.time_from_x(x);
        match self.drag {
            Some(Drag::TrimStart) => self.set_trim_start(time),
            Some(Drag::TrimEnd) => self.set_trim_end(time),
            _ => return,
        }
        self.drag_moved = true;
        let shown = if self.drag == Some(Drag::TrimStart) { self.trim_start } else { self.trim_end() };
        if let Some(player) = self.player() {
            player.scrub(Duration::from_secs_f32(shown));
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        // Scrubbing showed keyframes; land on the exact frame.
        if self.drag == Some(Drag::Seek) && self.drag_moved {
            if let Some(player) = self.player() {
                player.seek(player.position());
            }
        }
        let trimming = matches!(self.drag, Some(Drag::TrimStart | Drag::TrimEnd));
        if trimming && self.drag_moved {
            let start = Duration::from_secs_f32(self.trim_start);
            if let Some(player) = self.player() {
                player.seek(start);
                player.play();
            }
        }
        self.drag = None;
        self.drag_moved = false;
        cx.notify();
    }

    /// Selection mode stops at the trim end instead of playing on.
    fn stop_at_selection_end(&self) {
        let end = self.trim_end();
        if let Some(player) = self.player().filter(|p| self.play_selection && p.playing()) {
            if player.position().as_secs_f32() >= end - 0.02 {
                player.pause();
                player.seek(Duration::from_secs_f32(end));
            }
        }
    }

    fn save_clip(&mut self, cx: &mut Context<Self>) {
        if self.saving.is_some() || !self.is_trimmed() {
            return;
        }
        let source = self.item().clone();
        let start_ms = (self.trim_start * 1000.).round() as u64;
        let end_ms = (self.trim_end() * 1000.).round() as u64;
        let progress = Arc::new(Mutex::new(0.));
        self.saving = Some(progress.clone());
        self.save_error = None;
        cx.notify();

        let job = cx.background_spawn({
            let progress = progress.clone();
            let path = source.path.clone();
            async move {
                let options = clip_export::Options::from_settings(&crate::settings::Settings::load());
                clip_export::export(&path, start_ms, end_ms, &options, |p| *progress.lock().unwrap() = p)
            }
        });
        self._save = cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |this, cx| {
                this.saving = None;
                match result {
                    Ok(path) => this.clip_saved(&source, path, (end_ms - start_ms) as f64 / 1000., cx),
                    Err(err) => this.save_error = Some(format!("Couldn't save clip: {err}").into()),
                }
                cx.notify();
            })
            .ok();
        });
    }

    pub(super) fn clip_saved(&mut self, source: &VideoItem, path: std::path::PathBuf, duration: f64, cx: &mut Context<Self>) {
        crate::sound::play_event(&crate::settings::Settings::load(), "clip_saved");
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = match source.name.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{file_name}"),
            None => file_name,
        };
        library::edit_metadata(|map| {
            let inherited = map.get(&source.name).cloned();
            let field = |key: &str| inherited.as_ref().and_then(|m| m.get(key)).filter(|v| !v.is_null()).cloned();
            let mut entry = serde_json::Map::new();
            if let Some(title) = field("title") {
                entry.insert("title".into(), title);
            }
            if let Some(app) = field("app") {
                entry.insert("app".into(), app);
            }
            entry.insert("created".into(), chrono::Utc::now().timestamp().into());
            entry.insert("kind".into(), "clip".into());
            map.insert(name.clone(), serde_json::Value::Object(entry));
        })
        .ok();

        let clip = VideoItem {
            name,
            size: std::fs::metadata(&path).map_or(0, |m| m.len()),
            path,
            modified_ms: Some(chrono::Utc::now().timestamp_millis()),
            kind: Kind::Clip,
            favorite: false,
            youtube_id: None,
            thumb: None,
            duration_secs: Some(duration),
            tags: Vec::new(),
            drive_id: None,
            ..source.clone()
        };
        let at = self.items.iter().position(|item| item.name == source.name).map_or(self.items.len(), |ix| ix + 1);
        self.items.insert(at, clip);
        self.tags.insert(at, Vec::new());
        self.index = at;
        self.open_current(cx);
        // Deferred: this can run inside an update of the app itself.
        let app = self.app.clone();
        cx.defer(move |cx| {
            app.update(cx, |app, cx| {
                app._load = CapcoveApp::load(cx);
                cx.notify();
            })
            .ok();
        });
    }

    fn seek_by(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            let now = player.position();
            player.seek(if forward { now + SEEK_STEP } else { now.saturating_sub(SEEK_STEP) });
        }
        cx.notify();
    }

    fn set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.volume = volume.clamp(0., 1.);
        self.muted = self.volume == 0.;
        if let Some(player) = self.player() {
            player.set_volume(self.effective_volume());
        }
        cx.notify();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        if !self.muted && self.volume == 0. {
            self.volume = 1.;
        }
        if let Some(player) = self.player() {
            player.set_volume(self.effective_volume());
        }
        cx.notify();
    }

    fn go(&mut self, offset: isize, cx: &mut Context<Self>) {
        let Some(index) = self.index.checked_add_signed(offset).filter(|ix| *ix < self.items.len()) else {
            return;
        };
        self.index = index;
        self.open_current(cx);
        cx.notify();
    }

    fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fullscreen = !self.fullscreen;
        window.toggle_fullscreen();
        self.notify_app(cx);
        cx.notify();
    }

    fn notify_app(&self, cx: &mut Context<Self>) {
        self.app.update(cx, |_, cx| cx.notify()).ok();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen {
            window.toggle_fullscreen();
        }
        for image in self.retired.drain(..).chain(self.shown.take()) {
            window.drop_image(image).ok();
        }
        let (volume, muted) = (self.volume, self.muted);
        self.app
            .update(cx, |app, cx| {
                app.player = None;
                app.player_volume = volume;
                app.player_muted = muted;
                cx.notify();
            })
            .ok();
    }

    fn seek_to_x(&self, x: Pixels, scrub: bool) {
        let bounds = self.seek_bounds.get();
        if let Some(player) = self.player().filter(|_| bounds.size.width > px(0.)) {
            let ratio = ((x - bounds.origin.x) / bounds.size.width).clamp(0., 1.);
            let target = player.duration().mul_f32(ratio);
            if scrub {
                player.scrub(target);
            } else {
                player.seek(target);
            }
        }
    }

    fn volume_from_x(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let bounds = self.volume_bounds.get();
        if bounds.size.width > px(0.) {
            self.set_volume(((x - bounds.origin.x) / bounds.size.width).clamp(0., 1.), cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "space" => self.toggle_play(cx),
            "right" => self.seek_by(true, cx),
            "left" => self.seek_by(false, cx),
            "f" => self.toggle_fullscreen(window, cx),
            "m" => self.toggle_mute(cx),
            "escape" if self.fullscreen => self.toggle_fullscreen(window, cx),
            "escape" => self.close(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let item = self.item();
        let mut meta: Vec<AnyElement> = Vec::new();
        let dot = || div().text_color(c(STONE_600)).child("•").into_any_element();
        let text = |value: String| div().whitespace_nowrap().child(value).into_any_element();
        if let Some(app) = &item.app {
            meta.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when_some(item.app_icon.clone(), |s, path| {
                        s.child(img(path).size(px(16.)).flex_none().rounded(px(4.)).object_fit(ObjectFit::Cover))
                    })
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(c(STONE_300)).child(app.clone()))
                    .into_any_element(),
            );
        }
        let mut facts: Vec<String> = Vec::new();
        if let Some(ms) = item.modified_ms {
            facts.push(format::player_when(ms));
        }
        facts.push(format::bytes_card(item.size));
        if let Some(player) = self.player() {
            facts.push(format::clock(player.duration().as_secs_f64()));
            facts.push(format!("{}×{}", player.size.0, player.size.1));
        } else if let Some(secs) = item.duration_secs {
            facts.push(format::clock(secs));
        }
        for fact in facts {
            if !meta.is_empty() {
                meta.push(dot());
            }
            meta.push(text(fact));
        }
        for tag in &self.tags[self.index] {
            meta.push(dot());
            meta.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(div().size(px(6.)).rounded_full().bg(c(tag.color.unwrap_or(STONE_500))))
                    .child(tag.name.clone())
                    .into_any_element(),
            );
        }

        div()
            .relative()
            .flex_none()
            .overflow_hidden()
            .when_some(item.app_icon.clone(), |s, path| {
                s.child(img(path).absolute().inset_0().size_full().object_fit(ObjectFit::Cover).opacity(0.5)).child(
                    div().absolute().inset_0().bg(linear_gradient(
                        0.,
                        linear_color_stop(a(0x0c0c10, 0.95), 0.),
                        linear_color_stop(a(0x0c0c10, 0.55), 1.),
                    )),
                )
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(20.))
                    .pt(px(16.))
                    .pb(px(14.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(STONE_100))
                                    .child(item.file_name().to_owned()),
                            )
                            .child(
                                div()
                                    .mt(px(6.))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_x(px(8.))
                                    .gap_y(px(4.))
                                    .text_size(px(11.))
                                    .text_color(c(STONE_400))
                                    .children(meta),
                            ),
                    )
                    .child(
                        div()
                            .id("player-close")
                            .size(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(super::glass::pane())
                            .border_1()
                            .border_color(super::glass::edge())
                            .cursor_pointer()
                            .hover(|s| s.bg(super::glass::pane_hover()))
                            .child(icon("close", 18., STONE_300))
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    ),
            )
            .into_any_element()
    }

    fn video_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let paused = self.player().is_some_and(|player| !player.playing());
        let frame = self.shown.clone().map(|image| {
            if self.original_size {
                let (w, h) = self.player().map_or((0, 0), |p| p.size);
                div()
                    .id("player-original")
                    .absolute()
                    .inset_0()
                    .overflow_scroll()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(image).flex_none().w(px(w as f32)).h(px(h as f32)))
                    .into_any_element()
            } else {
                img(image)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            }
        });
        let status = match &self.player {
            None => Some(
                div()
                    .size(px(40.))
                    .rounded_full()
                    .border_3()
                    .border_color(a(WHITE, 0.2))
                    .into_any_element(),
            ),
            Some(Err(err)) => Some(div().text_size(px(13.)).text_color(c(STONE_400)).child(t_message(err)).into_any_element()),
            Some(Ok(_)) => None,
        };
        div()
            .id("player-video")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .bg(c(BLACK))
            .when(!self.original_size, |s| s.pb(px(8.)))
            .children(frame)
            .when_some(status, |s, status| {
                s.child(div().absolute().inset_0().flex().items_center().justify_center().child(status))
            })
            .when(paused, |s| {
                s.child(
                    div().absolute().inset_0().flex().items_center().justify_center().child(
                        div()
                            .id("player-big-play")
                            .size(px(64.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(a(BLACK, 0.5))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(BLACK, 0.6)))
                            .child(icon("play-arrow", 34., WHITE))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                    ),
                )
            })
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    this.toggle_fullscreen(window, cx);
                } else {
                    this.toggle_play(cx);
                }
            }))
            .into_any_element()
    }

    fn seek_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let (position, duration) = self
            .player()
            .map_or((0., 0.), |p| (p.position().as_secs_f32(), p.duration().as_secs_f32()));
        let ratio = if duration > 0. { (position / duration).clamp(0., 1.) } else { 0. };
        let bounds_cell = self.seek_bounds.clone();
        let peaks = self.waveform.clone();
        let (start, end) = if duration > 0. {
            ((self.trim_start / duration).clamp(0., 1.), (self.trim_end() / duration).clamp(0., 1.))
        } else {
            (0., 1.)
        };
        let handle = |id: &'static str, at: f32, drag: Drag| {
            div()
                .id(id)
                .group(id)
                .absolute()
                .top_0()
                .bottom_0()
                .left(gpui::relative(at))
                .ml(px(-8.))
                .w(px(16.))
                .flex()
                .justify_center()
                .cursor_ew_resize()
                .child(
                    div()
                        .h_full()
                        .w(px(6.))
                        .rounded_full()
                        .bg(c(WHITE))
                        .border_2()
                        .border_color(c(ACCENT_400))
                        .group_hover(id, |s| s.border_color(c(ACCENT_300))),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.drag = Some(drag);
                        this.drag_moved = false;
                        this.play_selection = true;
                        if let Some(player) = this.player() {
                            player.pause();
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
        };
        let trimmed = self.is_trimmed();
        div()
            .id("seek-bar")
            .group("seek-bar")
            .relative()
            .h(px(40.))
            .mb(px(10.))
            .overflow_hidden()
            .rounded(px(10.))
            .bg(a(BLACK, 0.35))
            .border_1()
            .border_color(super::glass::edge())
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(bounds),
                    move |bounds, _, window, _| {
                        let Some(peaks) = &peaks else { return };
                        if let Some(path) = waveform_path(peaks, bounds) {
                            window.paint_path(path, a(WHITE, 0.55));
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .when(trimmed, |s| {
                s.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(gpui::relative(start))
                        .w(gpui::relative(end - start))
                        .bg(a(AMBER_400, 0.25))
                        .border_1()
                        .border_color(a(AMBER_400, 0.5)),
                )
            })
            .child(div().absolute().top_0().bottom_0().left_0().w(gpui::relative(ratio)).bg(a(ACCENT_400, 0.4)))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui::relative(ratio))
                    .ml(px(-2.))
                    .w(px(4.))
                    .bg(c(ACCENT_400))
                    .invisible()
                    .group_hover("seek-bar", |s| s.visible()),
            )
            .child(div().absolute().top_0().bottom_0().left_0().w(gpui::relative(start)).bg(a(BLACK, 0.7)))
            .child(div().absolute().top_0().bottom_0().right_0().w(gpui::relative(1. - end)).bg(a(BLACK, 0.7)))
            .when(duration > 0., |s| {
                s.child(handle("trim-start", start, Drag::TrimStart)).child(handle("trim-end", end, Drag::TrimEnd))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.drag = Some(Drag::Seek);
                    this.drag_moved = false;
                    this.seek_to_x(event.position.x, false);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn control_button(id: &'static str, name: &'static str, size: f32) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(a(WHITE, 0.1)))
            .child(icon(name, size, WHITE))
    }

    fn controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let playing = self.player().is_some_and(Player::playing);
        let (position, duration) = self
            .player()
            .map_or((0., 0.), |p| (p.position().as_secs_f64(), p.duration().as_secs_f64()));
        let level = self.effective_volume();
        let volume_icon = if level == 0. {
            "volume-off"
        } else if level < 0.5 {
            "volume-down"
        } else {
            "volume-up"
        };
        let bounds_cell = self.volume_bounds.clone();
        let dragging_volume = self.drag == Some(Drag::Volume);
        let pill = |id: &'static str, label: &'static str, active: bool| {
            div()
                .id(id)
                .rounded_full()
                .px(px(8.))
                .py(px(4.))
                .cursor_pointer()
                .when(active, |s| s.bg(a(WHITE, 0.9)).text_color(c(STONE_950)))
                .when(!active, |s| s.text_color(a(WHITE, 0.6)).hover(|s| s.text_color(a(WHITE, 0.9))))
                .child(t(label))
        };
        let bracket = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .font_family("Consolas")
                .text_size(px(14.))
                .font_weight(FontWeight::BOLD)
                .text_color(a(WHITE, 0.8))
                .cursor_pointer()
                .hover(|s| s.bg(a(WHITE, 0.1)).text_color(c(WHITE)))
                .child(t(label))
        };
        let trimmed = self.is_trimmed();

        div()
            .flex_none()
            .mx(px(12.))
            .mt(px(10.))
            .mb(px(12.))
            .rounded(px(18.))
            .bg(super::glass::pane())
            .border_1()
            .border_color(super::glass::edge())
            .shadow_lg()
            .px(px(16.))
            .pt(px(14.))
            .pb(px(12.))
            .child(self.seek_bar(cx))
            .when_some(self.save_error.clone(), |s, err| {
                s.child(div().mb(px(6.)).text_size(px(11.)).text_color(c(RED_400)).child(t_message(&err)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Self::control_button("play", if playing { "pause" } else { "play-arrow" }, 20.)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                    )
                    .child(
                        Self::control_button("back-10", "replay-10", 18.)
                            .on_click(cx.listener(|this, _, _, cx| this.seek_by(false, cx))),
                    )
                    .child(
                        Self::control_button("forward-10", "forward-10", 18.)
                            .on_click(cx.listener(|this, _, _, cx| this.seek_by(true, cx))),
                    )
                    .child(
                        Self::control_button("mute", volume_icon, 18.)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                    )
                    .child(
                        div()
                            .id("volume")
                            .group("volume")
                            .relative()
                            .w(px(64.))
                            .h(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .child(canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {}).absolute().inset_0())
                            .child(
                                div()
                                    .h(px(4.))
                                    .w_full()
                                    .overflow_hidden()
                                    .rounded_full()
                                    .bg(a(WHITE, 0.2))
                                    .child(div().h_full().w(gpui::relative(level)).rounded_full().bg(c(WHITE))),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(11.))
                                    .left(gpui::relative(level))
                                    .ml(px(-5.))
                                    .size(px(10.))
                                    .rounded_full()
                                    .bg(c(WHITE))
                                    .when(!dragging_volume, |s| s.invisible().group_hover("volume", |s| s.visible())),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                    this.drag = Some(Drag::Volume);
                                    this.volume_from_x(event.position.x, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                                let delta = event.delta.pixel_delta(px(20.)).y;
                                let step = if delta > px(0.) { 0.05 } else if delta < px(0.) { -0.05 } else { 0. };
                                this.set_volume(this.volume + step, cx);
                            })),
                    )
                    .child(
                        div()
                            .ml(px(6.))
                            .text_size(px(12.))
                            .font_family("Consolas")
                            .text_color(a(WHITE, 0.8))
                            .child(format!("{} / {}", format::clock(position), format::clock(duration))),
                    )
                    .children(self.audio_track_button(cx))
                    .child(div().flex_1())
                    .child(bracket("trim-set-start", "[").on_click(cx.listener(|this, _, _, cx| {
                        let now = this.player().map_or(0., |p| p.position().as_secs_f32());
                        this.set_trim_start(now);
                        cx.notify();
                    })))
                    .child(bracket("trim-set-end", "]").on_click(cx.listener(|this, _, _, cx| {
                        let now = this.player().map_or(0., |p| p.position().as_secs_f32());
                        this.set_trim_end(now);
                        cx.notify();
                    })))
                    .when(trimmed, |s| {
                        s.child(
                            div()
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(a(WHITE, 0.1))
                                .p(px(2.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(pill("play-full", t("Full Video"), !self.play_selection).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.play_selection = false;
                                        cx.notify();
                                    },
                                )))
                                .child(
                                    div()
                                        .id("play-selection")
                                        .rounded_full()
                                        .px(px(8.))
                                        .py(px(4.))
                                        .cursor_pointer()
                                        .when(self.play_selection, |s| s.bg(c(AMBER_400)).text_color(c(STONE_950)))
                                        .when(!self.play_selection, |s| {
                                            s.text_color(a(WHITE, 0.6)).hover(|s| s.text_color(a(WHITE, 0.9)))
                                        })
                                        .child(t("Selection"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.play_selection = true;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(a(WHITE, 0.1))
                            .p(px(2.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(pill("fit", t("Fit"), !self.original_size).on_click(cx.listener(|this, _, _, cx| {
                                this.original_size = false;
                                cx.notify();
                            })))
                            .child(pill("original", t("Original Size"), self.original_size).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.original_size = true;
                                    cx.notify();
                                },
                            ))),
                    )
                    .child(self.save_button(trimmed, cx))
                    .child(
                        Self::control_button(
                            "fullscreen",
                            if self.fullscreen { "md-fullscreen-exit" } else { "md-fullscreen" },
                            18.,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_fullscreen(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// Picks which audio track plays; only shown for files with more than one.
    fn audio_track_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let player = self.player()?;
        let names: Vec<String> = player
            .audio_tracks()
            .enumerate()
            .map(|(ix, name)| match name {
                Some(name) => format!("{}. {name}", ix + 1),
                None => t("Track {}").replace("{}", &(ix + 1).to_string()),
            })
            .collect();
        if names.len() < 2 {
            return None;
        }
        let current = player.audio_track();
        let menu = self.audio_menu_open.then(|| {
            deferred(
                anchored().anchor(Corner::BottomLeft).snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("audio-track-menu")
                        .occlude()
                        .mb(px(6.))
                        .min_w(px(176.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(a(WHITE, 0.14))
                        .bg(super::glass::sheet())
                        .p(px(4.))
                        .shadow_xl()
                        .children(names.iter().enumerate().map(|(ix, name)| {
                            div()
                                .id(("audio-track", ix))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(px(8.))
                                .px(px(10.))
                                .py(px(8.))
                                .text_size(px(12.))
                                .text_color(c(WHITE))
                                .cursor_pointer()
                                .hover(|s| s.bg(a(WHITE, 0.1)))
                                .child(div().size(px(15.)).flex_none().when(ix == current, |s| {
                                    s.child(icon("check", 15., AMBER_400))
                                }))
                                .child(name.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.audio_menu_open = false;
                                    if let Some(player) = this.player_mut() {
                                        player.set_audio_track(ix);
                                    }
                                    cx.notify();
                                }))
                        }))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.audio_menu_open = false;
                            cx.notify();
                        })),
                ),
            )
            .with_priority(2)
        });
        Some(
            div()
                .relative()
                .flex_none()
                .ml(px(6.))
                .child(
                    div()
                        .id("audio-track-button")
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .rounded_full()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(a(WHITE, 0.8))
                        .hover(|s| s.bg(a(WHITE, 0.1)))
                        .child(icon("graphic-eq", 16., WHITE))
                        .child(names[current].clone())
                        .child(icon("chevron-down", 14., WHITE))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.audio_menu_open = !this.audio_menu_open;
                            cx.notify();
                        })),
                )
                .children(menu.map(|menu| div().absolute().top_0().left_0().child(menu)))
                .into_any_element(),
        )
    }

    fn save_button(&self, trimmed: bool, cx: &mut Context<Self>) -> AnyElement {
        let progress = self.saving.as_ref().map(|p| *p.lock().unwrap());
        let idle = progress.is_none();
        let label = match progress {
            Some(p) => format!("{} {}%", t("Saving clip…"), (p * 100.).round() as u32),
            None if trimmed => t("Save Clip").to_owned(),
            None => t("Compress").to_owned(),
        };
        let main = div()
            .id("save-clip")
            .h_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(12.))
            .pr(px(if trimmed { 8. } else { 12. }))
            .when(idle, |s| s.cursor_pointer())
            .child(icon("content-cut", 15., STONE_950))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                if trimmed {
                    this.save_clip(cx);
                } else {
                    this.open_advanced_export(window, cx);
                }
            }));
        let chevron = div()
            .id("save-clip-menu")
            .h_full()
            .flex()
            .items_center()
            .px(px(6.))
            .border_l_1()
            .border_color(a(STONE_950, 0.2))
            .when(idle, |s| s.cursor_pointer())
            .child(icon("chevron-down", 14., STONE_950))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.saving.is_none() {
                    this.save_menu_open = !this.save_menu_open;
                    cx.notify();
                }
            }));
        let menu = (self.save_menu_open && trimmed && idle).then(|| {
            deferred(
                anchored().anchor(Corner::BottomRight).snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("save-menu")
                        .occlude()
                        .mb(px(6.))
                        .w(px(176.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(a(WHITE, 0.14))
                        .bg(super::glass::sheet())
                        .p(px(4.))
                        .shadow_xl()
                        .child(
                            div()
                                .id("advanced-export-item")
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(px(8.))
                                .px(px(10.))
                                .py(px(8.))
                                .text_size(px(12.))
                                .text_color(c(WHITE))
                                .cursor_pointer()
                                .hover(|s| s.bg(a(WHITE, 0.1)))
                                .child(icon("tune", 15., STONE_400))
                                .child(t("Advanced Export"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_menu_open = false;
                                    this.open_advanced_export(window, cx);
                                })),
                        )
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.save_menu_open = false;
                            cx.notify();
                        })),
                ),
            )
            .with_priority(2)
        });
        div()
            .relative()
            .h(px(32.))
            .flex_none()
            .child(
                div()
                    .relative()
                    .h_full()
                    .flex()
                    .overflow_hidden()
                    .rounded_full()
                    .bg(a(ACCENT_400, 0.9))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_950))
                    .when(idle, |s| s.hover(|s| s.bg(c(ACCENT_400))))
                    .when(!idle, |s| s.opacity(0.8))
                    .child(main)
                    .when(trimmed, |s| s.child(chevron))
                    .when_some(progress, |s, p| {
                        s.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(2.))
                                .bg(a(STONE_950, 0.3))
                                .child(div().h_full().w(gpui::relative(p)).bg(a(STONE_950, 0.7))),
                        )
                    }),
            )
            .children(menu.map(|menu| div().absolute().top_0().right_0().child(menu)))
            .into_any_element()
    }

    fn open_advanced_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let duration = self.duration();
        if self.saving.is_some() || duration <= 0. {
            return;
        }
        let (start, end) = if self.is_trimmed() { (self.trim_start, self.trim_end()) } else { (0., duration) };
        let source = self.item().clone();
        let size = self.player().map(|p| p.size);
        if let Some(player) = self.player() {
            player.pause();
        }
        let view = cx.entity().downgrade();
        self.app
            .update(cx, |app, cx| {
                let (start_ms, end_ms) = ((start * 1000.).round() as u64, (end * 1000.).round() as u64);
                app.open_advanced_export(view, source, start_ms, end_ms, size, window, cx);
            })
            .ok();
    }

    fn nav_button(&self, forward: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let available = if forward { self.index + 1 < self.items.len() } else { self.index > 0 };
        available.then(|| {
            div()
                .id(if forward { "player-next" } else { "player-prev" })
                .absolute()
                .top(gpui::relative(0.5))
                .mt(px(-22.))
                .when(forward, |s| s.right(px(12.)))
                .when(!forward, |s| s.left(px(12.)))
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(a(BLACK, 0.5))
                .cursor_pointer()
                .hover(|s| s.bg(a(BLACK, 0.7)))
                .child(icon(if forward { "chevron-right" } else { "chevron-left" }, 22., WHITE))
                .on_click(cx.listener(move |this, _, _, cx| this.go(if forward { 1 } else { -1 }, cx)))
                .into_any_element()
        })
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self.retired.drain(..) {
            window.drop_image(image).ok();
        }
        self.stop_at_selection_end();
        if let Some((seq, Some(frame))) = self.player().map(Player::frame) {
            if seq != self.shown_seq {
                self.shown_seq = seq;
                if let Some(old) = self.shown.replace(frame) {
                    window.drop_image(old).ok();
                }
            }
        }

        div()
            .id("player")
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .occlude()
            .on_key_down(cx.listener(|this, event, window, cx| this.on_key(event, window, cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                match (this.drag, event.pressed_button) {
                    (Some(Drag::Seek), Some(MouseButton::Left)) => {
                        this.drag_moved = true;
                        this.seek_to_x(event.position.x, true);
                        cx.notify();
                    }
                    (Some(Drag::Volume), Some(MouseButton::Left)) => this.volume_from_x(event.position.x, cx),
                    (Some(Drag::TrimStart | Drag::TrimEnd), Some(MouseButton::Left)) => {
                        this.drag_trim(event.position.x);
                        cx.notify();
                    }
                    (Some(_), _) => this.end_drag(cx),
                    _ => {}
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drag(cx)))
            .when(!self.fullscreen, |s| s.child(self.header(cx)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .child(self.video_area(cx))
                    .children(self.nav_button(false, cx))
                    .children(self.nav_button(true, cx)),
            )
            .child(self.controls(cx))
    }
}

/// The waveform as one smooth shape mirrored around the middle, one point
/// every 2 pixels.
fn waveform_path(peaks: &[f32], bounds: Bounds<Pixels>) -> Option<gpui::Path<Pixels>> {
    let width = f32::from(bounds.size.width);
    if peaks.is_empty() || width < 2. {
        return None;
    }
    let points = ((width / 2.) as usize).max(2);
    let mut levels: Vec<f32> = (0..points)
        .map(|ix| {
            let from = ix * peaks.len() / points;
            let to = ((ix + 1) * peaks.len() / points).max(from + 1).min(peaks.len());
            peaks[from..to].iter().copied().fold(0., f32::max)
        })
        .collect();
    // Light smoothing so neighbouring columns blend instead of stepping.
    let raw = levels.clone();
    for ix in 0..points {
        let prev = raw[ix.saturating_sub(1)];
        let next = raw[(ix + 1).min(points - 1)];
        levels[ix] = raw[ix] * 0.5 + (prev + next) * 0.25;
    }
    let half = f32::from(bounds.size.height) * 0.45;
    let mid = bounds.center().y;
    let x = |ix: usize| bounds.origin.x + px(ix as f32 * width / (points - 1) as f32);
    let y = |level: f32| px((level * half).max(0.5));
    let mut path = gpui::PathBuilder::fill();
    path.move_to(point(x(0), mid - y(levels[0])));
    for (ix, level) in levels.iter().enumerate().skip(1) {
        path.line_to(point(x(ix), mid - y(*level)));
    }
    for (ix, level) in levels.iter().enumerate().rev() {
        path.line_to(point(x(ix), mid + y(*level)));
    }
    path.close();
    path.build().ok()
}

impl CapcoveApp {
    pub(super) fn open_player(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.end_preview();
        let drive_only = self
            .library
            .as_ref()
            .and_then(|library| library.items.iter().find(|item| item.name == name))
            .is_some_and(|item| item.hosted == Some(crate::library::Hosted::Drive));
        if drive_only {
            self.download_from_drive(name, cx);
            return;
        }
        let hosted_url = self
            .library
            .as_ref()
            .and_then(|library| library.items.iter().find(|item| item.name == name))
            .filter(|item| item.hosted.is_some())
            .map(|item| item.hosted_url());
        if let Some(url) = hosted_url {
            if let Some(url) = url {
                cx.open_url(&url);
            }
            return;
        }
        let items: Vec<VideoItem> = self.visible().into_iter().filter(|item| item.hosted.is_none()).cloned().collect();
        let Some(index) = items.iter().position(|item| item.name == name) else { return };
        let tags = items
            .iter()
            .map(|item| {
                item.tags
                    .iter()
                    .filter_map(|id| {
                        let tag = self.library.as_ref()?.tags.iter().find(|tag| &tag.id == id)?;
                        Some(TagInfo { name: tag.name.clone(), color: tag.color })
                    })
                    .collect()
            })
            .collect();
        let app = cx.entity().downgrade();
        let (volume, muted) = (self.player_volume, self.player_muted);
        let view: Entity<PlayerView> =
            cx.new(|cx| PlayerView::new(app, items, index, tags, volume, muted, window, cx));
        self.player = Some(view);
        cx.notify();
    }
}

