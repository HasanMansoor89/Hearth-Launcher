//! Safe Java process construction, natives extraction, and redacted diagnostics.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::java::{JavaError, JavaRuntime, validate_runtime_for_version};
use crate::logging::redact_launch_args;
use crate::storage::{LauncherPaths, PathSafetyError, resolve_safe_child, sanitize_segment};
use crate::versions::{VersionError, VersionMetadata, version_jar_path};

#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("Missing game client JAR for version '{0}'. Install the version first.")]
    MissingClientJar(String),
    #[error("Missing required library '{0}'.")]
    MissingLibrary(PathBuf),
    #[error("Missing asset index '{0}'.")]
    MissingAssetIndex(PathBuf),
    #[error("Natives extraction failed: {0}")]
    NativesExtract(String),
    #[error("Failed to spawn Java process: {0}")]
    SpawnFailed(#[from] std::io::Error),
    #[error(transparent)]
    Java(#[from] JavaError),
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error(transparent)]
    Path(#[from] PathSafetyError),
}

/// Session identity passed to Minecraft process construction.
#[derive(Clone)]
pub enum LaunchSession {
    Microsoft {
        username: String,
        uuid: String,
        access_token: String,
        xuid: String,
    },
    Offline {
        player_name: String,
        local_uuid: String,
    },
}

impl std::fmt::Debug for LaunchSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Microsoft { username, uuid, .. } => f
                .debug_struct("Microsoft")
                .field("username", username)
                .field("uuid", uuid)
                .field("access_token", &"<REDACTED>")
                .finish(),
            Self::Offline {
                player_name,
                local_uuid,
            } => f
                .debug_struct("Offline")
                .field("player_name", player_name)
                .field("local_uuid", local_uuid)
                .finish(),
        }
    }
}

/// Verified parameters required to launch Minecraft: Java Edition.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub version_meta: VersionMetadata,
    pub paths: LauncherPaths,
    pub game_dir: PathBuf,
    pub java_runtime: JavaRuntime,
    pub memory_mb: u32,
    pub extra_jvm_args: Vec<String>,
    pub rust_accel_agent: Option<(PathBuf, PathBuf)>,
    pub use_generational_zgc: bool,
    pub session: LaunchSession,
}

/// Locates `rust-accel-agent.jar` and `rust_accel.dll` in configured or standard paths.
pub fn locate_rust_accel_artifacts(
    configured_dir: Option<&Path>,
    data_dir: &Path,
) -> Option<(PathBuf, PathBuf)> {
    let mut candidates = Vec::new();
    if let Some(dir) = configured_dir {
        candidates.push(dir.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("accel"));
        candidates.push(exe_dir.to_path_buf());
    }
    candidates.push(data_dir.join("accel"));
    candidates.push(PathBuf::from(r"c:\Users\PC\Downloads\mc-rust-accel\dist"));

    for dir in candidates {
        let jar = dir.join("rust-accel-agent.jar");
        let dll = dir.join("rust_accel.dll");
        if jar.is_file() && dll.is_file() {
            return Some((jar, dll));
        }
    }
    None
}

/// Locates `mc-pregen.exe` for world region optimization and pre-generation.
pub fn locate_mc_pregen_exe(configured_dir: Option<&Path>, data_dir: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = configured_dir {
        candidates.push(dir.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("accel"));
        candidates.push(exe_dir.to_path_buf());
    }
    candidates.push(data_dir.join("accel"));
    candidates.push(PathBuf::from(r"c:\Users\PC\Downloads\mc-rust-accel\dist"));

    candidates
        .into_iter()
        .map(|d| d.join("mc-pregen.exe"))
        .find(|p| p.is_file())
}

/// Fully constructed process specification ready to spawn.
#[derive(Debug, Clone)]
pub struct LaunchCommandSpec {
    pub executable: PathBuf,
    pub working_dir: PathBuf,
    pub args: Vec<String>,
}

/// Extracts Windows native libraries from downloaded native JARs with zip-slip protection.
pub fn extract_natives(
    meta: &VersionMetadata,
    libraries_dir: &Path,
    natives_dir: &Path,
) -> Result<(), LaunchError> {
    std::fs::create_dir_all(natives_dir)?;
    for lib in meta.windows_libraries()? {
        if !lib.is_native {
            continue;
        }
        let jar_path = resolve_safe_child(libraries_dir, &lib.relative_path)?;
        if !jar_path.is_file() {
            return Err(LaunchError::MissingLibrary(jar_path));
        }
        extract_native_jar(&jar_path, natives_dir)?;
    }
    Ok(())
}

fn extract_native_jar(jar_path: &Path, natives_dir: &Path) -> Result<(), LaunchError> {
    let file = std::fs::File::open(jar_path)?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| LaunchError::NativesExtract(e.to_string()))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| LaunchError::NativesExtract(e.to_string()))?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(LaunchError::Path(PathSafetyError::UnsafeRelativePath(
                entry.name().to_string(),
            )));
        };

        if entry.is_dir() || enclosed.starts_with("META-INF") {
            continue;
        }

        let Some(file_name) = enclosed.file_name() else {
            continue;
        };
        let out_path = resolve_safe_child(natives_dir, Path::new(file_name))?;
        let mut out_file = std::fs::File::create(&out_path)?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        use std::io::Write;
        out_file.write_all(&buf)?;
    }
    Ok(())
}

/// Validates local files, Java compatibility, and constructs exact JVM + game arguments.
pub fn prepare_launch_command(config: &LaunchConfig) -> Result<LaunchCommandSpec, LaunchError> {
    let required_java = config.version_meta.required_java_major();
    validate_runtime_for_version(&config.java_runtime, required_java)?;

    let client_jar = version_jar_path(
        &config.paths.versions_dir(),
        config.version_meta.effective_jar_id(),
    )?;
    if !client_jar.is_file() {
        return Err(LaunchError::MissingClientJar(
            config.version_meta.id.clone(),
        ));
    }

    let safe_ver = sanitize_segment(&config.version_meta.id)?;
    let natives_dir = config.paths.versions_dir().join(&safe_ver).join("natives");
    extract_natives(
        &config.version_meta,
        &config.paths.libraries_dir(),
        &natives_dir,
    )?;

    let mut classpath_entries = Vec::new();
    for lib in config.version_meta.windows_libraries()? {
        let path = resolve_safe_child(&config.paths.libraries_dir(), &lib.relative_path)?;
        if !path.is_file() {
            return Err(LaunchError::MissingLibrary(path));
        }
        if !lib.is_native {
            classpath_entries.push(path.to_string_lossy().into_owned());
        }
    }
    classpath_entries.push(client_jar.to_string_lossy().into_owned());
    let classpath = classpath_entries.join(";");

    let asset_index_id = config
        .version_meta
        .asset_index
        .as_ref()
        .map(|a| a.id.as_str())
        .or(config.version_meta.assets.as_deref())
        .unwrap_or("legacy");

    let (username, uuid, access_token, user_type, xuid) = match &config.session {
        LaunchSession::Microsoft {
            username,
            uuid,
            access_token,
            xuid,
        } => (
            username.as_str(),
            uuid.as_str(),
            access_token.as_str(),
            "msa",
            xuid.as_str(),
        ),
        LaunchSession::Offline {
            player_name,
            local_uuid,
        } => (
            player_name.as_str(),
            local_uuid.as_str(),
            "0",
            "legacy",
            "0",
        ),
    };

    let natives_str = natives_dir.to_string_lossy().into_owned();
    let game_dir_str = config.game_dir.to_string_lossy().into_owned();
    let assets_dir_str = config.paths.assets_dir().to_string_lossy().into_owned();

    let substitute = |arg: &str| -> String {
        arg.replace("${natives_directory}", &natives_str)
            .replace("${launcher_name}", "mc-launcher")
            .replace("${launcher_version}", env!("CARGO_PKG_VERSION"))
            .replace("${classpath}", &classpath)
            .replace("${auth_player_name}", username)
            .replace("${version_name}", &config.version_meta.id)
            .replace("${game_directory}", &game_dir_str)
            .replace("${assets_root}", &assets_dir_str)
            .replace("${game_assets}", &assets_dir_str)
            .replace("${assets_index_name}", asset_index_id)
            .replace("${auth_uuid}", uuid)
            .replace("${auth_access_token}", access_token)
            .replace("${user_type}", user_type)
            .replace("${version_type}", &config.version_meta.kind)
            .replace("${auth_xuid}", xuid)
            .replace("${clientid}", "00000000-0000-0000-0000-000000000000")
            .replace("${user_properties}", "{}")
    };

    let mut args = Vec::new();
    let mem_mb = config.memory_mb.clamp(512, 32_768);
    args.push(format!("-Xms{}M", (mem_mb / 2).max(256)));
    args.push(format!("-Xmx{mem_mb}M"));

    let using_zgc = config.use_generational_zgc && config.java_runtime.major_version >= 21;
    if using_zgc {
        args.push(String::from("-XX:+UseZGC"));
        if config.java_runtime.major_version <= 22 {
            args.push(String::from("-XX:+ZGenerational"));
        }
    }

    for extra in &config.extra_jvm_args {
        let trimmed = extra.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Avoid "Multiple garbage collectors selected" if ZGC is active.
        if using_zgc && trimmed.starts_with("-XX:+Use") && trimmed.ends_with("GC") {
            continue;
        }
        args.push(extra.clone());
    }

    if let Some((agent_jar, dll_path)) = &config.rust_accel_agent
        && agent_jar.is_file()
        && dll_path.is_file()
    {
        if config.java_runtime.major_version >= 24 {
            args.push(String::from("--enable-native-access=ALL-UNNAMED"));
        }
        args.push(format!("-Dmc.rust.accel.dll={}", dll_path.display()));
        args.push(format!("-javaagent:{}", agent_jar.display()));
    }

    if let Some(meta_args) = &config.version_meta.arguments
        && !meta_args.jvm.is_empty()
    {
        for raw in VersionMetadata::resolve_args(&meta_args.jvm) {
            args.push(substitute(&raw));
        }
    } else {
        args.push(format!("-Djava.library.path={natives_str}"));
        args.push(String::from("-cp"));
        args.push(classpath.clone());
    }

    args.push(config.version_meta.main_class.clone());

    if let Some(meta_args) = &config.version_meta.arguments
        && !meta_args.game.is_empty()
    {
        for raw in VersionMetadata::resolve_args(&meta_args.game) {
            args.push(substitute(&raw));
        }
    } else if let Some(legacy) = &config.version_meta.minecraft_arguments {
        for raw in legacy.split_whitespace() {
            args.push(substitute(raw));
        }
    }

    std::fs::create_dir_all(&config.game_dir)?;

    Ok(LaunchCommandSpec {
        executable: config.java_runtime.executable.clone(),
        working_dir: config.game_dir.clone(),
        args,
    })
}

/// Spawns the prepared Minecraft process, redacts secrets in logs, and awaits exit status.
pub async fn spawn_and_monitor(spec: LaunchCommandSpec) -> Result<i32, LaunchError> {
    let redacted = redact_launch_args(&spec.args);
    tracing::info!(
        exe = %spec.executable.display(),
        cwd = %spec.working_dir.display(),
        args = ?redacted,
        "Launching Minecraft Java Edition"
    );

    let mut child = Command::new(&spec.executable)
        .current_dir(&spec.working_dir)
        .args(&spec.args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout_task = child.stdout.take().map(|out| {
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "minecraft::stdout", "{line}");
            }
        })
    });

    let stderr_task = child.stderr.take().map(|err| {
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::warn!(target: "minecraft::stderr", "{line}");
            }
        })
    });

    let status = child.wait().await?;
    if let Some(t) = stdout_task {
        let _ = t.await;
    }
    if let Some(t) = stderr_task {
        let _ = t.await;
    }

    Ok(status.code().unwrap_or(-1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::versions::{AssetIndexRef, DownloadArtifact, VersionDownloads};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn builds_offline_launch_args_without_leaking_tokens() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("mc_launcher_proc_{nanos}"));
        let paths = LauncherPaths::with_roots(root.join("cfg"), root.join("data"));
        paths.ensure_directories().unwrap();

        let java_exe = root.join("javaw.exe");
        std::fs::write(&java_exe, b"").unwrap();
        let jar = version_jar_path(&paths.versions_dir(), "1.21.4").unwrap();
        std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
        std::fs::write(&jar, b"jar").unwrap();

        let meta = VersionMetadata {
            id: "1.21.4".into(),
            inherits_from: None,
            kind: "release".into(),
            main_class: "net.minecraft.client.main.Main".into(),
            assets: Some("19".into()),
            asset_index: Some(AssetIndexRef {
                id: "19".into(),
                sha1: "0".into(),
                size: 1,
                total_size: 1,
                url: String::new(),
            }),
            downloads: Some(VersionDownloads {
                client: Some(DownloadArtifact {
                    path: None,
                    sha1: "0".into(),
                    size: 1,
                    url: String::new(),
                }),
            }),
            libraries: vec![],
            java_version: None,
            arguments: None,
            minecraft_arguments: Some(
                "--username ${auth_player_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --userType ${user_type}".into(),
            ),
        };

        let agent_jar = root.join("rust-accel-agent.jar");
        let agent_dll = root.join("rust_accel.dll");
        std::fs::write(&agent_jar, b"jar").unwrap();
        std::fs::write(&agent_dll, b"dll").unwrap();

        let spec = prepare_launch_command(&LaunchConfig {
            version_meta: meta,
            paths,
            game_dir: root.join("game"),
            java_runtime: JavaRuntime {
                executable: java_exe,
                version_string: "21.0.5".into(),
                major_version: 21,
                is_64_bit: true,
                source_label: "Test".into(),
            },
            memory_mb: 2048,
            extra_jvm_args: vec![String::from("-XX:+UseG1GC")],
            rust_accel_agent: Some((agent_jar.clone(), agent_dll.clone())),
            use_generational_zgc: true,
            session: LaunchSession::Offline {
                player_name: "OfflineTester".into(),
                local_uuid: "11111111-1111-1111-1111-111111111111".into(),
            },
        })
        .unwrap();

        assert!(spec.args.contains(&"-Xmx2048M".into()));
        assert!(spec.args.contains(&"-XX:+UseZGC".into()));
        assert!(!spec.args.contains(&"-XX:+UseG1GC".into()));
        assert!(
            spec.args
                .contains(&format!("-javaagent:{}", agent_jar.display()))
        );
        assert!(spec.args.contains(&"OfflineTester".into()));
        assert!(spec.args.contains(&"legacy".into()));

        let redacted = redact_launch_args(&spec.args);
        let token_idx = redacted.iter().position(|a| a == "--accessToken").unwrap();
        assert_eq!(redacted[token_idx + 1], "<REDACTED>");

        let _ = std::fs::remove_dir_all(&root);
    }
}
