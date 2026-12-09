//! OS-backed secret storage for credentials that must never be written to
//! `settings.json` in plain text.
//!
//! On Windows this uses the Credential Manager (DPAPI-encrypted, per-user).
//! Other platforms fall back to a `0600` file under the app config directory so
//! the code still builds and tests on CI; the token is never serialized into
//! the settings file itself.

use crate::Result;

/// Vault entry name for the Discord account token.
pub const DISCORD_TOKEN: &str = "discord-token";

/// Store (or replace) a secret in the OS vault.
pub fn store(name: &str, secret: &str) -> Result<()> {
    imp::store(name, secret)
}

/// Read a secret from the OS vault. `Ok(None)` means it is not stored.
pub fn load(name: &str) -> Result<Option<String>> {
    imp::load(name)
}

/// Remove a secret. Deleting a missing entry is not an error.
pub fn delete(name: &str) -> Result<()> {
    imp::delete(name)
}

pub fn store_token(token: &str) -> Result<()> {
    store(DISCORD_TOKEN, token)
}

pub fn load_token() -> Result<Option<String>> {
    load(DISCORD_TOKEN)
}

pub fn delete_token() -> Result<()> {
    delete(DISCORD_TOKEN)
}

#[cfg(windows)]
mod imp {
    use super::Result;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND, FILETIME};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    /// Namespace prefix keeps Ashcord entries easy to find in the vault.
    const TARGET_PREFIX: &str = "dev.ashcord.Ashcord/";

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn target_name(name: &str) -> Vec<u16> {
        wide(&format!("{TARGET_PREFIX}{name}"))
    }

    fn last_error_message(context: &str) -> String {
        let code = unsafe { GetLastError() };
        format!("{context} failed with Windows error {code}")
    }

    pub fn store(name: &str, secret: &str) -> Result<()> {
        let mut target = target_name(name);
        let mut blob = secret.as_bytes().to_vec();
        let credential = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: ptr::null_mut(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: ptr::null_mut(),
            UserName: ptr::null_mut(),
        };

        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            return Err(crate::Error::Message(last_error_message(
                "Credential Manager write",
            )));
        }
        Ok(())
    }

    pub fn load(name: &str) -> Result<Option<String>> {
        let target = target_name(name);
        let mut credential: *mut CREDENTIALW = ptr::null_mut();
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(crate::Error::Message(format!(
                "Credential Manager read failed with Windows error {code}"
            )));
        }
        if credential.is_null() {
            return Ok(None);
        }

        // `CredReadW` hands ownership of the blob to the caller; it must be
        // released with `CredFree`, not `free`.
        let value = unsafe {
            let stored = &*credential;
            let bytes = std::slice::from_raw_parts(
                stored.CredentialBlob,
                stored.CredentialBlobSize as usize,
            );
            let decoded = String::from_utf8(bytes.to_vec());
            CredFree(credential as *const std::ffi::c_void);
            decoded
        }
        .map_err(|e| crate::Error::Message(format!("stored token is not valid UTF-8: {e}")))?;

        Ok(Some(value))
    }

    pub fn delete(name: &str) -> Result<()> {
        let target = target_name(name);
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Ok(());
            }
            return Err(crate::Error::Message(format!(
                "Credential Manager delete failed with Windows error {code}"
            )));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Result;
    use std::io::Write;
    use std::path::PathBuf;

    fn secret_path(name: &str) -> PathBuf {
        let base = directories::ProjectDirs::from("dev", "ashcord", "Ashcord")
            .map(|d| d.config_dir().to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        base.join("secrets").join(format!("{name}.secret"))
    }

    pub fn store(name: &str, secret: &str) -> Result<()> {
        let path = secret_path(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            restrict_permissions(parent, true)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        file.write_all(secret.as_bytes())?;
        restrict_permissions(&path, false)?;
        Ok(())
    }

    pub fn load(name: &str) -> Result<Option<String>> {
        let path = secret_path(name);
        match std::fs::read_to_string(&path) {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn delete(name: &str) -> Result<()> {
        match std::fs::remove_file(secret_path(name)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    #[cfg(unix)]
    fn restrict_permissions(path: &std::path::Path, dir: bool) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let mode = if dir { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        Ok(())
    }

    #[cfg(not(unix))]
    fn restrict_permissions(_path: &std::path::Path, _dir: bool) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end round trip through the real OS vault with a throwaway name.
    #[test]
    fn secret_round_trip() {
        let name = format!("test-secret-{}", uuid::Uuid::new_v4());
        let secret = "discord-token-test-value";

        store(&name, secret).expect("store secret");
        assert_eq!(
            load(&name).expect("load secret").as_deref(),
            Some(secret),
            "stored secret must round-trip"
        );

        delete(&name).expect("delete secret");
        assert_eq!(load(&name).expect("load after delete"), None);
        // Deleting again must stay harmless.
        delete(&name).expect("delete missing secret");
    }
}
