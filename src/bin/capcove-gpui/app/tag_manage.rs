//! Manage Tags modal: create, rename, recolor and delete tags.

use crate::i18n::t;
use gpui::{div, prelude::*, px, AnyElement, Context, Div, FocusHandle, FontWeight, KeyDownEvent, SharedString, Window};

use super::menus::edit_text;
use super::{icon, CapcoveApp};
use crate::library::{save_tags, Tag};
use crate::theme::*;

const COLORS: [u32; 8] = [0xef4444, 0xf97316, 0xeab308, 0x22c55e, 0x06b6d4, 0x3b82f6, 0x8b5cf6, 0xec4899];

pub(super) struct TagManage {
    draft: String,
    draft_color: u32,
    /// Tag whose color swatches are open.
    recolor: Option<String>,
    /// Tag whose name is being edited.
    rename: Option<String>,
    pub(super) focus: FocusHandle,
    draft_focus: FocusHandle,
    rename_focus: FocusHandle,
}

fn new_id() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut n = nanos;
    let mut id = String::new();
    while n > 0 {
        id.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    id.chars().rev().collect()
}

impl CapcoveApp {
    pub(super) fn open_tag_manage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = TagManage {
            draft: String::new(),
            draft_color: COLORS[0],
            recolor: None,
            rename: None,
            focus: cx.focus_handle(),
            draft_focus: cx.focus_handle(),
            rename_focus: cx.focus_handle(),
        };
        window.focus(&state.draft_focus);
        self.tag_manage = Some(state);
        cx.notify();
    }

    /// Applies `change` to the tag list and saves it right away.
    fn edit_tags(&mut self, change: impl FnOnce(&mut Vec<Tag>)) {
        let Some(library) = &mut self.library else { return };
        change(&mut library.tags);
        self.settings_error = save_tags(&library.tags).err().map(|err| SharedString::from(format!("Tags could not be saved: {err}")));
    }

    fn add_tag(&mut self) {
        let Some(state) = &mut self.tag_manage else { return };
        let name = state.draft.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let color = state.draft_color;
        state.draft.clear();
        self.edit_tags(|tags| tags.push(Tag { id: new_id(), name, color: Some(color) }));
    }

    fn swatches(&self, current: Option<u32>, prefix: &str, cx: &mut Context<Self>, pick: impl Fn(&mut Self, u32) + Clone + 'static) -> Div {
        div().flex().flex_wrap().gap(px(6.)).children(COLORS.map(|color| {
            let pick = pick.clone();
            let selected = current == Some(color);
            div()
                .id(SharedString::from(format!("{prefix}-{color:06x}")))
                .size(px(20.))
                .flex_none()
                .rounded_full()
                .bg(c(color))
                .cursor_pointer()
                .when(selected, |s| s.border_2().border_color(c(STONE_300)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    pick(this, color);
                    cx.notify();
                }))
        }))
    }

    fn tag_row(&self, tag: &Tag, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.tag_manage.as_ref().expect("modal open");
        let editing = state.rename.as_deref() == Some(tag.id.as_str());
        let renaming = editing && state.rename_focus.is_focused(window);
        let (id, rename_id, delete_id) = (tag.id.clone(), tag.id.clone(), tag.id.clone());
        let name = tag.name.clone();
        let rename_focus = state.rename_focus.clone();
        let recolor_open = state.recolor.as_deref() == Some(tag.id.as_str());
        let swatch_id = tag.id.clone();
        div()
            .rounded(px(8.))
            .hover(|s| s.bg(a(WHITE, 0.08)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(8.))
                    .py(px(8.))
                    .child(
                        div()
                            .id(SharedString::from(format!("tag-color-{}", tag.id)))
                            .size(px(14.))
                            .flex_none()
                            .rounded_full()
                            .border_1()
                            .border_color(a(WHITE, 0.1))
                            .bg(c(tag.color.unwrap_or(STONE_500)))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(state) = &mut this.tag_manage {
                                    state.recolor = if state.recolor.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("tag-name-{}", tag.id)))
                            .when(editing, |s| s.track_focus(&state.rename_focus))
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .text_size(px(14.))
                            .text_color(c(STONE_200))
                            .cursor_text()
                            .child(div().whitespace_nowrap().child(tag.name.clone()))
                            .when(renaming, |s| s.child(div().w(px(1.)).h(px(15.)).flex_none().bg(c(STONE_300))))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(state) = &mut this.tag_manage {
                                    state.rename = Some(rename_id.clone());
                                }
                                window.focus(&rename_focus);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "escape") {
                                    window.focus(&this.tag_manage.as_ref().expect("modal open").focus);
                                    cx.stop_propagation();
                                    cx.notify();
                                    return;
                                }
                                let mut text = name.clone();
                                if edit_text(&mut text, event, window, cx) {
                                    let target = this.tag_manage.as_ref().and_then(|s| s.rename.clone());
                                    this.edit_tags(|tags| {
                                        if let Some(tag) = tags.iter_mut().find(|t| Some(&t.id) == target.as_ref()) {
                                            tag.name = text;
                                        }
                                    });
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("tag-delete-{}", tag.id)))
                            .group("tag-delete")
                            .flex_none()
                            .rounded(px(4.))
                            .p(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(icon("delete-outline", 13., STONE_600).group_hover("tag-delete", |s| s.text_color(c(RED_400))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_tags(|tags| tags.retain(|t| t.id != delete_id));
                                cx.notify();
                            })),
                    ),
            )
            .when(recolor_open, |s| {
                s.child(div().pl(px(32.)).pr(px(8.)).pb(px(10.)).child(self.swatches(
                    tag.color,
                    &format!("recolor-{}", tag.id),
                    cx,
                    move |this, color| {
                        let id = swatch_id.clone();
                        this.edit_tags(|tags| {
                            if let Some(tag) = tags.iter_mut().find(|t| t.id == id) {
                                tag.color = Some(color);
                            }
                        });
                    },
                )))
            })
            .into_any_element()
    }

    fn new_tag_box(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.tag_manage.as_ref().expect("modal open");
        let focused = state.draft_focus.is_focused(window);
        let draft = state.draft.clone();
        let ready = !draft.trim().is_empty();
        let input = div()
            .id("tag-draft")
            .track_focus(&state.draft_focus)
            .flex_1()
            .min_w(px(0.))
            .h(px(32.))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(if focused { c(ACCENT_500) } else { a(WHITE, 0.12) })
            .bg(a(WHITE, 0.08))
            .px(px(10.))
            .text_size(px(13.))
            .cursor_text()
            .when(draft.is_empty() && !focused, |s| s.child(div().text_color(c(STONE_500)).child(t("Tag name"))))
            .when(!draft.is_empty() || focused, |s| s.child(div().whitespace_nowrap().text_color(c(STONE_100)).child(draft)))
            .when(focused, |s| s.child(div().w(px(1.)).h(px(15.)).flex_none().bg(c(STONE_100))))
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(state) = &this.tag_manage {
                    window.focus(&state.draft_focus);
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => this.add_tag(),
                    "escape" => this.tag_manage = None,
                    _ => {}
                }
                if matches!(event.keystroke.key.as_str(), "enter" | "escape") {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let Some(state) = &mut this.tag_manage else { return };
                if edit_text(&mut state.draft, event, window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }));
        let create = div()
            .id("tag-create")
            .size(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(a(ACCENT_500, 0.15))
            .when(ready, |s| s.cursor_pointer().hover(|s| s.bg(a(ACCENT_500, 0.25))))
            .when(!ready, |s| s.opacity(0.4))
            .child(icon("tag", 14., ACCENT_300))
            .on_click(cx.listener(|this, _, _, cx| {
                this.add_tag();
                cx.notify();
            }));
        div()
            .rounded(px(8.))
            .border_1()
            .border_color(a(WHITE, 0.08))
            .bg(a(BLACK, 0.2))
            .p(px(12.))
            .child(div().mb(px(10.)).flex().items_center().gap(px(8.)).child(input).child(create))
            .child(self.swatches(Some(state.draft_color), "draft", cx, |this, color| {
                if let Some(state) = &mut this.tag_manage {
                    state.draft_color = color;
                }
            }))
            .into_any_element()
    }

    pub(super) fn tag_manage_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.tag_manage.as_ref()?;
        let tags: Vec<Tag> = self.library.as_ref().map(|l| l.tags.clone()).unwrap_or_default();
        let close = || {
            cx.listener(|this: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.tag_manage = None;
                cx.notify();
            })
        };
        let (close_button, close_backdrop) = (close(), close());
        let list = if tags.is_empty() {
            div().rounded(px(8.)).px(px(8.)).py(px(12.)).text_center().text_size(px(12.)).text_color(c(STONE_600)).child(t("No tags yet")).into_any_element()
        } else {
            div()
                .id("tag-list")
                .max_h(px(256.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(tags.iter().map(|tag| self.tag_row(tag, window, cx)))
                .into_any_element()
        };
        let dialog = div()
            .id("tag-manage")
            .w(px(384.))
            .max_w_full()
            .rounded(px(20.))
            .border_1()
            .border_color(a(WHITE, 0.12))
            .bg(super::glass::modal())
            .p(px(20.))
            .shadow_2xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .mb(px(16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(c(STONE_100)).child(t("Manage Tags")))
                    .child(
                        div()
                            .id("tag-manage-close")
                            .rounded(px(4.))
                            .p(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(a(WHITE, 0.08)))
                            .child(icon("x", 16., STONE_500))
                            .on_click(close_button),
                    ),
            )
            .child(div().mb(px(16.)).child(list))
            .child(self.new_tag_box(window, cx));
        Some(
            div()
                .id("tag-manage-backdrop")
                .track_focus(&state.focus)
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(a(BLACK, 0.55))
                .p(px(24.))
                .child(dialog)
                .on_click(close_backdrop)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.tag_manage = None;
                        cx.notify();
                    }
                }))
                .into_any_element(),
        )
    }
}
