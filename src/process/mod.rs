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
    pub multi_instance_optimize: bool,
    pub running_count_including_self: usize,
    pub host_total_ram_mb: Option<u64>,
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
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        // Skip overwriting identical native DLLs so concurrent instances on the same MC version
        // never hit a Windows file-lock sharing violation.
        if out_path.is_file()
            && std::fs::read(&out_path)
                .ok()
                .is_some_and(|existing| existing == buf)
        {
            continue;
        }
        let mut out_file = std::fs::File::create(&out_path)?;
        use std::io::Write;
        out_file.write_all(&buf)?;
    }
    Ok(())
}

/// Computes `(xms_mb, xmx_mb)` balancing performance and physical RAM across concurrent instances.
pub fn compute_effective_memory_mb(
    requested_mb: u32,
    running_count: usize,
    multi_instance_optimize: bool,
    host_total_ram_mb: Option<u64>,
) -> (u32, u32) {
    let clamped_req = requested_mb.clamp(512, 32_768);
    if !(multi_instance_optimize && running_count > 1) {
        return ((clamped_req / 2).max(256), clamped_req);
    }

    let capped_xmx = match host_total_ram_mb {
        Some(total_mb) => {
            // Keep >= 25% (minimum 2048 MiB) free for Windows, GPU drivers, and native heap.
            let reserve_mb = (total_mb / 4).max(2048);
            let available_mb = total_mb.saturating_sub(reserve_mb);
            let per_instance = available_mb / (running_count as u64).clamp(2, 4);
            let budget_mb = per_instance.clamp(1024, 32_768) as u32;
            clamped_req.min(budget_mb).max(512)
        }
        None => clamped_req,
    };

    let xms = capped_xmx.clamp(256, 512);
    (xms, capped_xmx)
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
    let shared_natives_dir = config.paths.versions_dir().join(&safe_ver).join("natives");
    let natives_dir = match extract_natives(
        &config.version_meta,
        &config.paths.libraries_dir(),
        &shared_natives_dir,
    ) {
        Ok(()) => shared_natives_dir,
        Err(LaunchError::SpawnFailed(err)) if shared_natives_dir.exists() => {
            tracing::warn!(
                %err,
                "Shared natives locked or unwritable; falling back to per-instance natives directory"
            );
            let inst_natives = config.game_dir.join("natives");
            extract_natives(
                &config.version_meta,
                &config.paths.libraries_dir(),
                &inst_natives,
            )?;
            inst_natives
        }
        Err(other) => return Err(other),
    };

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
            .replace("${launcher_name}", "hearth-launcher")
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
            .replace("${clientid}", crate::auth::DEFAULT_AZURE_CLIENT_ID)
            .replace("${user_properties}", "{}")
    };

    let mut args = Vec::new();
    let multi_mode = config.multi_instance_optimize && config.running_count_including_self > 1;
    let (xms_mb, xmx_mb) = compute_effective_memory_mb(
        config.memory_mb,
        config.running_count_including_self,
        config.multi_instance_optimize,
        config.host_total_ram_mb,
    );
    args.push(format!("-Xms{xms_mb}M"));
    args.push(format!("-Xmx{xmx_mb}M"));

    let using_zgc =
        !multi_mode && config.use_generational_zgc && config.java_runtime.major_version >= 21;
    if using_zgc {
        args.push(String::from("-XX:+UseZGC"));
        if config.java_runtime.major_version <= 22 {
            args.push(String::from("-XX:+ZGenerational"));
        }
    } else if multi_mode {
        // Bounded G1GC avoids ZGC memory overhead and concurrent GC thread contention across instances.
        args.push(String::from("-XX:+UseG1GC"));
        args.push(String::from("-XX:+UnlockExperimentalVMOptions"));
        args.push(String::from("-XX:G1NewSizePercent=20"));
        args.push(String::from("-XX:G1ReservePercent=15"));
        args.push(String::from("-XX:MaxGCPauseMillis=30"));
        args.push(String::from("-XX:ParallelGCThreads=2"));
        args.push(String::from("-XX:ConcGCThreads=1"));
        if !config
            .extra_jvm_args
            .iter()
            .any(|a| a.contains("ForkJoinPool.common.parallelism"))
        {
            args.push(String::from(
                "-Djava.util.concurrent.ForkJoinPool.common.parallelism=2",
            ));
        }
    }

    for extra in &config.extra_jvm_args {
        let trimmed = extra.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Avoid "Multiple garbage collectors selected" if ZGC or multi-instance G1GC is active.
        if (using_zgc || multi_mode) && trimmed.starts_with("-XX:+Use") && trimmed.ends_with("GC") {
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

/// Spawns the prepared Minecraft process, reports its PID via `on_started`, redacts secrets in logs,
/// and awaits exit status. When `throttle_background` is enabled, unfocused Minecraft windows are
/// dynamically moved to lower Windows CPU priority / EcoQoS and restored immediately on focus.
pub async fn spawn_and_monitor<F>(
    spec: LaunchCommandSpec,
    throttle_background: bool,
    on_started: F,
) -> Result<i32, LaunchError>
where
    F: FnOnce(u32),
{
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

    let child_pid = child.id();
    if let Some(pid) = child_pid {
        on_started(pid);
    }
    let throttle_task = if throttle_background && let Some(pid) = child_pid {
        Some(tokio::spawn(async move {
            // Allow 5s startup grace so JVM classloading and mod initialization stay fast.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let mut last_throttled: Option<bool> = None;
            loop {
                let should_throttle =
                    crate::app::platform::foreground_process_id().is_some_and(|fg| fg != pid);
                if last_throttled != Some(should_throttle) {
                    crate::app::platform::set_process_background_throttled(pid, should_throttle);
                    last_throttled = Some(should_throttle);
                }
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            }
        }))
    } else {
        None
    };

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
    if let Some(t) = throttle_task {
        t.abort();
    }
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
        let root = std::env::temp_dir().join(format!("hearth_launcher_proc_{nanos}"));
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
            version_meta: meta.clone(),
            paths: paths.clone(),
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
            multi_instance_optimize: true,
            running_count_including_self: 1,
            host_total_ram_mb: Some(16_384),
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

        // Multi-instance launch switches to bounded G1GC + capped Xms + RAM budget without failing on existing natives.
        let multi_spec = prepare_launch_command(&LaunchConfig {
            version_meta: meta,
            paths,
            game_dir: root.join("game2"),
            java_runtime: JavaRuntime {
                executable: root.join("javaw.exe"),
                version_string: "21.0.5".into(),
                major_version: 21,
                is_64_bit: true,
                source_label: "Test".into(),
            },
            memory_mb: 8192,
            extra_jvm_args: vec![],
            rust_accel_agent: None,
            use_generational_zgc: true,
            multi_instance_optimize: true,
            running_count_including_self: 2,
            host_total_ram_mb: Some(16_384),
            session: LaunchSession::Offline {
                player_name: "SecondClient".into(),
                local_uuid: "22222222-2222-2222-2222-222222222222".into(),
            },
        })
        .unwrap();
        assert!(multi_spec.args.contains(&"-Xms512M".into()));
        assert!(multi_spec.args.contains(&"-Xmx6144M".into()));
        assert!(multi_spec.args.contains(&"-XX:+UseG1GC".into()));
        assert!(!multi_spec.args.contains(&"-XX:+UseZGC".into()));
        assert!(
            multi_spec
                .args
                .contains(&"-Djava.util.concurrent.ForkJoinPool.common.parallelism=2".into())
        );

        let redacted = redact_launch_args(&spec.args);
        let token_idx = redacted.iter().position(|a| a == "--accessToken").unwrap();
        assert_eq!(redacted[token_idx + 1], "<REDACTED>");

        let _ = std::fs::remove_dir_all(&root);
    }
}
