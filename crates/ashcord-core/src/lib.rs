use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub mod discord;
pub mod events;
pub mod gateway;
pub mod rest;
pub mod secrets;
pub mod settings;
pub mod theme;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("toml decode error: {0}")]
    TomlDecode(#[from] toml::de::Error),
    #[error("toml encode error: {0}")]
    TomlEncode(#[from] toml::ser::Error),
    #[error("channel send error")]
    ChannelSend,
    #[error("{0}")]
    Message(String),
}

impl<T> From<crossbeam_channel::SendError<T>> for Error {
    fn from(_: crossbeam_channel::SendError<T>) -> Self {
        Self::ChannelSend
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppPaths {
    pub root: PathBuf,
    pub settings_file: PathBuf,
    pub themes_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub images_cache_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self> {
        let base = directories::ProjectDirs::from("dev", "ashcord", "Ashcord")
            .map(|d| d.config_dir().to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let root = base;
        let settings_file = root.join("settings.json");
        let themes_dir = root.join("themes");
        let plugins_dir = root.join("plugins");
        let logs_dir = root.join("logs");
        let cache_dir = root.join("cache");
        let images_cache_dir = cache_dir.join("images");
        for dir in [
            &root,
            &themes_dir,
            &plugins_dir,
            &logs_dir,
            &cache_dir,
            &images_cache_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(Self {
            root,
            settings_file,
            themes_dir,
            plugins_dir,
            logs_dir,
            cache_dir,
            images_cache_dir,
        })
    }
}
