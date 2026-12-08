use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AppSettings {
    pub audio: AudioSettings,
    pub appearance: AppearanceSettings,
    pub plugins: PluginSettings,
    pub discord: DiscordSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AudioSettings {
    pub noise_suppression_enabled: bool,
    /// RNNoise mix/strength in 0.0..=1.0 (1.0 = full denoise).
    pub noise_suppression_strength: f32,
    /// Gate opens when RMS (dBFS) is above this threshold.
    pub noise_gate_dbfs: f32,
    /// VAD probability threshold for "speaking" indicator.
    pub vad_threshold: f32,
    pub mic_test_enabled: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Input gain in percent (0..=200, 100 = unity).
    pub input_volume: u8,
    /// Output/playback gain in percent (0..=100).
    pub output_volume: u8,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub vad_enabled: bool,
    pub qos_priority: bool,
    /// Duck other apps while speaking, in percent (0..=100).
    pub attenuation: u8,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            noise_suppression_enabled: true,
            noise_suppression_strength: 1.0,
            noise_gate_dbfs: -42.0,
            vad_threshold: 0.6,
            mic_test_enabled: false,
            input_device: None,
            output_device: None,
            input_volume: 100,
            output_volume: 100,
            echo_cancellation: true,
            auto_gain: true,
            vad_enabled: true,
            qos_priority: true,
            attenuation: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme_name: String,
    pub density: Density,
    pub hide_nitro_ads: bool,
    pub hide_gift_button: bool,
    pub show_custom_css: bool,
    pub custom_css: String,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme_name: "Ashcord Dark".to_string(),
            density: Density::Cozy,
            hide_nitro_ads: true,
            hide_gift_button: true,
            show_custom_css: false,
            custom_css: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    Cozy,
    Comfortable,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Cozy, Density::Comfortable];
    pub fn label(self) -> &'static str {
        match self {
            Density::Compact => "Compact",
            Density::Cozy => "Cozy",
            Density::Comfortable => "Comfortable",
        }
    }
}

impl std::fmt::Display for Density {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PluginSettings {
    pub enabled: bool,
    pub allow_unsigned_local: bool,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_unsigned_local: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct DiscordSettings {
    /// MVP convenience: user can paste their own Discord account token locally.
    /// Stored in local settings file; do NOT share this file. Real builds should
    /// migrate to OS keychain/credential storage.
    pub token: Option<String>,
    pub token_present: bool,
    pub api_base: Option<String>,
    pub gateway_base: Option<String>,
}

impl AppSettings {
    pub fn load(path: &std::path::Path) -> crate::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        let settings = serde_json::from_str(&text)?;
        Ok(settings)
    }

    pub fn save(&self, path: &std::path::Path) -> crate::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_settings() {
        let dir = std::env::temp_dir().join(format!("ashcord-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.audio.noise_gate_dbfs = -35.0;
        s.appearance.density = Density::Compact;
        s.save(&path).unwrap();
        let loaded = AppSettings::load(&path).unwrap();
        assert_eq!(s, loaded);
        let _ = std::fs::remove_dir_all(dir);
    }
}
