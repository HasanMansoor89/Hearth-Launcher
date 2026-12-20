//! Fabric, Forge, and NeoForge mod loader discovery and installation workflows.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde::Deserialize;
use thiserror::Error;

use crate::downloads::{DownloadError, DownloadTask, download_verified_file};
use crate::instances::LoaderSpec;
use crate::java::JavaRuntime;
use crate::storage::{LauncherPaths, PathSafetyError, resolve_safe_child, save_json_atomic};
use crate::versions::{
    LibraryEntry, VersionError, VersionMetadata, maven_coords_to_relative_str, version_jar_path,
    version_json_path,
};

const FABRIC_META_BASE: &str = "https://meta.fabricmc.net/v2";
const NEOFORGE_VERSIONS_URL: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const NEOFORGE_MAVEN_BASE: &str = "https://maven.neoforged.net/releases";
const FORGE_PROMOTIONS_URL: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
const FORGE_MAVEN_BASE: &str = "https://maven.minecraftforge.net";
const MOJANG_LIBS_BASE: &str = "https://libraries.minecraft.net";

#[derive(Debug, Error)]
pub enum LoaderError {
    #[error("No {loader} loader version available for Minecraft {mc_version}.")]
    NoLoaderVersion { loader: String, mc_version: String },
    #[error("Base Minecraft {0} must be installed before attaching a mod loader.")]
    MissingBaseMinecraft(String),
    #[error("Installer archive missing required metadata file '{0}'.")]
    MissingArchiveEntry(String),
    #[error("Installer processor '{main_class}' failed with exit code {code}: {stderr}")]
    ProcessorFailed {
        main_class: String,
        code: i32,
        stderr: String,
    },
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

#[derive(Debug, Clone, Deserialize)]
pub struct FabricLoaderEntry {
    pub loader: FabricLoaderInfo,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FabricLoaderInfo {
    pub version: String,
    pub stable: bool,
}

#[derive(Debug, Deserialize)]
struct NeoForgeVersionsResponse {
    versions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ForgePromotionsResponse {
    promos: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct InstallProfile {
    #[serde(default)]
    libraries: Vec<LibraryEntry>,
    #[serde(default)]
    data: HashMap<String, InstallDataEntry>,
    #[serde(default)]
    processors: Vec<InstallProcessor>,
}

#[derive(Debug, Deserialize)]
struct InstallDataEntry {
    client: String,
}

#[derive(Debug, Deserialize)]
struct InstallProcessor {
    #[serde(default)]
    sides: Vec<String>,
    jar: String,
    #[serde(default)]
    classpath: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
}

/// Fetches available Fabric loader versions for a Minecraft version.
pub async fn fetch_fabric_versions(
    client: &reqwest::Client,
    mc_version: &str,
) -> Result<Vec<FabricLoaderInfo>, LoaderError> {
    let url = format!("{FABRIC_META_BASE}/versions/loader/{mc_version}");
    let entries: Vec<FabricLoaderEntry> = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(entries.into_iter().map(|e| e.loader).collect())
}

/// Installs Fabric Loader profile JSON and Maven libraries for `mc_version`.
pub async fn install_fabric_loader(
    client: &reqwest::Client,
    paths: &LauncherPaths,
    mc_version: &str,
    loader_version: &str,
    cancel: Arc<AtomicBool>,
) -> Result<LoaderSpec, LoaderError> {
    ensure_base_mc_installed(paths, mc_version)?;

    let url =
        format!("{FABRIC_META_BASE}/versions/loader/{mc_version}/{loader_version}/profile/json");
    let mut profile: VersionMetadata = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let expected_id = LoaderSpec::Fabric {
        loader_version: loader_version.to_string(),
    }
    .profile_version_id(mc_version);
    if profile.id.is_empty() {
        profile.id = expected_id.clone();
    }

    for lib in profile.windows_libraries()? {
        let dest = resolve_safe_child(&paths.libraries_dir(), &lib.relative_path)?;
        download_verified_file(
            client,
            &DownloadTask {
                url: lib.url,
                dest,
                expected_sha1: (!lib.sha1.is_empty()).then_some(lib.sha1),
            },
            &cancel,
            3,
        )
        .await?;
    }

    let json_path = version_json_path(&paths.versions_dir(), &profile.id)?;
    save_json_atomic(&json_path, &profile).map_err(VersionError::from)?;

    Ok(LoaderSpec::Fabric {
        loader_version: loader_version.to_string(),
    })
}

/// Computes the NeoForge version prefix matching a Minecraft version (e.g. `1.21.4` -> `21.4.`).
pub fn neoforge_prefix_for_mc(mc_version: &str) -> Option<String> {
    let mut parts = mc_version.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major != "1" {
        return None;
    }
    let patch = parts.next().unwrap_or("0");
    Some(format!("{minor}.{patch}."))
}

/// Fetches NeoForge versions compatible with `mc_version`.
pub async fn fetch_neoforge_versions(
    client: &reqwest::Client,
    mc_version: &str,
) -> Result<Vec<String>, LoaderError> {
    let Some(prefix) = neoforge_prefix_for_mc(mc_version) else {
        return Ok(Vec::new());
    };
    let resp: NeoForgeVersionsResponse = client
        .get(NEOFORGE_VERSIONS_URL)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut matches: Vec<String> = resp
        .versions
        .into_iter()
        .filter(|v| v.starts_with(&prefix) && !v.contains("-beta"))
        .collect();
    matches.reverse();
    Ok(matches)
}

/// Fetches promoted Forge loader versions (recommended/latest) for `mc_version`.
pub async fn fetch_forge_versions(
    client: &reqwest::Client,
    mc_version: &str,
) -> Result<Vec<String>, LoaderError> {
    let resp: ForgePromotionsResponse = client
        .get(FORGE_PROMOTIONS_URL)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut out = Vec::new();
    for suffix in ["recommended", "latest"] {
        let key = format!("{mc_version}-{suffix}");
        if let Some(ver) = resp.promos.get(&key)
            && !out.contains(ver)
        {
            out.push(ver.clone());
        }
    }
    Ok(out)
}

/// Downloads and executes a NeoForge or Forge installer archive cleanly without GUI prompts.
#[allow(clippy::too_many_arguments)]
pub async fn install_neoforge_or_forge(
    client: &reqwest::Client,
    paths: &LauncherPaths,
    java: &JavaRuntime,
    is_neoforge: bool,
    mc_version: &str,
    loader_version: &str,
    cancel: Arc<AtomicBool>,
) -> Result<LoaderSpec, LoaderError> {
    ensure_base_mc_installed(paths, mc_version)?;

    let (installer_url, file_tag, spec) = if is_neoforge {
        (
            format!(
                "{NEOFORGE_MAVEN_BASE}/net/neoforged/neoforge/{loader_version}/neoforge-{loader_version}-installer.jar"
            ),
            format!("neoforge-{loader_version}-installer.jar"),
            LoaderSpec::NeoForge {
                loader_version: loader_version.to_string(),
            },
        )
    } else {
        (
            format!(
                "{FORGE_MAVEN_BASE}/net/minecraftforge/forge/{mc_version}-{loader_version}/forge-{mc_version}-{loader_version}-installer.jar"
            ),
            format!("forge-{mc_version}-{loader_version}-installer.jar"),
            LoaderSpec::Forge {
                loader_version: loader_version.to_string(),
            },
        )
    };

    let work_dir = paths.updates_dir().join("loader_staging");
    std::fs::create_dir_all(&work_dir)?;
    let installer_jar = work_dir.join(&file_tag);

    download_verified_file(
        client,
        &DownloadTask {
            url: installer_url,
            dest: installer_jar.clone(),
            expected_sha1: None,
        },
        &cancel,
        3,
    )
    .await?;

    let profile_raw = read_zip_entry_string(&installer_jar, "install_profile.json")?;
    let version_raw = read_zip_entry_string(&installer_jar, "version.json")?;
    let install_profile: InstallProfile = serde_json::from_str(&profile_raw)?;
    let mut version_meta: VersionMetadata = serde_json::from_str(&version_raw)?;
    if version_meta.id.is_empty() {
        version_meta.id = spec.profile_version_id(mc_version);
    }

    // Download libraries declared by install_profile and version.json
    let fallback_maven = if is_neoforge {
        NEOFORGE_MAVEN_BASE
    } else {
        FORGE_MAVEN_BASE
    };
    download_loader_libraries(
        client,
        paths,
        &install_profile.libraries,
        fallback_maven,
        &cancel,
    )
    .await?;
    download_loader_libraries(
        client,
        paths,
        &version_meta.libraries,
        fallback_maven,
        &cancel,
    )
    .await?;

    // Extract `data/` entries from installer archive safely
    let extracted_data = work_dir.join("data");
    extract_zip_prefix(&installer_jar, "data/", &extracted_data)?;

    let mc_jar = version_jar_path(&paths.versions_dir(), mc_version)?;
    let mut vars: HashMap<String, String> = HashMap::new();
    vars.insert("SIDE".into(), "client".into());
    vars.insert("ROOT".into(), paths.data_dir.to_string_lossy().into_owned());
    vars.insert(
        "MINECRAFT_JAR".into(),
        mc_jar.to_string_lossy().into_owned(),
    );
    vars.insert(
        "LIBRARY_DIR".into(),
        paths.libraries_dir().to_string_lossy().into_owned(),
    );
    vars.insert(
        "INSTALLER".into(),
        installer_jar.to_string_lossy().into_owned(),
    );

    for (key, entry) in &install_profile.data {
        let resolved = if entry.client.starts_with('/') {
            let rel = entry.client.trim_start_matches('/');
            let data_rel = rel.strip_prefix("data/").unwrap_or(rel);
            resolve_safe_child(&extracted_data, Path::new(data_rel))?
                .to_string_lossy()
                .into_owned()
        } else if entry.client.starts_with('[') && entry.client.ends_with(']') {
            let coords = &entry.client[1..entry.client.len() - 1];
            let rel = maven_coords_to_relative_str(coords)?;
            resolve_safe_child(&paths.libraries_dir(), Path::new(&rel))?
                .to_string_lossy()
                .into_owned()
        } else {
            entry.client.clone()
        };
        vars.insert(key.clone(), resolved);
    }

    run_install_processors(
        java,
        &paths.libraries_dir(),
        &install_profile.processors,
        &vars,
    )
    .await?;

    let json_path = version_json_path(&paths.versions_dir(), &version_meta.id)?;
    save_json_atomic(&json_path, &version_meta).map_err(VersionError::from)?;

    let _ = std::fs::remove_dir_all(&work_dir);
    Ok(spec)
}

fn ensure_base_mc_installed(paths: &LauncherPaths, mc_version: &str) -> Result<(), LoaderError> {
    let jar = version_jar_path(&paths.versions_dir(), mc_version)?;
    let json = version_json_path(&paths.versions_dir(), mc_version)?;
    if !jar.is_file() || !json.is_file() {
        return Err(LoaderError::MissingBaseMinecraft(mc_version.to_string()));
    }
    Ok(())
}

async fn download_loader_libraries(
    client: &reqwest::Client,
    paths: &LauncherPaths,
    libs: &[LibraryEntry],
    fallback_maven: &str,
    cancel: &AtomicBool,
) -> Result<(), LoaderError> {
    for lib in libs {
        if let Some(art) = lib.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
            let rel_str = art
                .path
                .clone()
                .unwrap_or(maven_coords_to_relative_str(&lib.name)?);
            let dest = resolve_safe_child(&paths.libraries_dir(), Path::new(&rel_str))?;
            if art.url.is_empty() && dest.is_file() {
                continue;
            }
            if !art.url.is_empty() {
                download_verified_file(
                    client,
                    &DownloadTask {
                        url: art.url.clone(),
                        dest,
                        expected_sha1: (!art.sha1.is_empty()).then_some(art.sha1.clone()),
                    },
                    cancel,
                    3,
                )
                .await?;
            }
        } else {
            let rel_str = maven_coords_to_relative_str(&lib.name)?;
            let dest = resolve_safe_child(&paths.libraries_dir(), Path::new(&rel_str))?;
            if dest.is_file() {
                continue;
            }
            let base = lib
                .url
                .as_deref()
                .unwrap_or(fallback_maven)
                .trim_end_matches('/');
            let primary_url = format!("{base}/{rel_str}");
            if download_verified_file(
                client,
                &DownloadTask {
                    url: primary_url,
                    dest: dest.clone(),
                    expected_sha1: None,
                },
                cancel,
                2,
            )
            .await
            .is_err()
            {
                let mojang_url = format!("{MOJANG_LIBS_BASE}/{rel_str}");
                download_verified_file(
                    client,
                    &DownloadTask {
                        url: mojang_url,
                        dest,
                        expected_sha1: None,
                    },
                    cancel,
                    2,
                )
                .await?;
            }
        }
    }
    Ok(())
}

async fn run_install_processors(
    java: &JavaRuntime,
    libraries_dir: &Path,
    processors: &[InstallProcessor],
    vars: &HashMap<String, String>,
) -> Result<(), LoaderError> {
    for proc in processors {
        if !proc.sides.is_empty() && !proc.sides.iter().any(|s| s == "client") {
            continue;
        }

        let tool_rel = maven_coords_to_relative_str(&proc.jar)?;
        let tool_jar = resolve_safe_child(libraries_dir, Path::new(&tool_rel))?;
        let main_class = read_jar_main_class(&tool_jar)?;

        let mut cp = vec![tool_jar.to_string_lossy().into_owned()];
        for dep in &proc.classpath {
            let dep_rel = maven_coords_to_relative_str(dep)?;
            let dep_jar = resolve_safe_child(libraries_dir, Path::new(&dep_rel))?;
            cp.push(dep_jar.to_string_lossy().into_owned());
        }

        let resolved_args: Vec<String> = proc
            .args
            .iter()
            .map(|a| resolve_processor_arg(a, libraries_dir, vars))
            .collect::<Result<Vec<_>, _>>()?;

        let output = tokio::process::Command::new(&java.executable)
            .arg("-cp")
            .arg(cp.join(";"))
            .arg(&main_class)
            .args(&resolved_args)
            .output()
            .await?;

        if !output.status.success() {
            return Err(LoaderError::ProcessorFailed {
                main_class,
                code: output.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
    }
    Ok(())
}

fn resolve_processor_arg(
    raw: &str,
    libraries_dir: &Path,
    vars: &HashMap<String, String>,
) -> Result<String, LoaderError> {
    if raw.starts_with('[') && raw.ends_with(']') {
        let coords = &raw[1..raw.len() - 1];
        let rel = maven_coords_to_relative_str(coords)?;
        return Ok(resolve_safe_child(libraries_dir, Path::new(&rel))?
            .to_string_lossy()
            .into_owned());
    }
    let mut out = raw.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    Ok(out)
}

fn read_zip_entry_string(archive_path: &Path, name: &str) -> Result<String, LoaderError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut entry = archive
        .by_name(name)
        .map_err(|_| LoaderError::MissingArchiveEntry(name.to_string()))?;
    let mut buf = String::new();
    entry.read_to_string(&mut buf)?;
    Ok(buf)
}

fn read_jar_main_class(jar_path: &Path) -> Result<String, LoaderError> {
    let manifest = read_zip_entry_string(jar_path, "META-INF/MANIFEST.MF")?;
    for line in manifest.lines() {
        if let Some(val) = line.strip_prefix("Main-Class:") {
            return Ok(val.trim().to_string());
        }
    }
    Err(LoaderError::MissingArchiveEntry(String::from(
        "META-INF/MANIFEST.MF Main-Class",
    )))
}

fn extract_zip_prefix(
    archive_path: &Path,
    prefix: &str,
    dest_dir: &Path,
) -> Result<(), LoaderError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    std::fs::create_dir_all(dest_dir)?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(LoaderError::Path(PathSafetyError::UnsafeRelativePath(
                entry.name().to_string(),
            )));
        };
        let Ok(rel) = enclosed.strip_prefix(prefix) else {
            continue;
        };
        if rel.as_os_str().is_empty() || entry.is_dir() {
            continue;
        }
        let out_path = resolve_safe_child(dest_dir, rel)?;
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        std::fs::write(&out_path, &buf)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_neoforge_prefix_from_mc_version() {
        assert_eq!(neoforge_prefix_for_mc("1.21.4"), Some("21.4.".into()));
        assert_eq!(neoforge_prefix_for_mc("1.21"), Some("21.0.".into()));
        assert_eq!(neoforge_prefix_for_mc("26.1"), None);
    }

    #[test]
    fn parses_fabric_profile_json_with_inherits_from() {
        let raw = r#"{
            "id": "fabric-loader-0.16.10-1.21.4",
            "inheritsFrom": "1.21.4",
            "type": "release",
            "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
            "libraries": [
                { "name": "net.fabricmc:fabric-loader:0.16.10", "url": "https://maven.fabricmc.net/" }
            ]
        }"#;
        let meta: VersionMetadata = serde_json::from_str(raw).unwrap();
        assert_eq!(meta.inherits_from.as_deref(), Some("1.21.4"));
        let libs = meta.windows_libraries().unwrap();
        assert_eq!(libs.len(), 1);
        assert_eq!(
            libs[0].url,
            "https://maven.fabricmc.net/net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar"
        );
    }
}
