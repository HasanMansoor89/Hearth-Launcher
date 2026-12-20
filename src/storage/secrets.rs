//! OS-backed credential storage (Windows Credential Manager) and in-memory test store.

use std::collections::HashMap;
use std::sync::Mutex;

use thiserror::Error;

/// Errors returned by secret storage backends.
#[derive(Debug, Error)]
pub enum SecretError {
    #[error("Credential key cannot be empty.")]
    EmptyKey,
    #[error("OS credential store operation failed: {0}")]
    OsError(String),
    #[error("UTF-8 decoding failed for stored credential.")]
    InvalidUtf8,
}

/// Abstraction for storing OAuth tokens and third-party API keys outside plain JSON.
pub trait SecretStore: Send + Sync {
    fn get_secret(&self, target: &str) -> Result<Option<String>, SecretError>;
    fn set_secret(&self, target: &str, value: &str) -> Result<(), SecretError>;
    fn delete_secret(&self, target: &str) -> Result<(), SecretError>;
}

/// Windows Credential Manager (`CredReadW` / `CredWriteW` / `CredDeleteW`) backend.
#[derive(Debug, Default)]
pub struct WindowsCredentialStore;

#[cfg(windows)]
impl SecretStore for WindowsCredentialStore {
    fn get_secret(&self, target: &str) -> Result<Option<String>, SecretError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::Credentials::{
            CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
        };

        if target.trim().is_empty() {
            return Err(SecretError::EmptyKey);
        }

        let target_w: Vec<u16> = OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();

        // SAFETY: `target_w` is null-terminated and `cred_ptr` receives a Windows-allocated
        // `CREDENTIALW` freed below via `CredFree`.
        let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            // ERROR_NOT_FOUND (1168)
            if err.raw_os_error() == Some(1168) {
                return Ok(None);
            }
            return Err(SecretError::OsError(err.to_string()));
        }

        // SAFETY: `cred_ptr` is non-null on success and points to valid `CREDENTIALW` fields.
        unsafe {
            let cred = &*cred_ptr;
            let result = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                Ok(Some(String::new()))
            } else {
                let bytes = std::slice::from_raw_parts(
                    cred.CredentialBlob,
                    cred.CredentialBlobSize as usize,
                );
                String::from_utf8(bytes.to_vec())
                    .map(Some)
                    .map_err(|_| SecretError::InvalidUtf8)
            };
            CredFree(cred_ptr as *const _);
            result
        }
    }

    fn set_secret(&self, target: &str, value: &str) -> Result<(), SecretError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
        };

        if target.trim().is_empty() {
            return Err(SecretError::EmptyKey);
        }

        let mut target_w: Vec<u16> = OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut blob = value.as_bytes().to_vec();

        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: std::ptr::null_mut(),
        };

        // SAFETY: All pointers in `cred` stay valid for the duration of `CredWriteW`.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            return Err(SecretError::OsError(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        Ok(())
    }

    fn delete_secret(&self, target: &str) -> Result<(), SecretError> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};

        if target.trim().is_empty() {
            return Err(SecretError::EmptyKey);
        }

        let target_w: Vec<u16> = OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `target_w` is a valid null-terminated UTF-16 string.
        let ok = unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(1168) {
                return Ok(());
            }
            return Err(SecretError::OsError(err.to_string()));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
impl SecretStore for WindowsCredentialStore {
    fn get_secret(&self, _target: &str) -> Result<Option<String>, SecretError> {
        Err(SecretError::OsError(String::from(
            "Windows Credential Manager unavailable on non-Windows",
        )))
    }

    fn set_secret(&self, _target: &str, _value: &str) -> Result<(), SecretError> {
        Err(SecretError::OsError(String::from(
            "Windows Credential Manager unavailable on non-Windows",
        )))
    }

    fn delete_secret(&self, _target: &str) -> Result<(), SecretError> {
        Err(SecretError::OsError(String::from(
            "Windows Credential Manager unavailable on non-Windows",
        )))
    }
}

/// Thread-safe in-memory secret store for isolated unit tests.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    entries: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecretStore {
    fn get_secret(&self, target: &str) -> Result<Option<String>, SecretError> {
        if target.trim().is_empty() {
            return Err(SecretError::EmptyKey);
        }
        Ok(self.entries.lock().unwrap().get(target).cloned())
    }

    fn set_secret(&self, target: &str, value: &str) -> Result<(), SecretError> {
        if target.trim().is_empty() {
            return Err(SecretError::EmptyKey);
        }
        self.entries
            .lock()
            .unwrap()
            .insert(target.to_string(), value.to_string());
        Ok(())
    }

    fn delete_secret(&self, target: &str) -> Result<(), SecretError> {
        if target.trim().is_empty() {
            return Err(SecretError::EmptyKey);
        }
        self.entries.lock().unwrap().remove(target);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secret_store_roundtrip() {
        let store = MemorySecretStore::default();
        assert_eq!(store.get_secret("mc-launcher/test").unwrap(), None);
        store.set_secret("mc-launcher/test", "secret-val").unwrap();
        assert_eq!(
            store.get_secret("mc-launcher/test").unwrap(),
            Some("secret-val".to_string())
        );
        store.delete_secret("mc-launcher/test").unwrap();
        assert_eq!(store.get_secret("mc-launcher/test").unwrap(), None);
    }
}
