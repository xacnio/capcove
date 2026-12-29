//! First-run setup wizard.

use crate::i18n::{t, t_message, tf};
use std::rc::Rc;

use gpui::{div, img, prelude::*, px, relative, AnyElement, Context, ElementId, FontWeight, SharedString, Window};
use serde_json::Value;

use super::legal_doc::{legal_version, LegalDoc};
use super::settings::{button, card, row};
use super::settings_capture::SetNumber;
use super::{icon, CapcoveApp};
use crate::releases::CURRENT;
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Welcome,
    Language,
    RecordingMode,
    Video,
    Audio,
    Shortcuts,
    Drive,
    Startup,
    Finish,
}

const STEPS: [Step; 9] = [
    Step::Welcome,
    Step::Language,
    Step::RecordingMode,
    Step::Video,
    Step::Audio,
    Step::Shortcuts,
    Step::Drive,
    Step::Startup,
    Step::Finish,
];

impl Step {
    fn title(self) -> &'static str {
        match self {
            Step::Welcome => t("Welcome to Capcove"),
            Step::Language => t("Choose Your Language"),
            Step::RecordingMode => t("Recording Mode"),
            Step::Video => t("Video Quality"),
            Step::Audio => t("Audio Sources"),
            Step::Shortcuts => t("Keyboard Shortcuts"),
            Step::Drive => t("Google Drive Backup"),
            Step::Startup => t("Startup Options"),
            Step::Finish => t("You're all set!"),
        }
    }

    fn body(self) -> &'static str {
        match self {
            Step::Welcome => t("Let's get you set up in a few quick steps. You can change any of these settings later from the Settings menu."),
            Step::Language => t("Select the language you'd like Capcove to use."),
            Step::RecordingMode => t("This is Capcove's Instant Replay — decide what happens automatically the moment you start playing a fullscreen game. Fine-tune it anytime from Settings → Record."),
            Step::Video => t("Set the recording resolution, frame rate, and encoder. You can fine-tune everything later from Settings → Record."),
            Step::Audio => t("Choose which system audio and microphone to capture. Adjust these anytime from Settings → Audio."),
            Step::Shortcuts => t("Customize the keyboard shortcuts for recording and clipping. You can add multiple shortcuts with different capture modes and actions."),
            Step::Drive => t("Capcove can automatically back up your recordings to Google Drive. Connect your account to enable cloud sync — you can skip this and set it up later."),
            Step::Startup => t("Both are off by default. You can change either of these anytime from Settings → Startup."),
            Step::Finish => t("Capcove is ready to use. Start recording with your shortcut keys or the radial Wheel (Alt+F2), or open the gallery to see your recordings."),
        }
    }
}

impl CapcoveApp {
    /// Opens the wizard when setup was never finished. Returns true when it is shown.
    pub(super) fn check_onboarding(&mut self) -> bool {
        if self.settings.bool(&["onboarded"], false) {
            return false;
        }
        self.onboarding = Some(0);
        true
    }

    fn go_to_step(&mut self, ix: usize, cx: &mut Context<Self>) {
        let ix = ix.min(STEPS.len() - 1);
        self.onboarding = Some(ix);
        self.settings_popover = None;
        if STEPS[ix] == Step::Audio && !self.audio_loaded {
            self.start_audio_poll(cx);
        }
        cx.notify();
    }

    fn finish_onboarding(&mut self, cx: &mut Context<Self>) {
        self.set_setting(&["onboarded"], Value::Bool(true));
        self.set_setting(&["accepted_legal_version"], legal_version().into());
        self.set_setting(&["last_seen_version"], CURRENT.into());
        self.onboarding = None;
        self.settings_popover = None;
        cx.notify();
    }

    fn step_content(&mut self, step: Step, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match step {
            Step::Welcome => vec![div()
                .flex()
                .justify_center()
                .py(px(16.))
                .child(img(self.logo.clone()).size(px(80.)))
                .into_any_element()],
            Step::Language => vec![card(None, vec![self.language_picker(cx)]).into_any_element()],
            Step::RecordingMode => {
                let mut out = self.mode_page(cx);
                let mode = self.settings.str(&["video", "replay_buffer", "game_detect_mode"]).unwrap_or("off");
                if mode != "off" {
                    let minutes = self.num_at(&["video", "replay_buffer"], "buffer_minutes").unwrap_or(5.);
                    let set: SetNumber = Rc::new(|this, minutes| {
                        this.set_setting(&["video", "replay_buffer", "buffer_minutes"], Value::from(minutes as u64));
                    });
                    out.push(
                        card(
                            None,
                            vec![row(
                                t("Buffer length"),
                                Some(t("How much footage to keep available to save at any time")),
                                vec![
                                    self.slider("onboarding-buffer", minutes, (1., 30.), 128., set, cx),
                                    div()
                                        .w(px(52.))
                                        .text_right()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(STONE_300))
                                        .child(format!("{minutes:.0} min"))
                                        .into_any_element(),
                                ],
                            )],
                        )
                        .into_any_element(),
                    );
                }
                out
            }
            // Resolution, frame rate and encoder; output format stays on the Quality page.
            Step::Video => self.quality_tiles(cx).into_iter().take(4).collect(),
            Step::Audio => vec![card(
                None,
                vec![
                    self.primary_row("system_output", "System Audio", "desktop-windows", window, cx),
                    self.primary_row("microphone", "Microphone", "mic", window, cx),
                ],
            )
            .into_any_element()],
            Step::Shortcuts => self.shortcuts_page(window, cx),
            Step::Drive => self.drive_step(window, cx),
            Step::Startup => vec![card(
                None,
                vec![
                    row(t("Start on system startup"), None, vec![self.toggle(&["autostart"], false, cx)]),
                    row(
                        t("Run as administrator"),
                        Some(t("Required for shortcuts to work with programs that run elevated")),
                        vec![self.toggle(&["run_as_admin"], false, cx)],
                    ),
                ],
            )
            .into_any_element()],
            Step::Finish => {
                let link = |id: &'static str, label: &'static str, doc: LegalDoc| {
                    div()
                        .id(id)
                        .underline()
                        .cursor_pointer()
                        .hover(|s| s.text_color(c(STONE_300)))
                        .child(t(label))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_legal_doc(doc, window, cx)))
                };
                vec![div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .py(px(16.))
                    .child(
                        div()
                            .size(px(56.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(a(EMERALD_500, 0.15))
                            .child(icon("check", 28., EMERALD_400)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap(px(4.))
                            .text_size(px(12.))
                            .text_color(c(STONE_500))
                            .child(t("By continuing, you agree to the"))
                            .child(link("onboarding-terms", t("Terms of Service"), LegalDoc::Terms))
                            .child("&")
                            .child(link("onboarding-privacy", t("Privacy Policy"), LegalDoc::Privacy)),
                    )
                    .into_any_element()]
            }
        }
    }

    fn drive_step(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.drive_loaded() {
            self.refresh_drive();
        }
        let sync = card(None, vec![row(t("Enable Drive sync"), None, vec![self.toggle(&["sync_enabled"], true, cx)])]);
        let account = match self.drive_account() {
            Some(account) => {
                let who = account.email.clone().or_else(|| account.name.clone()).unwrap_or_default();
                div()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(a(EMERALD_500, 0.3))
                    .bg(a(EMERALD_500, 0.05))
                    .px(px(16.))
                    .child(self.drive_account_row(&account))
                    .child(
                        div()
                            .pb(px(12.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(EMERALD_400))
                            .child(tf("Connected as {}", &[&who])),
                    )
                    .into_any_element()
            }
            None => {
                let connecting = self.drive_connecting();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        button("onboarding-connect", if connecting { t("Waiting for browser…") } else { t("Connect Google Account") }, true)
                            .flex()
                            .justify_center()
                            .when(connecting, |s| s.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !connecting {
                                    this.set_setting(&["sync_enabled"], Value::Bool(true));
                                    this.connect_google(false, None, cx);
                                    cx.notify();
                                }
                            })),
                    )
                    .when_some(self.settings_error.clone(), |s, err| {
                        s.child(div().text_size(px(12.)).text_color(c(RED_400)).child(t_message(&err)))
                    })
                    .child(
                        div()
                            .id("onboarding-drive-skip")
                            .text_size(px(12.))
                            .text_color(c(STONE_500))
                            .cursor_pointer()
                            .hover(|s| s.text_color(c(STONE_300)))
                            .child(t("Skip for now"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = this.onboarding.unwrap_or(0) + 1;
                                this.go_to_step(next, cx);
                            })),
                    )
                    .into_any_element()
            }
        };
        let mut out = vec![sync.into_any_element(), account];
        out.extend(self.post_connect_chooser(window, cx));
        out
    }

    pub(super) fn onboarding_overlay(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ix = self.onboarding?;
        let step = STEPS[ix];
        let last = ix == STEPS.len() - 1;
        let content = self.step_content(step, window, cx);

        let header = div()
            .flex_none()
            .flex()
            .items_start()
            .justify_between()
            .px(px(24.))
            .pt(px(24.))
            .pb(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_100))
                            .child(step.title()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(STONE_500))
                            .child(tf("Step {} of {}", &[&(ix + 1), &STEPS.len()])),
                    ),
            )
            .child(
                div()
                    .id("onboarding-skip")
                    .flex_none()
                    .rounded(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(c(STONE_600))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_400)))
                    .child(t("Skip"))
                    .on_click(cx.listener(|this, _, _, cx| this.finish_onboarding(cx))),
            );

        let progress = div().flex_none().flex().gap(px(4.)).px(px(24.)).pb(px(16.)).children((0..STEPS.len()).map(|i| {
            let color = if i < ix {
                c(ACCENT_500)
            } else if i == ix {
                c(ACCENT_400)
            } else {
                a(WHITE, 0.12)
            };
            div().flex_1().h(px(2.)).rounded_full().bg(color)
        }));

        let body = div()
            .id(ElementId::Name(SharedString::from(format!("onboarding-body:{ix}"))))
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .px(px(24.))
                    .pb(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(relative(1.6))
                            .text_color(c(STONE_400))
                            .child(step.body()),
                    )
                    .children(content),
            );

        let back = button("onboarding-back", t("Back"), false)
            .when(ix == 0, |s| s.opacity(0.4).cursor_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                if ix > 0 {
                    this.go_to_step(ix - 1, cx);
                }
            }));
        let next = button("onboarding-next", if last { t("Get Started") } else { t("Next") }, true).on_click(cx.listener(
            move |this, _, _, cx| {
                if last {
                    this.finish_onboarding(cx);
                } else {
                    this.go_to_step(ix + 1, cx);
                }
            },
        ));
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(24.))
            .py(px(16.))
            .border_t_1()
            .border_color(a(WHITE, 0.08))
            .child(back)
            .child(next);

        let dialog = div()
            .id("onboarding")
            .w(px(560.))
            .h(px(640.))
            .max_h(relative(0.88))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .shadow_2xl()
            .child(header)
            .child(progress)
            .child(body)
            .child(footer);

        Some(
            div()
                .id("onboarding-backdrop")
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
