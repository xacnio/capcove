//! Live recording and replay buffer badges in the title bar, plus the
//! prompts the engine leaves after a crash or a closed game.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use capcove_engine::commands::recording as commands;
use capcove_engine::host::{async_runtime, Manager};
use capcove_engine::recording::replay_buffer::{ReplayBufferManager, ReplayBufferStatus};
use capcove_engine::recording::{RecordTarget, RecordingManager, RecordingSession};
use gpui::{div, img, prelude::*, px, AnyElement, Context, FontWeight, ObjectFit, SharedString, Task};
use serde_json::Value;

use super::settings::{button, Page};
use super::{icon, CapcoveApp, View};
use crate::i18n::{t, tf};
use crate::theme::*;

#[derive(Default)]
pub(super) struct Live {
    recording: Option<RecordingSession>,
    paused: bool,
    buffer: Option<ReplayBufferStatus>,
    /// The detected game, if one is running.
    pub(super) playing: Option<String>,
    /// Latest frame and file size the writer reported for the running recording.
    thumb: Option<Arc<gpui::Image>>,
    bytes: Option<u64>,
}

impl Live {
    fn active(&self) -> bool {
        self.recording.is_some() || self.buffer.is_some()
    }
}

pub(super) enum Prompt {
    Crash { name: String, path: PathBuf, outcome: String },
    ReplayCrash { segments: u64 },
    PendingClip { game: Option<String> },
}

#[derive(Default)]
pub(super) struct PromptState {
    busy: Option<&'static str>,
    error: Option<String>,
}

fn clock(secs: i64) -> String {
    let secs = secs.max(0);
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Prompts the engine has waiting, most urgent first.
fn take_prompt(engine: &capcove_engine::AppHandle) -> Option<Prompt> {
    if let Some(v) = commands::get_replay_crash_recovery_result(engine.clone()) {
        return Some(Prompt::ReplayCrash { segments: v["segment_count"].as_u64().unwrap_or_default() });
    }
    if let Some(v) = commands::get_crash_recovery_result(engine.clone()) {
        return Some(Prompt::Crash {
            name: v["name"].as_str().unwrap_or_default().to_owned(),
            path: PathBuf::from(v["path"].as_str().unwrap_or_default()),
            outcome: v["outcome"].as_str().unwrap_or("durable").to_owned(),
        });
    }
    commands::get_pending_clip_result(engine.clone())
        .map(|v: Value| Prompt::PendingClip { game: v["game"].as_str().map(str::to_owned) })
}

impl CapcoveApp {
    /// Polls the engine's sessions and prompts once a second.
    pub(super) fn watch_sessions(cx: &mut Context<Self>) -> Option<Task<()>> {
        crate::engine::handle()?;
        Some(cx.spawn(async move |this, cx| loop {
            let Some(engine) = crate::engine::handle() else { return };
            #[allow(unused_mut)]
            let mut live = Live {
                recording: engine.state::<Arc<RecordingManager>>().current_session(),
                paused: engine.state::<Arc<RecordingManager>>().is_paused(),
                buffer: Some(engine.state::<Arc<ReplayBufferManager>>().status()).filter(|s| s.running),
                playing: engine.state::<Arc<capcove_engine::games_db::GamesDb>>().current_game(),
                ..Default::default()
            };
            #[cfg(debug_assertions)]
            if let Some(buffer) = super::store_shots::demo_buffer() {
                live.playing = buffer.app.clone();
                live.buffer = Some(buffer);
            }
            let alive = this.update(cx, |this, cx| {
                let mut changed = false;
                if this.prompt.is_none() {
                    if let Some(prompt) = take_prompt(engine) {
                        this.prompt = Some(prompt);
                        this.prompt_state = PromptState::default();
                        changed = true;
                    }
                }
                // Redraw only while a badge is showing or one comes or goes.
                changed |= this.live.active() || live.active() || this.live.playing != live.playing;
                // Keep the GPU ready while the wheel or recorder bar may be called up.
                let hold = |live: &Live| live.recording.is_some() || live.buffer.is_some() || live.playing.is_some();
                if hold(&this.live) != hold(&live) {
                    gpui::retain_gpu(hold(&live));
                }
                let same = this.live.recording.as_ref().map(|s| &s.id) == live.recording.as_ref().map(|s| &s.id);
                let (thumb, bytes) = if same { (this.live.thumb.take(), this.live.bytes) } else { (None, None) };
                this.live = Live { thumb, bytes, ..live };
                if changed {
                    cx.notify();
                }
            });
            if alive.is_err() {
                return;
            }
            cx.background_executor().timer(Duration::from_secs(1)).await;
        }))
    }

    /// Size and frame reports from the recording writer.
    pub(super) fn recording_report(&mut self, bytes: Option<u64>, jpeg: Option<Vec<u8>>) {
        if self.live.recording.is_none() {
            return;
        }
        if bytes.is_some() {
            self.live.bytes = bytes;
        }
        if let Some(jpeg) = jpeg {
            self.live.thumb = Some(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, jpeg)));
        }
    }

    /// The gallery card for a recording still being written.
    pub(super) fn live_card(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.live.recording.as_ref().filter(|s| s.local)?;
        let paused = self.live.paused;
        let elapsed = clock(chrono::Utc::now().timestamp() - session.started_at);
        let title = match &session.target {
            RecordTarget::Window { app, .. } if !app.is_empty() => app.clone(),
            RecordTarget::Window { title, .. } => title.clone(),
            RecordTarget::Monitor => t("Fullscreen").to_owned(),
            RecordTarget::Area { w, h, .. } => format!("{} · {w}×{h}", t("Area")),
        };
        let tint = if paused { AMBER_400 } else { RED_500 };
        let thumb_h = ((width - 12.) * 9. / 16.).round();
        let picture = match &self.live.thumb {
            Some(image) => img(image.clone()).size_full().object_fit(ObjectFit::Cover).rounded(px(10.)).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("videocam", 28., STONE_700))
                .into_any_element(),
        };
        let details = [Some(elapsed.clone()), self.live.bytes.map(crate::format::bytes_card)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        Some(
            div()
                .id("live-recording")
                .w(px(width))
                .flex_none()
                .flex()
                .flex_col()
                .rounded(px(16.))
                .border_1()
                .border_color(a(tint, 0.5))
                .bg(super::glass::card())
                .shadow_md()
                .p(px(6.))
                .pb(px(0.))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(thumb_h))
                        .bg(a(BLACK, 0.35))
                        .rounded(px(10.))
                        .overflow_hidden()
                        .child(picture)
                        .child(
                            div()
                                .absolute()
                                .left(px(8.))
                                .top(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .rounded_full()
                                .bg(a(0x101014, 0.62))
                                .border_1()
                                .border_color(a(WHITE, 0.14))
                                .px(px(7.))
                                .py(px(2.))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c(WHITE))
                                .child(div().size(px(7.)).rounded_full().bg(c(tint)))
                                .child(if paused { t("Paused") } else { t("Recording in progress") }.to_uppercase())
                                .when(session.live, |s| s.child(icon("youtube", 10., RED_500))),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom(px(8.))
                                .right(px(8.))
                                .rounded_full()
                                .bg(a(0x101014, 0.62))
                                .border_1()
                                .border_color(a(WHITE, 0.14))
                                .px(px(7.))
                                .py(px(2.))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(WHITE))
                                .child(elapsed),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(STONE_100))
                                        .truncate()
                                        .child(title),
                                )
                                .child(div().text_size(px(11.)).text_color(c(STONE_500)).child(details)),
                        )
                        .child(
                            small_button("live-card-pause", if paused { "play-arrow" } else { "pause" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(engine) = crate::engine::handle() {
                                        let _ = commands::pause_recording(engine.clone(), !paused);
                                    }
                                    this.live.paused = !paused;
                                    cx.notify();
                                })),
                        )
                        .child(text_button("live-card-stop", t("Stop"), RED_500, 0xfee2e2).on_click(|_, _, _| {
                            if let Some(engine) = crate::engine::handle() {
                                capcove_engine::shortcuts::stop_recording(engine);
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn is_playing(&self, game: &str) -> bool {
        self.live.playing.as_deref().is_some_and(|playing| playing.eq_ignore_ascii_case(game))
    }

    pub(super) fn session_badges(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = chrono::Utc::now().timestamp();
        let mut badges = Vec::new();
        if let Some(session) = &self.live.recording {
            let paused = self.live.paused;
            let app = match &session.target {
                RecordTarget::Window { app, .. } => Some(app.clone()),
                _ => None,
            };
            let line = if paused {
                t("Paused").to_owned()
            } else {
                format!("{} · {}", t("Now Recording"), clock(now - session.started_at))
            };
            badges.push(
                badge(if paused { AMBER_400 } else { RED_500 }, line, if paused { 0xfcd34d } else { 0xfca5a5 }, app, session.live)
                    .child(
                        small_button("rec-pause", if paused { "play-arrow" } else { "pause" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(engine) = crate::engine::handle() {
                                    let _ = commands::pause_recording(engine.clone(), !paused);
                                }
                                this.live.paused = !paused;
                                cx.notify();
                            })),
                    )
                    .child(
                        text_button("rec-stop", t("Stop"), RED_500, 0xfee2e2).on_click(|_, _, _| {
                            if let Some(engine) = crate::engine::handle() {
                                capcove_engine::shortcuts::stop_recording(engine);
                            }
                        }),
                    )
                    .into_any_element(),
            );
        }
        if let Some(buffer) = &self.live.buffer {
            let secs = match buffer.started_at {
                Some(start) => (now - start as i64).min(buffer.max_seconds.map_or(i64::MAX, |m| m as i64)),
                None => buffer.buffered_seconds as i64,
            };
            badges.push(
                badge(ACCENT_400, format!("{} · {}", t("Now Clipping"), clock(secs)), 0x67e8f9, buffer.app.clone(), false)
                    .child(text_button("buffer-save", t("Save"), ACCENT_500, 0xcffafe).on_click(|_, _, _| {
                        if let Some(engine) = crate::engine::handle() {
                            capcove_engine::shortcuts::wheel_action(engine, "save_replay", None);
                        }
                    }))
                    .child(small_button("buffer-stop", "wheel-stop").on_click(cx.listener(|this, _, _, cx| {
                        if let Some(engine) = crate::engine::handle() {
                            capcove_engine::shortcuts::wheel_action(engine, "toggle_buffer", None);
                        }
                        this.live.buffer = None;
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        badges
    }

    fn answer(&mut self, action: &'static str, cx: &mut Context<Self>) {
        let Some(engine) = crate::engine::handle().cloned() else { return };
        self.prompt_state = PromptState { busy: Some(action), error: None };
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            match action {
                "recover" => async_runtime::block_on(commands::recover_replay_buffer_crash(engine)).map(drop),
                "discard_replay" => commands::discard_replay_buffer_crash(engine),
                "save_clip" => async_runtime::block_on(commands::confirm_pending_clip(engine)).map(drop),
                _ => commands::discard_pending_clip(engine),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    // A failed discard still closes; there is nothing else to do.
                    Err(e) if action == "recover" || action == "save_clip" => {
                        this.prompt_state = PromptState { busy: None, error: Some(e) };
                    }
                    _ => {
                        this.prompt = None;
                        this._load = Self::load(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn prompt_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.prompt.as_ref()?;
        let busy = self.prompt_state.busy;
        let (glyph, title, body, hint): (AnyElement, &str, String, Option<&str>) = match prompt {
            Prompt::Crash { name, outcome, .. } => {
                let failed = outcome == "failed";
                let (title, body) = match outcome.as_str() {
                    "failed" => (
                        t("Recording couldn't be fully recovered"),
                        tf("Capcove closed unexpectedly while recording \"{}\" — it couldn't be fully repaired and may not play correctly.", &[name]),
                    ),
                    "repaired" => (
                        t("Recording repaired"),
                        tf("Capcove closed unexpectedly during a recording. \"{}\" had no valid index left after the crash, but it was repaired and is back in your library.", &[name]),
                    ),
                    _ => (
                        t("Recording recovered"),
                        tf("Capcove closed unexpectedly during a recording. \"{}\" is safe and already back in your library — its container survives a crash by design.", &[name]),
                    ),
                };
                let glyph = if failed { icon("warning", 26., AMBER_400) } else { icon("md-check", 26., EMERALD_400) };
                let hint = failed.then(|| t("Switching to MKV or a Fragmented MP4/MOV container avoids this in the future."));
                (glyph.into_any_element(), title, body, hint)
            }
            Prompt::ReplayCrash { segments } => (
                icon("videocam", 26., ACCENT_400).into_any_element(),
                t("Buffered footage found"),
                tf("Capcove closed unexpectedly while the replay buffer was running. There are still {} buffered segments on disk — recover it as a clip, or discard it.", &[segments]),
                None,
            ),
            Prompt::PendingClip { game } => (
                icon("videocam", 26., ACCENT_400).into_any_element(),
                t("Save the last few minutes?"),
                match game {
                    Some(game) => tf("{} just closed. Do you want to save the buffered footage as a clip, or discard it?", &[game]),
                    None => t("The game just closed. Do you want to save the buffered footage as a clip, or discard it?").to_owned(),
                },
                None,
            ),
        };

        let preview = match prompt {
            Prompt::Crash { name, path, .. } => {
                let thumb = self
                    .library
                    .as_ref()
                    .and_then(|l| l.items.iter().find(|item| &item.name == name))
                    .and_then(|item| item.thumb.clone());
                let name = name.clone();
                let label: SharedString = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default().into();
                Some(
                    div()
                        .px(px(24.))
                        .pb(px(8.))
                        .child(
                            div()
                                .id("crash-preview")
                                .relative()
                                .w_full()
                                .h(px(300.))
                                .overflow_hidden()
                                .rounded(px(12.))
                                .border_1()
                                .border_color(a(WHITE, 0.08))
                                .bg(c(BLACK))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .when_some(thumb, |s, thumb| s.child(img(thumb).absolute().size_full().object_fit(ObjectFit::Contain)))
                                .child(div().size(px(56.)).rounded_full().bg(a(BLACK, 0.55)).flex().items_center().justify_center().child(icon("play-arrow", 28., WHITE)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.prompt = None;
                                    this.view = View::Gallery;
                                    this.open_player(&name, window, cx);
                                })),
                        )
                        .child(div().mt(px(8.)).truncate().text_size(px(12.)).text_color(c(STONE_500)).child(label)),
                )
            }
            _ => None,
        };

        let footer = div().flex().items_center().justify_end().gap(px(8.)).px(px(24.)).pt(px(12.)).pb(px(24.));
        let footer = match prompt {
            Prompt::Crash { outcome, .. } => footer
                .when(outcome == "failed", |s| {
                    s.child(button("crash-settings", "Recording settings", false).on_click(cx.listener(|this, _, _, cx| {
                        this.prompt = None;
                        this.view = View::Settings;
                        this.settings_page = Page::Quality;
                        cx.notify();
                    })))
                })
                .child(button("crash-close", "Got it", true).on_click(cx.listener(|this, _, _, cx| {
                    this.prompt = None;
                    cx.notify();
                }))),
            Prompt::ReplayCrash { .. } => footer
                .child(choice("replay-discard", if busy == Some("discard_replay") { "Discarding…" } else { "Discard" }, false, busy.is_some())
                    .when(busy.is_none(), |s| s.on_click(cx.listener(|this, _, _, cx| this.answer("discard_replay", cx)))))
                .child(choice("replay-recover", if busy == Some("recover") { "Recovering…" } else { "Recover & Save" }, true, busy.is_some())
                    .when(busy.is_none(), |s| s.on_click(cx.listener(|this, _, _, cx| this.answer("recover", cx))))),
            Prompt::PendingClip { .. } => footer
                .child(choice("clip-discard", if busy == Some("discard_clip") { "Discarding…" } else { "Discard" }, false, busy.is_some())
                    .when(busy.is_none(), |s| s.on_click(cx.listener(|this, _, _, cx| this.answer("discard_clip", cx)))))
                .child(choice("clip-save", if busy == Some("save_clip") { "Saving…" } else { "Save" }, true, busy.is_some())
                    .when(busy.is_none(), |s| s.on_click(cx.listener(|this, _, _, cx| this.answer("save_clip", cx))))),
        };

        let wide = matches!(prompt, Prompt::Crash { .. });
        let dialog = div()
            .id("prompt")
            .w(px(if wide { 640. } else { 480. }))
            .max_w_full()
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
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(16.))
                    .child(div().mt(px(2.)).flex_none().child(glyph))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(title))
                            .child(div().mt(px(6.)).text_size(px(14.)).text_color(c(STONE_300)).child(body))
                            .when_some(hint, |s, hint| s.child(div().mt(px(8.)).text_size(px(14.)).text_color(c(STONE_500)).child(hint)))
                            .when_some(self.prompt_state.error.clone(), |s, e| s.child(div().mt(px(8.)).text_size(px(14.)).text_color(c(RED_400)).child(e))),
                    ),
            )
            .children(preview)
            .child(footer);
        Some(
            div()
                .id("prompt-backdrop")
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

fn choice(id: &'static str, label: &'static str, primary: bool, busy: bool) -> gpui::Stateful<gpui::Div> {
    button(id, label, primary).when(busy, |s| s.opacity(0.5).cursor_default())
}

/// A two-line status block: state on top, the game under it.
fn badge(dot: u32, line: String, line_color: u32, app: Option<String>, live: bool) -> gpui::Div {
    div()
        .h_full()
        .min_w(px(240.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(14.))
        .rounded(px(8.))
        .bg(a(dot, 0.1))
        .child(div().size(px(10.)).flex_none().rounded_full().bg(c(dot)))
        .child(
            div()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(line_color))
                        .child(line)
                        .when(live, |s| s.child(icon("youtube", 11., RED_500))),
                )
                .when_some(app, |s, app| {
                    s.child(div().max_w(px(200.)).truncate().text_size(px(14.)).font_weight(FontWeight::BOLD).text_color(c(STONE_100)).child(app))
                }),
        )
}

fn small_button(id: &'static str, name: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(a(WHITE, 0.12))
        .cursor_pointer()
        .hover(|s| s.bg(c(STONE_600)))
        .child(icon(name, 12., STONE_100))
}

fn text_button(id: &'static str, label: &'static str, base: u32, color: u32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .rounded(px(6.))
        .px(px(10.))
        .py(px(4.))
        .bg(a(base, 0.3))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(color))
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(label)
}
