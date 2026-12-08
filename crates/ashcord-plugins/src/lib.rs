use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub mod host;
pub mod manager;

pub use manager::PluginManager;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("toml decode error: {0}")]
    TomlDecode(#[from] toml::de::Error),
    #[error("manifest invalid: {0}")]
    InvalidManifest(String),
    #[error("plugin not found: {0}")]
    NotFound(String),
    #[error("runtime error: {0}")]
    Runtime(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    /// Declarative plugin: theme/snippets/metadata only (safe, no code).
    Declarative,
    /// WASM sandbox module (planned/limited MVP execution).
    Wasm,
    /// Native dynamic library with versioned ABI (trusted, future).
    Native,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct PluginPermissions {
    pub read_messages: bool,
    pub modify_messages: bool,
    pub ui_panels: bool,
    pub commands: bool,
    pub network: bool,
    pub filesystem: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api_version: u32,
    pub description: String,
    #[serde(default = "default_kind")]
    pub kind: PluginKind,
    #[serde(default)]
    pub permissions: PluginPermissions,
    /// Entry file relative to plugin dir (module.wasm / plugin.dll / etc.)
    #[serde(default)]
    pub entry: Option<String>,
}

fn default_kind() -> PluginKind {
    PluginKind::Declarative
}

impl PluginManifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let manifest: Self = match ext {
            "toml" => toml::from_str(&text)?,
            _ => serde_json::from_str(&text)?,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<()> {
        if self.id.trim().is_empty() || self.name.trim().is_empty() {
            return Err(Error::InvalidManifest("id and name are required".into()));
        }
        if self.api_version != 1 {
            return Err(Error::InvalidManifest(format!(
                "unsupported api_version {}, expected 1",
                self.api_version
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    Discovered,
    Enabled,
    Disabled,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRecord {
    pub manifest: PluginManifest,
    pub path: PathBuf,
    pub state: PluginState,
    pub last_error: Option<String>,
    pub log: Vec<String>,
}

impl PluginRecord {
    pub fn new(manifest: PluginManifest, path: PathBuf) -> Self {
        Self {
            manifest,
            path,
            state: PluginState::Discovered,
            last_error: None,
            log: Vec::new(),
        }
    }

    pub fn push_log(&mut self, line: impl Into<String>) {
        let line = line.into();
        tracing::info!(plugin = %self.manifest.id, "{line}");
        self.log.push(line);
        if self.log.len() > 200 {
            let drain = self.log.len() - 200;
            self.log.drain(0..drain);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginUiContribution {
    pub plugin_id: String,
    pub settings_panel: Option<String>,
    pub toolbar_buttons: Vec<String>,
    pub context_menu_items: Vec<String>,
}
