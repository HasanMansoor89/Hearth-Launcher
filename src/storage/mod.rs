//! Local persistence, filesystem paths, atomic JSON config, and OS credential store.

pub mod json;
pub mod paths;
pub mod secrets;

pub use json::{
    JsonStorageError, LauncherSettings, LoadOutcome, SETTINGS_SCHEMA_VERSION, load_json_or_recover,
    save_json_atomic,
};
pub use paths::{
    LauncherPaths, PathSafetyError, migrate_legacy_mc_launcher, open_directory_in_shell,
    resolve_safe_child, sanitize_segment,
};
pub use secrets::{MemorySecretStore, SecretError, SecretStore, WindowsCredentialStore};
