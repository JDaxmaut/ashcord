use crate::{Error, PluginManifest, PluginRecord, PluginState, Result};
use parking_lot::RwLock;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default, Clone)]
pub struct PluginManager {
    plugins: Arc<RwLock<Vec<PluginRecord>>>,
    plugins_dir: PathBuf,
}

impl PluginManager {
    pub fn new(plugins_dir: PathBuf) -> Self {
        Self {
            plugins: Arc::new(RwLock::new(Vec::new())),
            plugins_dir,
        }
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn scan(&self) -> Result<usize> {
        std::fs::create_dir_all(&self.plugins_dir)?;
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&self.plugins_dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let manifest_path = [
                "plugin.toml",
                "plugin.json",
                "manifest.toml",
                "manifest.json",
            ]
            .into_iter()
            .map(|name| path.join(name))
            .find(|p| p.exists());
            let Some(manifest_path) = manifest_path else {
                continue;
            };
            match PluginManifest::load(&manifest_path) {
                Ok(manifest) => {
                    let mut record = PluginRecord::new(manifest, path.clone());
                    record.push_log(format!("Discovered manifest {}", manifest_path.display()));
                    found.push(record);
                }
                Err(e) => {
                    let mut record = PluginRecord::new(
                        PluginManifest {
                            id: path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("invalid")
                                .to_string(),
                            name: "Invalid plugin".to_string(),
                            version: "0.0.0".to_string(),
                            api_version: 1,
                            description: "Failed to load manifest".to_string(),
                            kind: crate::PluginKind::Declarative,
                            permissions: Default::default(),
                            entry: None,
                        },
                        path.clone(),
                    );
                    record.state = PluginState::Error;
                    record.last_error = Some(e.to_string());
                    record.push_log(format!("Manifest load error: {e}"));
                    found.push(record);
                }
            }
        }

        let mut plugins = self.plugins.write();
        // Preserve enabled state for already-known plugins.
        for new in &mut found {
            if let Some(old) = plugins.iter().find(|p| p.manifest.id == new.manifest.id) {
                if matches!(old.state, PluginState::Enabled | PluginState::Disabled) {
                    new.state = old.state.clone();
                }
                new.log = old.log.clone();
                if new.last_error.is_none() {
                    new.last_error = old.last_error.clone();
                }
            }
        }
        let count = found.len();
        *plugins = found;
        Ok(count)
    }

    pub fn list(&self) -> Vec<PluginRecord> {
        self.plugins.read().clone()
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<PluginRecord> {
        let mut plugins = self.plugins.write();
        let Some(plugin) = plugins.iter_mut().find(|p| p.manifest.id == id) else {
            return Err(Error::NotFound(id.to_string()));
        };
        if matches!(plugin.state, PluginState::Error) {
            return Err(Error::Runtime(
                "plugin has an error; fix manifest before enabling".into(),
            ));
        }
        plugin.state = if enabled {
            PluginState::Enabled
        } else {
            PluginState::Disabled
        };
        plugin.push_log(if enabled {
            "Enabled by user".to_string()
        } else {
            "Disabled by user".to_string()
        });
        Ok(plugin.clone())
    }

    pub fn install_from_folder(&self, source: &Path) -> Result<PluginRecord> {
        let manifest_path = [
            "plugin.toml",
            "plugin.json",
            "manifest.toml",
            "manifest.json",
        ]
        .into_iter()
        .map(|name| source.join(name))
        .find(|p| p.exists())
        .ok_or_else(|| Error::InvalidManifest("missing plugin manifest".into()))?;
        let manifest = PluginManifest::load(&manifest_path)?;
        let dest = self.plugins_dir.join(&manifest.id);
        if dest.exists() {
            std::fs::remove_dir_all(&dest)?;
        }
        copy_dir_recursive(source, &dest)?;
        self.scan()?;
        self.list()
            .into_iter()
            .find(|p| p.manifest.id == manifest.id)
            .ok_or(Error::NotFound(manifest.id.clone()))
    }

    pub fn reload(&self, id: &str) -> Result<PluginRecord> {
        let (path, was_enabled) = {
            let plugins = self.plugins.read();
            let plugin = plugins
                .iter()
                .find(|p| p.manifest.id == id)
                .ok_or_else(|| Error::NotFound(id.to_string()))?;
            (
                plugin.path.clone(),
                matches!(plugin.state, PluginState::Enabled),
            )
        };
        let manifest_path = [
            "plugin.toml",
            "plugin.json",
            "manifest.toml",
            "manifest.json",
        ]
        .into_iter()
        .map(|name| path.join(name))
        .find(|p| p.exists())
        .ok_or_else(|| Error::InvalidManifest("missing plugin manifest".into()))?;
        let manifest = PluginManifest::load(&manifest_path)?;
        let mut plugins = self.plugins.write();
        let plugin = plugins
            .iter_mut()
            .find(|p| p.manifest.id == id)
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        plugin.manifest = manifest;
        plugin.last_error = None;
        plugin.state = if was_enabled {
            PluginState::Enabled
        } else {
            PluginState::Disabled
        };
        plugin.push_log("Reloaded manifest".to_string());
        Ok(plugin.clone())
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let dest_path = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &dest_path)?;
        } else {
            std::fs::copy(&path, &dest_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PluginKind, PluginPermissions};

    #[test]
    fn scans_and_enables_plugin() {
        let root = std::env::temp_dir().join(format!("ashcord-plugins-{}", uuid::Uuid::new_v4()));
        let plugins_dir = root.join("plugins");
        let plugin_dir = plugins_dir.join("demo");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let manifest = r#"{
  "id": "demo",
  "name": "Demo Plugin",
  "version": "0.1.0",
  "api_version": 1,
  "description": "demo",
  "kind": "declarative",
  "permissions": { "ui_panels": true }
}"#;
        std::fs::write(plugin_dir.join("plugin.json"), manifest).unwrap();

        let manager = PluginManager::new(plugins_dir);
        let count = manager.scan().unwrap();
        assert_eq!(count, 1);
        let record = manager.set_enabled("demo", true).unwrap();
        assert!(matches!(record.state, PluginState::Enabled));
        assert_eq!(record.manifest.kind, PluginKind::Declarative);
        assert!(record.manifest.permissions.ui_panels);
        assert!(!record.manifest.permissions.network);

        let _ = std::fs::remove_dir_all(root);
    }
}
