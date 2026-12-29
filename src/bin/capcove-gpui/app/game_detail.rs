//! Game detail modal and the "add game" form of the Games page.

use crate::i18n::{t, tf, upper};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, img, prelude::*, px, AnyElement, ClickEvent, Context, Div, FocusHandle, FontWeight, Image, ImageFormat,
    KeyDownEvent, ObjectFit, PathPromptOptions, SharedString, Window,
};
use serde_json::Value;

use super::menus::edit_text;
use super::settings::switch;
use super::settings_capture::{SetValue, AUDIO_CODECS, BITRATES, CONTAINERS, ENCODERS, FPS_OPTIONS, RESOLUTIONS};
use super::{icon, CapcoveApp};
use crate::games::{self, Game};
use crate::theme::*;

const MODES: [(Option<&str>, &str); 4] =
    [(None, "Default"), (Some("clips"), "Buffer"), (Some("full_session"), "Full session"), (Some("off"), "Off")];

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum NewGameField {
    Exe,
    Name,
}

#[derive(Default)]
pub(super) struct NewGame {
    exe: String,
    name: String,
    icon: Option<Vec<u8>>,
    preview: Option<Arc<Image>>,
}

fn sub_label(text: &'static str) -> Div {
    div()
        .mb(px(6.))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(STONE_500))
        .child(upper(t(text)))
}

fn section() -> Div {
    div().mt(px(12.)).border_t_1().border_color(a(WHITE, 0.08)).pt(px(8.))
}

fn grid(tiles: Vec<AnyElement>) -> Div {
    div().grid().grid_cols(4).gap(px(8.)).children(tiles)
}

fn labeled<T: Copy + Into<Value>>(items: &[(T, &str)]) -> Vec<(String, Value)> {
    items.iter().map(|(value, label)| (label.to_string(), (*value).into())).collect()
}

fn text_button(id: &'static str, icon_name: &'static str, label: &'static str, color: u32, hover: u32) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(color))
        .cursor_pointer()
        .hover(move |s| s.text_color(c(hover)))
        .child(icon(icon_name, 13., color))
        .child(t(label))
}

/// Asks for an .exe and hands back its path.
fn pick_exe(cx: &mut Context<CapcoveApp>, then: impl FnOnce(&mut CapcoveApp, String) + 'static) {
    let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
    cx.spawn(async move |this, cx| {
        let Ok(Ok(Some(paths))) = picked.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        this.update(cx, |this, cx| {
            then(this, path.to_string_lossy().into_owned());
            cx.notify();
        })
        .ok();
    })
    .detach();
}

impl CapcoveApp {
    pub(super) fn open_game_listener(&self, name: &str, cx: &mut Context<Self>) -> ClickHandler {
        let name = name.to_owned();
        Box::new(cx.listener(move |this, _, window, cx| {
            this.game_detail = Some(name.clone());
            window.focus(&this.game_detail_focus);
            cx.notify();
        }))
    }

    fn close_game_detail(&mut self, cx: &mut Context<Self>) {
        self.game_detail = None;
        self.settings_popover = None;
        cx.notify();
    }

    fn override_set(name: &str, buffer: bool, key: &'static str) -> SetValue {
        let name = name.to_owned();
        Rc::new(move |this: &mut CapcoveApp, value: Value| {
            this.update_games(|prefs| prefs.set_override(&name, buffer, key, value));
        })
    }

    fn game_tile_picker(
        &self,
        game: &str,
        buffer: bool,
        key: &'static str,
        label: &'static str,
        options: Vec<(String, Value)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self
            .games
            .as_ref()
            .and_then(|s| s.prefs.overrides(game))
            .and_then(|o| if buffer { o.get("replay_buffer_video")?.get(key) } else { o.get(key) })
            .filter(|v| !v.is_null())
            .cloned();
        let id = SharedString::from(format!("game-ov-{}-{key}", if buffer { "rb" } else { "main" }));
        self.picker_tile(id, label, current, options, Self::override_set(game, buffer, key), cx)
    }

    fn video_tiles(&self, game: &str, buffer: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            self.game_tile_picker(game, buffer, "fps", "Frame rate", FPS_OPTIONS.iter().map(|f| (format!("{f} FPS"), Value::from(*f))).collect(), cx),
            self.game_tile_picker(game, buffer, "resolution", t("Resolution"), labeled(&RESOLUTIONS), cx),
            self.game_tile_picker(
                game,
                buffer,
                "bitrate_kbps",
                t("Bitrate"),
                BITRATES.iter().map(|b| (format!("{} Mbps", b / 1000), Value::from(*b))).collect(),
                cx,
            ),
            self.game_tile_picker(game, buffer, "encoder", t("Encoder"), labeled(&self.offered_encoders()), cx),
            self.game_tile_picker(game, buffer, "container", "Format", labeled(&CONTAINERS), cx),
            self.game_tile_picker(
                game,
                buffer,
                "audio_codec",
                t("Audio"),
                AUDIO_CODECS.iter().map(|(v, l, _)| (l.to_string(), Value::from(*v))).collect(),
                cx,
            ),
        ]
    }

    fn overrides_panel(&self, game: &Game, cx: &mut Context<Self>) -> Div {
        let overrides = self.games.as_ref().and_then(|s| s.prefs.overrides(&game.name));
        let set_count = overrides.map_or(0, |o| {
            o.iter()
                .filter(|(_, v)| match v {
                    Value::Object(inner) => inner.values().any(|v| !v.is_null()),
                    v => !v.is_null(),
                })
                .count()
        });
        let mode = overrides.and_then(|o| o.get("game_detect_mode")).and_then(Value::as_str).map(str::to_owned);
        let name = game.name.clone();
        let pills = MODES.map(|(value, label)| {
            let active = mode.as_deref() == value;
            let name = name.clone();
            div()
                .id(label)
                .rounded(px(6.))
                .px(px(8.))
                .py(px(2.))
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .when(active && value.is_none(), |s| s.bg(a(WHITE, 0.14)).text_color(c(STONE_200)))
                .when(active && value.is_some(), |s| s.bg(a(ACCENT_500, 0.2)).text_color(c(ACCENT_300)))
                .when(!active, |s| s.text_color(c(STONE_600)).hover(|s| s.text_color(c(STONE_400))))
                .child(t(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let value = value.map_or(Value::Null, Value::from);
                    this.update_games(|prefs| prefs.set_override(&name, false, "game_detect_mode", value));
                    cx.notify();
                }))
        });
        let folders: Vec<(String, Value)> = self
            .settings
            .get(&["recording_folders"])
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|f| f.get("game").and_then(Value::as_str).is_none_or(|g| g == game.name))
            .filter_map(|f| Some((f.get("name")?.as_str()?.to_owned(), f.get("id")?.clone())))
            .collect();
        let mut main = self.video_tiles(&game.name, false, cx);
        main.push(self.game_tile_picker(
            &game.name,
            false,
            "youtube_live",
            t("YT Stream"),
            vec![("On".into(), Value::Bool(true)), ("Off".into(), Value::Bool(false))],
            cx,
        ));
        main.push(self.game_tile_picker(&game.name, false, "folder_id", t("Folder"), folders, cx));
        let reset_name = game.name.clone();
        div()
            .child(
                div()
                    .mb(px(6.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_500))
                            .child(upper(t("Settings for this game")))
                            .when(set_count > 0, |s| {
                                s.child(
                                    div()
                                        .rounded(px(4.))
                                        .bg(a(ACCENT_500, 0.15))
                                        .px(px(6.))
                                        .text_size(px(9.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(c(ACCENT_300))
                                        .child(set_count.to_string()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(set_count > 0, |s| {
                                s.child(
                                    div()
                                        .id("game-ov-reset")
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c(STONE_500))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(c(RED_400)))
                                        .child(t("Reset"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.update_games(|prefs| prefs.reset_overrides(&reset_name));
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(div().flex().items_center().rounded(px(8.)).bg(a(BLACK, 0.28)).p(px(2.)).children(pills)),
                    ),
            )
            .child(grid(main))
            .child(section().child(sub_label("Replay buffer video (this game)")).child(grid(self.video_tiles(&game.name, true, cx))))
    }

    fn exe_list(&self, game: &Game, cx: &mut Context<Self>) -> Option<Div> {
        if game.exes.is_empty() && !game.custom {
            return None;
        }
        let removable = game.custom && game.exes.len() > 1;
        let rows = game.exes.iter().map(|(exe, enabled)| {
            let (exe, enabled) = (exe.clone(), *enabled);
            let toggle_exe = exe.clone();
            div()
                .h(px(34.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .truncate()
                        .font_family("Consolas")
                        .text_size(px(11.))
                        .text_color(c(if enabled { STONE_400 } else { STONE_600 }))
                        .child(format!("{exe}.exe")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(switch(SharedString::from(format!("exe-{exe}")), enabled).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let exe = toggle_exe.clone();
                                this.update_games(|prefs| prefs.set_exes_enabled(&[exe], !enabled));
                                cx.notify();
                            },
                        )))
                        .when(removable, |s| {
                            s.child(
                                div()
                                    .id(SharedString::from(format!("exe-remove-{exe}")))
                                    .rounded(px(4.))
                                    .p(px(2.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(a(WHITE, 0.08)))
                                    .child(icon("close", 13., STONE_600))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.update_games(|prefs| prefs.remove_custom_exe(&exe));
                                        cx.notify();
                                    })),
                            )
                        }),
                )
        });
        let name = game.name.clone();
        Some(
            section()
                .child(sub_label(t("Executable name (without .exe)")))
                .children(rows)
                .when(game.custom, |s| {
                    s.child(
                        text_button("exe-add", "add", t("Add another .exe"), ACCENT_400, ACCENT_300)
                            .h(px(34.))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let name = name.clone();
                                pick_exe(cx, move |this, path| {
                                    if let Some(png) = games::exe_icon_png(&path) {
                                        games::save_icon(&name, &png);
                                    }
                                    this.update_games(|prefs| prefs.add_custom(&path, &name));
                                });
                            })),
                    )
                }),
        )
    }

    fn sku_list(&self, game: &Game, cx: &mut Context<Self>) -> Option<Div> {
        if game.skus.is_empty() {
            return None;
        }
        let rows = game.skus.iter().map(|(dist, id, enabled)| {
            let (sku, enabled) = ((dist.clone(), id.clone()), *enabled);
            div()
                .h(px(34.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .truncate()
                        .font_family("Consolas")
                        .text_size(px(11.))
                        .text_color(c(if enabled { STONE_400 } else { STONE_600 }))
                        .child(format!("{} · {id}", dist.to_uppercase())),
                )
                .child(switch(SharedString::from(format!("sku-{dist}-{id}")), enabled).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let sku = sku.clone();
                        this.update_games(|prefs| prefs.set_skus_enabled(&[sku], !enabled));
                        cx.notify();
                    },
                )))
        });
        Some(section().child(sub_label("Store IDs")).children(rows))
    }

    pub(super) fn game_detail_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let name = self.game_detail.clone()?;
        let Some(game) = self.games.as_ref().and_then(|s| s.rows.iter().find(|g| g.name == name).cloned()) else {
            self.game_detail = None;
            return None;
        };
        let art = match self.game_art(&game.name, true) {
            Some(cover) => img(cover).w(px(60.)).h(px(80.)).flex_none().rounded(px(8.)).object_fit(ObjectFit::Cover).into_any_element(),
            None => match self.game_art(&game.name, false) {
                Some(image) => img(image).size(px(56.)).flex_none().rounded(px(12.)).object_fit(ObjectFit::Cover).into_any_element(),
                None => div()
                    .size(px(56.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .bg(a(WHITE, 0.08))
                    .child(icon("sports-esports", 26., STONE_600))
                    .into_any_element(),
            },
        };
        let played = game.last_played.map(|secs| tf("played {}", &[&crate::format::relative(secs * 1000)]));
        let remove_name = game.name.clone();
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(14.))
            .border_b_1()
            .border_color(a(WHITE, 0.08))
            .p(px(16.))
            .child(art)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(STONE_100))
                                    .child(game.name.clone()),
                            )
                            .when(game.custom, |s| {
                                s.child(
                                    div()
                                        .flex_none()
                                        .rounded(px(4.))
                                        .bg(a(ACCENT_500, 0.15))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c(ACCENT_300))
                                        .child(t("custom")),
                                )
                            }),
                    )
                    .when(self.is_playing(&game.name), |s| s.child(super::settings_games::playing_now(11.).mt(px(2.))))
                    .when_some(played.filter(|_| !self.is_playing(&game.name)), |s, text| {
                        s.child(div().mt(px(2.)).text_size(px(11.)).text_color(a(ACCENT_400, 0.7)).child(text))
                    }),
            )
            .child(self.game_switch("detail-toggle".into(), &game, cx))
            .child(
                div()
                    .id("detail-close")
                    .rounded(px(4.))
                    .p(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(a(WHITE, 0.08)))
                    .child(icon("close", 16., STONE_500))
                    .on_click(cx.listener(|this, _, _, cx| this.close_game_detail(cx))),
            );
        let body = div()
            .id("detail-body")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(
                div()
                    .p(px(16.))
                    .child(self.overrides_panel(&game, cx))
                    .children(self.exe_list(&game, cx))
                    .children(self.sku_list(&game, cx))
                    .when(game.custom, |s| {
                        s.child(
                            section().pt(px(12.)).child(
                                text_button("game-remove", "close", t("Delete"), STONE_500, RED_400).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.update_games(|prefs| prefs.remove_custom_game(&remove_name));
                                        this.close_game_detail(cx);
                                    },
                                )),
                            ),
                        )
                    }),
            );
        let dialog = div()
            .id("game-detail")
            .w(px(576.))
            .max_w_full()
            .max_h(gpui::relative(0.85))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .shadow_2xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body);
        Some(
            div()
                .id("game-detail-backdrop")
                .track_focus(&self.game_detail_focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(24.))
                .child(dialog)
                .on_click(cx.listener(|this, _, _, cx| this.close_game_detail(cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_game_detail(cx);
                    }
                }))
                .into_any_element(),
        )
    }

    pub(super) fn add_game_button(&self, cx: &mut Context<Self>) -> AnyElement {
        text_button("games-add-toggle", "add", t("Add game"), ACCENT_400, ACCENT_300)
            .text_size(px(12.))
            .on_click(cx.listener(|this, _, _, cx| {
                this.new_game = match this.new_game {
                    Some(_) => None,
                    None => Some(NewGame::default()),
                };
                cx.notify();
            }))
            .into_any_element()
    }

    fn new_game_field(
        &self,
        field: NewGameField,
        focus: &FocusHandle,
        value: &str,
        placeholder: &'static str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = focus.is_focused(window);
        let focus = focus.clone();
        let text = if value.is_empty() && !focused {
            div().text_color(c(STONE_600)).child(placeholder)
        } else {
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .overflow_hidden()
                .text_color(c(STONE_200))
                .child(div().whitespace_nowrap().child(value.to_owned()))
                .when(focused, |s| s.child(div().w(px(1.)).h(px(13.)).flex_none().bg(c(STONE_300))))
        };
        div()
            .id(match field {
                NewGameField::Exe => "new-game-exe",
                NewGameField::Name => "new-game-name",
            })
            .track_focus(&focus)
            .w_full()
            .h(px(32.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
            .bg(a(BLACK, 0.28))
            .px(px(10.))
            .text_size(px(12.))
            .cursor_text()
            .child(text)
            .on_click(cx.listener(move |_, _, window, cx| {
                window.focus(&focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if field == NewGameField::Name && event.keystroke.key == "enter" {
                    this.add_new_game();
                    cx.notify();
                    return;
                }
                let Some(new_game) = &mut this.new_game else { return };
                let text = match field {
                    NewGameField::Exe => &mut new_game.exe,
                    NewGameField::Name => &mut new_game.name,
                };
                if edit_text(text, event, window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn add_new_game(&mut self) {
        let Some(new_game) = self.new_game.take() else { return };
        let exe = new_game.exe.trim().trim_end_matches(".exe").to_owned();
        if exe.is_empty() {
            self.new_game = Some(new_game);
            return;
        }
        let name = if new_game.name.trim().is_empty() { exe.clone() } else { new_game.name.trim().to_owned() };
        if let Some(png) = &new_game.icon {
            games::save_icon(&name, png);
            self.game_art.remove(&(name.clone(), false));
        }
        self.update_games(|prefs| prefs.add_custom(&exe, &name));
    }

    pub(super) fn add_game_form(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let new_game = self.new_game.as_ref()?;
        let label = |text: &'static str| div().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(c(STONE_400)).child(text);
        let button = |id: &'static str, text: &'static str, primary: bool| {
            div()
                .id(id)
                .flex_none()
                .rounded(px(8.))
                .px(px(12.))
                .h(px(32.))
                .flex()
                .items_center()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .when(primary, |s| s.bg(c(ACCENT_500)).text_color(c(STONE_950)).hover(|s| s.bg(c(ACCENT_400))))
                .when(!primary, |s| s.bg(a(WHITE, 0.08)).text_color(c(STONE_200)).hover(|s| s.bg(a(WHITE, 0.08))))
                .child(text)
        };
        let preview = match &new_game.preview {
            Some(image) => img(image.clone()).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => icon("sports-esports", 16., STONE_600).into_any_element(),
        };
        Some(
            div()
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(label(t("Executable name (without .exe)")))
                                .child(self.new_game_field(NewGameField::Exe, &self.new_game_exe_focus, &new_game.exe, "gta5", window, cx)),
                        )
                        .child(button("new-game-browse", t("Browse .exe…"), false).on_click(cx.listener(|_, _, _, cx| {
                            pick_exe(cx, |this, path| {
                                let Some(new_game) = &mut this.new_game else { return };
                                new_game.exe = games::exe_stem(&path);
                                if new_game.name.trim().is_empty() {
                                    new_game.name = std::path::Path::new(&path)
                                        .file_stem()
                                        .map(|s| s.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                }
                                new_game.icon = games::exe_icon_png(&path);
                                new_game.preview =
                                    new_game.icon.clone().map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                            });
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap(px(8.))
                        .child(
                            div()
                                .size(px(36.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .overflow_hidden()
                                .rounded(px(6.))
                                .bg(a(WHITE, 0.08))
                                .child(preview),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(label(t("Display name")))
                                .child(self.new_game_field(
                                    NewGameField::Name,
                                    &self.new_game_name_focus,
                                    &new_game.name,
                                    "Grand Theft Auto V",
                                    window,
                                    cx,
                                )),
                        )
                        .child(button("new-game-add", t("Add"), true).on_click(cx.listener(|this, _, _, cx| {
                            this.add_new_game();
                            cx.notify();
                        }))),
                )
                .into_any_element(),
        )
    }
}
