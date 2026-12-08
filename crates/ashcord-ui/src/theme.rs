use ashcord_core::settings::Density;
use ashcord_core::theme::{parse_hex_color, Theme};
use iced::{Color, Theme as IcedTheme};

#[derive(Debug, Clone)]
pub struct UiPalette {
    pub bg: Color,
    pub bg_alt: Color,
    pub surface: Color,
    pub surface_hover: Color,
    pub text: Color,
    pub muted_text: Color,
    pub accent: Color,
    pub danger: Color,
    pub success: Color,
    pub radius: f32,
    pub spacing: f32,
    pub font_scale: f32,
}

impl UiPalette {
    pub fn from_theme(theme: &Theme, density: Density) -> Self {
        let t = &theme.tokens;
        let spacing = match density {
            Density::Compact => (t.spacing * 0.75).max(4.0),
            Density::Cozy => t.spacing,
            Density::Comfortable => t.spacing * 1.25,
        };
        Self {
            bg: color(&t.bg, Color::from_rgb8(30, 31, 34)),
            bg_alt: color(&t.bg_alt, Color::from_rgb8(43, 45, 49)),
            surface: color(&t.surface, Color::from_rgb8(49, 51, 56)),
            surface_hover: color(&t.surface_hover, Color::from_rgb8(58, 61, 68)),
            text: color(&t.text, Color::from_rgb8(242, 243, 245)),
            muted_text: color(&t.muted_text, Color::from_rgb8(181, 186, 193)),
            accent: color(&t.accent, Color::from_rgb8(88, 101, 242)),
            danger: color(&t.danger, Color::from_rgb8(242, 63, 67)),
            success: color(&t.success, Color::from_rgb8(35, 165, 90)),
            radius: t.radius,
            spacing,
            font_scale: t.font_scale,
        }
    }
}

fn color(hex: &str, fallback: Color) -> Color {
    parse_hex_color(hex)
        .map(|[r, g, b, a]| Color::from_rgba(r, g, b, a))
        .unwrap_or(fallback)
}

pub fn iced_theme(_palette: &UiPalette) -> IcedTheme {
    IcedTheme::Dark
}
