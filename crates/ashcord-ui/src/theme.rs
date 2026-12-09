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
    /// Compile-time default matching the bundled "Ashcord Dark" theme; used to
    /// initialize the global palette before settings are loaded.
    pub const DEFAULT: UiPalette = UiPalette {
        bg: Color::from_rgb(0.094, 0.094, 0.106),
        bg_alt: Color::from_rgb(0.110, 0.110, 0.125),
        surface: Color::from_rgb(0.125, 0.125, 0.141),
        surface_hover: Color::from_rgb(0.149, 0.149, 0.169),
        text: Color::from_rgb(0.929, 0.929, 0.937),
        muted_text: Color::from_rgb(0.588, 0.588, 0.616),
        accent: Color::from_rgb(0.851, 0.467, 0.024),
        danger: Color::from_rgb(0.937, 0.267, 0.267),
        success: Color::from_rgb(0.290, 0.871, 0.502),
        radius: 8.0,
        spacing: 8.0,
        font_scale: 1.0,
    };

    pub fn from_theme(theme: &Theme, density: Density) -> Self {
        let t = &theme.tokens;
        let spacing = match density {
            Density::Compact => (t.spacing * 0.75).max(4.0),
            Density::Cozy => t.spacing,
            Density::Comfortable => t.spacing * 1.25,
        };
        Self {
            bg: color(&t.bg, Self::DEFAULT.bg),
            bg_alt: color(&t.bg_alt, Self::DEFAULT.bg_alt),
            surface: color(&t.surface, Self::DEFAULT.surface),
            surface_hover: color(&t.surface_hover, Self::DEFAULT.surface_hover),
            text: color(&t.text, Self::DEFAULT.text),
            muted_text: color(&t.muted_text, Self::DEFAULT.muted_text),
            accent: color(&t.accent, Self::DEFAULT.accent),
            danger: color(&t.danger, Self::DEFAULT.danger),
            success: color(&t.success, Self::DEFAULT.success),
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

/// Build the iced theme from the palette so stock widgets (inputs, pick lists,
/// sliders, checkboxes, scrollbars, progress bars) follow the selected theme
/// instead of the hardcoded built-in Dark look.
pub fn iced_theme(palette: &UiPalette) -> IcedTheme {
    IcedTheme::custom(
        "Ashcord".to_string(),
        iced::theme::Palette {
            background: palette.bg,
            text: palette.text,
            primary: palette.accent,
            success: palette.success,
            danger: palette.danger,
        },
    )
}
