//! Official Minecraft: Java Edition version manifest and metadata parsing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::storage::{
    JsonStorageError, PathSafetyError, load_json_or_recover, resolve_safe_child, sanitize_segment,
    save_json_atomic,
};

/// Official Mojang Piston Meta v2 version manifest URL.
pub const VERSION_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug, Error)]
pub enum VersionError {
    #[error("Version '{0}' was not found in the manifest.")]
    NotFound(String),
    #[error("Version metadata for '{0}' is incomplete or corrupt: {1}")]
    InvalidMetadata(String, String),
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] JsonStorageError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionManifest {
    pub latest: LatestVersions,
    pub versions: Vec<VersionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatestVersions {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionSummary {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(rename = "releaseTime")]
    pub release_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VersionMetadata {
    pub id: String,
    #[serde(rename = "inheritsFrom", default)]
    pub inherits_from: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(rename = "mainClass", default)]
    pub main_class: String,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(rename = "assetIndex", default)]
    pub asset_index: Option<AssetIndexRef>,
    #[serde(default)]
    pub downloads: Option<VersionDownloads>,
    #[serde(default)]
    pub libraries: Vec<LibraryEntry>,
    #[serde(rename = "javaVersion", default)]
    pub java_version: Option<JavaRequirement>,
    #[serde(default)]
    pub arguments: Option<VersionArguments>,
    #[serde(rename = "minecraftArguments", default)]
    pub minecraft_arguments: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    #[serde(rename = "totalSize", default)]
    pub total_size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionDownloads {
    pub client: Option<DownloadArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadArtifact {
    #[serde(default)]
    pub path: Option<String>,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JavaRequirement {
    pub component: String,
    #[serde(rename = "majorVersion")]
    pub major_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub downloads: Option<LibraryDownloads>,
    #[serde(default)]
    pub natives: Option<HashMap<String, String>>,
    #[serde(default)]
    pub rules: Vec<OsRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryDownloads {
    #[serde(default)]
    pub artifact: Option<DownloadArtifact>,
    #[serde(default)]
    pub classifiers: HashMap<String, DownloadArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsRule {
    pub action: String,
    #[serde(default)]
    pub os: Option<OsSelector>,
    #[serde(default)]
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsSelector {
    pub name: Option<String>,
    pub arch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VersionArguments {
    #[serde(default)]
    pub game: Vec<ArgumentItem>,
    #[serde(default)]
    pub jvm: Vec<ArgumentItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentItem {
    Simple(String),
    Conditional {
        rules: Vec<OsRule>,
        value: ArgumentValue,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ArgumentValue {
    Single(String),
    Multiple(Vec<String>),
}

/// Resolved downloadable library or native artifact for Windows x64.
#[derive(Debug, Clone)]
pub struct ResolvedLibrary {
    pub relative_path: PathBuf,
    pub url: String,
    pub sha1: String,
    pub size: u64,
    pub is_native: bool,
}

/// Evaluates Mojang OS/feature rules for a Windows 11 x64 host.
pub fn rules_allow_windows(rules: &[OsRule]) -> bool {
    if rules.is_empty() {
        return true;
    }

    let mut allowed = false;
    for rule in rules {
        if let Some(features) = &rule.features
            && features.values().any(|&v| v)
        {
            // Optional features (demo mode, custom resolution) are disabled by default.
            continue;
        }

        let os_matches = match &rule.os {
            None => true,
            Some(os) => {
                let name_ok = os
                    .name
                    .as_deref()
                    .is_none_or(|n| n.eq_ignore_ascii_case("windows"));
                let arch_ok = os
                    .arch
                    .as_deref()
                    .is_none_or(|a| a.eq_ignore_ascii_case("x86_64") || a == "x64");
                name_ok && arch_ok
            }
        };

        if os_matches {
            allowed = rule.action == "allow";
        }
    }
    allowed
}

impl VersionMetadata {
    pub fn required_java_major(&self) -> u32 {
        self.java_version
            .as_ref()
            .map(|j| j.major_version)
            .unwrap_or(8)
    }

    /// Returns the base version ID whose client JAR should be used on the classpath.
    pub fn effective_jar_id(&self) -> &str {
        self.inherits_from.as_deref().unwrap_or(&self.id)
    }

    /// Collects all Windows-applicable library JARs and native JARs with safe relative paths.
    pub fn windows_libraries(&self) -> Result<Vec<ResolvedLibrary>, VersionError> {
        let mut out = Vec::new();
        for lib in &self.libraries {
            if !rules_allow_windows(&lib.rules) {
                continue;
            }
            if let Some(downloads) = &lib.downloads {
                if let Some(artifact) = &downloads.artifact {
                    let rel = artifact_relative_path(&lib.name, artifact)?;
                    out.push(ResolvedLibrary {
                        relative_path: rel,
                        url: artifact.url.clone(),
                        sha1: artifact.sha1.clone(),
                        size: artifact.size,
                        is_native: false,
                    });
                }

                if let Some(natives_map) = &lib.natives
                    && let Some(classifier_tpl) = natives_map.get("windows")
                {
                    let key = classifier_tpl.replace("${arch}", "64");
                    if let Some(native_art) = downloads.classifiers.get(&key) {
                        let rel = artifact_relative_path(&lib.name, native_art)?;
                        out.push(ResolvedLibrary {
                            relative_path: rel,
                            url: native_art.url.clone(),
                            sha1: native_art.sha1.clone(),
                            size: native_art.size,
                            is_native: true,
                        });
                    }
                }
            } else if let Some(base_url) = &lib.url {
                let rel_str = maven_coords_to_relative_str(&lib.name)?;
                let rel = resolve_safe_child(Path::new(""), Path::new(&rel_str))?;
                let base = base_url.trim_end_matches('/');
                out.push(ResolvedLibrary {
                    relative_path: rel,
                    url: format!("{base}/{rel_str}"),
                    sha1: String::new(),
                    size: 0,
                    is_native: false,
                });
            }
        }
        Ok(out)
    }

    /// Resolves conditional/simple arguments for Windows 11 x64.
    pub fn resolve_args(items: &[ArgumentItem]) -> Vec<String> {
        let mut out = Vec::new();
        for item in items {
            match item {
                ArgumentItem::Simple(val) => out.push(val.clone()),
                ArgumentItem::Conditional { rules, value } => {
                    if rules_allow_windows(rules) {
                        match value {
                            ArgumentValue::Single(s) => out.push(s.clone()),
                            ArgumentValue::Multiple(list) => out.extend(list.iter().cloned()),
                        }
                    }
                }
            }
        }
        out
    }
}

fn artifact_relative_path(
    maven_coords: &str,
    artifact: &DownloadArtifact,
) -> Result<PathBuf, VersionError> {
    if let Some(path) = &artifact.path {
        let candidate = resolve_safe_child(Path::new(""), Path::new(path))?;
        return Ok(candidate);
    }
    let rel = maven_coords_to_relative_str(maven_coords)?;
    Ok(resolve_safe_child(Path::new(""), Path::new(&rel))?)
}

/// Converts Maven coordinates (`group:artifact:version[:classifier][@ext]`) to relative path string.
pub fn maven_coords_to_relative_str(maven_coords: &str) -> Result<String, VersionError> {
    let (coords_no_ext, ext) = match maven_coords.split_once('@') {
        Some((c, e)) => (c, e),
        None => (maven_coords, "jar"),
    };
    let parts: Vec<&str> = coords_no_ext.split(':').collect();
    if parts.len() < 3 {
        return Err(VersionError::InvalidMetadata(
            maven_coords.to_string(),
            String::from("Invalid maven coordinate"),
        ));
    }
    let group_path = parts[0].replace('.', "/");
    let artifact_id = parts[1];
    let version = parts[2];
    let classifier = parts.get(3).copied().filter(|c| !c.is_empty());
    let file_name = match classifier {
        Some(c) => format!("{artifact_id}-{version}-{c}.{ext}"),
        None => format!("{artifact_id}-{version}.{ext}"),
    };
    Ok(format!("{group_path}/{artifact_id}/{version}/{file_name}"))
}

/// Fetches the official version manifest and caches it locally.
pub async fn fetch_version_manifest(
    client: &reqwest::Client,
    versions_dir: &Path,
) -> Result<VersionManifest, VersionError> {
    let resp = client.get(VERSION_MANIFEST_URL).send().await?;
    let resp = resp.error_for_status()?;
    let manifest: VersionManifest = resp.json().await?;
    let cache_path = versions_dir.join("version_manifest_v2.json");
    save_json_atomic(&cache_path, &manifest)?;
    Ok(manifest)
}

/// Loads cached manifest if available (for offline browsing).
pub fn load_cached_manifest(versions_dir: &Path) -> Option<VersionManifest> {
    let path = versions_dir.join("version_manifest_v2.json");
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Returns the local metadata file path `versions/<id>/<id>.json`.
pub fn version_json_path(versions_dir: &Path, version_id: &str) -> Result<PathBuf, VersionError> {
    let safe_id = sanitize_segment(version_id)?;
    Ok(versions_dir.join(&safe_id).join(format!("{safe_id}.json")))
}

/// Returns the local client JAR path `versions/<id>/<id>.jar`.
pub fn version_jar_path(versions_dir: &Path, version_id: &str) -> Result<PathBuf, VersionError> {
    let safe_id = sanitize_segment(version_id)?;
    Ok(versions_dir.join(&safe_id).join(format!("{safe_id}.jar")))
}

/// Fetches or loads cached version metadata JSON.
pub async fn fetch_version_metadata(
    client: &reqwest::Client,
    versions_dir: &Path,
    summary: &VersionSummary,
) -> Result<VersionMetadata, VersionError> {
    let json_path = version_json_path(versions_dir, &summary.id)?;
    let resp = client.get(&summary.url).send().await?.error_for_status()?;
    let meta: VersionMetadata = resp.json().await?;
    save_json_atomic(&json_path, &meta)?;
    Ok(meta)
}

/// Loads cached version metadata from disk, merging `inheritsFrom` parent profiles when present.
pub fn load_cached_version_metadata(
    versions_dir: &Path,
    version_id: &str,
) -> Result<VersionMetadata, VersionError> {
    load_cached_version_metadata_depth(versions_dir, version_id, 0)
}

fn load_cached_version_metadata_depth(
    versions_dir: &Path,
    version_id: &str,
    depth: usize,
) -> Result<VersionMetadata, VersionError> {
    if depth > 4 {
        return Err(VersionError::InvalidMetadata(
            version_id.to_string(),
            String::from("inheritsFrom depth exceeded"),
        ));
    }
    let path = version_json_path(versions_dir, version_id)?;
    if !path.exists() {
        return Err(VersionError::NotFound(version_id.to_string()));
    }
    let mut meta = load_json_or_recover::<VersionMetadata>(&path)?.into_value();
    if meta.id.is_empty() || meta.main_class.is_empty() {
        return Err(VersionError::InvalidMetadata(
            version_id.to_string(),
            String::from("missing id or mainClass"),
        ));
    }

    if let Some(parent_id) = meta.inherits_from.clone() {
        let parent = load_cached_version_metadata_depth(versions_dir, &parent_id, depth + 1)?;
        meta.inherits_from = Some(parent.effective_jar_id().to_string());
        if meta.assets.is_none() {
            meta.assets = parent.assets;
        }
        if meta.asset_index.is_none() {
            meta.asset_index = parent.asset_index;
        }
        if meta.downloads.is_none() {
            meta.downloads = parent.downloads;
        }
        if meta.java_version.is_none() {
            meta.java_version = parent.java_version;
        }
        meta.libraries.extend(parent.libraries);
        if let Some(parent_args) = parent.arguments {
            let mut merged = parent_args;
            if let Some(child_args) = meta.arguments {
                merged.jvm.extend(child_args.jvm);
                merged.game.extend(child_args.game);
            }
            meta.arguments = Some(merged);
        }
        if meta.minecraft_arguments.is_none() {
            meta.minecraft_arguments = parent.minecraft_arguments;
        }
    }

    Ok(meta)
}

/// Lists locally installed version IDs (those that have both `<id>.json` and `<id>.jar`).
pub fn list_installed_versions(versions_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(versions_dir) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().join(format!("{name}.json")).exists()
                && entry.path().join(format!("{name}.jar")).exists()
            {
                ids.push(name);
            }
        }
    }
    ids.sort();
    ids.reverse();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_windows_os_rules_correctly() {
        let mac_only = vec![OsRule {
            action: "allow".into(),
            os: Some(OsSelector {
                name: Some("osx".into()),
                arch: None,
            }),
            features: None,
        }];
        assert!(!rules_allow_windows(&mac_only));

        let all_except_linux = vec![
            OsRule {
                action: "allow".into(),
                os: None,
                features: None,
            },
            OsRule {
                action: "disallow".into(),
                os: Some(OsSelector {
                    name: Some("linux".into()),
                    arch: None,
                }),
                features: None,
            },
        ];
        assert!(rules_allow_windows(&all_except_linux));
    }

    #[test]
    fn parses_version_metadata_and_extracts_windows_libraries() {
        let raw = r#"{
            "id": "1.21.4",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "javaVersion": { "component": "java-runtime-delta", "majorVersion": 21 },
            "libraries": [
                {
                    "name": "com.mojang:logging:1.2.7",
                    "downloads": {
                        "artifact": {
                            "path": "com/mojang/logging/1.2.7/logging-1.2.7.jar",
                            "sha1": "abc123",
                            "size": 100,
                            "url": "https://libraries.minecraft.net/com/mojang/logging/1.2.7/logging-1.2.7.jar"
                        }
                    }
                },
                {
                    "name": "org.lwjgl:lwjgl-macos:3.3.3",
                    "rules": [{ "action": "allow", "os": { "name": "osx" } }],
                    "downloads": {
                        "artifact": {
                            "path": "org/lwjgl/macos.jar",
                            "sha1": "def456",
                            "size": 50,
                            "url": "https://libraries.minecraft.net/org/lwjgl/macos.jar"
                        }
                    }
                }
            ]
        }"#;
        let meta: VersionMetadata = serde_json::from_str(raw).unwrap();
        assert_eq!(meta.required_java_major(), 21);
        let libs = meta.windows_libraries().unwrap();
        assert_eq!(libs.len(), 1);
        assert_eq!(
            libs[0].relative_path,
            PathBuf::from("com/mojang/logging/1.2.7/logging-1.2.7.jar")
        );
    }
}
