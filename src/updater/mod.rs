//! Background launcher update checks, Ed25519 + SHA-256 verification, staging, and rollback.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::storage::{
    JsonStorageError, LauncherPaths, PathSafetyError, sanitize_segment, save_json_atomic,
};

/// Default GitHub Releases manifest URL used when `settings.update_manifest_url` is unset.
pub const DEFAULT_UPDATE_MANIFEST_URL: &str = "https://github.com/HasanMansoor89/Hearth-Launcher/releases/latest/download/update-manifest.json";

/// Optional build-time Ed25519 verifying key embedded by signed release builds.
pub const BUILT_IN_UPDATE_PUBLIC_KEY_HEX: Option<&str> = option_env!("HEARTH_UPDATE_PUBLIC_KEY");

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("Update manifest URL or trusted Ed25519 verifying key is not configured.")]
    UpdateNotConfigured,
    #[error("Invalid Ed25519 verifying key or signature encoding.")]
    InvalidCryptoEncoding,
    #[error("Update authenticity verification failed: invalid Ed25519 signature.")]
    InvalidSignature,
    #[error("Update integrity check failed: expected SHA-256 {expected}, got {actual}.")]
    DigestMismatch { expected: String, actual: String },
    #[error("Update download cancelled.")]
    Cancelled,
    #[error("Cannot apply update without explicit user confirmation.")]
    MissingConfirmation,
    #[error("Failed to stage or apply update: {0}")]
    StagingFailed(String),
    #[error("HTTP error during update check: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] JsonStorageError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

/// Signed update manifest published at the configured update URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub download_url: String,
    pub sha256: String,
    pub signature_hex: String,
    #[serde(default)]
    pub release_notes: String,
}

/// Staged, cryptographically verified update waiting for explicit user restart confirmation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub staged_binary_path: PathBuf,
    pub sha256: String,
    pub release_notes: String,
}

/// Persistent update/rollback record (`updates/update_state.json`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UpdateStateRecord {
    pub pending_version: Option<String>,
    pub rollback_backup_path: Option<PathBuf>,
    pub last_status: String,
}

/// Compares semantic versions (`MAJOR.MINOR.PATCH`) to determine if `candidate` is newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let parse = |s: &str| -> Option<(u64, u64, u64)> {
        let clean = s.trim().trim_start_matches('v');
        let mut parts = clean.split('.');
        let maj = parts.next()?.parse().ok()?;
        let min = parts.next().unwrap_or("0").parse().ok()?;
        let pat = parts.next().unwrap_or("0").parse().ok()?;
        Some((maj, min, pat))
    };
    match (parse(current), parse(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Computes canonical signed message bytes for an update manifest.
pub fn signed_payload(version: &str, sha256: &str, download_url: &str) -> Vec<u8> {
    format!("{version}:{}:{download_url}", sha256.to_ascii_lowercase()).into_bytes()
}

/// Verifies an Ed25519 signature over the update manifest metadata.
pub fn verify_manifest_signature(
    manifest: &UpdateManifest,
    public_key_hex: &str,
) -> Result<(), UpdateError> {
    let pk_bytes =
        hex::decode(public_key_hex.trim()).map_err(|_| UpdateError::InvalidCryptoEncoding)?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| UpdateError::InvalidCryptoEncoding)?;
    let verifying_key =
        VerifyingKey::from_bytes(&pk_array).map_err(|_| UpdateError::InvalidCryptoEncoding)?;

    let sig_bytes = hex::decode(manifest.signature_hex.trim())
        .map_err(|_| UpdateError::InvalidCryptoEncoding)?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdateError::InvalidCryptoEncoding)?;
    let signature = Signature::from_bytes(&sig_array);

    let msg = signed_payload(&manifest.version, &manifest.sha256, &manifest.download_url);
    verifying_key
        .verify(&msg, &signature)
        .map_err(|_| UpdateError::InvalidSignature)
}

/// Computes lowercase SHA-256 hex digest for a file.
pub fn file_sha256_hex(path: &Path) -> Result<String, std::io::Error> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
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

/// Checks for updates in the background, verifies Ed25519 + SHA-256, and stages without restarting.
pub async fn check_and_stage_update(
    client: &reqwest::Client,
    paths: &LauncherPaths,
    manifest_url: &str,
    public_key_hex: &str,
    current_version: &str,
    cancel: &AtomicBool,
) -> Result<Option<StagedUpdate>, UpdateError> {
    if manifest_url.trim().is_empty() || public_key_hex.trim().is_empty() {
        return Err(UpdateError::UpdateNotConfigured);
    }

    let manifest: UpdateManifest = client
        .get(manifest_url.trim())
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    if !is_newer_version(current_version, &manifest.version) {
        return Ok(None);
    }

    // Verify manifest signature BEFORE downloading or touching disk.
    verify_manifest_signature(&manifest, public_key_hex)?;

    let safe_ver = sanitize_segment(&manifest.version)?;
    let stage_dir = paths.updates_dir().join("staged").join(&safe_ver);
    std::fs::create_dir_all(&stage_dir)?;
    let final_bin = stage_dir.join("hearth-launcher.exe.verified");

    if !final_bin.is_file()
        || !file_sha256_hex(&final_bin)
            .map(|d| d.eq_ignore_ascii_case(&manifest.sha256))
            .unwrap_or(false)
    {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_bin = stage_dir.join(format!("hearth-launcher.exe.part.{nanos}"));
        let mut resp = client
            .get(&manifest.download_url)
            .send()
            .await?
            .error_for_status()?;

        let write_res = async {
            let mut f = std::fs::File::create(&tmp_bin)?;
            let mut hasher = Sha256::new();
            while let Some(chunk) = resp.chunk().await? {
                if cancel.load(Ordering::Relaxed) {
                    return Err(UpdateError::Cancelled);
                }
                hasher.update(&chunk);
                f.write_all(&chunk)?;
            }
            f.sync_all()?;

            let actual = hex::encode(hasher.finalize());
            if !actual.eq_ignore_ascii_case(&manifest.sha256) {
                return Err(UpdateError::DigestMismatch {
                    expected: manifest.sha256.clone(),
                    actual,
                });
            }
            std::fs::rename(&tmp_bin, &final_bin)?;
            Ok(())
        }
        .await;

        if write_res.is_err() {
            let _ = std::fs::remove_file(&tmp_bin);
        }
        write_res?;
    }

    let state_file = paths.updates_dir().join("update_state.json");
    save_json_atomic(
        &state_file,
        &UpdateStateRecord {
            pending_version: Some(manifest.version.clone()),
            rollback_backup_path: None,
            last_status: format!("Staged verified update v{}", manifest.version),
        },
    )?;

    Ok(Some(StagedUpdate {
        version: manifest.version,
        staged_binary_path: final_bin,
        sha256: manifest.sha256,
        release_notes: manifest.release_notes,
    }))
}

/// Applies a verified staged update ONLY after explicit user confirmation.
///
/// Creates a rollback backup of the current executable, swaps the binary safely via a
/// detached PowerShell helper after this process exits, restores the backup if replacement
/// fails, and relaunches the updated binary.
pub fn apply_staged_update_with_confirmation(
    paths: &LauncherPaths,
    staged: &StagedUpdate,
    user_confirmed: bool,
) -> Result<(), UpdateError> {
    if !user_confirmed {
        return Err(UpdateError::MissingConfirmation);
    }
    if !staged.staged_binary_path.is_file() {
        return Err(UpdateError::StagingFailed(String::from(
            "Staged binary missing",
        )));
    }

    let actual = file_sha256_hex(&staged.staged_binary_path)?;
    if !actual.eq_ignore_ascii_case(&staged.sha256) {
        return Err(UpdateError::DigestMismatch {
            expected: staged.sha256.clone(),
            actual,
        });
    }

    let current_exe = std::env::current_exe()?;
    let backup_exe = current_exe.with_extension("exe.rollback.bak");
    let pid = std::process::id();

    let script_path = paths.updates_dir().join("apply_update.ps1");
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$pidToWait = {pid}
$current = '{current}'
$staged = '{staged}'
$backup = '{backup}'
for ($i = 0; $i -lt 40; $i++) {{
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
try {{
    if (Test-Path $current) {{ Copy-Item -Force $current $backup }}
    Copy-Item -Force $staged $current
    Start-Process -FilePath $current
}} catch {{
    if (Test-Path $backup) {{ Copy-Item -Force $backup $current }}
    Start-Process -FilePath $current
}}
"#,
        current = ps_escape(&current_exe),
        staged = ps_escape(&staged.staged_binary_path),
        backup = ps_escape(&backup_exe),
    );
    std::fs::write(&script_path, script)?;

    save_json_atomic(
        &paths.updates_dir().join("update_state.json"),
        &UpdateStateRecord {
            pending_version: Some(staged.version.clone()),
            rollback_backup_path: Some(backup_exe),
            last_status: format!("Applying v{} with rollback backup", staged.version),
        },
    )?;

    std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .spawn()?;

    Ok(())
}

fn ps_escape(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

/// Checks if a rollback backup exists from a prior update and can be cleaned up once healthy.
pub fn rollback_backup_exists(paths: &LauncherPaths) -> Option<PathBuf> {
    let state_file = paths.updates_dir().join("update_state.json");
    let raw = std::fs::read_to_string(state_file).ok()?;
    let rec: UpdateStateRecord = serde_json::from_str(&raw).ok()?;
    rec.rollback_backup_path.filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn verifies_signed_update_and_rejects_tampering() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());

        let version = "0.2.0";
        let sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let url = "https://example.invalid/hearth-launcher-0.2.0.exe";
        let sig = signing_key.sign(&signed_payload(version, sha256, url));

        let mut manifest = UpdateManifest {
            version: version.into(),
            download_url: url.into(),
            sha256: sha256.into(),
            signature_hex: hex::encode(sig.to_bytes()),
            release_notes: String::new(),
        };

        assert!(verify_manifest_signature(&manifest, &pub_hex).is_ok());

        // Tamper with download URL -> must fail signature verification!
        manifest.download_url = "https://evil.invalid/payload.exe".into();
        assert!(matches!(
            verify_manifest_signature(&manifest, &pub_hex),
            Err(UpdateError::InvalidSignature)
        ));
    }

    #[test]
    fn refuses_apply_without_explicit_confirmation() {
        let dir = std::env::temp_dir().join("hearth_launcher_upd_confirm");
        let paths = LauncherPaths::with_roots(dir.join("cfg"), dir.join("data"));
        let staged = StagedUpdate {
            version: "0.2.0".into(),
            staged_binary_path: dir.join("missing.exe"),
            sha256: "0".into(),
            release_notes: String::new(),
        };
        assert!(matches!(
            apply_staged_update_with_confirmation(&paths, &staged, false),
            Err(UpdateError::MissingConfirmation)
        ));
    }

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
    }
}
