//! Colors from the web gallery's Tailwind theme (`src/styles.css`).

use gpui::{rgb, Hsla};

pub const STONE_950: u32 = 0x0f0f0f;
pub const STONE_900: u32 = 0x161616;
pub const STONE_800: u32 = 0x222222;
pub const STONE_700: u32 = 0x2d2d2d;
pub const STONE_600: u32 = 0x3d3d3d;
pub const STONE_500: u32 = 0x666666;
pub const STONE_400: u32 = 0x999999;
pub const STONE_300: u32 = 0xc8c8c8;
pub const STONE_200: u32 = 0xe3e3e3;
pub const STONE_100: u32 = 0xf5f5f5;

pub const ACCENT_300: u32 = 0x67e8f9;
pub const ACCENT_400: u32 = 0x22d3ee;
pub const ACCENT_500: u32 = 0x06b6d4;
pub const ACCENT_700: u32 = 0x0e7490;

pub const AMBER_400: u32 = 0xfbbf24;
pub const AMBER_500: u32 = 0xf59e0b;
pub const RED_400: u32 = 0xf87171;
pub const RED_500: u32 = 0xef4444;
pub const RED_600: u32 = 0xdc2626;
pub const SKY_400: u32 = 0x38bdf8;
pub const EMERALD_400: u32 = 0x34d399;
pub const EMERALD_500: u32 = 0x10b981;
pub const WHITE: u32 = 0xffffff;
pub const BLACK: u32 = 0x000000;

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub fn a(hex: u32, alpha: f32) -> Hsla {
    let mut color = c(hex);
    color.a = alpha;
    color
}
