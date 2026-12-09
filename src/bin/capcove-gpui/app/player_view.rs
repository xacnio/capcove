//! Full-size video player shown over the gallery.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    canvas, div, fill, img, linear_color_stop, linear_gradient, point, prelude::*, px, size, AnyElement,
    Bounds, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, RenderImage, SharedString, Task, WeakEntity, Window,
};

use super::{icon, CapcoveApp};
use crate::format;
use crate::library::VideoItem;
use crate::player::{self, Player};
use crate::theme::*;

const WAVEFORM_COLUMNS: usize = 400;
const SEEK_STEP: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    Seek,
    Volume,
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
    original_size: bool,
    pub(super) fullscreen: bool,
    _open: Task<()>,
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
                let changed = this.player.as_ref().and_then(|p| p.as_ref().ok()).is_some_and(|player| {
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
            original_size: false,
            fullscreen: false,
            _open: Task::ready(()),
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
        let path = self.item().path.clone();
        let volume = self.effective_volume();
        self._open = cx.spawn(async move |this, cx| {
            let opened = cx
                .background_spawn({
                    let path = path.clone();
                    async move { Player::open(&path, volume) }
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

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            if player.playing() {
                player.pause();
            } else {
                player.play();
            }
        }
        cx.notify();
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

    fn seek_to_x(&self, x: Pixels) {
        let bounds = self.seek_bounds.get();
        if let Some(player) = self.player().filter(|_| bounds.size.width > px(0.)) {
            let ratio = ((x - bounds.origin.x) / bounds.size.width).clamp(0., 1.);
            player.seek(player.duration().mul_f32(ratio));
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
            .bg(c(STONE_950))
            .when_some(item.app_icon.clone(), |s, path| {
                s.child(img(path).absolute().inset_0().size_full().object_fit(ObjectFit::Cover)).child(
                    div().absolute().inset_0().bg(linear_gradient(
                        0.,
                        linear_color_stop(c(STONE_950), 0.),
                        linear_color_stop(a(STONE_950, 0.6), 1.),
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
                            .bg(a(STONE_900, 0.7))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(STONE_800)))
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
            Some(Err(err)) => Some(div().text_size(px(13.)).text_color(c(STONE_400)).child(err.clone()).into_any_element()),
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
        div()
            .id("seek-bar")
            .group("seek-bar")
            .relative()
            .h(px(40.))
            .mb(px(10.))
            .overflow_hidden()
            .rounded(px(8.))
            .bg(c(STONE_950))
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(bounds),
                    move |bounds, _, window, _| {
                        let Some(peaks) = &peaks else { return };
                        if peaks.is_empty() {
                            return;
                        }
                        let column = bounds.size.width / peaks.len() as f32;
                        let mid = bounds.center().y;
                        for (ix, peak) in peaks.iter().enumerate() {
                            let height = (bounds.size.height * 0.9 * *peak).max(px(1.));
                            let origin = point(bounds.origin.x + column * ix as f32, mid - height / 2.);
                            window.paint_quad(fill(Bounds::new(origin, size(column, height)), a(WHITE, 0.55)));
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.drag = Some(Drag::Seek);
                    this.seek_to_x(event.position.x);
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
                .child(label)
        };

        div()
            .flex_none()
            .bg(c(STONE_900))
            .px(px(16.))
            .pt(px(14.))
            .pb(px(12.))
            .child(self.seek_bar(cx))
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
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(a(WHITE, 0.1))
                            .p(px(2.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(pill("fit", "Fit", !self.original_size).on_click(cx.listener(|this, _, _, cx| {
                                this.original_size = false;
                                cx.notify();
                            })))
                            .child(pill("original", "Original Size", self.original_size).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.original_size = true;
                                    cx.notify();
                                },
                            ))),
                    )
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
            .bg(c(STONE_900))
            .occlude()
            .on_key_down(cx.listener(|this, event, window, cx| this.on_key(event, window, cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                match (this.drag, event.pressed_button) {
                    (Some(Drag::Seek), Some(MouseButton::Left)) => {
                        this.seek_to_x(event.position.x);
                        cx.notify();
                    }
                    (Some(Drag::Volume), Some(MouseButton::Left)) => this.volume_from_x(event.position.x, cx),
                    (Some(_), _) => {
                        this.drag = None;
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag = None;
                    cx.notify();
                }),
            )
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

impl CapcoveApp {
    pub(super) fn open_player(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<VideoItem> = self.visible().into_iter().cloned().collect();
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

