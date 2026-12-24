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
    /// Resolves the default Windows 11 directory (`%APPDATA%\.hearth-launcher`).
    pub fn detect_default() -> Result<Self, PathSafetyError> {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .ok_or(PathSafetyError::MissingAppDataDir)?;
        let root = appdata.join(".hearth-launcher");

        Ok(Self {
            config_dir: root.clone(),
            data_dir: root,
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

    pub fn shared_dir(&self) -> PathBuf {
        self.data_dir.join("shared")
    }

    pub fn shared_saves_dir(&self) -> PathBuf {
        self.shared_dir().join("saves")
    }

    pub fn shared_servers_dat(&self) -> PathBuf {
        self.shared_dir().join("servers.dat")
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
            &self.shared_dir(),
            &self.shared_saves_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Migrates legacy `%APPDATA%\mc-launcher` and `%LOCALAPPDATA%\mc-launcher` into
/// `%APPDATA%\.hearth-launcher` non-destructively on first launch.
pub fn migrate_legacy_mc_launcher(paths: &LauncherPaths) {
    let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) else {
        return;
    };
    let local_appdata = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| appdata.clone());

    let legacy_config = appdata.join("mc-launcher");
    let legacy_data = local_appdata.join("mc-launcher");

    if let Err(err) = migrate_from_legacy_roots(paths, &legacy_config, &legacy_data) {
        tracing::warn!(%err, "Legacy mc-launcher migration encountered an error");
    }
}

/// Non-destructively copies legacy configuration and data roots into `paths`,
/// rewriting managed instance paths and legacy data directory overrides.
pub fn migrate_from_legacy_roots(
    paths: &LauncherPaths,
    legacy_config: &Path,
    legacy_data: &Path,
) -> std::io::Result<()> {
    paths
        .ensure_directories()
        .map_err(|err| std::io::Error::other(err.to_string()))?;

    let marker = paths.config_dir.join(".migrated_from_mc_launcher");
    if marker.exists() {
        return Ok(());
    }

    if !legacy_config.exists() && !legacy_data.exists() {
        return Ok(());
    }

    if legacy_config.exists() && !paths_equal_ci(legacy_config, &paths.config_dir) {
        copy_missing_dir_contents(legacy_config, &paths.config_dir)?;
    }
    if legacy_data.exists() && !paths_equal_ci(legacy_data, &paths.data_dir) {
        copy_missing_dir_contents(legacy_data, &paths.data_dir)?;
    }

    let instances_file = paths.instances_file();
    if instances_file.exists()
        && let Ok(mut registry) = crate::instances::InstanceRegistry::load(&instances_file)
    {
        let legacy_instances = legacy_data.join("instances");
        let new_instances = paths.instances_dir();
        let mut changed = false;

        for inst in &mut registry.instances {
            if matches!(
                inst.storage_mode,
                crate::instances::InstanceStorageMode::ManagedCopy
            ) && let Some(rel) = strip_prefix_ci(&inst.game_dir, &legacy_instances)
            {
                inst.game_dir = new_instances.join(rel);
                changed = true;
            }
        }

        if changed {
            let _ = registry.save(&instances_file);
        }
    }

    let settings_file = paths.settings_file();
    if settings_file.exists()
        && let Ok(outcome) = crate::storage::json::load_json_or_recover::<
            crate::storage::json::LauncherSettings,
        >(&settings_file)
    {
        let mut settings = outcome.into_value();
        if let Some(ref custom_data_dir) = settings.game_data_dir
            && (paths_equal_ci(custom_data_dir, legacy_data)
                || strip_prefix_ci(custom_data_dir, legacy_data).is_some())
        {
            settings.game_data_dir = None;
            let _ = crate::storage::json::save_json_atomic(&settings_file, &settings);
        }
    }

    std::fs::write(&marker, b"migrated_from_mc_launcher\n")?;
    Ok(())
}

fn copy_missing_dir_contents(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        if file_type.is_symlink() || crate::instances::is_junction_or_symlink(&src_path) {
            continue;
        }
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_missing_dir_contents(&src_path, &dst_path)?;
        } else if file_type.is_file() && !dst_path.exists() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn paths_equal_ci(a: &Path, b: &Path) -> bool {
    normalize_for_compare(a) == normalize_for_compare(b)
}

fn strip_prefix_ci(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let norm_path = normalize_for_compare(path);
    let norm_prefix = normalize_for_compare(prefix);
    if !norm_prefix.is_empty() && norm_path.starts_with(&norm_prefix) {
        let rest = norm_path[norm_prefix.len()..].trim_start_matches(['\\', '/']);
        if rest.is_empty() {
            return Some(PathBuf::new());
        }
        return Some(PathBuf::from(rest));
    }
    None
}

fn normalize_for_compare(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let stripped = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    stripped.trim_end_matches('\\').to_ascii_lowercase()
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    use crate::instances::{InstanceConfig, InstanceRegistry, InstanceStorageMode, LoaderSpec};
    use crate::storage::json::{LauncherSettings, load_json_or_recover, save_json_atomic};
    use uuid::Uuid;

    #[test]
    fn migration_copies_legacy_data_and_rewrites_managed_paths() {
        let root = std::env::temp_dir().join(format!("hearth_mig_{}", Uuid::new_v4().simple()));
        let legacy_cfg = root.join("Roaming").join("mc-launcher");
        let legacy_data = root.join("Local").join("mc-launcher");
        let target_root = root.join("Roaming").join(".hearth-launcher");
        let external_dir = root.join("ExternalMC");

        std::fs::create_dir_all(legacy_cfg.clone()).unwrap();
        std::fs::create_dir_all(legacy_data.join("instances").join("surv").join("mods")).unwrap();
        std::fs::create_dir_all(&external_dir).unwrap();
        std::fs::write(
            legacy_data
                .join("instances")
                .join("surv")
                .join("mods")
                .join("mod.jar"),
            b"jar",
        )
        .unwrap();

        let registry = InstanceRegistry {
            instances: vec![
                InstanceConfig {
                    id: "inst_1".to_string(),
                    name: "Survival".to_string(),
                    minecraft_version: "1.21.4".to_string(),
                    loader: LoaderSpec::Vanilla,
                    java_executable: None,
                    memory_mb: None,
                    jvm_args: None,
                    storage_mode: InstanceStorageMode::ManagedCopy,
                    game_dir: legacy_data.join("instances").join("surv"),
                    created_at_epoch: 10,
                    shared_data: None,
                },
                InstanceConfig {
                    id: "inst_ext".to_string(),
                    name: "External".to_string(),
                    minecraft_version: "1.21.4".to_string(),
                    loader: LoaderSpec::Vanilla,
                    java_executable: None,
                    memory_mb: None,
                    jvm_args: None,
                    storage_mode: InstanceStorageMode::ExternalReference {
                        original_path: external_dir.clone(),
                    },
                    game_dir: external_dir.clone(),
                    created_at_epoch: 11,
                    shared_data: None,
                },
            ],
            ..Default::default()
        };
        registry.save(&legacy_cfg.join("instances.json")).unwrap();

        let legacy_settings = LauncherSettings {
            game_data_dir: Some(legacy_data.clone()),
            ..Default::default()
        };
        save_json_atomic(&legacy_cfg.join("settings.json"), &legacy_settings).unwrap();

        let new_paths = LauncherPaths::with_roots(target_root.clone(), target_root.clone());
        migrate_from_legacy_roots(&new_paths, &legacy_cfg, &legacy_data).unwrap();

        // Legacy data remains intact
        assert!(
            legacy_data
                .join("instances")
                .join("surv")
                .join("mods")
                .join("mod.jar")
                .exists()
        );
        // Copied to .hearth-launcher
        assert!(
            new_paths
                .instances_dir()
                .join("surv")
                .join("mods")
                .join("mod.jar")
                .exists()
        );
        assert!(target_root.join(".migrated_from_mc_launcher").exists());

        let migrated_reg = InstanceRegistry::load(&new_paths.instances_file()).unwrap();
        assert_eq!(
            migrated_reg.instances[0].game_dir,
            new_paths.instances_dir().join("surv")
        );
        assert_eq!(migrated_reg.instances[1].game_dir, external_dir);

        let migrated_settings: LauncherSettings = load_json_or_recover(&new_paths.settings_file())
            .unwrap()
            .into_value();
        assert_eq!(migrated_settings.game_data_dir, None);

        let _ = std::fs::remove_dir_all(&root);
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
