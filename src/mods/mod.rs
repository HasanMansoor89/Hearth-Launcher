//! Manual mod file management plus Modrinth v2 and CurseForge Core v1 integrations.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::Deserialize;
use thiserror::Error;

use crate::downloads::{DownloadError, DownloadTask, download_verified_file};
use crate::instances::LoaderSpec;
use crate::storage::{
    PathSafetyError, SecretError, SecretStore, resolve_safe_child, sanitize_segment,
};

const MODRINTH_API_BASE: &str = "https://api.modrinth.com/v2";
const CURSEFORGE_API_BASE: &str = "https://api.curseforge.com/v1";
pub const CURSEFORGE_SECRET_TARGET: &str = "hearth-launcher/curseforge/api_key";
const LEGACY_CURSEFORGE_SECRET_TARGET: &str = "mc-launcher/curseforge/api_key";
const CURSEFORGE_MINECRAFT_GAME_ID: u32 = 432;
const CURSEFORGE_MODS_CLASS_ID: u32 = 6;

#[derive(Debug, Error)]
pub enum ModError {
    #[error("Mod file must be a .jar file: {0}")]
    InvalidModFile(PathBuf),
    #[error("Mod '{0}' already exists in this instance (refusing to silently overwrite).")]
    AlreadyExists(String),
    #[error("Mod '{0}' was not found in this instance.")]
    NotFound(String),
    #[error("CurseForge API key is not stored in Windows Credential Manager.")]
    MissingCurseForgeApiKey,
    #[error(
        "Author disabled third-party API distribution for '{0}'; download it manually from CurseForge."
    )]
    CurseForgeDistributionDisabled(String),
    #[error("Rate-limited by {0} API (HTTP 429). Retry after a moment.")]
    RateLimited(String),
    #[error("No compatible {loader} file found on {source_name} for Minecraft {mc_version}.")]
    NoCompatibleVersion {
        source_name: String,
        loader: String,
        mc_version: String,
    },
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
    #[error(transparent)]
    Secret(#[from] SecretError),
}

/// Locally installed mod JAR in `<instance>/mods/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledModFile {
    pub file_name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub size_bytes: u64,
}

/// Unified search result from Modrinth or CurseForge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModSource {
    Modrinth,
    CurseForge,
}

impl ModSource {
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Modrinth => "Modrinth",
            Self::CurseForge => "CurseForge",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemoteModResult {
    pub source: ModSource,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub distribution_allowed: bool,
}

/// Lists `.jar` and `.jar.disabled` mods inside `<game_dir>/mods`.
pub fn list_installed_mods(game_dir: &Path) -> Vec<InstalledModFile> {
    let mods_dir = game_dir.join("mods");
    let Ok(entries) = std::fs::read_dir(&mods_dir) else {
        return Vec::new();
    };
    let mut mods = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let enabled = if name.ends_with(".jar") {
            true
        } else if name.ends_with(".jar.disabled") {
            false
        } else {
            continue;
        };
        let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        mods.push(InstalledModFile {
            file_name: name,
            path,
            enabled,
            size_bytes,
        });
    }
    mods.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    mods
}

/// Copies a local `.jar` file into `<game_dir>/mods/` safely without silently overwriting.
pub fn install_local_mod_jar(source_file: &Path, game_dir: &Path) -> Result<PathBuf, ModError> {
    if !source_file.is_file()
        || !source_file
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
    {
        return Err(ModError::InvalidModFile(source_file.to_path_buf()));
    }
    let raw_name = source_file
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| ModError::InvalidModFile(source_file.to_path_buf()))?;
    let safe_name = sanitize_segment(&raw_name)?;

    let mods_dir = game_dir.join("mods");
    std::fs::create_dir_all(&mods_dir)?;
    let dest = resolve_safe_child(&mods_dir, Path::new(&safe_name))?;
    if dest.exists() {
        return Err(ModError::AlreadyExists(safe_name));
    }
    std::fs::copy(source_file, &dest)?;
    Ok(dest)
}

/// Toggles `.jar` <-> `.jar.disabled` cleanly without overwriting existing targets.
pub fn toggle_mod_enabled(game_dir: &Path, file_name: &str) -> Result<bool, ModError> {
    let safe = sanitize_segment(file_name)?;
    let mods_dir = game_dir.join("mods");
    let src = resolve_safe_child(&mods_dir, Path::new(&safe))?;
    if !src.is_file() {
        return Err(ModError::NotFound(safe));
    }

    let (new_name, now_enabled) = if let Some(base) = safe.strip_suffix(".disabled") {
        (base.to_string(), true)
    } else {
        (format!("{safe}.disabled"), false)
    };
    let dst = resolve_safe_child(&mods_dir, Path::new(&new_name))?;
    if dst.exists() {
        return Err(ModError::AlreadyExists(new_name));
    }
    std::fs::rename(src, dst)?;
    Ok(now_enabled)
}

/// Deletes a mod file inside `<game_dir>/mods/`.
pub fn remove_mod_file(game_dir: &Path, file_name: &str) -> Result<(), ModError> {
    let safe = sanitize_segment(file_name)?;
    let mods_dir = game_dir.join("mods");
    let target = resolve_safe_child(&mods_dir, Path::new(&safe))?;
    if !target.is_file() {
        return Err(ModError::NotFound(safe));
    }
    std::fs::remove_file(target)?;
    Ok(())
}

// --- Modrinth v2 ---

#[derive(Debug, Deserialize)]
struct ModrinthSearchResponse {
    hits: Vec<ModrinthHit>,
}

#[derive(Debug, Deserialize)]
struct ModrinthHit {
    project_id: String,
    title: String,
    description: String,
    author: String,
}

#[derive(Debug, Deserialize)]
struct ModrinthVersion {
    files: Vec<ModrinthFile>,
    #[serde(default)]
    dependencies: Vec<ModrinthDependency>,
}

#[derive(Debug, Deserialize)]
struct ModrinthFile {
    url: String,
    filename: String,
    primary: bool,
    hashes: ModrinthHashes,
}

#[derive(Debug, Deserialize)]
struct ModrinthHashes {
    sha1: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ModrinthDependency {
    project_id: Option<String>,
    dependency_type: String,
}

fn loader_slug(loader: &LoaderSpec) -> Option<&'static str> {
    match loader {
        LoaderSpec::Vanilla => None,
        LoaderSpec::Fabric { .. } => Some("fabric"),
        LoaderSpec::Forge { .. } => Some("forge"),
        LoaderSpec::NeoForge { .. } => Some("neoforge"),
    }
}

/// Searches Modrinth v2 for mods matching query, Minecraft version, and optional loader.
pub async fn search_modrinth_mods(
    client: &reqwest::Client,
    query: &str,
    mc_version: &str,
    loader: &LoaderSpec,
) -> Result<Vec<RemoteModResult>, ModError> {
    let mut facets = vec![
        vec![String::from("project_type:mod")],
        vec![format!("versions:{mc_version}")],
    ];
    if let Some(slug) = loader_slug(loader) {
        facets.push(vec![format!("categories:{slug}")]);
    }
    let facets_json = serde_json::to_string(&facets)?;

    let resp = client
        .get(format!("{MODRINTH_API_BASE}/search"))
        .query(&[
            ("query", query.trim()),
            ("facets", facets_json.as_str()),
            ("limit", "15"),
        ])
        .send()
        .await?;

    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(ModError::RateLimited(String::from("Modrinth")));
    }
    let data: ModrinthSearchResponse = resp.error_for_status()?.json().await?;
    Ok(data
        .hits
        .into_iter()
        .map(|h| RemoteModResult {
            source: ModSource::Modrinth,
            id: h.project_id,
            title: h.title,
            summary: h.description,
            author: h.author,
            distribution_allowed: true,
        })
        .collect())
}

/// Downloads the latest compatible Modrinth mod file (with SHA-1 verification and no overwrite).
pub async fn download_modrinth_mod(
    client: &reqwest::Client,
    project_id: &str,
    mc_version: &str,
    loader: &LoaderSpec,
    game_dir: &Path,
    cancel: &AtomicBool,
) -> Result<(String, usize), ModError> {
    let game_versions_param = serde_json::to_string(&[mc_version])?;
    let mut query_pairs = vec![("game_versions", game_versions_param)];
    if let Some(slug) = loader_slug(loader) {
        query_pairs.push(("loaders", serde_json::to_string(&[slug])?));
    }

    let resp = client
        .get(format!("{MODRINTH_API_BASE}/project/{project_id}/version"))
        .query(&query_pairs)
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(ModError::RateLimited(String::from("Modrinth")));
    }
    let versions: Vec<ModrinthVersion> = resp.error_for_status()?.json().await?;
    let ver = versions
        .first()
        .ok_or_else(|| ModError::NoCompatibleVersion {
            source_name: String::from("Modrinth"),
            loader: loader.label().to_string(),
            mc_version: mc_version.to_string(),
        })?;

    let file = ver
        .files
        .iter()
        .find(|f| f.primary)
        .or_else(|| ver.files.first())
        .ok_or_else(|| ModError::NoCompatibleVersion {
            source_name: String::from("Modrinth"),
            loader: loader.label().to_string(),
            mc_version: mc_version.to_string(),
        })?;

    let safe_name = sanitize_segment(&file.filename)?;
    let mods_dir = game_dir.join("mods");
    std::fs::create_dir_all(&mods_dir)?;
    let dest = resolve_safe_child(&mods_dir, Path::new(&safe_name))?;
    if !dest.exists() {
        download_verified_file(
            client,
            &DownloadTask {
                url: file.url.clone(),
                dest,
                expected_sha1: file.hashes.sha1.clone(),
            },
            cancel,
            3,
        )
        .await?;
    } else {
        return Err(ModError::AlreadyExists(safe_name));
    }

    let mut visited = std::collections::HashSet::new();
    visited.insert(project_id.to_string());
    let mut queue: Vec<String> = ver
        .dependencies
        .iter()
        .filter(|d| d.dependency_type == "required")
        .filter_map(|d| d.project_id.clone())
        .collect();
    let mut deps_installed = 0_usize;

    while let Some(dep_id) = queue.pop() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed)
            || !visited.insert(dep_id.clone())
            || deps_installed >= 12
        {
            continue;
        }
        if let Ok(Some(sub_deps)) = download_single_modrinth_dependency(
            client, &dep_id, mc_version, loader, game_dir, cancel,
        )
        .await
        {
            deps_installed += 1;
            for sub in sub_deps {
                if !visited.contains(&sub) {
                    queue.push(sub);
                }
            }
        }
    }

    Ok((safe_name, deps_installed))
}

async fn download_single_modrinth_dependency(
    client: &reqwest::Client,
    project_id: &str,
    mc_version: &str,
    loader: &LoaderSpec,
    game_dir: &Path,
    cancel: &AtomicBool,
) -> Result<Option<Vec<String>>, ModError> {
    let game_versions_param = serde_json::to_string(&[mc_version])?;
    let mut query_pairs = vec![("game_versions", game_versions_param)];
    if let Some(slug) = loader_slug(loader) {
        query_pairs.push(("loaders", serde_json::to_string(&[slug])?));
    }
    let resp = client
        .get(format!("{MODRINTH_API_BASE}/project/{project_id}/version"))
        .query(&query_pairs)
        .send()
        .await?
        .error_for_status()?;
    let versions: Vec<ModrinthVersion> = resp.json().await?;
    let Some(ver) = versions.first() else {
        return Ok(None);
    };
    let Some(file) = ver
        .files
        .iter()
        .find(|f| f.primary)
        .or_else(|| ver.files.first())
    else {
        return Ok(None);
    };
    let safe_name = sanitize_segment(&file.filename)?;
    let mods_dir = game_dir.join("mods");
    let dest = resolve_safe_child(&mods_dir, Path::new(&safe_name))?;
    if dest.exists() {
        return Ok(None);
    }
    download_verified_file(
        client,
        &DownloadTask {
            url: file.url.clone(),
            dest,
            expected_sha1: file.hashes.sha1.clone(),
        },
        cancel,
        3,
    )
    .await?;
    let next_deps = ver
        .dependencies
        .iter()
        .filter(|d| d.dependency_type == "required")
        .filter_map(|d| d.project_id.clone())
        .collect();
    Ok(Some(next_deps))
}

// --- CurseForge Core API v1 ---

#[derive(Debug, Deserialize)]
struct CfSearchResponse {
    data: Vec<CfMod>,
}

#[derive(Debug, Deserialize)]
struct CfModResponse {
    data: CfMod,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfMod {
    id: u64,
    name: String,
    summary: String,
    #[serde(default)]
    authors: Vec<CfAuthor>,
    #[serde(default)]
    allow_mod_distribution: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct CfAuthor {
    name: String,
}

#[derive(Debug, Deserialize)]
struct CfFilesResponse {
    data: Vec<CfFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfFile {
    file_name: String,
    download_url: Option<String>,
    #[serde(default)]
    hashes: Vec<CfHash>,
}

#[derive(Debug, Deserialize)]
struct CfHash {
    value: String,
    algo: u32,
}

fn resolve_curseforge_api_key(secrets: &dyn SecretStore) -> Result<String, ModError> {
    if let Some(key) = secrets
        .get_secret(CURSEFORGE_SECRET_TARGET)?
        .filter(|k| !k.trim().is_empty())
    {
        return Ok(key);
    }
    secrets
        .get_secret(LEGACY_CURSEFORGE_SECRET_TARGET)?
        .filter(|k| !k.trim().is_empty())
        .ok_or(ModError::MissingCurseForgeApiKey)
}

fn curseforge_loader_id(loader: &LoaderSpec) -> Option<&'static str> {
    match loader {
        LoaderSpec::Vanilla => None,
        LoaderSpec::Forge { .. } => Some("1"),
        LoaderSpec::Fabric { .. } => Some("4"),
        LoaderSpec::NeoForge { .. } => Some("6"),
    }
}

/// Searches CurseForge Core API v1 using an API key stored in Windows Credential Manager.
pub async fn search_curseforge_mods(
    client: &reqwest::Client,
    secrets: &dyn SecretStore,
    query: &str,
    mc_version: &str,
    loader: &LoaderSpec,
) -> Result<Vec<RemoteModResult>, ModError> {
    let api_key = resolve_curseforge_api_key(secrets)?;

    let game_id = CURSEFORGE_MINECRAFT_GAME_ID.to_string();
    let class_id = CURSEFORGE_MODS_CLASS_ID.to_string();
    let mut params = vec![
        ("gameId", game_id.as_str()),
        ("classId", class_id.as_str()),
        ("searchFilter", query.trim()),
        ("gameVersion", mc_version),
        ("pageSize", "15"),
    ];
    if let Some(lid) = curseforge_loader_id(loader) {
        params.push(("modLoaderType", lid));
    }

    let resp = client
        .get(format!("{CURSEFORGE_API_BASE}/mods/search"))
        .header("x-api-key", api_key)
        .query(&params)
        .send()
        .await?;

    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(ModError::RateLimited(String::from("CurseForge")));
    }
    let body: CfSearchResponse = resp.error_for_status()?.json().await?;
    Ok(body
        .data
        .into_iter()
        .map(|m| RemoteModResult {
            source: ModSource::CurseForge,
            id: m.id.to_string(),
            title: m.name,
            summary: m.summary,
            author: m
                .authors
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| String::from("Unknown")),
            distribution_allowed: m.allow_mod_distribution.unwrap_or(false),
        })
        .collect())
}

/// Downloads a CurseForge mod only when `allowModDistribution == true` and a `downloadUrl` is provided.
pub async fn download_curseforge_mod(
    client: &reqwest::Client,
    secrets: &dyn SecretStore,
    mod_id: &str,
    mc_version: &str,
    loader: &LoaderSpec,
    game_dir: &Path,
    cancel: &AtomicBool,
) -> Result<String, ModError> {
    let api_key = resolve_curseforge_api_key(secrets)?;

    let mod_resp: CfModResponse = client
        .get(format!("{CURSEFORGE_API_BASE}/mods/{mod_id}"))
        .header("x-api-key", &api_key)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    if !mod_resp.data.allow_mod_distribution.unwrap_or(false) {
        return Err(ModError::CurseForgeDistributionDisabled(mod_resp.data.name));
    }

    let mut params = vec![("gameVersion", mc_version), ("pageSize", "10")];
    if let Some(lid) = curseforge_loader_id(loader) {
        params.push(("modLoaderType", lid));
    }
    let files_resp: CfFilesResponse = client
        .get(format!("{CURSEFORGE_API_BASE}/mods/{mod_id}/files"))
        .header("x-api-key", &api_key)
        .query(&params)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let file = files_resp
        .data
        .into_iter()
        .find(|f| f.download_url.is_some())
        .ok_or_else(|| ModError::NoCompatibleVersion {
            source_name: String::from("CurseForge"),
            loader: loader.label().to_string(),
            mc_version: mc_version.to_string(),
        })?;

    let url = file
        .download_url
        .ok_or_else(|| ModError::CurseForgeDistributionDisabled(mod_resp.data.name.clone()))?;
    let safe_name = sanitize_segment(&file.file_name)?;
    let mods_dir = game_dir.join("mods");
    std::fs::create_dir_all(&mods_dir)?;
    let dest = resolve_safe_child(&mods_dir, Path::new(&safe_name))?;
    if dest.exists() {
        return Err(ModError::AlreadyExists(safe_name));
    }

    // CurseForge hash algo 1 = SHA-1
    let sha1 = file
        .hashes
        .into_iter()
        .find(|h| h.algo == 1)
        .map(|h| h.value);

    download_verified_file(
        client,
        &DownloadTask {
            url,
            dest,
            expected_sha1: sha1,
        },
        cancel,
        3,
    )
    .await?;

    Ok(safe_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn manual_mod_install_toggle_and_no_overwrite() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("hearth_launcher_mods_{nanos}"));
        let src_dir = root.join("src");
        let game_dir = root.join("inst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&game_dir).unwrap();

        let jar = src_dir.join("example-mod.jar");
        std::fs::write(&jar, b"fake jar").unwrap();

        install_local_mod_jar(&jar, &game_dir).unwrap();
        assert!(matches!(
            install_local_mod_jar(&jar, &game_dir),
            Err(ModError::AlreadyExists(_))
        ));

        let mods = list_installed_mods(&game_dir);
        assert_eq!(mods.len(), 1);
        assert!(mods[0].enabled);

        let enabled_after = toggle_mod_enabled(&game_dir, "example-mod.jar").unwrap();
        assert!(!enabled_after);
        let mods_disabled = list_installed_mods(&game_dir);
        assert!(!mods_disabled[0].enabled);

        remove_mod_file(&game_dir, "example-mod.jar.disabled").unwrap();
        assert!(list_installed_mods(&game_dir).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
