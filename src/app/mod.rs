//! Application lifecycle, startup OS guard, and demand-driven event loop.

pub mod platform;

use std::sync::Arc;
use std::time::Instant;

use thiserror::Error;
use tokio::runtime::Runtime;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
#[cfg(windows)]
use winit::platform::windows::WindowAttributesExtWindows;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Icon, Window, WindowId};

use crate::accounts::Account;
use crate::auth::{
    begin_device_code_flow, complete_device_code_flow, ensure_fresh_microsoft_session,
};
use crate::core::{AppAction, AppState, BackgroundCommand, BackgroundEvent, LoaderKind};
use crate::downloads::install_version_files;
use crate::java::{
    discover_java_runtimes, fetch_latest_adoptium_major, install_adoptium_jre, select_best_runtime,
};
use crate::loaders::{
    fetch_fabric_versions, fetch_forge_versions, fetch_neoforge_versions, install_fabric_loader,
    install_neoforge_or_forge,
};
use crate::mods::{
    ModSource, download_curseforge_mod, download_modrinth_mod, search_curseforge_mods,
    search_modrinth_mods,
};
use crate::process::{
    LaunchConfig, LaunchSession, locate_mc_pregen_exe, locate_rust_accel_artifacts,
    prepare_launch_command, spawn_and_monitor,
};
use crate::ui::geometry::{Point, Size};
use crate::ui::renderer::{GpuRenderer, RenderError};
use crate::ui::widget::PerfMetrics;
use crate::ui::{PointerPressOutcome, UiController};
use crate::updater::{check_and_stage_update, rollback_backup_exists};
use crate::versions::{
    fetch_version_manifest, fetch_version_metadata, load_cached_version_metadata,
};

use self::platform::PlatformError;

#[derive(Debug, Error)]
pub enum AppError {
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error("Failed to create async runtime: {0}")]
    AsyncRuntime(#[from] std::io::Error),
    #[error("Window event loop error: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    #[error("Window creation failed: {0}")]
    WindowCreate(#[from] winit::error::OsError),
    #[error(transparent)]
    Render(#[from] RenderError),
}

struct WindowHost {
    window: Arc<Window>,
    renderer: GpuRenderer,
    init_ms: f64,
    last_frame_ms: f64,
    render_count: u64,
}

struct LauncherApp {
    runtime: Runtime,
    proxy: EventLoopProxy<BackgroundEvent>,
    state: AppState,
    ui: UiController,
    modifiers: ModifiersState,
    host: Option<WindowHost>,
    startup_error: Option<AppError>,
}

impl LauncherApp {
    fn new(runtime: Runtime, proxy: EventLoopProxy<BackgroundEvent>) -> Self {
        let mut state = AppState::load_production();
        if std::env::args().any(|a| a.eq_ignore_ascii_case("--setup")) {
            state.force_setup_wizard = true;
        }
        Self {
            runtime,
            proxy,
            state,
            ui: UiController::new(),
            modifiers: ModifiersState::default(),
            host: None,
            startup_error: None,
        }
    }

    fn logical_size(window: &Window) -> Size {
        let phys = window.inner_size();
        let scale = window.scale_factor();
        Size::new(
            (phys.width as f64 / scale) as f32,
            (phys.height as f64 / scale) as f32,
        )
    }

    fn apply_action(&mut self, action: AppAction, event_loop: &ActiveEventLoop) -> bool {
        match action {
            AppAction::WindowMinimize => {
                if let Some(host) = &self.host {
                    host.window.set_minimized(true);
                }
                false
            }
            AppAction::WindowMaximizeToggle => {
                if let Some(host) = &self.host {
                    host.window.set_maximized(!host.window.is_maximized());
                }
                true
            }
            AppAction::WindowClose => {
                event_loop.exit();
                false
            }
            other => {
                let is_screen_switch = matches!(other, AppAction::SelectScreen(_));
                let outcome = self.state.dispatch(other);
                if outcome.changed && is_screen_switch {
                    self.ui.reset_scroll();
                }
                if let Some(cmd) = outcome.command {
                    if matches!(cmd, BackgroundCommand::LaunchGame { .. })
                        && self.state.settings.minimize_on_launch
                        && let Some(host) = &self.host
                    {
                        host.window.set_minimized(true);
                    }
                    self.spawn_command(cmd);
                }
                if outcome.should_exit {
                    event_loop.exit();
                }
                outcome.changed
            }
        }
    }

    fn spawn_command(&self, cmd: BackgroundCommand) {
        let proxy = self.proxy.clone();
        let http = self.state.http.clone();
        let paths = self.state.paths.clone();
        let secrets = self.state.secret_store();
        let runtimes = self.state.java_runtimes.clone();
        let memory_mb = self.state.settings.default_memory_mb;
        let enable_rust_accel = self.state.settings.enable_rust_chunk_accel;
        let enable_zgc = self.state.settings.enable_generational_zgc;
        let multi_instance_optimize = self.state.settings.multi_instance_optimize;
        let throttle_background = self.state.settings.throttle_background_instances;
        let accel_dir = self.state.settings.rust_accel_dir.clone();
        let extra_jvm_args: Vec<String> = self
            .state
            .settings
            .default_jvm_args
            .split_whitespace()
            .map(String::from)
            .collect();

        self.runtime.spawn(async move {
            match cmd {
                BackgroundCommand::ScanJava => {
                    let dir = paths.runtimes_dir();
                    let found = tokio::task::spawn_blocking(move || discover_java_runtimes(&dir))
                        .await
                        .unwrap_or_default();
                    let _ = proxy.send_event(BackgroundEvent::JavaDiscovered(found));
                }
                BackgroundCommand::ResolveLatestJava => {
                    let latest = fetch_latest_adoptium_major(&http).await;
                    let _ = proxy.send_event(BackgroundEvent::LatestJavaResolved(latest));
                }
                BackgroundCommand::InstallJava(major) => {
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let res = install_adoptium_jre(&http, &paths.runtimes_dir(), major, &cancel)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = proxy.send_event(BackgroundEvent::JavaInstalled(res));
                }
                BackgroundCommand::RunSetupInstall {
                    install_manifest,
                    java_majors,
                    cancel,
                } => {
                    let total = usize::from(install_manifest) + java_majors.len();
                    let mut completed = 0usize;
                    let mut errors: Vec<String> = Vec::new();

                    if install_manifest && !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = proxy.send_event(BackgroundEvent::SetupProgress {
                            label: String::from("Fetching official Minecraft version manifest..."),
                            completed,
                            total,
                            java_major: None,
                            failed: None,
                        });
                        match fetch_version_manifest(&http, &paths.versions_dir()).await {
                            Ok(manifest) => {
                                let _ =
                                    proxy.send_event(BackgroundEvent::ManifestLoaded(Ok(manifest)));
                            }
                            Err(err) => {
                                let msg = format!("Manifest failed: {err}");
                                errors.push(msg.clone());
                                let _ = proxy.send_event(BackgroundEvent::SetupProgress {
                                    label: msg.clone(),
                                    completed,
                                    total,
                                    java_major: None,
                                    failed: Some(msg),
                                });
                            }
                        }
                        completed += 1;
                    }

                    for major in java_majors {
                        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        let _ = proxy.send_event(BackgroundEvent::SetupProgress {
                            label: format!(
                                "Installing Java {major} (Eclipse Temurin) [{}/{}]...",
                                completed + 1,
                                total
                            ),
                            completed,
                            total,
                            java_major: Some(major),
                            failed: None,
                        });
                        match install_adoptium_jre(&http, &paths.runtimes_dir(), major, &cancel)
                            .await
                        {
                            Ok(rt) => {
                                let _ = proxy.send_event(BackgroundEvent::JavaInstalled(Ok(rt)));
                            }
                            Err(err) => {
                                if !cancel.load(std::sync::atomic::Ordering::Relaxed) {
                                    let msg = format!("Java {major}: {err}");
                                    errors.push(msg.clone());
                                    let _ = proxy.send_event(BackgroundEvent::SetupProgress {
                                        label: msg.clone(),
                                        completed,
                                        total,
                                        java_major: Some(major),
                                        failed: Some(msg),
                                    });
                                }
                            }
                        }
                        completed += 1;
                    }

                    let was_cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
                    let _ = proxy.send_event(BackgroundEvent::SetupFinished {
                        errors,
                        cancelled: was_cancelled,
                    });
                }
                BackgroundCommand::FetchManifest => {
                    let res = fetch_version_manifest(&http, &paths.versions_dir())
                        .await
                        .map_err(|e| e.to_string());
                    let _ = proxy.send_event(BackgroundEvent::ManifestLoaded(res));
                }
                BackgroundCommand::BrowseImportFolder => {
                    let picked = tokio::task::spawn_blocking(platform::pick_folder_dialog)
                        .await
                        .ok()
                        .flatten();
                    let _ = proxy.send_event(BackgroundEvent::ImportFolderPicked(picked));
                }
                BackgroundCommand::InstallVersion { summary, cancel } => {
                    let version_id = summary.id.clone();
                    let res = async {
                        let meta = fetch_version_metadata(&http, &paths.versions_dir(), &summary)
                            .await
                            .map_err(|e| e.to_string())?;
                        let progress_proxy = proxy.clone();
                        install_version_files(&http, &paths, &meta, cancel, move |prog| {
                            let _ =
                                progress_proxy.send_event(BackgroundEvent::InstallProgress(prog));
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                        Ok::<String, String>(version_id)
                    }
                    .await;
                    let _ = proxy.send_event(BackgroundEvent::VersionInstalled(res));
                }
                BackgroundCommand::StartMicrosoftAuth { client_id } => {
                    match begin_device_code_flow(&http, &client_id).await {
                        Ok(prompt) => {
                            let _ = platform::write_clipboard_text(&prompt.user_code);
                            if let Err(err) = platform::open_https_url(&prompt.verification_uri) {
                                tracing::warn!(%err, "Could not auto-open Microsoft sign-in URL");
                            }
                            let _ = proxy
                                .send_event(BackgroundEvent::DeviceCodeReady(Ok(prompt.clone())));
                            let res = complete_device_code_flow(
                                &http,
                                &client_id,
                                &prompt,
                                secrets.as_ref(),
                            )
                            .await
                            .map_err(|e| e.to_string());
                            let _ = proxy.send_event(BackgroundEvent::MicrosoftAuthFinished(res));
                        }
                        Err(err) => {
                            let _ = proxy
                                .send_event(BackgroundEvent::DeviceCodeReady(Err(err.to_string())));
                        }
                    }
                }
                BackgroundCommand::FetchLoaderVersions { mc_version, kind } => {
                    let res = match kind {
                        LoaderKind::Fabric => fetch_fabric_versions(&http, &mc_version)
                            .await
                            .map(|v| v.into_iter().map(|i| i.version).take(12).collect())
                            .map_err(|e| e.to_string()),
                        LoaderKind::NeoForge => fetch_neoforge_versions(&http, &mc_version)
                            .await
                            .map(|v| v.into_iter().take(12).collect())
                            .map_err(|e| e.to_string()),
                        LoaderKind::Forge => fetch_forge_versions(&http, &mc_version)
                            .await
                            .map(|v| v.into_iter().take(12).collect())
                            .map_err(|e| e.to_string()),
                    };
                    let _ = proxy.send_event(BackgroundEvent::LoaderVersionsLoaded {
                        mc_version,
                        kind,
                        result: res,
                    });
                }
                BackgroundCommand::InstallLoader {
                    instance_id,
                    mc_version,
                    kind,
                    preferred_version,
                    cancel,
                } => {
                    let res = async {
                        match kind {
                            LoaderKind::Fabric => {
                                let chosen = if let Some(pref) = preferred_version {
                                    pref
                                } else {
                                    let versions = fetch_fabric_versions(&http, &mc_version)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    versions
                                        .iter()
                                        .find(|v| v.stable)
                                        .or_else(|| versions.first())
                                        .map(|v| v.version.clone())
                                        .ok_or_else(|| {
                                            format!("No Fabric version available for {mc_version}")
                                        })?
                                };
                                install_fabric_loader(&http, &paths, &mc_version, &chosen, cancel)
                                    .await
                                    .map_err(|e| e.to_string())
                            }
                            LoaderKind::NeoForge => {
                                let java = select_best_runtime(&runtimes, 21)
                                    .map_err(|e| e.to_string())?;
                                let chosen = if let Some(pref) = preferred_version {
                                    pref
                                } else {
                                    let versions = fetch_neoforge_versions(&http, &mc_version)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    versions.into_iter().next().ok_or_else(|| {
                                        format!("No NeoForge version available for {mc_version}")
                                    })?
                                };
                                install_neoforge_or_forge(
                                    &http,
                                    &paths,
                                    &java,
                                    true,
                                    &mc_version,
                                    &chosen,
                                    cancel,
                                )
                                .await
                                .map_err(|e| e.to_string())
                            }
                            LoaderKind::Forge => {
                                let java = select_best_runtime(&runtimes, 17)
                                    .map_err(|e| e.to_string())?;
                                let chosen = if let Some(pref) = preferred_version {
                                    pref
                                } else {
                                    let versions = fetch_forge_versions(&http, &mc_version)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    versions.into_iter().next().ok_or_else(|| {
                                        format!("No Forge version available for {mc_version}")
                                    })?
                                };
                                install_neoforge_or_forge(
                                    &http,
                                    &paths,
                                    &java,
                                    false,
                                    &mc_version,
                                    &chosen,
                                    cancel,
                                )
                                .await
                                .map_err(|e| e.to_string())
                            }
                        }
                    }
                    .await;
                    let _ = proxy.send_event(BackgroundEvent::LoaderInstalled {
                        instance_id,
                        result: res,
                    });
                }
                BackgroundCommand::SearchMods {
                    source,
                    query,
                    mc_version,
                    loader,
                } => {
                    let res = match source {
                        ModSource::Modrinth => {
                            search_modrinth_mods(&http, &query, &mc_version, &loader)
                                .await
                                .map_err(|e| e.to_string())
                        }
                        ModSource::CurseForge => search_curseforge_mods(
                            &http,
                            secrets.as_ref(),
                            &query,
                            &mc_version,
                            &loader,
                        )
                        .await
                        .map_err(|e| e.to_string()),
                    };
                    let _ = proxy.send_event(BackgroundEvent::ModsSearched(res));
                }
                BackgroundCommand::DownloadMod {
                    item,
                    mc_version,
                    loader,
                    game_dir,
                    cancel,
                } => {
                    let res = match item.source {
                        ModSource::Modrinth => download_modrinth_mod(
                            &http,
                            &item.id,
                            &mc_version,
                            &loader,
                            &game_dir,
                            &cancel,
                        )
                        .await
                        .map_err(|e| e.to_string()),
                        ModSource::CurseForge => download_curseforge_mod(
                            &http,
                            secrets.as_ref(),
                            &item.id,
                            &mc_version,
                            &loader,
                            &game_dir,
                            &cancel,
                        )
                        .await
                        .map(|name| (name, 0))
                        .map_err(|e| e.to_string()),
                    };
                    let _ = proxy.send_event(BackgroundEvent::ModDownloaded(res));
                }
                BackgroundCommand::CheckUpdates {
                    manifest_url,
                    public_key_hex,
                    cancel,
                } => {
                    let res = check_and_stage_update(
                        &http,
                        &paths,
                        &manifest_url,
                        &public_key_hex,
                        env!("CARGO_PKG_VERSION"),
                        &cancel,
                    )
                    .await
                    .map_err(|e| e.to_string());
                    let _ = proxy.send_event(BackgroundEvent::UpdateChecked(res));
                }
                BackgroundCommand::OptimizeWorlds {
                    game_dir,
                    accel_dir,
                } => {
                    let data_dir = paths.data_dir.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        let exe = locate_mc_pregen_exe(accel_dir.as_deref(), &data_dir)
                            .ok_or_else(|| {
                                String::from("mc-pregen.exe not found in accel/dist folder.")
                            })?;
                        let saves_dir = game_dir.join("saves");
                        if !saves_dir.is_dir() {
                            return Ok(format!(
                                "No worlds in {} yet — launch the game and enter a world first.",
                                saves_dir.display()
                            ));
                        }
                        let mut worlds = Vec::new();
                        for entry in std::fs::read_dir(&saves_dir).map_err(|e| e.to_string())? {
                            let entry = entry.map_err(|e| e.to_string())?;
                            let p = entry.path();
                            if entry.file_type().is_ok_and(|ft| ft.is_dir())
                                && world_has_mca_files(&p, 0)
                            {
                                worlds.push(p);
                            }
                        }
                        if worlds.is_empty() {
                            return Ok(format!(
                                "No saved chunk regions in {} yet — enter a world in-game first.",
                                saves_dir.display()
                            ));
                        }
                        let mut summaries = Vec::new();
                        for world in &worlds {
                            let out = std::process::Command::new(&exe)
                                .arg("optimize-world")
                                .arg("--world")
                                .arg(world)
                                .output()
                                .map_err(|e| e.to_string())?;
                            if !out.status.success() {
                                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
                            }
                            let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
                            summaries.push(line);
                        }
                        Ok(format!(
                            "Optimized {} world(s): {}",
                            worlds.len(),
                            summaries.join(" | ")
                        ))
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    let _ = proxy.send_event(BackgroundEvent::WorldsOptimized(res));
                }
                BackgroundCommand::LaunchGame {
                    instance,
                    account,
                    client_id,
                    running_count_including_self,
                } => {
                    let instance = *instance;
                    let instance_id = instance.id.clone();
                    let res = async {
                        let profile_id = instance
                            .loader
                            .profile_version_id(&instance.minecraft_version);
                        let meta = load_cached_version_metadata(&paths.versions_dir(), &profile_id)
                            .map_err(|e| e.to_string())?;
                        let req_java = meta.required_java_major();
                        let java_runtime = if let Some(custom_exe) = &instance.java_executable {
                            runtimes
                                .iter()
                                .find(|r| &r.executable == custom_exe)
                                .cloned()
                                .ok_or_else(|| {
                                    format!(
                                        "Instance Java executable unavailable: {}",
                                        custom_exe.display()
                                    )
                                })?
                        } else {
                            select_best_runtime(&runtimes, req_java).map_err(|e| e.to_string())?
                        };

                        let session = match account {
                            Account::Offline(off) => LaunchSession::Offline {
                                player_name: off.player_name,
                                local_uuid: off.local_uuid,
                            },
                            Account::Microsoft(mut ms) => {
                                let cid = client_id.unwrap_or_else(|| {
                                    crate::auth::DEFAULT_AZURE_CLIENT_ID.to_string()
                                });
                                let tokens = ensure_fresh_microsoft_session(
                                    &http,
                                    &cid,
                                    &mut ms,
                                    secrets.as_ref(),
                                )
                                .await
                                .map_err(|e| e.to_string())?;
                                LaunchSession::Microsoft {
                                    username: ms.username,
                                    uuid: ms.minecraft_uuid,
                                    access_token: tokens.mc_access_token,
                                    xuid: tokens.xuid,
                                }
                            }
                        };

                        let inst_mem = instance.memory_mb.unwrap_or(memory_mb);
                        let inst_jvm = instance
                            .jvm_args
                            .as_deref()
                            .map(|s| s.split_whitespace().map(String::from).collect())
                            .unwrap_or(extra_jvm_args);

                        let rust_accel_agent = if enable_rust_accel {
                            locate_rust_accel_artifacts(accel_dir.as_deref(), &paths.data_dir)
                        } else {
                            None
                        };

                        let spec = prepare_launch_command(&LaunchConfig {
                            version_meta: meta,
                            paths,
                            game_dir: instance.game_dir,
                            java_runtime,
                            memory_mb: inst_mem,
                            extra_jvm_args: inst_jvm,
                            rust_accel_agent,
                            use_generational_zgc: enable_zgc,
                            multi_instance_optimize,
                            running_count_including_self,
                            host_total_ram_mb: platform::total_physical_memory_mb(),
                            session,
                        })
                        .map_err(|e| e.to_string())?;

                        let started_proxy = proxy.clone();
                        let started_id = instance_id.clone();
                        spawn_and_monitor(spec, throttle_background, move |pid| {
                            let _ = started_proxy.send_event(BackgroundEvent::GameStarted {
                                instance_id: started_id,
                                pid,
                            });
                        })
                        .await
                        .map_err(|e| e.to_string())
                    }
                    .await;
                    let _ = proxy.send_event(BackgroundEvent::GameExited {
                        instance_id,
                        result: res,
                    });
                }
            }
        });
    }
}

impl ApplicationHandler<BackgroundEvent> for LauncherApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.host.is_some() || self.startup_error.is_some() {
            return;
        }

        let start = Instant::now();
        let theme = &self.ui.theme;
        let attrs = Window::default_attributes()
            .with_title("Hearth Launcher")
            .with_visible(false)
            .with_window_icon(load_window_icon_sized(32))
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(1080.0, 680.0))
            .with_min_inner_size(LogicalSize::new(
                theme.min_window_width as f64,
                theme.min_window_height as f64,
            ));
        #[cfg(windows)]
        let attrs = attrs.with_taskbar_icon(load_window_icon_sized(48));

        let window = match event_loop.create_window(attrs) {
            Ok(win) => Arc::new(win),
            Err(err) => {
                self.startup_error = Some(AppError::WindowCreate(err));
                event_loop.exit();
                return;
            }
        };

        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            platform::apply_embedded_window_icons(win32.hwnd.get());
        }
        window.set_visible(true);

        let renderer = match self
            .runtime
            .block_on(GpuRenderer::new(window.clone(), event_loop))
        {
            Ok(renderer) => renderer,
            Err(err) => {
                self.startup_error = Some(AppError::Render(err));
                event_loop.exit();
                return;
            }
        };

        let init_ms = start.elapsed().as_secs_f64() * 1000.0;
        tracing::info!(
            init_ms = format_args!("{init_ms:.2}"),
            "Custom GPU UI initialized"
        );

        self.spawn_command(BackgroundCommand::ScanJava);
        self.spawn_command(BackgroundCommand::ResolveLatestJava);
        if let Some((url, key)) = self.state.effective_update_config() {
            self.spawn_command(BackgroundCommand::CheckUpdates {
                manifest_url: url,
                public_key_hex: key,
                cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            });
        }
        if let Some(backup) = rollback_backup_exists(&self.state.paths) {
            tracing::info!(backup = %backup.display(), "Rollback backup present from previous update");
        }
        window.request_redraw();
        self.host = Some(WindowHost {
            window,
            renderer,
            init_ms,
            last_frame_ms: 0.0,
            render_count: 0,
        });
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: BackgroundEvent) {
        if self.state.handle_background_event(event)
            && let Some(host) = &self.host
        {
            host.window.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(host) = self.host.as_mut() else {
            return;
        };

        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                host.renderer.resize(new_size);
                host.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                host.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::HoveredFile(path) => {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
                {
                    self.state.status_message =
                        format!("Drop {} to install into active instance.", path.display());
                    host.window.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
                {
                    if self.apply_action(AppAction::InstallDroppedMod(path), event_loop)
                        && let Some(host) = &self.host
                    {
                        host.window.request_redraw();
                    }
                } else {
                    self.state.status_message =
                        String::from("Only .jar mod files can be dropped onto the launcher.");
                    host.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = host.window.scale_factor();
                let pos = Point::new((position.x / scale) as f32, (position.y / scale) as f32);
                let size = Self::logical_size(&host.window);
                let outcome = self
                    .ui
                    .handle_pointer_move(pos, size, host.window.is_maximized());
                host.window.set_cursor(outcome.cursor_icon);
                if outcome.needs_redraw {
                    host.window.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.ui.handle_pointer_leave() {
                    host.window.request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let Some(pos) = self.ui.input.cursor_pos else {
                    return;
                };
                let size = Self::logical_size(&host.window);
                match self
                    .ui
                    .handle_pointer_press(pos, size, host.window.is_maximized())
                {
                    PointerPressOutcome::StartResize(edge) => {
                        if let Err(err) = host.window.drag_resize_window(edge.to_winit()) {
                            tracing::debug!(?err, "drag_resize_window unsupported");
                        }
                    }
                    PointerPressOutcome::StartWindowDrag => {
                        if let Err(err) = host.window.drag_window() {
                            tracing::debug!(?err, "drag_window unsupported");
                        }
                    }
                    PointerPressOutcome::Handled { needs_redraw } => {
                        if needs_redraw {
                            host.window.request_redraw();
                        }
                    }
                    PointerPressOutcome::None => {}
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                let pos = self.ui.input.cursor_pos.unwrap_or_default();
                let (action, needs_redraw) = self.ui.handle_pointer_release(pos);
                let state_changed = action
                    .map(|act| self.apply_action(act, event_loop))
                    .unwrap_or(false);
                if (needs_redraw || state_changed)
                    && let Some(host) = &self.host
                {
                    host.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let scale = (host.window.scale_factor() as f32).max(1.0);
                let delta_y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 56.0,
                    MouseScrollDelta::PixelDelta(pos) => (pos.y as f32) / scale,
                };
                if self.ui.handle_mouse_wheel(delta_y) {
                    host.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let (action, ui_changed) = self.ui.handle_key_event(&event, self.modifiers);
                let state_changed = action
                    .map(|act| self.apply_action(act, event_loop))
                    .unwrap_or(false);
                if (ui_changed || state_changed)
                    && let Some(host) = &self.host
                {
                    host.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let animating = self.ui.tick_animations();
                let logical_size = Self::logical_size(&host.window);
                let perf = PerfMetrics {
                    init_ms: host.init_ms,
                    last_frame_ms: host.last_frame_ms,
                    render_count: host.render_count + 1,
                    scale_factor: host.window.scale_factor(),
                };
                let scene = self.ui.build_scene(
                    &self.state,
                    logical_size,
                    host.window.is_maximized(),
                    perf,
                );
                match host.renderer.render(scene) {
                    Ok(frame_ms) => {
                        host.render_count += 1;
                        host.last_frame_ms = frame_ms;
                    }
                    Err(err) => {
                        tracing::error!(?err, "Frame render error");
                    }
                }

                if animating {
                    host.window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

/// Verifies Windows 11 compatibility and runs the custom UI event loop.
pub fn run() -> Result<(), AppError> {
    let win_ver = match platform::verify_windows_11() {
        Ok(ver) => ver,
        Err(err) => {
            tracing::error!(%err, "Unsupported platform");
            platform::show_unsupported_platform_dialog(&err.to_string());
            return Err(AppError::Platform(err));
        }
    };
    tracing::info!(
        major = win_ver.major,
        minor = win_ver.minor,
        build = win_ver.build,
        "Verified Windows 11 baseline"
    );

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let event_loop = EventLoop::<BackgroundEvent>::with_user_event().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();

    let mut app = LauncherApp::new(runtime, proxy);
    event_loop.run_app(&mut app)?;

    if let Some(err) = app.startup_error {
        return Err(err);
    }

    Ok(())
}

fn world_has_mca_files(dir: &std::path::Path, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            if world_has_mca_files(&path, depth + 1) {
                return true;
            }
        } else if ft.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("mca"))
        {
            return true;
        }
    }
    false
}

const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../assets/hearth_a_512.png");

fn load_window_icon_sized(target_size: u32) -> Option<Icon> {
    let decoded =
        image::load_from_memory_with_format(WINDOW_ICON_PNG, image::ImageFormat::Png).ok()?;
    let resized = if decoded.width() != target_size || decoded.height() != target_size {
        decoded
            .resize_exact(
                target_size,
                target_size,
                image::imageops::FilterType::Nearest,
            )
            .into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    let (width, height) = resized.dimensions();
    Icon::from_rgba(resized.into_raw(), width, height).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_window_icon_from_embedded_png() {
        assert!(load_window_icon_sized(32).is_some());
        assert!(load_window_icon_sized(48).is_some());
    }
}
