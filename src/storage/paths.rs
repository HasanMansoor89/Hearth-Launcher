//! Filesystem directory layout and path-traversal safety helpers.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

/// Errors returned by storage path resolution and validation.
#[derive(Debug, Error)]
pub enum PathSafetyError {
    #[error("Path cannot be empty.")]
    Empty,
    #[error("Invalid filename '{0}': contains forbidden characters or reserved device name.")]
    InvalidFileName(String),
    #[error("Unsafe relative path '{0}': traversal or absolute prefix is not permitted.")]
    UnsafeRelativePath(String),
    #[error("Could not determine standard Windows application data directory.")]
    MissingAppDataDir,
    #[error("Filesystem I/O failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Managed directory tree for launcher configuration and game data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl LauncherPaths {
    /// Resolves the default Windows 11 directories (`%APPDATA%\mc-launcher` and `%LOCALAPPDATA%\mc-launcher`).
    pub fn detect_default() -> Result<Self, PathSafetyError> {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .ok_or(PathSafetyError::MissingAppDataDir)?;
        let local_appdata = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| appdata.clone());

        Ok(Self {
            config_dir: appdata.join("mc-launcher"),
            data_dir: local_appdata.join("mc-launcher"),
        })
    }

    pub fn with_roots(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            config_dir,
            data_dir,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn accounts_file(&self) -> PathBuf {
        self.config_dir.join("accounts.json")
    }

    pub fn instances_file(&self) -> PathBuf {
        self.config_dir.join("instances.json")
    }

    pub fn versions_dir(&self) -> PathBuf {
        self.data_dir.join("versions")
    }

    pub fn libraries_dir(&self) -> PathBuf {
        self.data_dir.join("libraries")
    }

    pub fn assets_dir(&self) -> PathBuf {
        self.data_dir.join("assets")
    }

    pub fn instances_dir(&self) -> PathBuf {
        self.data_dir.join("instances")
    }

    pub fn runtimes_dir(&self) -> PathBuf {
        self.data_dir.join("runtimes")
    }

    pub fn updates_dir(&self) -> PathBuf {
        self.data_dir.join("updates")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// Creates all required configuration and data directories if absent.
    pub fn ensure_directories(&self) -> Result<(), PathSafetyError> {
        for dir in [
            &self.config_dir,
            &self.data_dir,
            &self.versions_dir(),
            &self.libraries_dir(),
            &self.assets_dir(),
            &self.instances_dir(),
            &self.runtimes_dir(),
            &self.updates_dir(),
            &self.logs_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Validates a single folder/file segment so it is safe on Windows filesystems.
pub fn sanitize_segment(name: &str) -> Result<String, PathSafetyError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(PathSafetyError::InvalidFileName(name.to_string()));
    }

    let forbidden = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    if trimmed
        .chars()
        .any(|c| c.is_control() || forbidden.contains(&c))
    {
        return Err(PathSafetyError::InvalidFileName(name.to_string()));
    }
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return Err(PathSafetyError::InvalidFileName(name.to_string()));
    }

    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        return Err(PathSafetyError::InvalidFileName(name.to_string()));
    }

    Ok(trimmed.to_string())
}

/// Resolves a relative path inside `base`, rejecting any traversal or absolute prefixes.
pub fn resolve_safe_child(base: &Path, relative: &Path) -> Result<PathBuf, PathSafetyError> {
    if relative.as_os_str().is_empty() {
        return Err(PathSafetyError::Empty);
    }

    let mut result = base.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => result.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PathSafetyError::UnsafeRelativePath(
                    relative.display().to_string(),
                ));
            }
        }
    }
    Ok(result)
}

/// Opens a directory in Windows File Explorer.
#[cfg(windows)]
pub fn open_directory_in_shell(path: &Path) -> Result<(), PathSafetyError> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let op: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `op` and `target` are valid null-terminated UTF-16 strings for this call.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc as isize) <= 32 {
        return Err(PathSafetyError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn open_directory_in_shell(_path: &Path) -> Result<(), PathSafetyError> {
    Err(PathSafetyError::MissingAppDataDir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_reserved_names() {
        let base = Path::new("C:\\launcher\\instances");
        assert!(resolve_safe_child(base, Path::new("..\\evil.jar")).is_err());
        assert!(resolve_safe_child(base, Path::new("C:\\Windows\\System32")).is_err());
        assert!(resolve_safe_child(base, Path::new("\\rooted\\file")).is_err());
        assert_eq!(
            resolve_safe_child(base, Path::new("pack/mods/fabric.jar")).unwrap(),
            base.join("pack").join("mods").join("fabric.jar")
        );

        assert!(sanitize_segment("CON").is_err());
        assert!(sanitize_segment("bad:name").is_err());
        assert!(sanitize_segment("Vanilla 1.21.4").is_ok());
    }
}
