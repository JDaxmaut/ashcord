use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    pub tokens: ThemeTokens,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            name: "Ashcord Dark".to_string(),
            tokens: ThemeTokens::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeTokens {
    pub bg: String,
    pub bg_alt: String,
    pub surface: String,
    pub surface_hover: String,
    pub text: String,
    pub muted_text: String,
    pub accent: String,
    pub danger: String,
    pub success: String,
    pub radius: f32,
    pub spacing: f32,
    pub font_scale: f32,
}

impl Default for ThemeTokens {
    fn default() -> Self {
        Self {
            bg: "#1e1f22".into(),
            bg_alt: "#2b2d31".into(),
            surface: "#313338".into(),
            surface_hover: "#3a3d44".into(),
            text: "#f2f3f5".into(),
            muted_text: "#b5bac1".into(),
            accent: "#5865f2".into(),
            danger: "#f23f43".into(),
            success: "#23a55a".into(),
            radius: 8.0,
            spacing: 8.0,
            font_scale: 1.0,
        }
    }
}

impl Theme {
    pub fn load_from_path(path: &Path) -> crate::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let theme = match ext {
            "json" => serde_json::from_str::<Theme>(&text)?,
            "toml" => toml::from_str::<Theme>(&text)?,
            _ => {
                return Err(crate::Error::Message(format!(
                    "unsupported theme format: {ext}"
                )))
            }
        };
        theme.validate()?;
        Ok(theme)
    }

    pub fn save_to_path(&self, path: &Path) -> crate::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("json");
        let text = match ext {
            "toml" => toml::to_string_pretty(self)?,
            _ => serde_json::to_string_pretty(self)?,
        };
        std::fs::write(path, text)?;
        Ok(())
    }

    pub fn validate(&self) -> crate::Result<()> {
        if self.name.trim().is_empty() {
            return Err(crate::Error::Message("theme name cannot be empty".into()));
        }
        for (name, value) in [
            ("bg", &self.tokens.bg),
            ("bg_alt", &self.tokens.bg_alt),
            ("surface", &self.tokens.surface),
            ("text", &self.tokens.text),
            ("accent", &self.tokens.accent),
        ] {
            parse_hex_color(value).ok_or_else(|| {
                crate::Error::Message(format!("invalid color for {name}: {value}"))
            })?;
        }
        if !(0.5..=2.0).contains(&self.tokens.font_scale) {
            return Err(crate::Error::Message("font_scale must be 0.5..=2.0".into()));
        }
        Ok(())
    }
}

pub fn parse_hex_color(hex: &str) -> Option<[f32; 4]> {
    let hex = hex.trim().strip_prefix('#')?;
    let (r, g, b, a) = match hex.len() {
        6 => (
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
            255u8,
        ),
        8 => (
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
            u8::from_str_radix(&hex[6..8], 16).ok()?,
        ),
        _ => return None,
    };
    Some([
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ])
}

pub fn load_themes_dir(dir: &Path) -> Vec<Theme> {
    let mut themes = vec![Theme::default()];
    let Ok(entries) = std::fs::read_dir(dir) else {
        return themes;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(theme) = Theme::load_from_path(&path) {
            if !themes.iter().any(|t| t.name == theme.name) {
                themes.push(theme);
            }
        }
    }
    themes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_color() {
        let c = parse_hex_color("#5865f2").unwrap();
        assert!((c[0] - 0.345).abs() < 0.01);
        assert_eq!(c[3], 1.0);
    }

    #[test]
    fn default_theme_is_valid() {
        Theme::default().validate().unwrap();
    }
}
