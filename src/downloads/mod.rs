//! Asynchronous download queue with retries, cancellation, progress, and SHA-1 verification.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::storage::{LauncherPaths, PathSafetyError, resolve_safe_child, save_json_atomic};
use crate::versions::{
    AssetIndexRef, VersionError, VersionMetadata, version_jar_path, version_json_path,
};

const RESOURCES_BASE_URL: &str = "https://resources.download.minecraft.net";

#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("Download cancelled by user.")]
    Cancelled,
    #[error("SHA-1 verification failed for {path}: expected {expected}, got {actual}")]
    HashMismatch {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("HTTP download failed for {url}: {source}")]
    Http {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssetIndexFile {
    pub objects: HashMap<String, AssetObject>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

/// Single verified download job.
#[derive(Debug, Clone)]
pub struct DownloadTask {
    pub url: String,
    pub dest: PathBuf,
    pub expected_sha1: Option<String>,
}

/// Progress update emitted during batch installation.
#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub completed: usize,
    pub total: usize,
    pub label: String,
}

/// Computes lowercase hex SHA-1 digest of a local file.
pub fn file_sha1_hex(path: &Path) -> Result<String, std::io::Error> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Returns `true` if `path` exists and matches `expected_sha1` (when provided).
pub fn is_valid_cached_file(path: &Path, expected_sha1: Option<&str>) -> bool {
    if !path.is_file() {
        return false;
    }
    match expected_sha1 {
        Some(expected) if !expected.is_empty() => file_sha1_hex(path)
            .map(|actual| actual.eq_ignore_ascii_case(expected))
            .unwrap_or(false),
        _ => true,
    }
}

/// Downloads a single file atomically with retries, cancellation, and SHA-1 verification.
pub async fn download_verified_file(
    client: &reqwest::Client,
    task: &DownloadTask,
    cancel: &AtomicBool,
    max_attempts: usize,
) -> Result<(), DownloadError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }

    if is_valid_cached_file(&task.dest, task.expected_sha1.as_deref()) {
        return Ok(());
    }

    if let Some(parent) = task.dest.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut last_err: Option<DownloadError> = None;
    for attempt in 1..=max_attempts.max(1) {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }

        match download_once(client, task, cancel).await {
            Ok(()) => return Ok(()),
            Err(DownloadError::Cancelled) => return Err(DownloadError::Cancelled),
            Err(err) => {
                last_err = Some(err);
                if attempt < max_attempts {
                    tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                }
            }
        }
    }

    Err(last_err.expect("at least one attempt ran"))
}

async fn download_once(
    client: &reqwest::Client,
    task: &DownloadTask,
    cancel: &AtomicBool,
) -> Result<(), DownloadError> {
    let mut resp = client
        .get(&task.url)
        .send()
        .await
        .map_err(|source| DownloadError::Http {
            url: task.url.clone(),
            source,
        })?
        .error_for_status()
        .map_err(|source| DownloadError::Http {
            url: task.url.clone(),
            source,
        })?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = task.dest.with_extension(format!("part.{nanos}"));

    let result = async {
        let mut file = std::fs::File::create(&tmp_path)?;
        let mut hasher = Sha1::new();

        while let Some(bytes) = resp.chunk().await.map_err(|source| DownloadError::Http {
            url: task.url.clone(),
            source,
        })? {
            if cancel.load(Ordering::Relaxed) {
                return Err(DownloadError::Cancelled);
            }
            hasher.update(&bytes);
            file.write_all(&bytes)?;
        }
        file.sync_all()?;

        if let Some(expected) = &task.expected_sha1
            && !expected.is_empty()
        {
            let actual = hex::encode(hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(DownloadError::HashMismatch {
                    path: task.dest.display().to_string(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }

        std::fs::rename(&tmp_path, &task.dest)?;
        Ok(())
    }
    .await;

    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    result
}

/// Fetches and validates the asset index JSON for a version.
pub async fn ensure_asset_index(
    client: &reqwest::Client,
    assets_dir: &Path,
    index_ref: &AssetIndexRef,
    cancel: &AtomicBool,
) -> Result<AssetIndexFile, DownloadError> {
    let safe_id = format!("{}.json", crate::storage::sanitize_segment(&index_ref.id)?);
    let index_path = assets_dir.join("indexes").join(safe_id);

    download_verified_file(
        client,
        &DownloadTask {
            url: index_ref.url.clone(),
            dest: index_path.clone(),
            expected_sha1: Some(index_ref.sha1.clone()),
        },
        cancel,
        3,
    )
    .await?;

    let raw = std::fs::read_to_string(&index_path)?;
    Ok(serde_json::from_str(&raw)?)
}

/// Installs an official Minecraft version (metadata, client JAR, libraries, asset index, and objects).
///
/// Never marks an incomplete download as installed: `<id>.jar` is written atomically only after
/// libraries and assets complete, or verified before launch.
pub async fn install_version_files<F>(
    client: &reqwest::Client,
    paths: &LauncherPaths,
    meta: &VersionMetadata,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<(), DownloadError>
where
    F: Fn(DownloadProgress) + Send + Sync + 'static,
{
    let progress_cb = Arc::new(on_progress);

    // 1. Save metadata JSON
    let json_path = version_json_path(&paths.versions_dir(), &meta.id)?;
    save_json_atomic(&json_path, meta).map_err(VersionError::from)?;

    // 2. Build task list: client JAR + libraries + asset objects
    let mut tasks = Vec::new();
    if let Some(client_art) = meta.downloads.as_ref().and_then(|d| d.client.as_ref()) {
        tasks.push(DownloadTask {
            url: client_art.url.clone(),
            dest: version_jar_path(&paths.versions_dir(), &meta.id)?,
            expected_sha1: Some(client_art.sha1.clone()),
        });
    }

    for lib in meta.windows_libraries()? {
        let dest = resolve_safe_child(&paths.libraries_dir(), &lib.relative_path)?;
        tasks.push(DownloadTask {
            url: lib.url,
            dest,
            expected_sha1: Some(lib.sha1),
        });
    }

    if let Some(asset_ref) = &meta.asset_index {
        let asset_index =
            ensure_asset_index(client, &paths.assets_dir(), asset_ref, &cancel).await?;
        for obj in asset_index.objects.values() {
            if obj.hash.len() < 2 {
                continue;
            }
            let prefix = &obj.hash[..2];
            let rel = PathBuf::from("objects").join(prefix).join(&obj.hash);
            let dest = resolve_safe_child(&paths.assets_dir(), &rel)?;
            tasks.push(DownloadTask {
                url: format!("{RESOURCES_BASE_URL}/{prefix}/{}", obj.hash),
                dest,
                expected_sha1: Some(obj.hash.clone()),
            });
        }
    }

    let total = tasks.len();
    let completed = Arc::new(AtomicUsize::new(0));
    let semaphore = Arc::new(Semaphore::new(8));
    let mut handles = Vec::with_capacity(total);

    for task in tasks {
        let permit = semaphore.clone();
        let client = client.clone();
        let cancel = cancel.clone();
        let completed = completed.clone();
        let cb = progress_cb.clone();
        let version_id = meta.id.clone();

        handles.push(tokio::spawn(async move {
            let _guard = permit
                .acquire()
                .await
                .map_err(|_| DownloadError::Cancelled)?;
            download_verified_file(&client, &task, &cancel, 3).await?;
            let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
            if done == total || done.is_multiple_of(25) {
                cb(DownloadProgress {
                    completed: done,
                    total,
                    label: format!("Installing {version_id}: {done}/{total} files"),
                });
            }
            Ok::<(), DownloadError>(())
        }));
    }

    for handle in handles {
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err),
            Err(_) => return Err(DownloadError::Cancelled),
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_validation_detects_match_and_mismatch() {
        let dir = std::env::temp_dir().join("hearth_launcher_sha1_test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.bin");
        std::fs::write(&file, b"hello minecraft").unwrap();

        let digest = file_sha1_hex(&file).unwrap();
        assert!(is_valid_cached_file(&file, Some(&digest)));
        assert!(!is_valid_cached_file(
            &file,
            Some("0000000000000000000000000000000000000000")
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
