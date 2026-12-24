//! Isolated game instance management, non-destructive imports, and offline dependency checks.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::downloads::AssetIndexFile;
use crate::java::{JavaRuntime, select_best_runtime, validate_runtime_for_version};
use crate::storage::{
    JsonStorageError, LauncherPaths, PathSafetyError, load_json_or_recover, resolve_safe_child,
    sanitize_segment, save_json_atomic,
};
use crate::versions::{load_cached_version_metadata, version_jar_path};

#[derive(Debug, Error)]
pub enum InstanceError {
    #[error("Instance name cannot be empty.")]
    EmptyName,
    #[error("An instance named '{0}' already exists.")]
    DuplicateName(String),
    #[error("Instance '{0}' was not found.")]
    NotFound(String),
    #[error("Import source directory does not exist or is not a directory: {0}")]
    InvalidImportSource(PathBuf),
    #[error("Import source directory is not readable: {0}")]
    UnreadableImportSource(String),
    #[error("Unsafe managed directory path: {0}")]
    UnsafeManagedPath(PathBuf),
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] JsonStorageError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

/// Loader attachment metadata (expanded in Phase 4 for Fabric, Forge, NeoForge).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoaderSpec {
    #[default]
    Vanilla,
    Fabric {
        loader_version: String,
    },
    Forge {
        loader_version: String,
    },
    NeoForge {
        loader_version: String,
    },
}

impl LoaderSpec {
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Vanilla => "Vanilla",
            Self::Fabric { .. } => "Fabric",
            Self::Forge { .. } => "Forge",
            Self::NeoForge { .. } => "NeoForge",
        }
    }

    /// Returns the version profile JSON ID used in `versions/<id>/<id>.json`.
    pub fn profile_version_id(&self, mc_version: &str) -> String {
        match self {
            Self::Vanilla => mc_version.to_string(),
            Self::Fabric { loader_version } => {
                format!("fabric-loader-{loader_version}-{mc_version}")
            }
            Self::Forge { loader_version } => format!("{mc_version}-forge-{loader_version}"),
            Self::NeoForge { loader_version } => format!("neoforge-{loader_version}"),
        }
    }
}

/// Distinguishes launcher-managed directories from externally referenced directories (FR-12).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum InstanceStorageMode {
    ManagedCopy,
    ExternalReference { original_path: PathBuf },
}

impl InstanceStorageMode {
    pub const fn badge(&self) -> &'static str {
        match self {
            Self::ManagedCopy => "Managed",
            Self::ExternalReference { .. } => "External Ref",
        }
    }

    pub const fn is_external(&self) -> bool {
        matches!(self, Self::ExternalReference { .. })
    }
}

/// Isolated instance metadata persisted in `instances.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstanceConfig {
    pub id: String,
    pub name: String,
    pub minecraft_version: String,
    #[serde(default)]
    pub loader: LoaderSpec,
    #[serde(default)]
    pub java_executable: Option<PathBuf>,
    #[serde(default)]
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub jvm_args: Option<String>,
    pub storage_mode: InstanceStorageMode,
    pub game_dir: PathBuf,
    #[serde(default)]
    pub created_at_epoch: u64,
    #[serde(default)]
    pub shared_data: Option<bool>,
}

impl InstanceConfig {
    /// Returns true when worlds (`saves/`) and multiplayer servers (`servers.dat`) are shared
    /// with the launcher's central shared directory.
    /// Managed instances share by default; external reference instances remain isolated unless explicitly enabled.
    pub fn uses_shared_data(&self) -> bool {
        self.shared_data.unwrap_or(!self.storage_mode.is_external())
    }
}

/// User-selected strategy for each installation import (FR-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportStrategy {
    CopyToManagedStorage,
    ReferenceInPlace,
}

/// Non-destructive preview of an existing Minecraft directory before import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    pub source_dir: PathBuf,
    pub suggested_name: String,
    pub world_count: usize,
    pub mod_count: usize,
    pub resourcepack_count: usize,
    pub has_options_txt: bool,
    pub detected_version_hint: Option<String>,
    pub warnings: Vec<String>,
}

/// Result of verifying all cached dependencies for offline launch (FR-08).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineReadinessReport {
    pub ready: bool,
    pub missing_items: Vec<String>,
    pub warnings: Vec<String>,
}

/// Persisted registry of all launcher instances (`instances.json`).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct InstanceRegistry {
    pub schema_version: u32,
    pub active_instance_id: Option<String>,
    pub instances: Vec<InstanceConfig>,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl InstanceRegistry {
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn load(path: &Path) -> Result<Self, InstanceError> {
        let mut reg = load_json_or_recover::<Self>(path)?.into_value();
        if reg.schema_version == 0 {
            reg.schema_version = Self::SCHEMA_VERSION;
        }
        if let Some(active) = &reg.active_instance_id
            && !reg.instances.iter().any(|i| i.id == *active)
        {
            reg.active_instance_id = reg.instances.first().map(|i| i.id.clone());
        }
        Ok(reg)
    }

    pub fn save(&self, path: &Path) -> Result<(), InstanceError> {
        save_json_atomic(path, self)?;
        Ok(())
    }

    pub fn active_instance(&self) -> Option<&InstanceConfig> {
        let id = self.active_instance_id.as_deref()?;
        self.instances.iter().find(|i| i.id == id)
    }

    pub fn select_instance(&mut self, id: &str) -> Result<(), InstanceError> {
        if !self.instances.iter().any(|i| i.id == id) {
            return Err(InstanceError::NotFound(id.to_string()));
        }
        self.active_instance_id = Some(id.to_string());
        Ok(())
    }

    /// Creates a new isolated managed instance.
    pub fn create_managed_instance(
        &mut self,
        paths: &LauncherPaths,
        raw_name: &str,
        minecraft_version: &str,
    ) -> Result<&InstanceConfig, InstanceError> {
        let name = validate_instance_name(self, raw_name)?;
        let safe_folder = unique_instance_folder(paths, &name)?;
        let game_dir = paths.instances_dir().join(&safe_folder);
        std::fs::create_dir_all(&game_dir)?;

        let id = format!("inst_{}", Uuid::new_v4().simple());
        self.instances.push(InstanceConfig {
            id: id.clone(),
            name,
            minecraft_version: minecraft_version.to_string(),
            loader: LoaderSpec::Vanilla,
            java_executable: None,
            memory_mb: None,
            jvm_args: None,
            storage_mode: InstanceStorageMode::ManagedCopy,
            game_dir,
            created_at_epoch: now_epoch_secs(),
            shared_data: None,
        });
        self.active_instance_id = Some(id);
        let created = self.instances.last().expect("just pushed");
        sync_instance_shared_links(paths, created)?;
        Ok(self.instances.last().expect("just pushed"))
    }

    /// Renames an instance without modifying external directory contents.
    pub fn rename_instance(&mut self, id: &str, raw_name: &str) -> Result<(), InstanceError> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            return Err(InstanceError::EmptyName);
        }
        if self
            .instances
            .iter()
            .any(|i| i.id != id && i.name.eq_ignore_ascii_case(trimmed))
        {
            return Err(InstanceError::DuplicateName(trimmed.to_string()));
        }
        let inst = self
            .instances
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or_else(|| InstanceError::NotFound(id.to_string()))?;
        inst.name = trimmed.to_string();
        Ok(())
    }

    /// Duplicates an instance into a new isolated managed copy.
    pub fn duplicate_instance(
        &mut self,
        paths: &LauncherPaths,
        id: &str,
    ) -> Result<&InstanceConfig, InstanceError> {
        let source = self
            .instances
            .iter()
            .find(|i| i.id == id)
            .cloned()
            .ok_or_else(|| InstanceError::NotFound(id.to_string()))?;

        let mut candidate = format!("{} Copy", source.name);
        let mut suffix = 2_u32;
        while self
            .instances
            .iter()
            .any(|i| i.name.eq_ignore_ascii_case(&candidate))
        {
            candidate = format!("{} Copy {suffix}", source.name);
            suffix += 1;
        }

        let safe_folder = unique_instance_folder(paths, &candidate)?;
        let dest_dir = paths.instances_dir().join(&safe_folder);
        std::fs::create_dir_all(&dest_dir)?;

        if source.game_dir.is_dir() {
            copy_dir_non_destructive(&source.game_dir, &dest_dir)?;
        }

        let source_shared = source.uses_shared_data();
        let new_id = format!("inst_{}", Uuid::new_v4().simple());
        self.instances.push(InstanceConfig {
            id: new_id.clone(),
            name: candidate,
            minecraft_version: source.minecraft_version,
            loader: source.loader,
            java_executable: source.java_executable,
            memory_mb: source.memory_mb,
            jvm_args: source.jvm_args,
            storage_mode: InstanceStorageMode::ManagedCopy,
            game_dir: dest_dir,
            created_at_epoch: now_epoch_secs(),
            shared_data: Some(source_shared),
        });
        self.active_instance_id = Some(new_id);
        let duplicated = self.instances.last().expect("just pushed");
        sync_instance_shared_links(paths, duplicated)?;
        Ok(self.instances.last().expect("just pushed"))
    }

    /// Deletes an instance. Managed copies remove only files inside `paths.instances_dir()`;
    /// external referenced installations NEVER delete user source files.
    pub fn delete_instance(
        &mut self,
        paths: &LauncherPaths,
        id: &str,
    ) -> Result<(), InstanceError> {
        let idx = self
            .instances
            .iter()
            .position(|i| i.id == id)
            .ok_or_else(|| InstanceError::NotFound(id.to_string()))?;

        let removed = self.instances.remove(idx);
        if matches!(removed.storage_mode, InstanceStorageMode::ManagedCopy)
            && removed.game_dir.exists()
        {
            let base = std::fs::canonicalize(paths.instances_dir())
                .unwrap_or_else(|_| paths.instances_dir());
            let target =
                std::fs::canonicalize(&removed.game_dir).unwrap_or(removed.game_dir.clone());
            if !target.starts_with(&base) || target == base {
                return Err(InstanceError::UnsafeManagedPath(removed.game_dir));
            }
            // Unlink shared saves junction before removing instance folder so shared worlds are preserved.
            let saves_path = target.join("saves");
            if is_junction_or_symlink(&saves_path) {
                let _ = std::fs::remove_dir(&saves_path);
            }
            std::fs::remove_dir_all(&target)?;
        }

        if self.active_instance_id.as_deref() == Some(id) {
            self.active_instance_id = self.instances.first().map(|i| i.id.clone());
        }
        Ok(())
    }
}

fn validate_instance_name(reg: &InstanceRegistry, raw: &str) -> Result<String, InstanceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(InstanceError::EmptyName);
    }
    if reg
        .instances
        .iter()
        .any(|i| i.name.eq_ignore_ascii_case(trimmed))
    {
        return Err(InstanceError::DuplicateName(trimmed.to_string()));
    }
    Ok(trimmed.to_string())
}

fn unique_instance_folder(paths: &LauncherPaths, name: &str) -> Result<String, InstanceError> {
    let base = sanitize_segment(name)?;
    let mut candidate = base.clone();
    let mut idx = 2_u32;
    while paths.instances_dir().join(&candidate).exists() {
        candidate = format!("{base}_{idx}");
        idx += 1;
    }
    Ok(candidate)
}

/// Inspects an existing Minecraft directory non-destructively before import (FR-12).
pub fn inspect_import_source(source_dir: &Path) -> Result<ImportPreview, InstanceError> {
    if !source_dir.is_dir() {
        return Err(InstanceError::InvalidImportSource(source_dir.to_path_buf()));
    }

    // Verify directory is readable
    let read_dir = std::fs::read_dir(source_dir)
        .map_err(|e| InstanceError::UnreadableImportSource(e.to_string()))?;
    drop(read_dir);

    let suggested_name = source_dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| String::from("Imported Instance"));

    let mut warnings = Vec::new();

    let saves_dir = source_dir.join("saves");
    let world_count = count_dir_entries(&saves_dir, true, &mut warnings, "saves");
    let mods_dir = source_dir.join("mods");
    let mod_count = count_jar_entries(&mods_dir, &mut warnings);
    let rp_dir = source_dir.join("resourcepacks");
    let resourcepack_count = count_dir_entries(&rp_dir, false, &mut warnings, "resourcepacks");
    let has_options_txt = source_dir.join("options.txt").is_file();

    let detected_version_hint = detect_version_hint(source_dir);
    if world_count == 0 && mod_count == 0 && !has_options_txt {
        warnings.push(String::from(
            "No saves, mods, or options.txt detected; verify this is a Minecraft game directory.",
        ));
    }

    Ok(ImportPreview {
        source_dir: source_dir.to_path_buf(),
        suggested_name,
        world_count,
        mod_count,
        resourcepack_count,
        has_options_txt,
        detected_version_hint,
        warnings,
    })
}

fn count_dir_entries(
    dir: &Path,
    dirs_only: bool,
    warnings: &mut Vec<String>,
    label: &str,
) -> usize {
    if !dir.exists() {
        return 0;
    }
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .filter(|e| {
                if dirs_only {
                    e.file_type().is_ok_and(|ft| ft.is_dir())
                } else {
                    true
                }
            })
            .count(),
        Err(err) => {
            warnings.push(format!("Could not read {label}: {err}"));
            0
        }
    }
}

fn count_jar_entries(dir: &Path, warnings: &mut Vec<String>) -> usize {
    if !dir.exists() {
        return 0;
    }
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .filter(|e| {
                e.path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
            })
            .count(),
        Err(err) => {
            warnings.push(format!("Could not read mods: {err}"));
            0
        }
    }
}

fn detect_version_hint(source_dir: &Path) -> Option<String> {
    let versions_dir = source_dir.join("versions");
    if let Ok(entries) = std::fs::read_dir(versions_dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                return Some(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Imports an inspected directory using the explicitly chosen strategy (FR-12).
pub fn import_instance<'a>(
    registry: &'a mut InstanceRegistry,
    paths: &LauncherPaths,
    preview: &ImportPreview,
    raw_name: &str,
    minecraft_version: &str,
    strategy: ImportStrategy,
) -> Result<&'a InstanceConfig, InstanceError> {
    if !preview.source_dir.is_dir() {
        return Err(InstanceError::InvalidImportSource(
            preview.source_dir.clone(),
        ));
    }
    let name = validate_instance_name(registry, raw_name)?;
    let id = format!("inst_{}", Uuid::new_v4().simple());

    let (storage_mode, game_dir) = match strategy {
        ImportStrategy::CopyToManagedStorage => {
            let folder = unique_instance_folder(paths, &name)?;
            let dest = paths.instances_dir().join(&folder);
            std::fs::create_dir_all(&dest)?;
            copy_selected_game_data(&preview.source_dir, &dest)?;
            (InstanceStorageMode::ManagedCopy, dest)
        }
        ImportStrategy::ReferenceInPlace => {
            let original = preview.source_dir.clone();
            (
                InstanceStorageMode::ExternalReference {
                    original_path: original.clone(),
                },
                original,
            )
        }
    };

    let is_external = storage_mode.is_external();
    registry.instances.push(InstanceConfig {
        id: id.clone(),
        name,
        minecraft_version: minecraft_version.to_string(),
        loader: LoaderSpec::Vanilla,
        java_executable: None,
        memory_mb: None,
        jvm_args: None,
        storage_mode,
        game_dir,
        created_at_epoch: now_epoch_secs(),
        shared_data: None,
    });
    registry.active_instance_id = Some(id);
    if !is_external {
        let imported = registry.instances.last().expect("just pushed");
        sync_instance_shared_links(paths, imported)?;
    }
    Ok(registry.instances.last().expect("just pushed"))
}

fn copy_selected_game_data(source: &Path, dest: &Path) -> Result<(), InstanceError> {
    const COPY_DIRS: [&str; 6] = [
        "saves",
        "mods",
        "config",
        "resourcepacks",
        "shaderpacks",
        "screenshots",
    ];
    const COPY_FILES: [&str; 2] = ["options.txt", "servers.dat"];

    for dir_name in COPY_DIRS {
        let src_sub = source.join(dir_name);
        if src_sub.is_dir() {
            let dst_sub = dest.join(dir_name);
            copy_dir_non_destructive(&src_sub, &dst_sub)?;
        }
    }

    for file_name in COPY_FILES {
        let src_file = source.join(file_name);
        if src_file.is_file() {
            std::fs::copy(&src_file, dest.join(file_name))?;
        }
    }
    Ok(())
}

fn copy_dir_non_destructive(src: &Path, dst: &Path) -> Result<(), InstanceError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        // Skip symlinks and NTFS junctions to avoid traversal or cycles during copy.
        if file_type.is_symlink() || is_junction_or_symlink(&entry.path()) {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_non_destructive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Returns true if `path` is a symbolic link or Windows NTFS directory junction.
pub fn is_junction_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// Synchronizes `saves/` (NTFS junction) and `servers.dat` (hardlink + mtime sync)
/// according to `inst.uses_shared_data()`.
pub fn sync_instance_shared_links(
    paths: &LauncherPaths,
    inst: &InstanceConfig,
) -> Result<(), InstanceError> {
    let shared = inst.uses_shared_data();
    if !inst.game_dir.exists() {
        if inst.storage_mode.is_external() || !shared {
            return Ok(());
        }
        std::fs::create_dir_all(&inst.game_dir)?;
    }

    let inst_saves = inst.game_dir.join("saves");
    let shared_saves = paths.shared_saves_dir();

    if shared {
        std::fs::create_dir_all(paths.shared_dir())?;
        std::fs::create_dir_all(&shared_saves)?;

        let needs_junction = if is_junction_or_symlink(&inst_saves) {
            let link_target = std::fs::canonicalize(&inst_saves).ok();
            let desired_target = std::fs::canonicalize(&shared_saves).ok();
            if link_target.is_some() && link_target == desired_target {
                false
            } else {
                std::fs::remove_dir(&inst_saves)?;
                true
            }
        } else {
            if inst_saves.exists() {
                merge_saves_into_shared(&inst_saves, &shared_saves, &paths.shared_dir(), &inst.id)?;
                std::fs::remove_dir_all(&inst_saves)?;
            }
            true
        };

        if needs_junction {
            create_dir_junction(&inst_saves, &shared_saves)?;
        }

        sync_servers_dat_shared(
            &inst.game_dir.join("servers.dat"),
            &paths.shared_servers_dat(),
        )?;
    } else if is_junction_or_symlink(&inst_saves) {
        std::fs::remove_dir(&inst_saves)?;
        std::fs::create_dir_all(&inst_saves)?;
    }

    Ok(())
}

/// Breaks shared links for an instance when switching it to isolated mode,
/// preserving `shared/saves/` and giving the instance an independent `servers.dat` snapshot.
pub fn isolate_instance_shared_links(inst: &InstanceConfig) -> Result<(), InstanceError> {
    if !inst.game_dir.exists() {
        return Ok(());
    }
    let inst_saves = inst.game_dir.join("saves");
    if is_junction_or_symlink(&inst_saves) {
        std::fs::remove_dir(&inst_saves)?;
        std::fs::create_dir_all(&inst_saves)?;
    }
    let inst_servers = inst.game_dir.join("servers.dat");
    if inst_servers.is_file() {
        // Re-writing breaks any NTFS hardlink so isolated edits no longer affect shared/servers.dat.
        let bytes = std::fs::read(&inst_servers)?;
        std::fs::remove_file(&inst_servers)?;
        std::fs::write(&inst_servers, bytes)?;
    }
    Ok(())
}

fn merge_saves_into_shared(
    src_saves: &Path,
    shared_saves: &Path,
    shared_dir: &Path,
    inst_id: &str,
) -> Result<(), InstanceError> {
    std::fs::create_dir_all(shared_saves)?;
    let suffix = sanitize_segment(inst_id).unwrap_or_else(|_| "inst".to_string());
    for entry in std::fs::read_dir(src_saves)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() || is_junction_or_symlink(&entry.path()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if file_type.is_dir() && !entry.path().join("level.dat").is_file() {
            // Skip empty or incomplete save folders without a level.dat.
            continue;
        }

        let mut dest = shared_saves.join(&name);
        if dest.exists() {
            let is_identical_world = file_type.is_dir()
                && dest.join("level.dat").is_file()
                && std::fs::read(entry.path().join("level.dat")).ok()
                    == std::fs::read(dest.join("level.dat")).ok();
            if is_identical_world || !file_type.is_dir() {
                // Skip exact duplicates or non-world files rather than cloning into shared/saves.
                continue;
            }
            // Preserve distinct worlds with colliding folder names outside shared/saves so
            // Minecraft's Singleplayer list does not show duplicate entries.
            let conflict_dir = shared_dir.join("conflicts").join(&suffix);
            std::fs::create_dir_all(&conflict_dir)?;
            dest = conflict_dir.join(&name);
            let mut n = 2u32;
            while dest.exists() {
                dest = conflict_dir.join(format!("{name}_{n}"));
                n += 1;
            }
        }
        if std::fs::rename(entry.path(), &dest).is_err() {
            if file_type.is_dir() {
                copy_dir_non_destructive(&entry.path(), &dest)?;
            } else if file_type.is_file() {
                std::fs::copy(entry.path(), &dest)?;
            }
        }
    }
    Ok(())
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn create_dir_junction(link: &Path, target: &Path) -> Result<(), InstanceError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let link_arg = strip_verbatim_prefix(link);
        let target_arg = strip_verbatim_prefix(target);
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_arg)
            .arg(&target_arg)
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(InstanceError::Io(std::io::Error::other(format!(
                "Failed to create saves junction ({} -> {}): {} {}",
                link_arg.display(),
                target_arg.display(),
                stdout.trim(),
                stderr.trim()
            ))));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link)?;
        Ok(())
    }
}

fn sync_servers_dat_shared(
    inst_servers: &Path,
    shared_servers: &Path,
) -> Result<(), InstanceError> {
    match (inst_servers.is_file(), shared_servers.is_file()) {
        (false, false) => return Ok(()),
        (true, false) => {
            if let Some(parent) = shared_servers.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(inst_servers, shared_servers)?;
        }
        (true, true) => {
            let inst_mtime = std::fs::metadata(inst_servers)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            let shared_mtime = std::fs::metadata(shared_servers)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            if inst_mtime > shared_mtime {
                std::fs::copy(inst_servers, shared_servers)?;
            }
        }
        (false, true) => {}
    }

    if inst_servers.exists() {
        std::fs::remove_file(inst_servers)?;
    }
    if std::fs::hard_link(shared_servers, inst_servers).is_err() {
        std::fs::copy(shared_servers, inst_servers)?;
    }
    Ok(())
}

/// Validates all cached local dependencies before an offline launch attempt (FR-08).
pub fn check_offline_readiness(
    paths: &LauncherPaths,
    instance: &InstanceConfig,
    runtimes: &[JavaRuntime],
) -> OfflineReadinessReport {
    let mut missing_items = Vec::new();
    let mut warnings = Vec::new();

    if !instance.game_dir.is_dir() {
        missing_items.push(format!(
            "Instance game directory unavailable: {}",
            instance.game_dir.display()
        ));
    }

    let effective_profile_id = instance
        .loader
        .profile_version_id(&instance.minecraft_version);
    let meta = match load_cached_version_metadata(&paths.versions_dir(), &effective_profile_id) {
        Ok(m) => Some(m),
        Err(err) => {
            missing_items.push(format!("Version metadata '{effective_profile_id}': {err}"));
            None
        }
    };

    if let Ok(jar) = version_jar_path(&paths.versions_dir(), &instance.minecraft_version) {
        if !jar.is_file() {
            missing_items.push(format!("Client JAR missing: {}", jar.display()));
        }
    } else {
        missing_items.push(format!(
            "Invalid version identifier '{}'",
            instance.minecraft_version
        ));
    }

    if let Some(meta) = &meta {
        match meta.windows_libraries() {
            Ok(libs) => {
                for lib in libs {
                    if let Ok(path) = resolve_safe_child(&paths.libraries_dir(), &lib.relative_path)
                    {
                        if !path.is_file() {
                            missing_items
                                .push(format!("Library missing: {}", lib.relative_path.display()));
                        }
                    } else {
                        missing_items.push(String::from("Unsafe library path in version metadata"));
                    }
                }
            }
            Err(err) => missing_items.push(format!("Library metadata error: {err}")),
        }

        if let Some(asset_ref) = &meta.asset_index {
            let index_path = paths
                .assets_dir()
                .join("indexes")
                .join(format!("{}.json", asset_ref.id));
            if !index_path.is_file() {
                missing_items.push(format!("Asset index missing: {}", asset_ref.id));
            } else if let Ok(raw) = std::fs::read_to_string(&index_path)
                && let Ok(index) = serde_json::from_str::<AssetIndexFile>(&raw)
            {
                let mut missing_assets = 0_usize;
                for obj in index.objects.values() {
                    if obj.hash.len() >= 2 {
                        let obj_path = paths
                            .assets_dir()
                            .join("objects")
                            .join(&obj.hash[..2])
                            .join(&obj.hash);
                        if !obj_path.is_file() {
                            missing_assets += 1;
                        }
                    }
                }
                if missing_assets > 0 {
                    missing_items.push(format!("{missing_assets} cached asset object(s) missing"));
                }
            }
        }

        let required_java = meta.required_java_major();
        if let Some(custom_java) = &instance.java_executable {
            if let Some(rt) = runtimes.iter().find(|r| &r.executable == custom_java) {
                if let Err(err) = validate_runtime_for_version(rt, required_java) {
                    missing_items.push(err.to_string());
                }
            } else if !custom_java.is_file() {
                missing_items.push(format!(
                    "Configured Java missing: {}",
                    custom_java.display()
                ));
            }
        } else if let Err(err) = select_best_runtime(runtimes, required_java) {
            missing_items.push(err.to_string());
        }
    }

    if instance.storage_mode.is_external() {
        warnings.push(String::from(
            "External reference: game files are read/written at their original directory.",
        ));
    }

    OfflineReadinessReport {
        ready: missing_items.is_empty(),
        missing_items,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> LauncherPaths {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("hearth_launcher_inst_{tag}_{nanos}"));
        let paths = LauncherPaths::with_roots(root.join("cfg"), root.join("data"));
        paths.ensure_directories().unwrap();
        paths
    }

    #[test]
    fn import_copy_vs_reference_preserves_source_data() {
        let paths = temp_paths("import");
        let external_dir = paths.data_dir.parent().unwrap().join("external_mc");
        std::fs::create_dir_all(external_dir.join("saves").join("MyWorld")).unwrap();
        std::fs::create_dir_all(external_dir.join("mods")).unwrap();
        std::fs::write(external_dir.join("mods").join("sodium.jar"), b"jar").unwrap();
        std::fs::write(external_dir.join("options.txt"), b"fov:90\n").unwrap();

        let preview = inspect_import_source(&external_dir).unwrap();
        assert_eq!(preview.world_count, 1);
        assert_eq!(preview.mod_count, 1);
        assert!(preview.has_options_txt);

        let mut reg = InstanceRegistry::default();
        let copied = import_instance(
            &mut reg,
            &paths,
            &preview,
            "Copied Pack",
            "1.21.4",
            ImportStrategy::CopyToManagedStorage,
        )
        .unwrap()
        .clone();
        assert_eq!(copied.storage_mode, InstanceStorageMode::ManagedCopy);
        assert!(copied.game_dir.join("mods").join("sodium.jar").is_file());
        assert!(external_dir.join("mods").join("sodium.jar").is_file());

        let referenced = import_instance(
            &mut reg,
            &paths,
            &preview,
            "Referenced Pack",
            "1.21.4",
            ImportStrategy::ReferenceInPlace,
        )
        .unwrap()
        .clone();
        assert!(referenced.storage_mode.is_external());
        assert_eq!(referenced.game_dir, external_dir);

        // Deleting an external reference MUST NOT delete the user's source directory!
        reg.delete_instance(&paths, &referenced.id).unwrap();
        assert!(external_dir.join("options.txt").is_file());

        // Deleting a managed copy cleans up its managed folder while leaving external untouched.
        reg.delete_instance(&paths, &copied.id).unwrap();
        assert!(!copied.game_dir.exists());
        assert!(external_dir.join("options.txt").is_file());

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn offline_readiness_detects_missing_version_files() {
        let paths = temp_paths("offline");
        let mut reg = InstanceRegistry::default();
        let inst = reg
            .create_managed_instance(&paths, "OfflineTest", "1.21.4")
            .unwrap()
            .clone();

        let report = check_offline_readiness(&paths, &inst, &[]);
        assert!(!report.ready);
        assert!(!report.missing_items.is_empty());

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn shared_saves_junction_survives_instance_delete_and_isolates_on_toggle() {
        let paths = temp_paths("shared_saves");
        let mut reg = InstanceRegistry::default();
        let mut a = reg
            .create_managed_instance(&paths, "Alpha", "1.21.4")
            .unwrap()
            .clone();
        let b = reg
            .create_managed_instance(&paths, "Beta", "1.21.4")
            .unwrap()
            .clone();

        assert!(a.uses_shared_data());
        assert!(b.uses_shared_data());
        assert!(is_junction_or_symlink(&a.game_dir.join("saves")));
        assert!(is_junction_or_symlink(&b.game_dir.join("saves")));

        // Creating a world in Alpha makes it visible in shared/saves and Beta.
        let world_in_a = a.game_dir.join("saves").join("SurvivalWorld");
        std::fs::create_dir_all(&world_in_a).unwrap();
        std::fs::write(world_in_a.join("level.dat"), b"world").unwrap();
        assert!(
            b.game_dir
                .join("saves")
                .join("SurvivalWorld")
                .join("level.dat")
                .is_file()
        );

        // Deleting Beta unlinks its junction without deleting shared worlds.
        reg.delete_instance(&paths, &b.id).unwrap();
        assert!(
            paths
                .shared_saves_dir()
                .join("SurvivalWorld")
                .join("level.dat")
                .is_file()
        );

        // Sync servers.dat then isolate Alpha.
        std::fs::write(a.game_dir.join("servers.dat"), b"server_v1").unwrap();
        sync_instance_shared_links(&paths, &a).unwrap();
        assert_eq!(
            std::fs::read(paths.shared_servers_dat()).unwrap(),
            b"server_v1"
        );

        a.shared_data = Some(false);
        isolate_instance_shared_links(&a).unwrap();
        assert!(!is_junction_or_symlink(&a.game_dir.join("saves")));
        assert!(a.game_dir.join("saves").is_dir());
        assert!(
            paths
                .shared_saves_dir()
                .join("SurvivalWorld")
                .join("level.dat")
                .is_file()
        );

        // Modifying isolated Alpha's servers.dat leaves shared/servers.dat intact.
        std::fs::write(a.game_dir.join("servers.dat"), b"server_alpha_only").unwrap();
        assert_eq!(
            std::fs::read(paths.shared_servers_dat()).unwrap(),
            b"server_v1"
        );

        // Colliding or partial worlds in an isolated saves/ dir never duplicate into shared/saves/.
        let partial = a.game_dir.join("saves").join("PartialJunk");
        std::fs::create_dir_all(&partial).unwrap();
        let dup_world = a.game_dir.join("saves").join("SurvivalWorld");
        std::fs::create_dir_all(&dup_world).unwrap();
        std::fs::write(dup_world.join("level.dat"), b"world").unwrap();

        a.shared_data = Some(true);
        sync_instance_shared_links(&paths, &a).unwrap();
        let entries: Vec<String> = std::fs::read_dir(paths.shared_saves_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec![String::from("SurvivalWorld")]);

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }
}
