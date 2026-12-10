//! Frosted window backdrop and translucent glass surfaces.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{linear_color_stop, linear_gradient, Background, Hsla, Window};

use crate::theme::*;

static FROSTED: AtomicBool = AtomicBool::new(false);

/// Whether the system blurs what is behind the main window.
pub(super) fn frosted() -> bool {
    FROSTED.load(Ordering::Relaxed)
}

/// Whether Windows draws transparency effects, which the frosted backdrop needs.
pub(super) fn transparency_enabled() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    status.is_ok() && value != 0
}

/// Puts the system acrylic behind the main window. Windows 11 only; elsewhere the backdrop stays solid.
pub(super) fn frost(window: &Window) {
    FROSTED.store(acrylic(window), Ordering::Relaxed);
}

/// Puts the system acrylic behind a window; false where unsupported or turned off.
pub(super) fn acrylic(window: &Window) -> bool {
    use windows::Win32::Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    };
    use windows::Win32::UI::Controls::MARGINS;
    let Some(hwnd) = super::desktop::hwnd(window).filter(|_| transparency_enabled()) else { return false };
    let backdrop = DWMSBT_TRANSIENTWINDOW;
    let everywhere = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    unsafe {
        DwmExtendFrameIntoClientArea(hwnd, &everywhere).is_ok()
            && DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const _ as *const _,
                std::mem::size_of_val(&backdrop) as u32,
            )
            .is_ok()
    }
}

pub(super) fn gradient(top: Hsla, bottom: Hsla) -> Background {
    linear_gradient(180., linear_color_stop(top, 0.), linear_color_stop(bottom, 1.))
}

/// Window background: tinted glass when frosted, solid otherwise.
pub(super) fn backdrop() -> Hsla {
    if frosted() {
        a(0x0c0c10, 0.62)
    } else {
        c(STONE_950)
    }
}

/// Thin light edge around glass surfaces.
pub(super) fn edge() -> Hsla {
    a(WHITE, 0.1)
}

/// A light pane laid over the backdrop.
pub(super) fn pane() -> Background {
    gradient(a(WHITE, 0.075), a(WHITE, 0.035))
}

pub(super) fn pane_hover() -> Background {
    gradient(a(WHITE, 0.12), a(WHITE, 0.06))
}

/// A selected or active surface.
pub(super) fn lit() -> Background {
    gradient(a(ACCENT_400, 0.3), a(ACCENT_700, 0.18))
}

/// Cards stay readable over busy desktops.
pub(super) fn card() -> Background {
    if frosted() {
        gradient(a(0x24242b, 0.78), a(0x18181d, 0.82))
    } else {
        gradient(c(0x1b1b1f), c(STONE_900))
    }
}

pub(super) fn card_hover() -> Background {
    if frosted() {
        gradient(a(0x30303a, 0.84), a(0x1f1f26, 0.86))
    } else {
        gradient(c(0x26262b), c(0x1c1c20))
    }
}

/// Popups and menus, nearly opaque so text over them stays sharp.
pub(super) fn sheet() -> Background {
    gradient(a(0x2a2a32, 0.97), a(0x1c1c22, 0.98))
}

/// Dialogs over the dimmed window.
pub(super) fn modal() -> Background {
    gradient(a(0x26262e, 0.97), a(0x17171c, 0.98))
}
