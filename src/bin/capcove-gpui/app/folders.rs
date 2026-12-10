//! Folder explorer: game and folder tiles, navigation history and breadcrumb.

use crate::i18n::{t, tf};
use std::path::PathBuf;

use gpui::{
    div, img, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, Context, ElementId,
    FontWeight, MouseButton, MouseDownEvent, ObjectFit, SharedString,
};

use super::glass;
use super::{icon, CapcoveApp, Probed, View};
use crate::library::VideoItem;
use crate::theme::*;

const COVER_COUNT: usize = 4;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Location {
    pub game: Option<String>,
    pub folder: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TileKind {
    Game,
    Folder,
}

pub(super) struct Tile<'a> {
    kind: TileKind,
    target: Location,
    name: String,
    count: usize,
    covers: Vec<&'a VideoItem>,
    icon: Option<PathBuf>,
}

#[derive(Clone, Copy)]
struct Corners {
    tl: bool,
    tr: bool,
    bl: bool,
    br: bool,
}

impl CapcoveApp {
    pub(super) fn location(&self) -> &Location {
        &self.nav[self.nav_index]
    }

    pub(super) fn navigate(&mut self, target: Location, cx: &mut Context<Self>) {
        self.nav.truncate(self.nav_index + 1);
        self.nav.push(target);
        self.nav_index = self.nav.len() - 1;
        self.selected.clear();
        self.scroll.set_offset(Default::default());
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = self.nav_index as isize + delta;
        if next >= 0 && (next as usize) < self.nav.len() {
            self.nav_index = next as usize;
            self.selected.clear();
            cx.notify();
        }
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        let here = self.location().clone();
        let up = match (here.game, here.folder) {
            (game, Some(_)) => Location { game, folder: None },
            (Some(_), None) => Location::default(),
            (None, None) => return,
        };
        self.navigate(up, cx);
    }

    /// Whether `item` belongs directly at the current folder-view location.
    pub(super) fn in_location(&self, item: &VideoItem) -> bool {
        let here = self.location();
        match (&here.game, &here.folder) {
            (_, Some(folder)) => item.folder_id.as_ref() == Some(folder),
            (Some(game), None) => item.app.as_ref() == Some(game) && item.folder_id.is_none(),
            (None, None) => item.app.is_none() && item.folder_id.is_none(),
        }
    }

    pub(super) fn tiles(&self) -> Vec<Tile<'_>> {
        let Some(library) = &self.library else { return Vec::new() };
        let here = self.location();
        if here.folder.is_some() {
            return Vec::new();
        }
        let summarize = |matches: &dyn Fn(&VideoItem) -> bool| {
            let mut members: Vec<&VideoItem> = library.items.iter().filter(|i| matches(i)).collect();
            members.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
            let count = members.len();
            members.truncate(COVER_COUNT);
            (count, members)
        };
        let folder_tile = |folder: &crate::library::RecordingFolder| {
            let (count, covers) = summarize(&|item| item.folder_id.as_ref() == Some(&folder.id));
            Tile {
                kind: TileKind::Folder,
                target: Location {
                    game: here.game.clone(),
                    folder: Some(folder.id.clone()),
                },
                name: folder.name.clone(),
                count,
                covers,
                icon: None,
            }
        };
        if let Some(game) = &here.game {
            return library
                .folders
                .iter()
                .filter(|f| f.game.as_ref() == Some(game))
                .map(folder_tile)
                .collect();
        }
        let mut games: Vec<&str> = library.items.iter().filter_map(|i| i.app.as_deref()).collect();
        games.sort_unstable();
        games.dedup();
        let mut tiles: Vec<Tile> = games
            .into_iter()
            .map(|game| {
                let (count, covers) = summarize(&|item| item.app.as_deref() == Some(game));
                Tile {
                    kind: TileKind::Game,
                    target: Location {
                        game: Some(game.to_string()),
                        folder: None,
                    },
                    name: game.to_string(),
                    count,
                    icon: covers.first().and_then(|item| item.app_icon.clone()),
                    covers,
                }
            })
            .collect();
        tiles.extend(library.folders.iter().filter(|f| f.game.is_none()).map(folder_tile));
        tiles
    }

    pub(super) fn tile_card(
        &self,
        ix: usize,
        tile: &Tile,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = tile.target.clone();
        let label_icon = tile_icon(tile, 16., ACCENT_300);
        let collage = self.collage(tile);
        div()
            .id(ElementId::NamedInteger("tile".into(), ix as u64))
            .group("tile")
            .relative()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .rounded(px(16.))
            .overflow_hidden()
            .bg(glass::card())
            .border_1()
            .border_color(glass::edge())
            .shadow_md()
            .cursor_pointer()
            .hover(|s| s.bg(glass::card_hover()).border_color(a(WHITE, 0.2)))
            .child(match collage {
                Some(collage) => collage,
                None => div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.7)
                    .group_hover("tile", |s| s.opacity(1.))
                    .child(tile_icon(tile, 44., ACCENT_300))
                    .into_any_element(),
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .pb(px(8.))
                    .pt(px(24.))
                    .rounded_b(px(16.))
                    .bg(linear_gradient(
                        0.,
                        linear_color_stop(a(STONE_950, 0.95), 0.),
                        linear_color_stop(a(STONE_950, 0.), 1.),
                    ))
                    .child(label_icon)
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(STONE_100))
                            .child(tile.name.clone()),
                    ),
            )
            .on_mouse_down(MouseButton::Right, {
                let target = tile.target.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, cx| this.open_tile_menu(target.clone(), event.position, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(target.clone(), cx)))
            .into_any_element()
    }

    pub(super) fn tile_row(&self, ix: usize, tile: &Tile, cx: &mut Context<Self>) -> AnyElement {
        let target = tile.target.clone();
        let count = tile.count;
        div()
            .id(ElementId::NamedInteger("tile-row".into(), ix as u64))
            .h(px(44.))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .rounded(px(10.))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|s| s.bg(glass::pane_hover()))
            .child(div().w(px(28.)).flex_none())
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(match (&tile.kind, &tile.icon) {
                        (TileKind::Game, Some(path)) => img(path.clone()).size(px(24.)).rounded(px(4.)).into_any_element(),
                        _ => icon("folder", 20., ACCENT_400).into_any_element(),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(STONE_200))
                    .child(tile.name.clone()),
            )
            .child(
                div()
                    .w(px(150.))
                    .flex_none()
                    .text_color(c(STONE_600))
                    .child(if count == 1 { tf("{} video", &[&count]) } else { tf("{} videos", &[&count]) }),
            )
            .child(div().w(px(110. + 76. + 64. + 32. + 36.)).flex_none())
            .on_mouse_down(MouseButton::Right, {
                let target = tile.target.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, cx| this.open_tile_menu(target.clone(), event.position, cx))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(target.clone(), cx)))
            .into_any_element()
    }

    fn collage(&self, tile: &Tile) -> Option<AnyElement> {
        let cover = |item: &VideoItem, corners: Corners| -> Option<AnyElement> {
            let probed = self.probed.get(&item.name).and_then(|p: &Probed| p.image.clone());
            let image = match (&item.thumb, probed) {
                (Some(path), _) => img(path.clone()),
                (None, Some(image)) => img(image),
                (None, None) => return None,
            };
            Some(
                rounded(image.absolute().inset_0().size_full().object_fit(ObjectFit::Cover).opacity(0.7), corners)
                    .into_any_element(),
            )
        };
        if tile.covers.iter().all(|item| cover(item, NONE).is_none()) {
            return None;
        }
        let extra = tile.count.saturating_sub(tile.covers.len());
        let real = if extra > 0 { tile.covers.len().min(3) } else { tile.covers.len() };
        let cell = |ix: usize, corners: Corners| -> AnyElement {
            let base = div().relative().flex_1().min_w(px(0.)).min_h(px(0.));
            let image = tile.covers.get(ix).and_then(|item| cover(item, corners));
            if ix >= real {
                return base
                    .children(image)
                    .child(
                        rounded(div().absolute().inset_0(), corners)
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(a(BLACK, 0.55))
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(WHITE))
                            .child(format!("+{extra}")),
                    )
                    .into_any_element();
            }
            match image {
                Some(image) => base.child(image).into_any_element(),
                None => rounded(base.bg(a(WHITE, 0.04)), corners).into_any_element(),
            }
        };
        let cells = real + usize::from(extra > 0);
        let row = || div().flex().gap(px(2.)).flex_1().min_h(px(0.));
        let col = || div().flex().flex_col().gap(px(2.)).flex_1().min_w(px(0.));
        let layout = match cells {
            1 => row().child(cell(0, ALL)),
            2 => row().child(cell(0, LEFT)).child(cell(1, RIGHT)),
            3 => row()
                .child(cell(0, LEFT))
                .child(col().child(cell(1, TOP_RIGHT)).child(cell(2, BOTTOM_RIGHT))),
            _ => row()
                .child(col().child(cell(0, TOP_LEFT)).child(cell(2, BOTTOM_LEFT)))
                .child(col().child(cell(1, TOP_RIGHT)).child(cell(3, BOTTOM_RIGHT))),
        };
        Some(div().absolute().inset_0().flex().child(layout).into_any_element())
    }

    pub(super) fn breadcrumb(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(16.))
            .py(px(6.));
        let label = |leading: AnyElement, text: SharedString| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .px(px(6.))
                .py(px(4.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(STONE_200))
                .child(leading)
                .child(text)
        };
        if self.view != View::Folders {
            return row
                .child(label(icon("layout-grid", 13., ACCENT_400).into_any_element(), t("All Videos").into()))
                .into_any_element();
        }

        let here = self.location().clone();
        let can_back = self.nav_index > 0;
        let can_forward = self.nav_index + 1 < self.nav.len();
        let can_up = here.game.is_some() || here.folder.is_some();
        let nav_button = |id: &'static str, name: &'static str, size: f32, enabled: bool| {
            div()
                .id(id)
                .group(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .when(!enabled, |s| s.opacity(0.3))
                .when(enabled, |s| s.cursor_pointer().hover(|s| s.bg(glass::pane_hover())))
                .child(if enabled {
                    icon(name, size, STONE_400).group_hover(id, |s| s.text_color(c(STONE_200)))
                } else {
                    icon(name, size, STONE_400)
                })
        };
        let crumb = |id: &'static str, leading: AnyElement, text: String, target: Location, cx: &mut Context<Self>| {
            div()
                .id(id)
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(glass::pane_hover()))
                .child(label(leading, text.into()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if *this.location() != target {
                        this.navigate(target.clone(), cx);
                    }
                }))
        };
        let separator = || {
            div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon("chevron-right", 12., STONE_600))
        };

        let library = self.library.as_ref();
        let root = library.map(|l| root_display(&l.root)).unwrap_or_default();
        let game_icon = here.game.as_ref().and_then(|game| {
            library?
                .items
                .iter()
                .find(|item| item.app.as_ref() == Some(game))?
                .app_icon
                .clone()
        });
        let folder_name = here.folder.as_ref().and_then(|id| {
            library?.folders.iter().find(|f| &f.id == id).map(|f| f.name.clone())
        });

        let mut row = row
            .child(
                nav_button("nav-back", "chevron-left", 17., can_back)
                    .on_click(cx.listener(|this, _, _, cx| this.step(-1, cx))),
            )
            .child(
                nav_button("nav-forward", "chevron-right", 17., can_forward)
                    .on_click(cx.listener(|this, _, _, cx| this.step(1, cx))),
            )
            .child(
                nav_button("nav-up", "arrow-up", 16., can_up)
                    .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
            )
            .child(
                nav_button("nav-refresh", "refresh", 16., true).on_click(cx.listener(|this, _, _, cx| {
                    this._load = Self::load(cx);
                })),
            )
            .child(div().mx(px(4.)).h(px(20.)).w(px(1.)).bg(glass::edge()))
            .child(crumb(
                "crumb-root",
                icon("folder", 13., ACCENT_400).into_any_element(),
                root,
                Location::default(),
                cx,
            ));
        if let Some(game) = &here.game {
            let leading = match game_icon {
                Some(path) => img(path).size(px(14.)).rounded(px(4.)).into_any_element(),
                None => icon("monitor", 13., ACCENT_400).into_any_element(),
            };
            row = row.child(separator()).child(crumb(
                "crumb-game",
                leading,
                game.clone(),
                Location {
                    game: Some(game.clone()),
                    folder: None,
                },
                cx,
            ));
        }
        if let Some(name) = folder_name {
            row = row.child(separator()).child(crumb(
                "crumb-folder",
                icon("folder", 13., ACCENT_400).into_any_element(),
                name,
                here.clone(),
                cx,
            ));
        }
        if here.folder.is_none() {
            row = row.child(
                div()
                    .id("new-folder")
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(8.))
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(STONE_500))
                    .cursor_pointer()
                    .hover(|s| s.bg(glass::pane_hover()).text_color(c(STONE_200)))
                    .child(icon("add", 14., STONE_500))
                    .child(t("New folder"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_folder_create(window, cx))),
            );
        }
        row.into_any_element()
    }
}

const NONE: Corners = Corners { tl: false, tr: false, bl: false, br: false };
const ALL: Corners = Corners { tl: true, tr: true, bl: true, br: true };
const LEFT: Corners = Corners { tl: true, tr: false, bl: true, br: false };
const RIGHT: Corners = Corners { tl: false, tr: true, bl: false, br: true };
const TOP_LEFT: Corners = Corners { tl: true, tr: false, bl: false, br: false };
const TOP_RIGHT: Corners = Corners { tl: false, tr: true, bl: false, br: false };
const BOTTOM_LEFT: Corners = Corners { tl: false, tr: false, bl: true, br: false };
const BOTTOM_RIGHT: Corners = Corners { tl: false, tr: false, bl: false, br: true };

/// Images ignore a parent's rounded clip, so each collage cell rounds its own outer corners.
fn rounded<E: Styled + FluentBuilder>(element: E, corners: Corners) -> E {
    let radius = px(16.);
    element
        .when(corners.tl, |s| s.rounded_tl(radius))
        .when(corners.tr, |s| s.rounded_tr(radius))
        .when(corners.bl, |s| s.rounded_bl(radius))
        .when(corners.br, |s| s.rounded_br(radius))
}

fn tile_icon(tile: &Tile, size: f32, color: u32) -> AnyElement {
    match (&tile.kind, &tile.icon) {
        (TileKind::Game, Some(path)) => img(path.clone())
            .size(px(size))
            .flex_none()
            .rounded(px(6.))
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        (TileKind::Game, None) => icon("monitor", size, color).into_any_element(),
        (TileKind::Folder, _) => icon("folder", size, color).into_any_element(),
    }
}

fn root_display(root: &std::path::Path) -> String {
    #[cfg(debug_assertions)]
    if super::store_shots::demo_storage_path().is_some() {
        return "~/Videos/Capcove/".into();
    }
    let text = root.display().to_string();
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let text = match text.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => text,
    };
    format!("{}/", text.replace('\\', "/").trim_end_matches('/'))
}
