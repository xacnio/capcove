//! Settings → Games page.

use crate::i18n::{t, tf, upper};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    div, img, prelude::*, px, uniform_list, AnyElement, Context, Div, FontWeight, Image, ImageFormat, KeyDownEvent,
    ObjectFit, SharedString, Window,
};

use super::menus::edit_text;
use super::settings::{card_with, switch};
use super::{icon, CapcoveApp};
use crate::games::{self, Game};
use crate::theme::*;

const ROW_H: f32 = 58.;
const GRID_ROW_H: f32 = 200.;
const GRID_COLUMNS: usize = 4;
const STORES: [(&str, &str); 3] = [("steam", "Steam"), ("epic", "Epic Games"), ("xbox", "Xbox / Game Pass")];

pub(super) struct GamesState {
    pub(super) rows: Rc<Vec<Game>>,
    pub(super) prefs: games::Prefs,
    catalog: games::Catalog,
}

fn section_label(text: &'static str) -> Div {
    div()
        .mb(px(6.))
        .px(px(4.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(STONE_500))
        .child(text.to_uppercase())
}

fn placeholder(size: f32, glyph: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(a(WHITE, 0.08))
        .child(icon("sports-esports", glyph, STONE_600))
}

/// Green "Playing now" line.
pub(super) fn playing_now(size: f32) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(EMERALD_400))
        .child(div().size(px(6.)).flex_none().rounded_full().bg(c(EMERALD_400)))
        .child(t("Playing now"))
}

fn matches(game: &Game, needle: &str) -> bool {
    needle.is_empty()
        || game.name.to_lowercase().contains(needle)
        || game.exes.iter().any(|(exe, _)| exe.contains(needle))
        || game.skus.iter().any(|(_, id, _)| id.to_lowercase().contains(needle))
}

impl CapcoveApp {
    pub(super) fn load_games(&mut self, cx: &mut Context<Self>) {
        if self.games.is_some() {
            return;
        }
        self.games_task = cx.spawn(async move |this, cx| {
            let (rows, prefs, catalog) = cx
                .background_spawn(async {
                    let catalog = games::Catalog::load();
                    let prefs = games::Prefs::load();
                    (prefs.rows(&catalog), prefs, catalog)
                })
                .await;
            this.update(cx, |this, cx| {
                this.games = Some(GamesState { rows: Rc::new(rows), prefs, catalog });
                cx.notify();
            })
            .ok();
        });
    }

    fn sync_games(&mut self, cx: &mut Context<Self>) {
        if self.games_sync.is_some() {
            return;
        }
        self.games_sync = Some((0, 0));
        // (icons done, icons total, finished)
        let progress = Arc::new(Mutex::new((0, 0, false)));
        self.games_sync_task = cx.spawn(async move |this, cx| {
            let shared = progress.clone();
            let job = cx.background_spawn(async move {
                let result = games::sync(|done, total| *shared.lock().unwrap() = (done, total, false));
                shared.lock().unwrap().2 = true;
                result
            });
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let (done, total, finished) = *progress.lock().unwrap();
                if finished {
                    break;
                }
                let current = (done, total);
                if this.update(cx, |this, cx| {
                    this.games_sync = Some(current);
                    cx.notify();
                })
                .is_err()
                {
                    return;
                }
            }
            let result = job.await;
            this.update(cx, |this, cx| {
                this.games_sync = None;
                match result {
                    Ok(_) => {
                        this.games = None;
                        this.game_art.clear();
                        this.load_games(cx);
                    }
                    Err(err) => this.settings_error = Some(SharedString::from(format!("Sync failed: {err}"))),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn games_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = match self.games_sync {
            None => t("Sync").to_owned(),
            Some((_, 0)) => t("Syncing…").to_owned(),
            Some((done, total)) => format!("{done}/{total}"),
        };
        let busy = self.games_sync.is_some();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.add_game_button(cx))
            .child(
                div()
                    .id("games-sync")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(4.))
                    .bg(a(WHITE, 0.08))
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .text_color(c(STONE_300))
                    .when(busy, |s| s.opacity(0.6))
                    .when(!busy, |s| s.cursor_pointer().hover(|s| s.bg(a(WHITE, 0.14))))
                    .child(icon("sync", 13., STONE_300))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_games(cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Applies a preference change and rebuilds the rows from it.
    pub(super) fn update_games(&mut self, change: impl FnOnce(&mut games::Prefs) -> std::io::Result<()>) {
        let Some(state) = &mut self.games else { return };
        let result = change(&mut state.prefs);
        state.rows = Rc::new(state.prefs.rows(&state.catalog));
        self.settings_error = result.err().map(|err| SharedString::from(format!("Settings could not be saved: {err}")));
    }

    /// Cached square icon or box-art cover for a game, decoded lazily as rows scroll in.
    pub(super) fn game_art(&mut self, name: &str, cover: bool) -> Option<Arc<Image>> {
        self.game_art
            .entry((name.to_owned(), cover))
            .or_insert_with(|| {
                games::art(name, cover).map(|(bytes, webp)| {
                    Arc::new(Image::from_bytes(if webp { ImageFormat::Webp } else { ImageFormat::Png }, bytes))
                })
            })
            .clone()
    }

    pub(super) fn toggle_game(&mut self, name: &str) {
        let Some(state) = &mut self.games else { return };
        let rows = Rc::make_mut(&mut state.rows);
        let Some(game) = rows.iter_mut().find(|g| g.name == name) else { return };
        let enabled = !game.enabled;
        game.enabled = enabled;
        game.exes.iter_mut().for_each(|e| e.1 = enabled);
        game.skus.iter_mut().for_each(|s| s.2 = enabled);
        let exes: Vec<String> = game.exes.iter().map(|e| e.0.clone()).collect();
        let skus: Vec<(String, String)> = game.skus.iter().map(|s| (s.0.clone(), s.1.clone())).collect();
        let mut result = Ok(());
        if !exes.is_empty() {
            result = state.prefs.set_exes_enabled(&exes, enabled);
        }
        if !skus.is_empty() && result.is_ok() {
            result = state.prefs.set_skus_enabled(&skus, enabled);
        }
        self.settings_error = result.err().map(|err| SharedString::from(format!("Settings could not be saved: {err}")));
    }

    pub(super) fn game_switch(&self, id: SharedString, game: &Game, cx: &mut Context<Self>) -> impl IntoElement {
        let name = game.name.clone();
        switch(id, game.enabled).on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_game(&name);
            cx.notify();
        }))
    }

    fn game_row(&mut self, game: &Game, list: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let art = match self.game_art(&game.name, true) {
            Some(cover) => img(cover)
                .w(px(36.))
                .h(px(48.))
                .flex_none()
                .rounded(px(6.))
                .object_fit(ObjectFit::Cover)
                .grayscale(!game.enabled)
                .opacity(if game.enabled { 1. } else { 0.4 })
                .into_any_element(),
            None => match self.game_art(&game.name, false) {
                Some(image) => img(image).size(px(36.)).flex_none().rounded(px(8.)).object_fit(ObjectFit::Cover).into_any_element(),
                None => placeholder(36., 18.).into_any_element(),
            },
        };
        let subtitle = game.last_played.map(|secs| tf("played {}", &[&crate::format::relative(secs * 1000)]));
        let playing = self.is_playing(&game.name);
        div()
            .id(SharedString::from(format!("{list}-{}", game.name)))
            .w_full()
            .h(px(ROW_H))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(a(WHITE, 0.07))
            .px(px(12.))
            .cursor_pointer()
            .hover(|s| s.bg(a(WHITE, 0.06)))
            .on_click(self.open_game_listener(&game.name, cx))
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
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(if game.enabled { STONE_100 } else { STONE_500 }))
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
                    .map(|s| match subtitle {
                        _ if playing => s.child(playing_now(11.)),
                        Some(text) => s.child(div().text_size(px(11.)).text_color(a(ACCENT_400, 0.7)).child(text)),
                        None => s,
                    }),
            )
            .child(self.game_switch(SharedString::from(format!("{list}-toggle-{}", game.name)), game, cx))
            .child(icon("chevron-right", 16., STONE_600))
            .into_any_element()
    }

    fn game_tile(&mut self, game: &Game, cx: &mut Context<Self>) -> AnyElement {
        let poster = match self.game_art(&game.name, true) {
            Some(cover) => img(cover).size_full().rounded(px(8.)).object_fit(ObjectFit::Cover).grayscale(!game.enabled).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(match self.game_art(&game.name, false) {
                    Some(image) => img(image).size(px(48.)).rounded(px(12.)).object_fit(ObjectFit::Cover).into_any_element(),
                    None => icon("sports-esports", 28., STONE_700).into_any_element(),
                })
                .into_any_element(),
        };
        div()
            .id(SharedString::from(format!("tile-{}", game.name)))
            .flex_1()
            .flex_basis(px(0.))
            .min_w(px(0.))
            .cursor_pointer()
            .on_click(self.open_game_listener(&game.name, cx))
            .child(
                div()
                    .relative()
                    .h(px(150.))
                    .w_full()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(super::glass::edge())
                    .bg(super::glass::card())
                    .overflow_hidden()
                    .when(!game.enabled, |s| s.opacity(0.5))
                    .child(div().absolute().inset_0().child(poster))
                    .when(self.is_playing(&game.name), |s| {
                        s.child(
                            div()
                                .absolute()
                                .left(px(6.))
                                .bottom(px(6.))
                                .rounded(px(4.))
                                .bg(a(BLACK, 0.75))
                                .px(px(6.))
                                .py(px(3.))
                                .child(playing_now(9.)),
                        )
                    })
                    .when(game.custom, |s| {
                        s.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .right(px(6.))
                                .rounded(px(4.))
                                .bg(a(ACCENT_500, 0.8))
                                .px(px(6.))
                                .py(px(2.))
                                .text_size(px(9.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c(STONE_950))
                                .child(t("custom")),
                        )
                    }),
            )
            .child(
                div()
                    .mt(px(6.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(if game.enabled { STONE_200 } else { STONE_500 }))
                            .child(game.name.clone()),
                    )
                    .child(self.game_switch(SharedString::from(format!("tile-toggle-{}", game.name)), game, cx)),
            )
            .into_any_element()
    }

    fn games_search_box(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.games_search_focus.is_focused(window);
        let text = if self.games_search.is_empty() && !focused {
            div().text_color(c(STONE_600)).child(t("Search games…"))
        } else {
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .overflow_hidden()
                .text_color(c(STONE_200))
                .child(div().whitespace_nowrap().child(self.games_search.clone()))
                .when(focused, |s| s.child(div().w(px(1.)).h(px(13.)).flex_none().bg(c(STONE_300))))
        };
        div()
            .id("games-search")
            .track_focus(&self.games_search_focus)
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h(px(30.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.1) })
            .bg(a(BLACK, 0.28))
            .pl(px(32.))
            .pr(px(10.))
            .text_size(px(12.))
            .cursor_text()
            .child(div().absolute().left(px(10.)).top_0().bottom_0().flex().items_center().child(icon("search", 14., STONE_600)))
            .child(text)
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.games_search_focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if edit_text(&mut this.games_search, event, window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn view_toggle(&self, cx: &mut Context<Self>) -> Div {
        div().flex().flex_none().items_center().rounded(px(8.)).bg(a(BLACK, 0.28)).p(px(2.)).children(
            [(false, "rows"), (true, "layout-grid")].map(|(grid, icon_name)| {
                let active = self.games_grid == grid;
                div()
                    .id(icon_name)
                    .rounded(px(6.))
                    .p(px(6.))
                    .cursor_pointer()
                    .when(active, |s| s.bg(a(WHITE, 0.14)))
                    .child(icon(icon_name, 14., if active { STONE_100 } else { STONE_600 }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.games_grid = grid;
                        cx.notify();
                    }))
            }),
        )
    }

    fn all_games_list(&self, rows: Rc<Vec<Game>>, matching: Rc<Vec<usize>>, cx: &mut Context<Self>) -> AnyElement {
        let frame = || div().h(px(420.)).overflow_hidden().rounded(px(8.)).border_1().border_color(a(WHITE, 0.07)).bg(a(BLACK, 0.2));
        if self.games_grid {
            let count = matching.len().div_ceil(GRID_COLUMNS);
            let list = uniform_list(
                "games-grid",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|chunk| {
                            let start = chunk * GRID_COLUMNS;
                            let mut tiles: Vec<AnyElement> = matching[start..(start + GRID_COLUMNS).min(matching.len())]
                                .iter()
                                .map(|&ix| this.game_tile(&rows[ix], cx))
                                .collect();
                            while tiles.len() < GRID_COLUMNS {
                                tiles.push(div().flex_1().flex_basis(px(0.)).into_any_element());
                            }
                            div().w_full().h(px(GRID_ROW_H)).flex().gap(px(10.)).px(px(10.)).py(px(5.)).children(tiles)
                        })
                        .collect()
                }),
            )
            .size_full();
            return frame().child(list).into_any_element();
        }
        let list = uniform_list(
            "games-list",
            matching.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.game_row(&rows[matching[ix]], "all", cx)).collect()
            }),
        )
        .size_full();
        frame().child(list).into_any_element()
    }

    fn store_detection(&self, cx: &mut Context<Self>) -> Option<Div> {
        let prefs = &self.games.as_ref()?.prefs;
        Some(
            div()
                .mt(px(16.))
                .border_t_1()
                .border_color(a(WHITE, 0.07))
                .pt(px(12.))
                .child(
                    div()
                        .mb(px(4.))
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(STONE_500))
                        .child(upper(t("Store detection"))),
                )
                .child(div().mb(px(8.)).text_size(px(11.)).text_color(c(STONE_500)).child(
                    t("Detect games by their store install (Steam/Epic/Xbox) when the executable name isn't in the catalog."),
                ))
                .children(STORES.map(|(key, label)| {
                    let on = prefs.store_detection(key);
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .py(px(6.))
                        .child(div().text_size(px(14.)).text_color(c(if on { STONE_200 } else { STONE_500 })).child(t(label)))
                        .child(switch(SharedString::from(format!("store-{key}")), on).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(state) = &mut this.games {
                                this.settings_error = state
                                    .prefs
                                    .set_store_detection(key, !on)
                                    .err()
                                    .map(|err| SharedString::from(format!("Settings could not be saved: {err}")));
                            }
                            cx.notify();
                        })))
                })),
        )
    }

    pub(super) fn games_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.load_games(cx);
        let Some(rows) = self.games.as_ref().map(|s| s.rows.clone()) else {
            let loading = div()
                .h(px(420.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(c(STONE_600))
                .child(t("Loading games…"))
                .into_any_element();
            return vec![card_with(Some(t("Games")), None, vec![loading]).into_any_element()];
        };

        let mut mine: Vec<usize> = (0..rows.len()).filter(|&ix| rows[ix].custom || rows[ix].last_played.is_some()).collect();
        mine.sort_by_key(|&ix| (!self.is_playing(&rows[ix].name), std::cmp::Reverse(rows[ix].last_played.unwrap_or(0))));
        let my_rows: Vec<AnyElement> = mine.iter().map(|&ix| self.game_row(&rows[ix], "mine", cx)).collect();

        let needle = self.games_search.trim().to_lowercase();
        let mut matching: Vec<usize> = (0..rows.len()).filter(|&ix| matches(&rows[ix], &needle)).collect();
        // The game being played comes first.
        if let Some(at) = matching.iter().position(|&ix| self.is_playing(&rows[ix].name)) {
            let ix = matching.remove(at);
            matching.insert(0, ix);
        }
        let matching = Rc::new(matching);
        let count = matching.len();
        let list = if count == 0 {
            div()
                .py(px(32.))
                .flex()
                .justify_center()
                .text_size(px(12.))
                .text_color(c(STONE_600))
                .child(if rows.is_empty() { t("The game catalog hasn't been downloaded yet — hit Sync.") } else { t("No matches.") })
                .into_any_element()
        } else {
            self.all_games_list(rows.clone(), matching, cx)
        };

        let my_games = (!my_rows.is_empty()).then(|| {
            div()
                .border_b_1()
                .border_color(a(WHITE, 0.07))
                .pt(px(4.))
                .pb(px(12.))
                .child(section_label(t("My Games")))
                .child(
                    div()
                        .id("my-games")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(a(WHITE, 0.07))
                        .bg(a(BLACK, 0.2))
                        .children(my_rows),
                )
                .into_any_element()
        });
        let all_games = div()
            .py(px(12.))
            .child(section_label(t("All Games")))
            .child(
                div()
                    .mb(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.games_search_box(window, cx))
                    .child(self.view_toggle(cx)),
            )
            .child(list)
            .child(div().mt(px(8.)).text_size(px(11.)).text_color(c(STONE_600)).child(format!("{count} games")))
            .children(self.store_detection(cx))
            .into_any_element();

        let form = self.add_game_form(window, cx);
        let rows = form.into_iter().chain(my_games).chain([all_games]).collect();
        vec![card_with(Some(t("Games")), Some(self.games_actions(cx)), rows).into_any_element()]
    }
}
