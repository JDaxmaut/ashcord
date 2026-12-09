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
    /// Discord account token. It is hydrated from the OS credential vault at
    /// startup and deliberately never serialized into `settings.json`; the
    /// field only stays deserializable so old plaintext files migrate instead
    /// of logging the user out.
    #[serde(skip_serializing)]
    pub token: Option<String>,
    pub token_present: bool,
    pub api_base: Option<String>,
    pub gateway_base: Option<String>,
}

impl AppSettings {
    /// Read settings from disk. Pure and side-effect free: the OS vault is not
    /// touched, so tests and tools can inspect the file directly.
    pub fn load(path: &std::path::Path) -> crate::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        let settings = serde_json::from_str(&text)?;
        Ok(settings)
    }

    /// Read settings and hydrate the Discord token from the OS vault, migrating
    /// any legacy plaintext token out of `settings.json` on first launch.
    pub fn load_with_secrets(path: &std::path::Path) -> crate::Result<Self> {
        let mut settings = Self::load(path)?;

        // One-time migration: older builds wrote the token as plaintext JSON.
        // Move it into the OS vault and immediately rewrite the file without it.
        if let Some(token) = settings
            .discord
            .token
            .clone()
            .filter(|token| !token.trim().is_empty())
        {
            match crate::secrets::store_token(&token) {
                Ok(()) => {
                    settings.discord.token = None;
                    settings.discord.token_present = true;
                    // Ignore write errors here: the token now lives in the vault,
                    // and a failed rewrite only means the plaintext lingers until
                    // the next successful save.
                    let _ = settings.save(path);
                    settings.discord.token = Some(token);
                }
                Err(error) => {
                    tracing::warn!("could not migrate Discord token to OS vault: {error}");
                }
            }
        }

        if settings.discord.token.is_none() {
            settings.hydrate_token()?;
        }

        Ok(settings)
    }

    /// Load the token from the OS vault into memory and refresh `token_present`.
    pub fn hydrate_token(&mut self) -> crate::Result<()> {
        self.discord.token = crate::secrets::load_token()?;
        self.discord.token_present = self.discord.token.is_some();
        Ok(())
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

    /// Regression: the Discord token must never be written to settings.json.
    #[test]
    fn token_is_not_serialized_to_disk() {
        let dir = std::env::temp_dir().join(format!("ashcord-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        s.discord.token = Some("super-secret-token-value".to_string());
        s.discord.token_present = true;
        s.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("super-secret-token-value"),
            "token leaked into settings.json: {text}"
        );
        assert!(!text.contains("\"token\""), "token field was serialized");

        // Old plaintext files still deserialize so migration can pick them up.
        std::fs::write(
            &path,
            r#"{"discord":{"token":"legacy-plaintext-token","token_present":true}}"#,
        )
        .unwrap();
        let legacy = AppSettings::load(&path).unwrap();
        assert_eq!(
            legacy.discord.token.as_deref(),
            Some("legacy-plaintext-token")
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
