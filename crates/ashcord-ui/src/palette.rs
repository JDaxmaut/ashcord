//! Global UI palette driven by the selected theme's tokens.
//!
//! The app renders on a single thread; style closures read the palette through
//! these accessors whenever iced evaluates them. `set` is called on startup,
//! theme selection, density changes and theme hot-reload.

use crate::theme::UiPalette;
use iced::Color;
use parking_lot::RwLock;

static PALETTE: RwLock<UiPalette> = RwLock::new(UiPalette::DEFAULT);

/// Install a new palette (called from the app when the theme/density changes).
pub fn set(palette: UiPalette) {
    *PALETTE.write() = palette;
}

/// Snapshot of the current palette (spacing/radius/font_scale for views).
pub fn get() -> UiPalette {
    PALETTE.read().clone()
}

/// Linear blend between two colors, t in 0..=1.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

// Accessors keep the old constant names so the rest of the UI reads the same;
// they now resolve through the active theme instead of hardcoded colors.
#[allow(non_snake_case)]
pub fn BG_RAIL() -> Color {
    PALETTE.read().bg
}
#[allow(non_snake_case)]
pub fn BG_SIDEBAR() -> Color {
    PALETTE.read().bg_alt
}
#[allow(non_snake_case)]
pub fn BG_CHAT() -> Color {
    PALETTE.read().surface
}
#[allow(non_snake_case)]
pub fn BG_HEADER() -> Color {
    PALETTE.read().surface
}
#[allow(non_snake_case)]
pub fn BG_PANEL() -> Color {
    let p = PALETTE.read();
    mix(p.bg, p.bg_alt, 0.5)
}
#[allow(non_snake_case)]
pub fn BG_CARD() -> Color {
    PALETTE.read().bg_alt
}
#[allow(non_snake_case)]
pub fn TEXT() -> Color {
    PALETTE.read().text
}
#[allow(non_snake_case)]
pub fn MUTED() -> Color {
    PALETTE.read().muted_text
}
#[allow(non_snake_case)]
pub fn GREEN() -> Color {
    PALETTE.read().success
}
#[allow(non_snake_case)]
pub fn BORDER() -> Color {
    let p = PALETTE.read();
    mix(p.bg, p.text, 0.10)
}
#[allow(non_snake_case)]
pub fn ACCENT() -> Color {
    PALETTE.read().accent
}
#[allow(non_snake_case)]
pub fn FAINT() -> Color {
    let p = PALETTE.read();
    mix(p.bg_alt, p.muted_text, 0.55)
}
#[allow(non_snake_case)]
pub fn RED() -> Color {
    PALETTE.read().danger
}
#[allow(non_snake_case)]
pub fn OK() -> Color {
    PALETTE.read().success
}
