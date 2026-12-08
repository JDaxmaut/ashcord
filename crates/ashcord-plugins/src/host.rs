use crate::{PluginManifest, PluginPermissions, PluginRecord, PluginUiContribution, Result};

/// Host-side API exposed to plugins (capability-checked).
///
/// MVP: records contributions and validates permissions; execution sandbox hooks are
/// in place for WASM/native backends. This keeps the boundary explicit and safe.
#[derive(Default)]
pub struct PluginHost {
    contributions: Vec<PluginUiContribution>,
}

impl PluginHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, record: &PluginRecord) -> Result<()> {
        let manifest = &record.manifest;
        manifest.validate()?;
        self.contributions.push(PluginUiContribution {
            plugin_id: manifest.id.clone(),
            settings_panel: manifest
                .permissions
                .ui_panels
                .then(|| format!("{} settings", manifest.name)),
            toolbar_buttons: Vec::new(),
            context_menu_items: Vec::new(),
        });
        Ok(())
    }

    pub fn can(&self, manifest: &PluginManifest, permission: Permission) -> bool {
        permission.is_granted(&manifest.permissions)
    }

    pub fn contributions(&self) -> &[PluginUiContribution] {
        &self.contributions
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Permission {
    ReadMessages,
    ModifyMessages,
    UiPanels,
    Commands,
    Network,
    Filesystem,
}

impl Permission {
    fn is_granted(self, p: &PluginPermissions) -> bool {
        match self {
            Permission::ReadMessages => p.read_messages,
            Permission::ModifyMessages => p.modify_messages,
            Permission::UiPanels => p.ui_panels,
            Permission::Commands => p.commands,
            Permission::Network => p.network,
            Permission::Filesystem => p.filesystem,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PluginKind, PluginState};
    use std::path::PathBuf;

    #[test]
    fn capability_check() {
        let manifest = PluginManifest {
            id: "x".into(),
            name: "X".into(),
            version: "0.1.0".into(),
            api_version: 1,
            description: "".into(),
            kind: PluginKind::Declarative,
            permissions: PluginPermissions {
                ui_panels: true,
                ..Default::default()
            },
            entry: None,
        };
        let host = PluginHost::new();
        assert!(host.can(&manifest, Permission::UiPanels));
        assert!(!host.can(&manifest, Permission::Network));
    }

    #[test]
    fn registers_contribution() {
        let mut host = PluginHost::new();
        let record = PluginRecord {
            manifest: PluginManifest {
                id: "demo".into(),
                name: "Demo".into(),
                version: "0.1.0".into(),
                api_version: 1,
                description: "".into(),
                kind: PluginKind::Declarative,
                permissions: PluginPermissions {
                    ui_panels: true,
                    ..Default::default()
                },
                entry: None,
            },
            path: PathBuf::from("."),
            state: PluginState::Enabled,
            last_error: None,
            log: vec![],
        };
        host.register(&record).unwrap();
        assert_eq!(host.contributions().len(), 1);
    }
}
