//! Windows Java runtime discovery, validation, and authorized Adoptium JRE installation.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::Deserialize;
use thiserror::Error;

use crate::downloads::{DownloadTask, download_verified_file};
use crate::storage::{PathSafetyError, resolve_safe_child};

#[derive(Debug, Error)]
pub enum JavaError {
    #[error(
        "No compatible Java {required_major}+ runtime found. Install or select a Java {required_major} runtime."
    )]
    NoCompatibleRuntime { required_major: u32 },
    #[error("Selected Java executable does not exist: {0}")]
    MissingExecutable(PathBuf),
    #[error(
        "Incompatible Java version: Minecraft requires Java {required}, but selected runtime is Java {actual}."
    )]
    IncompatibleVersion { required: u32, actual: u32 },
    #[error("Failed to download or extract Java runtime: {0}")]
    InstallFailed(String),
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

/// Discovered Java runtime installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaRuntime {
    pub executable: PathBuf,
    pub version_string: String,
    pub major_version: u32,
    pub is_64_bit: bool,
    pub source_label: String,
}

/// Parses a Java version string (e.g., `"1.8.0_412"`, `"17.0.10"`, `"21.0.5+11"`) into major version.
pub fn parse_java_major(raw: &str) -> Option<u32> {
    let clean = raw.trim().trim_matches('"');
    let core = clean.split(['+', '-', '_']).next()?;
    let mut parts = core.split('.');
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// Validates that `runtime` satisfies a Minecraft version's required Java major version.
pub fn validate_runtime_for_version(
    runtime: &JavaRuntime,
    required_major: u32,
) -> Result<(), JavaError> {
    if !runtime.executable.is_file() {
        return Err(JavaError::MissingExecutable(runtime.executable.clone()));
    }
    if required_major <= 8 {
        if runtime.major_version < 8 {
            return Err(JavaError::IncompatibleVersion {
                required: required_major,
                actual: runtime.major_version,
            });
        }
        return Ok(());
    }
    if runtime.major_version < required_major {
        return Err(JavaError::IncompatibleVersion {
            required: required_major,
            actual: runtime.major_version,
        });
    }
    Ok(())
}

/// Discovers Java installations across `JAVA_HOME`, `PATH`, Windows standard folders, and managed runtimes.
pub fn discover_java_runtimes(managed_runtimes_dir: &Path) -> Vec<JavaRuntime> {
    let mut candidates = Vec::new();

    if let Some(java_home) = std::env::var_os("JAVA_HOME") {
        candidates.push((PathBuf::from(java_home), "JAVA_HOME"));
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for entry in std::env::split_paths(&path_var) {
            if (entry.join("javaw.exe").is_file() || entry.join("java.exe").is_file())
                && let Some(parent) = entry.parent()
            {
                candidates.push((parent.to_path_buf(), "PATH"));
            }
        }
    }

    let mut search_roots = vec![managed_runtimes_dir.to_path_buf()];
    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(env_key) {
            let p = PathBuf::from(base);
            search_roots.push(p.join("Java"));
            search_roots.push(p.join("Eclipse Adoptium"));
            search_roots.push(p.join("Microsoft"));
            search_roots.push(p.join("Programs").join("Eclipse Adoptium"));
            search_roots.push(p.join("Zulu"));
        }
    }

    for root in search_roots {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    let label = if root == managed_runtimes_dir {
                        "Managed"
                    } else {
                        "System"
                    };
                    candidates.push((entry.path(), label));
                }
            }
        }
    }

    let mut seen_exes = HashSet::new();
    let mut runtimes = Vec::new();

    for (home, label) in candidates {
        let exe = home.join("bin").join("javaw.exe");
        let exe = if exe.is_file() {
            exe
        } else {
            let fallback = home.join("bin").join("java.exe");
            if fallback.is_file() {
                fallback
            } else {
                continue;
            }
        };

        let canonical = std::fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
        if !seen_exes.insert(canonical) {
            continue;
        }

        if let Some(runtime) = inspect_java_home(&home, exe, label) {
            runtimes.push(runtime);
        }
    }

    runtimes.sort_by_key(|a| std::cmp::Reverse(a.major_version));
    runtimes
}

fn inspect_java_home(home: &Path, executable: PathBuf, source_label: &str) -> Option<JavaRuntime> {
    let release_path = home.join("release");
    if let Ok(contents) = std::fs::read_to_string(&release_path) {
        let mut version_string = None;
        let mut is_64_bit = true;
        for line in contents.lines() {
            if let Some(val) = line.strip_prefix("JAVA_VERSION=") {
                version_string = Some(val.trim().trim_matches('"').to_string());
            } else if let Some(val) = line.strip_prefix("OS_ARCH=") {
                is_64_bit = val.contains("64");
            }
        }
        if let Some(ver) = version_string
            && let Some(major) = parse_java_major(&ver)
        {
            return Some(JavaRuntime {
                executable,
                version_string: ver,
                major_version: major,
                is_64_bit,
                source_label: source_label.to_string(),
            });
        }
    }

    // Fallback: execute `java -version`
    let output = std::process::Command::new(&executable)
        .arg("-version")
        .output()
        .ok()?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let ver = extract_quoted_version(&combined)?;
    let major = parse_java_major(&ver)?;
    let is_64_bit = combined.contains("64-Bit");
    Some(JavaRuntime {
        executable,
        version_string: ver,
        major_version: major,
        is_64_bit,
        source_label: source_label.to_string(),
    })
}

fn extract_quoted_version(text: &str) -> Option<String> {
    let start = text.find('"')? + 1;
    let rest = &text[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Selects the best compatible runtime for `required_major`.
pub fn select_best_runtime(
    runtimes: &[JavaRuntime],
    required_major: u32,
) -> Result<JavaRuntime, JavaError> {
    // Prefer exact major match first, otherwise lowest >= required_major
    let mut compatible: Vec<&JavaRuntime> = runtimes
        .iter()
        .filter(|rt| validate_runtime_for_version(rt, required_major).is_ok())
        .collect();
    compatible.sort_by_key(|rt| {
        let exact_bias = if rt.major_version == required_major {
            0
        } else {
            1
        };
        (exact_bias, rt.major_version)
    });
    compatible
        .first()
        .copied()
        .cloned()
        .ok_or(JavaError::NoCompatibleRuntime { required_major })
}

#[derive(Debug, Deserialize)]
struct AdoptiumReleasesResponse {
    #[serde(default)]
    most_recent_feature_release: Option<u32>,
    #[serde(default)]
    most_recent_lts: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct AdoptiumAssetEntry {
    binary: Option<AdoptiumBinary>,
}

#[derive(Debug, Deserialize)]
struct AdoptiumBinary {
    package: Option<AdoptiumPackage>,
}

#[derive(Debug, Deserialize)]
struct AdoptiumPackage {
    link: String,
    #[serde(default)]
    checksum: Option<String>,
}

/// Resolves the newest Windows x64 Temurin Java major version from Adoptium (fallback 21).
pub async fn fetch_latest_adoptium_major(client: &reqwest::Client) -> u32 {
    let Ok(resp) = client
        .get("https://api.adoptium.net/v3/info/available_releases")
        .send()
        .await
    else {
        return 21;
    };
    let Ok(ok_resp) = resp.error_for_status() else {
        return 21;
    };
    let Ok(info) = ok_resp.json::<AdoptiumReleasesResponse>().await else {
        return 21;
    };
    info.most_recent_feature_release
        .or(info.most_recent_lts)
        .filter(|&v| v >= 21)
        .unwrap_or(21)
}

/// Returns deduplicated recommended Java major versions `[8, 17, 21, ...latest]`.
pub fn recommended_java_targets(latest_major: u32) -> Vec<u32> {
    let mut targets = vec![8, 17, 21];
    if latest_major > 21 && !targets.contains(&latest_major) {
        targets.push(latest_major);
    }
    targets
}

/// Returns true when a valid executable for exact `major` is already detected on disk.
pub fn is_java_major_installed(runtimes: &[JavaRuntime], major: u32) -> bool {
    runtimes
        .iter()
        .any(|r| r.major_version == major && r.executable.is_file())
}

/// Filters `recommended_java_targets` to exclude Java versions already present on the PC.
pub fn missing_recommended_java_majors(runtimes: &[JavaRuntime], latest_major: u32) -> Vec<u32> {
    recommended_java_targets(latest_major)
        .into_iter()
        .filter(|&major| !is_java_major_installed(runtimes, major))
        .collect()
}

/// Downloads and safely extracts an authorized Eclipse Temurin Windows x64 JRE,
/// verifying Adoptium's SHA-256 checksum when available.
pub async fn install_adoptium_jre(
    client: &reqwest::Client,
    managed_runtimes_dir: &Path,
    major_version: u32,
    cancel: &AtomicBool,
) -> Result<JavaRuntime, JavaError> {
    let meta_url = format!(
        "https://api.adoptium.net/v3/assets/latest/{major_version}/hotspot?os=windows&architecture=x64&image_type=jre"
    );
    let (url, expected_sha256) = match client.get(&meta_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(entries) = resp.json::<Vec<AdoptiumAssetEntry>>().await
                && let Some(pkg) = entries
                    .into_iter()
                    .filter_map(|e| e.binary.and_then(|b| b.package))
                    .next()
            {
                (pkg.link, pkg.checksum)
            } else {
                (
                    format!(
                        "https://api.adoptium.net/v3/binary/latest/{major_version}/ga/windows/x64/jre/hotspot/normal/eclipse"
                    ),
                    None,
                )
            }
        }
        _ => (
            format!(
                "https://api.adoptium.net/v3/binary/latest/{major_version}/ga/windows/x64/jre/hotspot/normal/eclipse"
            ),
            None,
        ),
    };

    let archive_path = managed_runtimes_dir.join(format!("temurin-{major_version}-win-x64.zip"));
    download_verified_file(
        client,
        &DownloadTask {
            url,
            dest: archive_path.clone(),
            expected_sha1: None,
        },
        cancel,
        3,
    )
    .await
    .map_err(|e| JavaError::InstallFailed(e.to_string()))?;

    if let Some(expected) = expected_sha256 {
        let actual = crate::updater::file_sha256_hex(&archive_path)
            .map_err(|e| JavaError::InstallFailed(e.to_string()))?;
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            let _ = std::fs::remove_file(&archive_path);
            return Err(JavaError::InstallFailed(format!(
                "Adoptium Java {major_version} SHA-256 mismatch (expected {expected}, got {actual})"
            )));
        }
    }

    let target_dir = managed_runtimes_dir.join(format!("temurin-{major_version}"));
    extract_zip_strip_root(&archive_path, &target_dir)?;
    let _ = std::fs::remove_file(&archive_path);

    let exe = target_dir.join("bin").join("javaw.exe");
    inspect_java_home(&target_dir, exe, "Managed")
        .ok_or_else(|| JavaError::InstallFailed(String::from("Extracted JRE missing version info")))
}

/// Extracts a ZIP archive into `dest_dir`, stripping a single top-level directory and guarding against zip-slip.
pub fn extract_zip_strip_root(archive_path: &Path, dest_dir: &Path) -> Result<(), JavaError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    std::fs::create_dir_all(dest_dir)?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(JavaError::Path(PathSafetyError::UnsafeRelativePath(
                entry.name().to_string(),
            )));
        };

        let mut components = enclosed.components();
        let _first = components.next();
        let stripped: PathBuf = components.collect();
        if stripped.as_os_str().is_empty() {
            continue;
        }

        let out_path = resolve_safe_child(dest_dir, &stripped)?;
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out_file = std::fs::File::create(&out_path)?;
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            use std::io::Write;
            out_file.write_all(&buf)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_and_modern_java_versions() {
        assert_eq!(parse_java_major("1.8.0_412"), Some(8));
        assert_eq!(parse_java_major("\"17.0.11\""), Some(17));
        assert_eq!(parse_java_major("21.0.5+11-LTS"), Some(21));
    }

    #[test]
    fn rejects_incompatible_java_major_version() {
        let temp_exe = std::env::temp_dir().join("hearth_launcher_dummy_javaw.exe");
        std::fs::write(&temp_exe, b"").unwrap();
        let rt = JavaRuntime {
            executable: temp_exe.clone(),
            version_string: "17.0.10".into(),
            major_version: 17,
            is_64_bit: true,
            source_label: "Test".into(),
        };
        assert!(validate_runtime_for_version(&rt, 21).is_err());
        assert!(validate_runtime_for_version(&rt, 17).is_ok());
        let _ = std::fs::remove_file(&temp_exe);
    }

    #[test]
    fn recommended_java_skips_installed_and_deduplicates_latest() {
        assert_eq!(recommended_java_targets(21), vec![8, 17, 21]);
        assert_eq!(recommended_java_targets(25), vec![8, 17, 21, 25]);

        let temp_exe = std::env::temp_dir().join("hearth_launcher_skip_javaw.exe");
        std::fs::write(&temp_exe, b"").unwrap();
        let installed = vec![JavaRuntime {
            executable: temp_exe.clone(),
            version_string: "17.0.11".into(),
            major_version: 17,
            is_64_bit: true,
            source_label: "System".into(),
        }];
        assert_eq!(
            missing_recommended_java_majors(&installed, 25),
            vec![8, 21, 25]
        );
        let _ = std::fs::remove_file(&temp_exe);
    }
}
