//! Toolbar dropdowns and the search field.

use crate::i18n::t;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    deferred, div, prelude::*, px, AnyElement, App, Context, ElementId, KeyDownEvent, SharedString,
    Window,
};

use super::{icon, CapcoveApp, Menu};
use crate::theme::*;

pub(super) struct MenuItem {
    pub label: SharedString,
    pub color: Option<u32>,
    pub selected: bool,
    pub select: Rc<dyn Fn(&mut CapcoveApp)>,
}

impl CapcoveApp {
    pub(super) fn dropdown(
        &self,
        menu: Menu,
        icon_name: &'static str,
        highlighted: bool,
        items: Vec<MenuItem>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.menu == Some(menu);
        let id = SharedString::from(format!("dropdown-{}", menu as u8));
        let color = if highlighted { ACCENT_300 } else { STONE_400 };
        let button = div()
            .id(id.clone())
            .group(id.clone())
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded_full()
            .px(px(10.))
            .py(px(6.))
            .cursor_pointer()
            .when(highlighted, |s| s.bg(super::glass::lit()))
            .when(!highlighted, |s| s.hover(|s| s.bg(super::glass::pane_hover())))
            .child(icon(icon_name, 15., color).when(!highlighted, |s| {
                s.group_hover(id.clone(), |s| s.text_color(c(STONE_200)))
            }))
            .child(
                icon(if open { "chevron-up" } else { "chevron-down" }, 10., color)
                    .when(!highlighted, |s| s.group_hover(id.clone(), |s| s.text_color(c(STONE_200)))),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                // The outside-click handler already closed this menu on mouse down.
                let just_closed = this
                    .menu_closed
                    .take()
                    .is_some_and(|(m, at)| m == menu && at.elapsed() < Duration::from_millis(300));
                this.menu = if this.menu == Some(menu) || just_closed { None } else { Some(menu) };
                cx.notify();
            }));

        let popup = open.then(|| {
            let rows: Vec<AnyElement> = if items.is_empty() {
                vec![div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(11.))
                    .text_color(c(STONE_600))
                    .child("—")
                    .into_any_element()]
            } else {
                items
                    .into_iter()
                    .enumerate()
                    .map(|(ix, item)| {
                        let select = item.select.clone();
                        div()
                            .id(ElementId::NamedInteger("menu-item".into(), ix as u64))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(6.))
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .when(item.selected, |s| s.bg(a(ACCENT_500, 0.15)).text_color(c(ACCENT_300)))
                            .when(!item.selected, |s| {
                                s.text_color(c(STONE_300)).hover(|s| s.bg(c(STONE_800)))
                            })
                            .when_some(item.color, |s, color| {
                                s.child(div().size(px(8.)).flex_none().rounded_full().bg(c(color)))
                            })
                            .child(div().truncate().child(item.label))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                select(this);
                                this.menu = None;
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect()
            };
            deferred(
                div()
                    .id("menu-popup")
                    .absolute()
                    .top(px(36.))
                    .left_0()
                    .w(px(192.))
                    .max_h(px(288.))
                    .overflow_y_scroll()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(a(WHITE, 0.14))
                    .bg(super::glass::gradient(a(0x2a2a32, 0.97), a(0x1c1c22, 0.98)))
                    .shadow_xl()
                    .p(px(6.))
                    .children(rows)
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        if let Some(menu) = this.menu.take() {
                            this.menu_closed = Some((menu, Instant::now()));
                            cx.notify();
                        }
                    })),
            )
            .with_priority(1)
        });

        div().relative().child(button).children(popup).into_any_element()
    }

    pub(super) fn search_box(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.search_focus.is_focused(window);
        let text = if self.search.is_empty() && !focused {
            div().text_color(c(STONE_600)).child(t("Search…"))
        } else {
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .overflow_hidden()
                .text_color(c(STONE_200))
                .child(div().whitespace_nowrap().child(self.search.clone()))
                .when(focused, |s| s.child(div().w(px(1.)).h(px(14.)).flex_none().bg(c(STONE_300))))
        };
        div()
            .id("search")
            .track_focus(&self.search_focus)
            .relative()
            .w(px(144.))
            .h(px(28.))
            .flex()
            .items_center()
            .rounded_full()
            .bg(if focused { super::glass::pane_hover() } else { super::glass::pane() })
            .border_1()
            .border_color(if focused { a(ACCENT_400, 0.45) } else { super::glass::edge() })
            .pl(px(32.))
            .pr(px(10.))
            .text_size(px(12.))
            .cursor_text()
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(icon("search", 13., STONE_600)),
            )
            .child(text)
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.search_focus);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if edit_text(&mut this.search, event, window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

/// Applies a key press to a single-line text field. Returns false when the key was not used.
pub(super) fn edit_text(text: &mut String, event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    let keystroke = &event.keystroke;
    let ctrl = keystroke.modifiers.control;
    match keystroke.key.as_str() {
        "backspace" if ctrl => text.clear(),
        "backspace" => {
            text.pop();
        }
        "escape" => {
            text.clear();
            window.blur();
        }
        "space" if !ctrl => text.push(' '),
        "v" if ctrl => {
            if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                text.push_str(pasted.lines().next().unwrap_or_default());
            }
        }
        _ => match &keystroke.key_char {
            Some(ch) if !ctrl && !keystroke.modifiers.alt => text.push_str(ch),
            _ => return false,
        },
    }
    true
}
