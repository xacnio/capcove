//! A small keyframe slideshow on the card under the mouse.

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, RenderImage, Task, Window};

use super::CapcoveApp;
use crate::player::Preview;

const HOVER_DELAY: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(100);

pub(super) struct HoverPreview {
    name: String,
    preview: Option<Preview>,
    shown: Option<(u64, Arc<RenderImage>)>,
    _task: Task<()>,
}

impl CapcoveApp {
    pub(super) fn hover_card(&mut self, name: &str, hovered: bool, cx: &mut Context<Self>) {
        let current = self.hover_preview.as_ref().is_some_and(|p| p.name == name);
        if !hovered {
            if current {
                self.end_preview();
                cx.notify();
            }
            return;
        }
        if current {
            return;
        }
        self.end_preview();
        let path = self
            .library
            .as_ref()
            .and_then(|library| library.items.iter().find(|item| item.name == name))
            .filter(|item| item.hosted.is_none())
            .map(|item| item.path.clone());
        let Some(path) = path else { return };
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_DELAY).await;
            let started = this.update(cx, |this, _| match this.hover_preview.as_mut() {
                Some(hover) => {
                    hover.preview = Some(Preview::start(path));
                    true
                }
                None => false,
            });
            if !started.unwrap_or(false) {
                return;
            }
            loop {
                cx.background_executor().timer(POLL).await;
                let alive = this.update(cx, |this, cx| {
                    let Some(hover) = this.hover_preview.as_mut() else { return false };
                    let Some((seq, Some(image))) = hover.preview.as_ref().map(Preview::frame) else { return true };
                    if hover.shown.as_ref().is_some_and(|(shown, _)| *shown == seq) {
                        return true;
                    }
                    if let Some((_, old)) = hover.shown.replace((seq, image)) {
                        this.retired_previews.push(old);
                    }
                    cx.notify();
                    true
                });
                if !alive.unwrap_or(false) {
                    return;
                }
            }
        });
        self.hover_preview = Some(HoverPreview { name: name.to_owned(), preview: None, shown: None, _task: task });
    }

    pub(super) fn end_preview(&mut self) {
        if let Some(hover) = self.hover_preview.take() {
            self.retired_previews.extend(hover.shown.map(|(_, image)| image));
        }
    }

    pub(super) fn preview_frame(&self, name: &str) -> Option<Arc<RenderImage>> {
        let hover = self.hover_preview.as_ref().filter(|p| p.name == name)?;
        hover.shown.as_ref().map(|(_, image)| image.clone())
    }

    /// Frees frames that are no longer on screen from the window's atlas.
    pub(super) fn drop_retired_previews(&mut self, window: &mut Window) {
        for image in self.retired_previews.drain(..) {
            window.drop_image(image).ok();
        }
    }
}
