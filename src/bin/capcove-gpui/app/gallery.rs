//! Gallery toolbar, breadcrumb and the card grid.

use crate::i18n::{t, tf, upper};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, img, prelude::*, px, AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, ElementId, FontWeight, ObjectFit,
    RenderImage, SharedString, Stateful, Div, Window,
};

use super::menus::MenuItem;
use super::options::{Group, Sort};
use super::glass;
use super::{icon, CapcoveApp, Menu, View, ViewMode};
use crate::format;
use super::drive_sync::Direction;
use crate::library::{Hosted, Kind, VideoItem};
use crate::theme::*;

const GAP: f32 = 20.;
const RAIL_W: f32 = 68.;
const LIST_ROW_H: f32 = 44.;

fn toolbar_button(id: &'static str, name: &'static str, size: f32) -> Stateful<Div> {
    div()
        .id(id)
        .group(id)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(glass::pane_hover()))
        .child(icon(name, size, STONE_400).group_hover(id, |s| s.text_color(c(STONE_100))))
}

fn more_button(name: &str, cx: &mut Context<CapcoveApp>) -> Stateful<Div> {
    let id = SharedString::from(format!("more:{name}"));
    let name = name.to_string();
    div()
        .id(id)
        .hover(|s| s.bg(a(WHITE, 0.1)))
        .child(icon("more-vertical", 15., STONE_400))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.open_card_menu(name.clone(), event.position(), cx);
        }))
}

fn favorite_button(item: &VideoItem, cx: &mut Context<CapcoveApp>) -> Stateful<Div> {
    let name = item.name.clone();
    div()
        .id(SharedString::from(format!("fav:{}", item.name)))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(!item.favorite, |s| s.opacity(0.).group_hover("card", |s| s.opacity(1.)))
        .child(if item.favorite { icon("star-fill", 12., AMBER_400) } else { icon("star", 12., WHITE) })
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_favorite(&name);
            cx.notify();
        }))
}

fn separator() -> Div {
    div().mx(px(6.)).h(px(20.)).w(px(1.)).bg(glass::edge())
}

fn dot() -> Div {
    div().text_color(c(STONE_700)).child("•")
}

enum Row<'a> {
    Header { label: String, count: usize, first: bool },
    Cards(Vec<&'a VideoItem>),
    Item(&'a VideoItem),
    Tiles(std::ops::Range<usize>),
    TileItem(usize),
}

impl CapcoveApp {
    pub(super) fn visible(&self) -> Vec<&VideoItem> {
        let Some(library) = &self.library else { return Vec::new() };
        let needle = self.search.trim().to_lowercase();
        let mut items: Vec<&VideoItem> = library
            .items
            .iter()
            .filter(|item| self.kind_filter.is_none_or(|kind| item.kind == kind))
            .filter(|item| !self.favorites_only || item.favorite)
            .filter(|item| self.tag_filter.as_ref().is_none_or(|tag| item.tags.contains(tag)))
            .filter(|item| needle.is_empty() || item.name.to_lowercase().contains(&needle))
            .filter(|item| self.view != View::Folders || self.in_location(item))
            .collect();
        items.sort_by(|a, b| self.sort.compare(a, b));
        items
    }

    pub(super) fn toolbar(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let count = self.visible().len();
        let kind_filter = self.kind_filter;
        let kinds = div()
            .mr(px(6.))
            .flex()
            .items_center()
            .rounded_full()
            .bg(glass::pane())
            .border_1()
            .border_color(glass::edge())
            .p(px(2.))
            .children(
                [(None, t("All"), "kind-all"), (Some(Kind::Video), t("Videos"), "kind-video"), (Some(Kind::Clip), t("Clips"), "kind-clip")]
                    .into_iter()
                    .map(|(kind, label, id)| {
                        let active = kind_filter == kind;
                        div()
                            .id(id)
                            .rounded_full()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .when(active, |s| s.bg(a(WHITE, 0.14)).text_color(c(STONE_100)))
                            .when(!active, |s| {
                                s.text_color(c(STONE_400)).hover(|s| s.text_color(c(STONE_200)))
                            })
                            .child(t(label))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.kind_filter = kind;
                                cx.notify();
                            }))
                    }),
            );

        let favorites = self.favorites_only;
        let star = div()
            .id("favorites")
            .group("favorites")
            .flex()
            .items_center()
            .rounded_full()
            .px(px(8.))
            .py(px(6.))
            .cursor_pointer()
            .when(favorites, |s| s.bg(a(AMBER_500, 0.18)))
            .when(!favorites, |s| s.hover(|s| s.bg(glass::pane_hover())))
            .child(if favorites {
                icon("star-fill", 14., AMBER_400)
            } else {
                icon("star", 14., STONE_400).group_hover("favorites", |s| s.text_color(c(STONE_200)))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.favorites_only = !this.favorites_only;
                cx.notify();
            }));

        let view_mode = self.view_mode;
        let modes = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded_full()
            .bg(glass::pane())
            .border_1()
            .border_color(glass::edge())
            .p(px(2.))
            .children(ViewMode::ALL.into_iter().enumerate().map(|(ix, mode)| {
                let active = mode == view_mode;
                let group = SharedString::from(format!("mode-{ix}"));
                div()
                    .id(ElementId::NamedInteger("view-mode".into(), ix as u64))
                    .group(group.clone())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .when(active, |s| s.bg(a(WHITE, 0.14)))
                    .child(if active {
                        icon(mode.icon(), 13., STONE_100)
                    } else {
                        icon(mode.icon(), 13., STONE_500).group_hover(group, |s| s.text_color(c(STONE_200)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.view_mode = mode;
                        cx.notify();
                    }))
            }));

        let tags = self.library.as_ref().map(|l| l.tags.as_slice()).unwrap_or_default();
        let tag_filter = self.tag_filter.clone();
        let mut tag_items = vec![MenuItem {
            label: t("All Tags").into(),
            color: None,
            selected: tag_filter.is_none(),
            select: Rc::new(|this: &mut CapcoveApp| this.tag_filter = None),
        }];
        tag_items.extend(tags.iter().map(|tag| {
            let id = tag.id.clone();
            MenuItem {
                label: tag.name.clone().into(),
                color: tag.color,
                selected: tag_filter.as_ref() == Some(&tag.id),
                select: Rc::new(move |this: &mut CapcoveApp| this.tag_filter = Some(id.clone())),
            }
        }));
        let tag_menu = self.dropdown(Menu::Tag, "tag", tag_filter.is_some(), tag_items, cx);
        let sort = self.sort;
        let sort_menu = self.dropdown(
            Menu::Sort,
            "arrow-up-down",
            false,
            Sort::ALL
                .into_iter()
                .map(|option| MenuItem {
                    label: option.label().into(),
                    color: None,
                    selected: option == sort,
                    select: Rc::new(move |this: &mut CapcoveApp| this.sort = option),
                })
                .collect(),
            cx,
        );
        let group = self.group;
        let group_menu = self.dropdown(
            Menu::Group,
            "layout-grid",
            false,
            Group::ALL
                .into_iter()
                .map(|option| MenuItem {
                    label: option.label().into(),
                    color: None,
                    selected: option == group,
                    select: Rc::new(move |this: &mut CapcoveApp| this.group = option),
                })
                .collect(),
            cx,
        );
        let search = self.search_box(window, cx);

        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(16.))
            .pt(px(2.))
            .pb(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(toolbar_button("import", "film-plus", 16.))
                    .child(toolbar_button("new-edit", "crop", 15.))
                    .child(separator())
                    .child(kinds)
                    .child(star)
                    .child(tag_menu)
                    .child(
                        toolbar_button("tag-manage", "pencil", 13.)
                            .on_click(cx.listener(|this, _, window, cx| this.open_tag_manage(window, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(STONE_300))
                            .child(if count == 1 { tf("{} clip", &[&count]) } else { tf("{} clips", &[&count]) }),
                    )
                    .child(modes)
                    .child(sort_menu)
                    .child(group_menu)
                    .child(search),
            )
            .into_any_element()
    }

    pub(super) fn grid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let scroll = div()
            .id("gallery-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(GAP));
        if self.library.is_none() {
            return scroll
                .child(div().text_size(px(12.)).text_color(c(STONE_500)).child(t("Loading…")))
                .into_any_element();
        }
        let items = self.visible();
        let tiles = if self.view == View::Folders { self.tiles() } else { Vec::new() };
        let mode = self.view_mode;
        let width = f32::from(window.viewport_size().width) - RAIL_W - GAP * 2.;
        let cols = match mode {
            ViewMode::Medium => 4,
            ViewMode::Small => 5,
            ViewMode::List => 1,
            _ => {
                let min = match mode {
                    ViewMode::Xxl => 500.,
                    ViewMode::Large => 240.,
                    _ => 340.,
                };
                (((width + GAP) / (min + GAP)).floor() as usize).max(1)
            }
        };
        let card_w = ((width - (cols as f32 - 1.) * GAP) / cols as f32).max(80.);
        let live = self.live_card(if mode == ViewMode::List { card_w.min(360.) } else { card_w }, cx);
        if items.is_empty() && tiles.is_empty() && live.is_none() {
            return scroll
                .child(
                    div()
                        .pt(px(80.))
                        .flex()
                        .justify_center()
                        .text_size(px(13.))
                        .text_color(c(STONE_500))
                        .child(t("No recordings yet.")),
                )
                .into_any_element();
        }

        let tags = self.library.as_ref().map(|l| l.tags.as_slice()).unwrap_or_default();
        let mut groups: Vec<(String, Vec<&VideoItem>)> = Vec::new();
        for item in &items {
            for key in self.group.keys(item, tags) {
                match groups.iter_mut().find(|(label, _)| *label == key) {
                    Some((_, members)) => members.push(item),
                    None => groups.push((key, vec![item])),
                }
            }
        }
        let mut rows: Vec<Row> = Vec::new();
        if !tiles.is_empty() {
            if mode == ViewMode::List {
                rows.extend((0..tiles.len()).map(Row::TileItem));
            } else {
                rows.push(Row::Header {
                    label: upper(t("Folders")),
                    count: tiles.len(),
                    first: true,
                });
                rows.extend(
                    (0..tiles.len())
                        .step_by(cols)
                        .map(|start| Row::Tiles(start..(start + cols).min(tiles.len()))),
                );
            }
        }
        let headed = rows.iter().any(|row| matches!(row, Row::Header { .. }));
        for (ix, (label, members)) in groups.into_iter().enumerate() {
            if self.group != Group::None {
                rows.push(Row::Header {
                    label,
                    count: members.len(),
                    first: ix == 0 && !headed,
                });
            }
            if mode == ViewMode::List {
                rows.extend(members.into_iter().map(Row::Item));
            } else {
                rows.extend(members.chunks(cols).map(|chunk| Row::Cards(chunk.to_vec())));
            }
        }

        let has_selection = !self.selected.is_empty();
        let mut children: Vec<AnyElement> = Vec::with_capacity(rows.len() + 2);
        if let Some(live) = live {
            children.push(div().flex().pb(px(GAP)).child(live).into_any_element());
        }
        if mode == ViewMode::List {
            children.push(list_header());
        }
        for row in rows {
            children.push(match row {
                Row::Header { label, count, first } => div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(2.))
                    .pb(px(8.))
                    .when(!first, |s| s.pt(px(20.)))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(STONE_400))
                            .child(label),
                    )
                    .child(div().flex_1().h(px(1.)).bg(a(WHITE, 0.07)))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(c(STONE_600))
                            .child(if mode == ViewMode::List {
                                count.to_string()
                            } else if count == 1 {
                                tf("{} item", &[&count])
                            } else {
                                tf("{} items", &[&count])
                            }),
                    )
                    .into_any_element(),
                Row::Cards(cards) => div()
                    .flex()
                    .gap(px(GAP))
                    .pb(px(GAP))
                    .children(cards.into_iter().map(|item| {
                        let probed = self.probed.get(&item.name);
                        self.card(item, probed, card_w, has_selection, cx)
                    }))
                    .into_any_element(),
                Row::Item(item) => {
                    let probed = self.probed.get(&item.name);
                    self.list_row(item, probed, has_selection, cx)
                }
                Row::Tiles(range) => div()
                    .flex()
                    .gap(px(GAP))
                    .pb(px(GAP))
                    .children(range.map(|ix| {
                        self.tile_card(ix, &tiles[ix], card_w, (card_w * 9. / 16.).round(), cx)
                    }))
                    .into_any_element(),
                Row::TileItem(ix) => self.tile_row(ix, &tiles[ix], cx),
            });
        }
        if mode == ViewMode::List {
            return scroll
                .child(
                    div()
                        .rounded(px(16.))
                        .bg(glass::pane())
                        .border_1()
                        .border_color(glass::edge())
                        .p(px(6.))
                        .children(children),
                )
                .into_any_element();
        }
        scroll.children(children).into_any_element()
    }

    fn card(
        &self,
        item: &VideoItem,
        probed: Option<&super::Probed>,
        card_w: f32,
        has_selection: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact = self.view_mode.compact();
        let selected = self.selected.contains(&item.name);
        let thumb_h = (card_w * 9. / 16.).round();
        let duration = item.duration_secs.or(probed.and_then(|p| p.duration_secs));
        let resolution = item.resolution.or(probed.and_then(|p| p.resolution));
        let probed_image = probed.and_then(|p| p.image.clone());
        let name = item.name.clone();
        let drive_only = item.hosted == Some(Hosted::Drive);
        let transfer = self.transfers.get(&item.name).map(|t| (t.direction, t.fraction()));

        let hover_name = item.name.clone();
        let preview = self.preview_frame(&item.name);
        let thumb = div()
            .id(SharedString::from(format!("thumb-{}", item.name)))
            .relative()
            .w_full()
            .h(px(thumb_h))
            .bg(a(BLACK, 0.3))
            .rounded_t(px(12.))
            .overflow_hidden()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.hover_card(&hover_name, *hovered, cx)))
            .child(thumbnail(item, probed_image, Corners::Top(12.)))
            .children(preview.map(|frame| {
                img(frame).absolute().inset_0().size_full().object_fit(ObjectFit::Cover).rounded_t(px(12.))
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(drive_only, |s| s.bg(a(BLACK, 0.35)))
                    .when(!drive_only, |s| s.group_hover("card", |s| s.bg(a(BLACK, 0.25))))
                    .child(
                        div()
                            .size(px(44.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(a(WHITE, 0.9))
                            .when(!drive_only, |s| s.opacity(0.).group_hover("card", |s| s.opacity(1.)))
                            .child(if drive_only {
                                icon("cloud", 18., STONE_900).into_any_element()
                            } else {
                                div().ml(px(2.)).child(icon("play", 18., STONE_900)).into_any_element()
                            }),
                    ),
            )
            .when_some(transfer, |s, (direction, fraction)| {
                let tint = if direction == Direction::Upload { ACCENT_400 } else { SKY_400 };
                s.child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .bottom(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .rounded(px(4.))
                        .bg(a(BLACK, 0.75))
                        .px(px(6.))
                        .py(px(4.))
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(tint))
                        .child(icon(if direction == Direction::Upload { "cloud-upload" } else { "download" }, 11., tint))
                        .when_some(fraction, |s, f| s.child(format!("{}%", (f * 100.).round() as u32))),
                )
                .child(
                    div().absolute().left_0().right_0().bottom_0().h(px(4.)).bg(a(BLACK, 0.4)).child(
                        div()
                            .h_full()
                            .bg(c(tint))
                            .map(|s| match fraction {
                                Some(f) => s.w(gpui::relative(f)),
                                None => s.w_full().opacity(0.5),
                            }),
                    ),
                )
            })
            .when(transfer.is_none() && item.hosted.is_none() && item.drive_id.is_some(), |s| {
                s.child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .bottom(px(8.))
                        .rounded(px(4.))
                        .bg(a(BLACK, 0.75))
                        .p(px(4.))
                        .child(icon("cloud", 11., EMERALD_400)),
                )
            })
            .when_some(duration, |s, secs| {
                s.child(
                    div()
                        .absolute()
                        .bottom(px(8.))
                        .right(px(8.))
                        .rounded(px(4.))
                        .bg(a(BLACK, 0.75))
                        .px(px(6.))
                        .py(px(2.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(WHITE))
                        .child(format::duration(secs)),
                )
            })
            .when(item.kind == Kind::Clip, |s| {
                s.child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .top(px(8.))
                        .rounded(px(4.))
                        .bg(a(ACCENT_500, 0.9))
                        .px(px(6.))
                        .py(px(2.))
                        .text_size(px(9.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(c(STONE_950))
                        .child(upper(t("Clip"))),
                )
            })
            .when(item.hosted == Some(Hosted::Live), |s| {
                s.child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .top(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .rounded(px(4.))
                        .bg(a(RED_600, 0.9))
                        .px(px(6.))
                        .py(px(2.))
                        .text_size(px(9.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(c(WHITE))
                        .child(icon("youtube", 9., WHITE))
                        .child(upper(t("YouTube Live"))),
                )
            })
            .child({
                let name = name.clone();
                div()
                    .id(SharedString::from(format!("check:{}", item.name)))
                    .absolute()
                    .left(px(8.))
                    .top(px(8.))
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .when(selected, |s| s.border_color(c(ACCENT_400)).bg(c(ACCENT_400)))
                    .when(!selected, |s| {
                        s.border_color(c(STONE_500))
                            .bg(a(STONE_950, 0.6))
                            .opacity(0.)
                            .group_hover("card", |s| s.opacity(1.))
                    })
                    .when(selected, |s| s.child(icon("check", 11., STONE_950)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !this.selected.remove(&name) {
                            this.selected.insert(name.clone());
                        }
                        cx.notify();
                    }))
            })
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .top(px(8.))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.))
                    .child(
                        favorite_button(item, cx)
                            .size(px(20.))
                            .rounded(px(4.))
                            .bg(a(BLACK, 0.6)),
                    )
                    .when(item.youtube_id.is_some() && item.hosted != Some(Hosted::Live), |s| {
                        s.child(
                            div()
                                .rounded(px(4.))
                                .bg(a(BLACK, 0.75))
                                .px(px(6.))
                                .py(px(2.))
                                .child(icon("youtube", 10., RED_500)),
                        )
                    }),
            );

        let meta = (!compact).then(|| {
            let mut parts: Vec<AnyElement> = Vec::new();
            let push = |el: AnyElement, parts: &mut Vec<AnyElement>| {
                parts.push(el);
                parts.push(dot().into_any_element());
            };
            if item.app_icon.is_none() {
                if let Some(app) = &item.app {
                    push(div().max_w(px(90.)).truncate().child(app.clone()).into_any_element(), &mut parts);
                }
            }
            if let Some(folder) = &item.folder {
                push(
                    div()
                        .max_w(px(90.))
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(icon("folder", 10., STONE_500))
                        .child(div().truncate().child(folder.clone()))
                        .into_any_element(),
                    &mut parts,
                );
            }
            if item.on_youtube_only() {
                push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(icon("youtube", 11., RED_500))
                        .child("YouTube")
                        .into_any_element(),
                    &mut parts,
                );
            } else {
                if drive_only {
                    push(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(icon("cloud", 11., EMERALD_400))
                            .child(t("Synced"))
                            .into_any_element(),
                        &mut parts,
                    );
                }
                push(div().child(format::bytes_card(item.size)).into_any_element(), &mut parts);
            }
            if let Some((w, h)) = resolution {
                push(div().child(format!("{w}×{h}")).into_any_element(), &mut parts);
            }
            match item.modified_ms {
                Some(ms) => parts.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(icon("zap", 10., ACCENT_400))
                        .child(format::when(ms))
                        .into_any_element(),
                ),
                None => {
                    parts.pop();
                }
            }
            div()
                .mt(px(4.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(6.))
                .gap_y(px(2.))
                .text_size(px(11.))
                .text_color(c(STONE_500))
                .whitespace_nowrap()
                .children(parts)
        });

        let info = div()
            .h(px(if compact { 44. } else { 76. }))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(8.))
            .overflow_hidden()
            .when(compact, |s| s.px(px(10.)).py(px(6.)))
            .when(!compact, |s| s.px(px(12.)).pt(px(10.)).pb(px(8.)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .when_some(item.app_icon.clone().filter(|_| !compact), |s, icon_path| {
                        s.child(
                            img(icon_path)
                                .mt(px(2.))
                                .size(px(36.))
                                .flex_none()
                                .rounded(px(8.))
                                .object_fit(ObjectFit::Cover),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(if compact { 11. } else { 14. }))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(STONE_100))
                                    .child(item.file_name().to_string()),
                            )
                            .children(meta),
                    ),
            )
            .when(!compact, |s| {
                s.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .opacity(0.)
                        .group_hover("card", |s| s.opacity(1.))
                        .child({
                            let url = item
                                .youtube_id
                                .as_ref()
                                .map(|id| format!("https://youtube.com/watch?v={id}"));
                            div()
                                .id(SharedString::from(format!("yt:{}", item.name)))
                                .p(px(6.))
                                .rounded(px(4.))
                                .hover(|s| s.bg(a(STONE_700, 0.6)))
                                .child(icon("youtube", 14., if url.is_some() { RED_500 } else { STONE_500 }))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(url) = &url {
                                        cx.open_url(url);
                                    }
                                })
                        })
                        .child(more_button(&item.name, cx).p(px(6.)).rounded(px(4.))),
                )
            });

        div()
            .id(SharedString::from(item.name.clone()))
            .group("card")
            .relative()
            .w(px(card_w))
            .flex_none()
            .rounded(px(12.))
            .bg(glass::card())
            .shadow_md()
            .cursor_pointer()
            .hover(|s| s.bg(glass::card_hover()))
            .when(selected, |s| s.bg(glass::lit()))
            .when(self.deleting.contains(&item.name), |s| s.opacity(0.4))
            .child(thumb)
            .child(info)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(12.))
                    .map(|s| if selected { s.border_2().border_color(c(ACCENT_400)) } else { s.border_1().border_color(glass::edge()) })
                    .when(!selected, |s| s.group_hover("card", |s| s.border_color(a(WHITE, 0.2)))),
            )
            .on_mouse_down(MouseButton::Right, {
                let name = name.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_card_menu(name.clone(), event.position, cx);
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if has_selection {
                    this.selected.clear();
                    this.selected.insert(name.clone());
                    cx.notify();
                } else {
                    this.open_player(&name, window, cx);
                }
            }))
            .into_any_element()
    }

    fn list_row(
        &self,
        item: &VideoItem,
        probed: Option<&super::Probed>,
        has_selection: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected.contains(&item.name);
        let name = item.name.clone();
        div()
            .id(SharedString::from(item.name.clone()))
            .group("card")
            .h(px(LIST_ROW_H))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(glass::pane_hover()))
            .when(selected, |s| s.bg(glass::lit()))
            .when(self.deleting.contains(&item.name), |s| s.opacity(0.4))
            .child(div().w(px(28.)).flex_none())
            .child(
                div()
                    .relative()
                    .w(px(64.))
                    .h(px(36.))
                    .flex_none()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(a(BLACK, 0.3))
                    .child(thumbnail(item, probed.and_then(|p| p.image.clone()), Corners::All(4.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_100))
                    .child(item.file_name().to_string()),
            )
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(c(STONE_400))
                    .when_some(item.app_icon.clone(), |s, path| {
                        s.child(img(path).size(px(16.)).rounded(px(4.)))
                    })
                    .child(div().truncate().child(item.app.clone().unwrap_or_default())),
            )
            .child(
                div()
                    .w(px(110.))
                    .flex_none()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(c(STONE_400))
                    .child(item.modified_ms.map(format::when).unwrap_or_default()),
            )
            .child(
                div()
                    .w(px(76.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .text_size(px(12.))
                    .text_color(c(STONE_400))
                    .when(!item.on_youtube_only(), |s| s.child(format::bytes_card(item.size))),
            )
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .gap(px(6.))
                    .child(favorite_button(item, cx).size(px(14.)))
                    .when(item.hosted.is_none(), |s| s.child(icon("hard-drive", 13., STONE_500)))
                    .when(item.drive_id.is_some(), |s| s.child(icon("cloud", 13., EMERALD_400)))
                    .when(item.youtube_id.is_some(), |s| s.child(icon("youtube", 13., RED_500))),
            )
            .child(
                div()
                    .w(px(32.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .opacity(0.)
                    .group_hover("card", |s| s.opacity(1.))
                    .child(more_button(&item.name, cx)),
            )
            .on_mouse_down(MouseButton::Right, {
                let name = name.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_card_menu(name.clone(), event.position, cx);
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if has_selection {
                    this.selected.clear();
                    this.selected.insert(name.clone());
                    cx.notify();
                } else {
                    this.open_player(&name, window, cx);
                }
            }))
            .into_any_element()
    }
}

enum Corners {
    Top(f32),
    All(f32),
}

/// Images are not clipped by a parent's rounded corners, so they carry their own radius.
fn thumbnail(item: &VideoItem, probed: Option<Arc<RenderImage>>, corners: Corners) -> AnyElement {
    let image = match (&item.thumb, probed) {
        (Some(path), _) => img(path.clone()),
        (None, Some(image)) => img(image),
        (None, None) => {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(match item.hosted {
                    Some(Hosted::Drive) => icon("cloud", 32., STONE_700),
                    Some(_) => icon("youtube", 32., RED_500).opacity(0.7),
                    None => icon("monitor", 32., STONE_700),
                })
                .into_any_element()
        }
    };
    let image = image
        .size_full()
        .object_fit(ObjectFit::Cover)
        .when(item.hosted == Some(Hosted::Drive), |s| s.opacity(0.6));
    match corners {
        Corners::Top(radius) => image.rounded_t(px(radius)),
        Corners::All(radius) => image.rounded(px(radius)),
    }
    .into_any_element()
}

fn list_header() -> AnyElement {
    let cell = |label: &'static str, w: Option<f32>| {
        let base = div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_500));
        match w {
            Some(w) => base.w(px(w)).flex_none(),
            None => base.flex_1().min_w(px(0.)),
        }
        .child(t(label))
    };
    div()
        .h(px(32.))
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(12.))
        .mb(px(8.))
        .border_b_1()
        .border_color(glass::edge())
        .child(div().w(px(28.)).flex_none())
        .child(div().w(px(64.)).flex_none())
        .child(cell(t("Title"), None))
        .child(cell(t("App"), Some(150.)))
        .child(cell(t("Date"), Some(110.)))
        .child(cell(t("Size"), Some(76.)))
        .child(cell(t("Source"), Some(64.)))
        .child(div().w(px(32.)).flex_none())
        .into_any_element()
}
