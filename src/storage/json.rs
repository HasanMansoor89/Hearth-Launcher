//! Atomic JSON persistence, schema validation, and graceful corrupt-file recovery.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;

/// Current configuration schema version.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

/// Errors returned during JSON persistence.
#[derive(Debug, Error)]
pub enum JsonStorageError {
    #[error("JSON serialization/deserialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("Filesystem I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Outcome of loading a JSON file with automatic corrupt-file recovery.
#[derive(Debug, Clone)]
pub enum LoadOutcome<T> {
    Loaded(T),
    DefaultMissing(T),
    RecoveredCorrupt {
        value: T,
        backup_path: Option<PathBuf>,
        reason: String,
    },
}

impl<T> LoadOutcome<T> {
    pub fn into_value(self) -> T {
        match self {
            Self::Loaded(v) | Self::DefaultMissing(v) | Self::RecoveredCorrupt { value: v, .. } => {
                v
            }
        }
    }
}

/// Reads and validates JSON from `path`, recovering to `T::default()` if missing or malformed.
pub fn load_json_or_recover<T>(path: &Path) -> Result<LoadOutcome<T>, JsonStorageError>
where
    T: DeserializeOwned + Default,
{
    match std::fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<T>(&raw) {
            Ok(parsed) => Ok(LoadOutcome::Loaded(parsed)),
            Err(err) => {
                let backup_path = backup_corrupt_file(path);
                tracing::warn!(
                    path = %path.display(),
                    backup = ?backup_path,
                    error = %err,
                    "Malformed JSON detected; recovered with defaults"
                );
                Ok(LoadOutcome::RecoveredCorrupt {
                    value: T::default(),
                    backup_path,
                    reason: err.to_string(),
                })
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(LoadOutcome::DefaultMissing(T::default()))
        }
        Err(err) => Err(JsonStorageError::Io(err)),
    }
}

fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_name = path.file_name()?.to_string_lossy();
    let backup = path.with_file_name(format!("{file_name}.corrupt.{ts}.bak"));
    std::fs::rename(path, &backup).ok().map(|()| backup)
}

/// Writes `value` as pretty JSON using a temporary file and atomic rename.
pub fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), JsonStorageError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let bytes = serde_json::to_vec_pretty(value)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("data.json"));
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{pid}.{nanos}"));

    {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(JsonStorageError::Io(err));
    }

    Ok(())
}

/// Persisted launcher settings stored in `settings.json` (never contains secrets).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LauncherSettings {
    pub schema_version: u32,
    pub game_data_dir: Option<PathBuf>,
    pub default_memory_mb: u32,
    pub default_jvm_args: String,
    pub layout_mode: String,
    pub azure_client_id: Option<String>,
    pub update_manifest_url: Option<String>,
    pub update_public_key_hex: Option<String>,
    pub offline_setup_acknowledged: bool,
    pub enable_rust_chunk_accel: bool,
    pub enable_generational_zgc: bool,
    pub rust_accel_dir: Option<PathBuf>,
    pub multi_instance_optimize: bool,
    pub throttle_background_instances: bool,
    pub minimize_on_launch: bool,
    pub setup_completed: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            game_data_dir: None,
            default_memory_mb: 2048,
            default_jvm_args: String::from("-XX:+UseG1GC"),
            layout_mode: String::from("Auto"),
            azure_client_id: None,
            update_manifest_url: None,
            update_public_key_hex: None,
            offline_setup_acknowledged: false,
            enable_rust_chunk_accel: true,
            enable_generational_zgc: true,
            rust_accel_dir: None,
            multi_instance_optimize: true,
            throttle_background_instances: true,
            minimize_on_launch: false,
            setup_completed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("hearth_launcher_test_{name}_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_overwrites_and_reads_back() {
        let dir = temp_dir("atomic");
        let file = dir.join("settings.json");

        let mut settings = LauncherSettings {
            default_memory_mb: 4096,
            ..Default::default()
        };
        save_json_atomic(&file, &settings).unwrap();

        settings.default_memory_mb = 6144;
        save_json_atomic(&file, &settings).unwrap();

        let loaded: LoadOutcome<LauncherSettings> = load_json_or_recover(&file).unwrap();
        assert_eq!(loaded.into_value().default_memory_mb, 6144);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_json_recovers_to_default_and_backs_up() {
        let dir = temp_dir("corrupt");
        let file = dir.join("settings.json");
        std::fs::write(&file, "{ not valid json !!!").unwrap();

        let outcome: LoadOutcome<LauncherSettings> = load_json_or_recover(&file).unwrap();
        match outcome {
            LoadOutcome::RecoveredCorrupt {
                value, backup_path, ..
            } => {
                assert_eq!(value, LauncherSettings::default());
                assert!(backup_path.is_some_and(|p| p.exists()));
            }
            other => panic!("expected RecoveredCorrupt, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
