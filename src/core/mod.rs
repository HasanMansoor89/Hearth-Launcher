//! Core domain models, async command orchestration, and pure state transitions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::accounts::{
    Account, AccountRegistry, MicrosoftAccountMeta, OFFLINE_COMPATIBILITY_WARNING,
};
use crate::auth::DeviceCodePrompt;
use crate::downloads::DownloadProgress;
use crate::instances::{
    ImportPreview, ImportStrategy, InstanceConfig, InstanceRegistry, LoaderSpec,
    OfflineReadinessReport, check_offline_readiness, import_instance, inspect_import_source,
    isolate_instance_shared_links, sync_instance_shared_links,
};
use crate::java::{JavaRuntime, is_java_major_installed, recommended_java_targets};
use crate::logging::{LogEntry, global_log_buffer};
use crate::mods::{
    CURSEFORGE_SECRET_TARGET, InstalledModFile, ModSource, RemoteModResult, install_local_mod_jar,
    list_installed_mods, remove_mod_file, toggle_mod_enabled,
};
use crate::storage::{
    LauncherPaths, LauncherSettings, MemorySecretStore, SecretStore, WindowsCredentialStore,
    load_json_or_recover, migrate_legacy_mc_launcher, open_directory_in_shell, save_json_atomic,
};
use crate::updater::{
    BUILT_IN_UPDATE_PUBLIC_KEY_HEX, DEFAULT_UPDATE_MANIFEST_URL, StagedUpdate,
    apply_staged_update_with_confirmation,
};
use crate::versions::{
    VersionManifest, VersionSummary, list_installed_versions, load_cached_manifest,
};

/// Primary navigation screens defined in PRD Section 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimaryScreen {
    Home,
    Instances,
    Versions,
    Mods,
    Accounts,
    Settings,
    Activity,
}

impl PrimaryScreen {
    pub const ALL: [Self; 7] = [
        Self::Home,
        Self::Instances,
        Self::Versions,
        Self::Mods,
        Self::Accounts,
        Self::Settings,
        Self::Activity,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Instances => "Instances",
            Self::Versions => "Versions",
            Self::Mods => "Mods",
            Self::Accounts => "Accounts",
            Self::Settings => "Settings",
            Self::Activity => "Activity",
        }
    }

    pub const fn summary(self) -> &'static str {
        match self {
            Self::Home => "Active account, isolated instance, offline readiness, and launch.",
            Self::Instances => "Create, duplicate, import (copy/reference), and isolate instances.",
            Self::Versions => "Official Minecraft: Java Edition manifest and verified installs.",
            Self::Mods => "Fabric, Forge, NeoForge loaders and Modrinth / CurseForge mods.",
            Self::Accounts => {
                "Microsoft OAuth authentication and clearly labelled offline profiles."
            }
            Self::Settings => "Game directory, Java runtimes, updates, and JVM memory.",
            Self::Activity => "Download progress, game output, and structured diagnostics.",
        }
    }
}

/// Effective dashboard layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardMode {
    Standard,
    Compact,
}

impl DashboardMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Compact => "Compact",
        }
    }
}

/// User preference for dashboard density.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModePreference {
    Auto,
    ForceStandard,
    ForceCompact,
}

impl ModePreference {
    pub fn from_label(label: &str) -> Self {
        match label {
            "Compact" => Self::ForceCompact,
            "Standard" => Self::ForceStandard,
            _ => Self::Auto,
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Auto => Self::ForceCompact,
            Self::ForceCompact => Self::ForceStandard,
            Self::ForceStandard => Self::Auto,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::ForceCompact => "Compact",
            Self::ForceStandard => "Standard",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionFilter {
    Release,
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityFilter {
    All,
    Game,
    Downloads,
    Errors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderKind {
    Fabric,
    Forge,
    NeoForge,
}

impl LoaderKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
        }
    }
}

/// Typed actions emitted by the UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    SelectScreen(PrimaryScreen),
    CycleLayoutMode,
    PrimaryAction,
    ResetDemoInput,
    FocusTextField(TextFieldId),
    AppendInputText(String),
    BackspaceInput,
    DeleteForwardInput,
    MoveTextCursor { delta: isize, home: bool, end: bool },
    SelectAllInput,
    CopyActiveInput,
    CutActiveInput,
    CreateOfflineProfile,
    StartMicrosoftSignIn,
    SaveCurseForgeApiKey,
    SelectAccount(String),
    DeleteAccount(String),
    CreateInstance,
    BrowseImportFolder,
    PreviewImport,
    SelectImportStrategy(ImportStrategy),
    CancelImportPreview,
    ConfirmImport(ImportStrategy),
    SubmitActiveInput,
    SetVersionFilter(VersionFilter),
    SetActivityFilter(ActivityFilter),
    SelectInstance(String),
    ToggleInstanceShared(String),
    OpenInstanceEditor(String),
    CloseInstanceEditor,
    AdjustInstanceEditorMemory(Option<i32>),
    CycleInstanceEditorJava,
    SaveInstanceEditor,
    DuplicateInstance(String),
    DeleteInstance(String),
    StopInstance(String),
    OpenInstanceDirectory(String),
    CheckOfflineReadiness,
    OptimizeInstanceWorlds,
    CycleLoaderBuild(LoaderKind),
    InstallLoader(LoaderKind),
    InstallLocalMod,
    InstallDroppedMod(PathBuf),
    ToggleMod(String),
    RemoveMod(String),
    SearchMods(ModSource),
    DownloadRemoteMod(usize),
    RefreshManifest,
    InstallVersion(String),
    SelectVersion(String),
    CancelInstall,
    ScanJavaRuntimes,
    InstallJavaRuntime(u32),
    OpenSetupWizard,
    SetupWizardToggleManifest,
    SetupWizardToggleJava(usize),
    StartSetupWizard,
    SkipSetupWizard,
    CheckForUpdates,
    ConfirmAndRestartUpdate,
    DismissStagedUpdate,
    AdjustMemoryMb(i32),
    ToggleRustChunkAccel,
    ToggleGenerationalZgc,
    ToggleMultiInstanceOptimize,
    ToggleBackgroundThrottle,
    ToggleMinimizeOnLaunch,
    OpenDataDirectory,
    WindowMinimize,
    WindowMaximizeToggle,
    WindowClose,
}

/// Asynchronous work requested by `AppState` and executed on the Tokio runtime.
#[derive(Debug, Clone)]
pub enum BackgroundCommand {
    ScanJava,
    ResolveLatestJava,
    InstallJava(u32),
    RunSetupInstall {
        install_manifest: bool,
        java_majors: Vec<u32>,
        cancel: Arc<AtomicBool>,
    },
    FetchManifest,
    BrowseImportFolder,
    InstallVersion {
        summary: VersionSummary,
        cancel: Arc<AtomicBool>,
    },
    StartMicrosoftAuth {
        client_id: String,
    },
    FetchLoaderVersions {
        mc_version: String,
        kind: LoaderKind,
    },
    InstallLoader {
        instance_id: String,
        mc_version: String,
        kind: LoaderKind,
        preferred_version: Option<String>,
        cancel: Arc<AtomicBool>,
    },
    SearchMods {
        source: ModSource,
        query: String,
        mc_version: String,
        loader: LoaderSpec,
    },
    DownloadMod {
        item: RemoteModResult,
        mc_version: String,
        loader: LoaderSpec,
        game_dir: PathBuf,
        cancel: Arc<AtomicBool>,
    },
    CheckUpdates {
        manifest_url: String,
        public_key_hex: String,
        cancel: Arc<AtomicBool>,
    },
    OptimizeWorlds {
        game_dir: PathBuf,
        accel_dir: Option<PathBuf>,
    },
    LaunchGame {
        instance: Box<InstanceConfig>,
        account: Account,
        client_id: Option<String>,
        running_count_including_self: usize,
    },
}

/// Completion/progress events sent back from Tokio tasks to the UI thread.
#[derive(Debug, Clone)]
pub enum BackgroundEvent {
    JavaDiscovered(Vec<JavaRuntime>),
    LatestJavaResolved(u32),
    JavaInstalled(Result<JavaRuntime, String>),
    ManifestLoaded(Result<VersionManifest, String>),
    InstallProgress(DownloadProgress),
    VersionInstalled(Result<String, String>),
    SetupProgress {
        label: String,
        completed: usize,
        total: usize,
        java_major: Option<u32>,
        failed: Option<String>,
    },
    SetupFinished {
        errors: Vec<String>,
        cancelled: bool,
    },
    DeviceCodeReady(Result<DeviceCodePrompt, String>),
    MicrosoftAuthFinished(Result<MicrosoftAccountMeta, String>),
    LoaderVersionsLoaded {
        mc_version: String,
        kind: LoaderKind,
        result: Result<Vec<String>, String>,
    },
    LoaderInstalled {
        instance_id: String,
        result: Result<LoaderSpec, String>,
    },
    ModsSearched(Result<Vec<RemoteModResult>, String>),
    ModDownloaded(Result<(String, usize), String>),
    ImportFolderPicked(Option<PathBuf>),
    WorldsOptimized(Result<String, String>),
    UpdateChecked(Result<Option<StagedUpdate>, String>),
    GameStarted {
        instance_id: String,
        pid: u32,
    },
    GameExited {
        instance_id: String,
        result: Result<i32, String>,
    },
}

/// Status of each item inside the First-Run Setup Wizard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupItemStatus {
    DetectedOnPc,
    Selected,
    Skipped,
    Installing,
    Installed,
    Failed(String),
}

/// One Java runtime entry inside the First-Run Setup Wizard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupJavaTarget {
    pub major_version: u32,
    pub label: String,
    pub status: SetupItemStatus,
}

/// Interactive state for the First-Run Setup Wizard modal.
#[derive(Debug, Clone)]
pub struct SetupWizardState {
    pub include_manifest: bool,
    pub manifest_status: SetupItemStatus,
    pub java_targets: Vec<SetupJavaTarget>,
    pub running: bool,
    pub current_step: String,
    pub completed_steps: usize,
    pub total_steps: usize,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl SetupWizardState {
    pub fn from_environment(
        runtimes: &[JavaRuntime],
        manifest_present: bool,
        latest_major: u32,
    ) -> Self {
        let targets = recommended_java_targets(latest_major)
            .into_iter()
            .map(|major| {
                let detected = is_java_major_installed(runtimes, major);
                let label = match major {
                    8 => String::from("Java 8 (Minecraft <= 1.16.5)"),
                    17 => String::from("Java 17 (Minecraft 1.17 - 1.20.4)"),
                    21 => String::from("Java 21 LTS (Minecraft 1.20.5 - 1.21+)"),
                    other => format!("Java {other} Latest (Adoptium)"),
                };
                SetupJavaTarget {
                    major_version: major,
                    label,
                    status: if detected {
                        SetupItemStatus::DetectedOnPc
                    } else {
                        SetupItemStatus::Selected
                    },
                }
            })
            .collect();

        Self {
            include_manifest: !manifest_present,
            manifest_status: if manifest_present {
                SetupItemStatus::DetectedOnPc
            } else {
                SetupItemStatus::Selected
            },
            java_targets: targets,
            running: false,
            current_step: String::from(
                "Detected Java versions on your PC are skipped automatically.",
            ),
            completed_steps: 0,
            total_steps: 0,
            cancel: None,
        }
    }

    pub fn refresh_latest_major(&mut self, runtimes: &[JavaRuntime], latest_major: u32) {
        if self.running {
            return;
        }
        let targets = recommended_java_targets(latest_major);
        for major in targets {
            if !self
                .java_targets
                .iter()
                .any(|item| item.major_version == major)
            {
                let detected = is_java_major_installed(runtimes, major);
                self.java_targets.push(SetupJavaTarget {
                    major_version: major,
                    label: format!("Java {major} Latest (Adoptium)"),
                    status: if detected {
                        SetupItemStatus::DetectedOnPc
                    } else {
                        SetupItemStatus::Selected
                    },
                });
            }
        }
    }
}

/// Identifies which text buffer currently receives keyboard editing actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextFieldId {
    #[default]
    ScreenPrimary,
    InstanceEditorName,
    InstanceEditorJvmArgs,
}

/// Editable draft state for the per-instance settings modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceEditorState {
    pub instance_id: String,
    pub minecraft_version: String,
    pub loader_label: String,
    pub name_input: String,
    pub memory_mb: Option<u32>,
    pub jvm_args_input: String,
    pub java_executable: Option<PathBuf>,
}

/// Outcome of applying a UI action to `AppState`.
pub struct ActionOutcome {
    pub changed: bool,
    pub should_exit: bool,
    pub command: Option<BackgroundCommand>,
}

/// Root application state coordinating storage, accounts, versions, and instances.
pub struct AppState {
    pub active_screen: PrimaryScreen,
    pub mode_preference: ModePreference,
    pub paths: LauncherPaths,
    pub settings: LauncherSettings,
    pub accounts: AccountRegistry,
    pub instances: InstanceRegistry,
    pub http: reqwest::Client,
    pub java_runtimes: Vec<JavaRuntime>,
    pub manifest: Option<VersionManifest>,
    pub installed_versions: Vec<String>,
    pub selected_version_id: Option<String>,
    pub install_cancel: Option<Arc<AtomicBool>>,
    pub install_progress: Option<DownloadProgress>,
    pub device_code_prompt: Option<DeviceCodePrompt>,
    pub import_preview: Option<ImportPreview>,
    pub import_strategy: Option<ImportStrategy>,
    pub version_filter: VersionFilter,
    pub activity_filter: ActivityFilter,
    pub offline_report: Option<OfflineReadinessReport>,
    pub installed_mods: Vec<InstalledModFile>,
    pub mod_search_results: Vec<RemoteModResult>,
    pub staged_update: Option<StagedUpdate>,
    pub running_instances: HashMap<String, Option<u32>>,
    pub available_loader_versions: Option<(String, LoaderKind, Vec<String>, usize)>,
    pub instance_editor: Option<InstanceEditorState>,
    pub setup_wizard: Option<SetupWizardState>,
    pub latest_adoptium_major: u32,
    pub force_setup_wizard: bool,
    pub active_text_field: TextFieldId,
    pub text_cursor: usize,
    pub text_select_all: bool,
    pub offline_name_input: String,
    pub instance_input: String,
    pub mod_input: String,
    pub status_message: String,
    pub last_error: Option<String>,
    pub interaction_count: u64,
    secrets: Arc<dyn SecretStore>,
}

impl Default for AppState {
    fn default() -> Self {
        let base = std::env::temp_dir().join("hearth_launcher_default");
        Self {
            active_screen: PrimaryScreen::Home,
            mode_preference: ModePreference::Auto,
            paths: LauncherPaths::with_roots(base.join("config"), base.join("data")),
            settings: LauncherSettings::default(),
            accounts: AccountRegistry::default(),
            instances: InstanceRegistry::default(),
            http: build_http_client(),
            java_runtimes: Vec::new(),
            manifest: None,
            installed_versions: Vec::new(),
            selected_version_id: None,
            install_cancel: None,
            install_progress: None,
            device_code_prompt: None,
            import_preview: None,
            import_strategy: None,
            version_filter: VersionFilter::Release,
            activity_filter: ActivityFilter::All,
            offline_report: None,
            installed_mods: Vec::new(),
            mod_search_results: Vec::new(),
            staged_update: None,
            running_instances: HashMap::new(),
            available_loader_versions: None,
            instance_editor: None,
            setup_wizard: None,
            latest_adoptium_major: 21,
            force_setup_wizard: false,
            active_text_field: TextFieldId::ScreenPrimary,
            text_cursor: 0,
            text_select_all: false,
            offline_name_input: String::new(),
            instance_input: String::new(),
            mod_input: String::new(),
            status_message: String::from("Launcher initialized."),
            last_error: None,
            interaction_count: 0,
            secrets: Arc::new(MemorySecretStore::default()),
        }
    }
}

pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("hearth-launcher/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

impl AppState {
    pub const COMPACT_WIDTH_THRESHOLD: f32 = 820.0;

    pub fn load_production() -> Self {
        let paths = match LauncherPaths::detect_default() {
            Ok(p) => p,
            Err(err) => {
                tracing::error!(%err, "Falling back to temp launcher directories");
                let base = std::env::temp_dir().join(".hearth-launcher");
                LauncherPaths::with_roots(base.clone(), base)
            }
        };
        migrate_legacy_mc_launcher(&paths);
        Self::load_with_paths(paths, Arc::new(WindowsCredentialStore))
    }

    pub fn load_with_paths(mut paths: LauncherPaths, secrets: Arc<dyn SecretStore>) -> Self {
        let mut status_parts: Vec<String> = Vec::new();
        let mut last_error = None;

        if let Err(err) = paths.ensure_directories() {
            last_error = Some(format!("Directory init failed: {err}"));
        }

        let settings = match load_json_or_recover::<LauncherSettings>(&paths.settings_file()) {
            Ok(outcome) => {
                if let crate::storage::LoadOutcome::RecoveredCorrupt { reason, .. } = &outcome {
                    status_parts.push(format!("Recovered corrupt settings.json ({reason})"));
                }
                outcome.into_value()
            }
            Err(err) => {
                last_error = Some(format!("Settings load failed: {err}"));
                LauncherSettings::default()
            }
        };

        if let Some(custom_data) = &settings.game_data_dir {
            paths.data_dir = custom_data.clone();
            let _ = paths.ensure_directories();
        }

        let accounts = match AccountRegistry::load(&paths.accounts_file()) {
            Ok(reg) => reg,
            Err(err) => {
                last_error = Some(format!("Accounts load failed: {err}"));
                AccountRegistry::default()
            }
        };

        let instances = match InstanceRegistry::load(&paths.instances_file()) {
            Ok(reg) => reg,
            Err(err) => {
                last_error = Some(format!("Instances load failed: {err}"));
                InstanceRegistry::default()
            }
        };

        for inst in &instances.instances {
            if inst.uses_shared_data()
                && let Err(err) = sync_instance_shared_links(&paths, inst)
            {
                tracing::warn!(
                    instance = %inst.name,
                    %err,
                    "Failed to sync shared worlds and servers on startup"
                );
            }
        }

        let installed_versions = list_installed_versions(&paths.versions_dir());
        let selected_version_id = instances
            .active_instance()
            .map(|i| i.minecraft_version.clone())
            .or_else(|| installed_versions.first().cloned());
        let manifest = load_cached_manifest(&paths.versions_dir());
        let mode_preference = ModePreference::from_label(&settings.layout_mode);

        let status_message = if status_parts.is_empty() {
            format!(
                "Ready. {} instance(s), {} version(s), {} account(s).",
                instances.instances.len(),
                installed_versions.len(),
                accounts.accounts.len()
            )
        } else {
            status_parts.join(" | ")
        };

        let installed_mods = instances
            .active_instance()
            .map(|inst| list_installed_mods(&inst.game_dir))
            .unwrap_or_default();

        Self {
            active_screen: PrimaryScreen::Home,
            mode_preference,
            paths,
            settings,
            accounts,
            instances,
            http: build_http_client(),
            java_runtimes: Vec::new(),
            manifest,
            installed_versions,
            selected_version_id,
            install_cancel: None,
            install_progress: None,
            device_code_prompt: None,
            import_preview: None,
            import_strategy: None,
            version_filter: VersionFilter::Release,
            activity_filter: ActivityFilter::All,
            offline_report: None,
            installed_mods,
            mod_search_results: Vec::new(),
            staged_update: None,
            running_instances: HashMap::new(),
            available_loader_versions: None,
            instance_editor: None,
            setup_wizard: None,
            latest_adoptium_major: 21,
            force_setup_wizard: false,
            active_text_field: TextFieldId::ScreenPrimary,
            text_cursor: 0,
            text_select_all: false,
            offline_name_input: String::new(),
            instance_input: String::new(),
            mod_input: String::new(),
            status_message,
            last_error,
            interaction_count: 0,
            secrets,
        }
    }

    pub fn secret_store(&self) -> Arc<dyn SecretStore> {
        self.secrets.clone()
    }

    pub fn effective_mode(&self, logical_width: f32) -> DashboardMode {
        match self.mode_preference {
            ModePreference::ForceCompact => DashboardMode::Compact,
            ModePreference::ForceStandard => DashboardMode::Standard,
            ModePreference::Auto => {
                if logical_width < Self::COMPACT_WIDTH_THRESHOLD {
                    DashboardMode::Compact
                } else {
                    DashboardMode::Standard
                }
            }
        }
    }

    pub fn active_account(&self) -> Option<&Account> {
        self.accounts.active_account()
    }

    pub fn active_instance(&self) -> Option<&InstanceConfig> {
        self.instances.active_instance()
    }

    pub fn is_instance_running(&self, instance_id: &str) -> bool {
        self.running_instances.contains_key(instance_id)
    }

    pub fn instance_pid(&self, instance_id: &str) -> Option<u32> {
        self.running_instances.get(instance_id).copied().flatten()
    }

    pub fn running_instance_count(&self) -> usize {
        self.running_instances.len()
    }

    pub fn is_active_instance_running(&self) -> bool {
        self.active_instance()
            .is_some_and(|inst| self.running_instances.contains_key(&inst.id))
    }

    pub fn effective_update_config(&self) -> Option<(String, String)> {
        let key = self
            .settings
            .update_public_key_hex
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(BUILT_IN_UPDATE_PUBLIC_KEY_HEX.filter(|s| !s.trim().is_empty()))?;
        let url = self
            .settings
            .update_manifest_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_UPDATE_MANIFEST_URL);
        Some((url.to_string(), key.to_string()))
    }

    pub fn active_account_warning(&self) -> Option<&'static str> {
        if self.active_account().is_some_and(Account::is_offline) {
            Some(OFFLINE_COMPATIBILITY_WARNING)
        } else {
            None
        }
    }

    pub fn effective_azure_client_id(&self) -> String {
        crate::auth::DEFAULT_AZURE_CLIENT_ID.to_string()
    }

    pub fn refresh_installed_mods(&mut self) {
        self.installed_mods = self
            .active_instance()
            .map(|inst| list_installed_mods(&inst.game_dir))
            .unwrap_or_default();
    }

    pub fn recent_logs(&self, limit: usize) -> Vec<LogEntry> {
        global_log_buffer().snapshot(limit)
    }

    fn persist_settings(&mut self) {
        self.settings.layout_mode = self.mode_preference.label().to_string();
        if let Err(err) = save_json_atomic(&self.paths.settings_file(), &self.settings) {
            self.last_error = Some(format!("Failed to save settings: {err}"));
            tracing::error!(%err, "Failed to save settings.json");
        }
    }

    fn persist_accounts(&mut self) {
        if let Err(err) = self.accounts.save(&self.paths.accounts_file()) {
            self.last_error = Some(format!("Failed to save accounts: {err}"));
            tracing::error!(%err, "Failed to save accounts.json");
        }
    }

    fn persist_instances(&mut self) {
        if let Err(err) = self.instances.save(&self.paths.instances_file()) {
            self.last_error = Some(format!("Failed to save instances: {err}"));
            tracing::error!(%err, "Failed to save instances.json");
        }
    }

    /// Processes a background task completion/progress event.
    pub fn handle_background_event(&mut self, event: BackgroundEvent) -> bool {
        match event {
            BackgroundEvent::JavaDiscovered(runtimes) => {
                let count = runtimes.len();
                self.java_runtimes = runtimes;
                tracing::info!(count, "Discovered Java runtimes");
                if (self.force_setup_wizard || !self.settings.setup_completed)
                    && self.setup_wizard.is_none()
                {
                    self.force_setup_wizard = false;
                    self.setup_wizard = Some(SetupWizardState::from_environment(
                        &self.java_runtimes,
                        self.manifest.is_some(),
                        self.latest_adoptium_major,
                    ));
                }
                true
            }
            BackgroundEvent::LatestJavaResolved(latest) => {
                self.latest_adoptium_major = latest;
                if let Some(wizard) = &mut self.setup_wizard {
                    wizard.refresh_latest_major(&self.java_runtimes, latest);
                }
                true
            }
            BackgroundEvent::JavaInstalled(Ok(runtime)) => {
                let installed_major = runtime.major_version;
                let msg = format!(
                    "Installed Java {} ({}) via Adoptium.",
                    runtime.major_version, runtime.version_string
                );
                if !self
                    .java_runtimes
                    .iter()
                    .any(|r| r.executable == runtime.executable)
                {
                    self.java_runtimes.push(runtime);
                }
                if let Some(wizard) = &mut self.setup_wizard {
                    for item in &mut wizard.java_targets {
                        if item.major_version == installed_major {
                            item.status = SetupItemStatus::Installed;
                        }
                    }
                }
                self.last_error = None;
                self.offline_report = None;
                self.status_message = msg;
                true
            }
            BackgroundEvent::JavaInstalled(Err(err)) => {
                self.last_error = Some(err.clone());
                self.status_message = format!("Java installation failed: {err}");
                true
            }
            BackgroundEvent::ManifestLoaded(Ok(manifest)) => {
                let latest = manifest.latest.release.clone();
                self.manifest = Some(manifest);
                if let Some(wizard) = &mut self.setup_wizard {
                    wizard.manifest_status = SetupItemStatus::Installed;
                }
                self.last_error = None;
                self.status_message =
                    format!("Loaded official manifest (latest release: {latest}).");
                true
            }
            BackgroundEvent::ManifestLoaded(Err(err)) => {
                self.last_error = Some(format!("Manifest fetch failed: {err}"));
                self.status_message = format!("Could not refresh manifest: {err}");
                true
            }
            BackgroundEvent::InstallProgress(progress) => {
                self.status_message = progress.label.clone();
                self.install_progress = Some(progress);
                true
            }
            BackgroundEvent::VersionInstalled(Ok(version_id)) => {
                self.install_cancel = None;
                self.install_progress = None;
                self.installed_versions = list_installed_versions(&self.paths.versions_dir());
                self.selected_version_id = Some(version_id.clone());
                self.last_error = None;
                self.status_message = format!("Installed Minecraft {version_id}.");
                true
            }
            BackgroundEvent::VersionInstalled(Err(err)) => {
                self.install_cancel = None;
                self.install_progress = None;
                self.last_error = Some(err.clone());
                self.status_message = format!("Install stopped: {err}");
                true
            }
            BackgroundEvent::SetupProgress {
                label,
                completed,
                total,
                java_major,
                failed,
            } => {
                if let Some(wizard) = &mut self.setup_wizard {
                    wizard.current_step = label.clone();
                    wizard.completed_steps = completed;
                    wizard.total_steps = total;
                    if let Some(major) = java_major {
                        for item in &mut wizard.java_targets {
                            if item.major_version == major {
                                item.status = match &failed {
                                    Some(err) => SetupItemStatus::Failed(err.clone()),
                                    None => SetupItemStatus::Installing,
                                };
                            }
                        }
                    } else if let Some(err) = &failed {
                        wizard.manifest_status = SetupItemStatus::Failed(err.clone());
                    } else {
                        wizard.manifest_status = SetupItemStatus::Installing;
                    }
                }
                self.status_message = label;
                true
            }
            BackgroundEvent::SetupFinished { errors, cancelled } => {
                if let Some(wizard) = &mut self.setup_wizard {
                    wizard.running = false;
                    wizard.cancel = None;
                    wizard.completed_steps = wizard.total_steps;
                }
                if cancelled {
                    if let Some(wizard) = &mut self.setup_wizard {
                        wizard.current_step = String::from("Setup cancelled.");
                    }
                    self.status_message = String::from("First-run setup cancelled.");
                } else if errors.is_empty() {
                    self.settings.setup_completed = true;
                    self.persist_settings();
                    self.setup_wizard = None;
                    self.last_error = None;
                    self.status_message =
                        String::from("Setup complete! Launcher files and Java runtimes are ready.");
                } else {
                    if let Some(wizard) = &mut self.setup_wizard {
                        wizard.current_step =
                            format!("Completed with {} issue(s): {}", errors.len(), errors[0]);
                    }
                    self.last_error = Some(errors[0].clone());
                    self.status_message = format!("Setup finished with {} error(s).", errors.len());
                }
                true
            }
            BackgroundEvent::DeviceCodeReady(Ok(prompt)) => {
                self.last_error = None;
                self.status_message = format!(
                    "Opened {} in browser — enter code {} (copied to clipboard).",
                    prompt.verification_uri, prompt.user_code
                );
                self.device_code_prompt = Some(prompt);
                true
            }
            BackgroundEvent::DeviceCodeReady(Err(err)) => {
                self.device_code_prompt = None;
                self.last_error = Some(err.clone());
                self.status_message = err;
                true
            }
            BackgroundEvent::MicrosoftAuthFinished(Ok(meta)) => {
                self.device_code_prompt = None;
                let name = meta.username.clone();
                self.accounts.upsert_microsoft_account(meta);
                self.persist_accounts();
                self.last_error = None;
                self.status_message = format!("Signed in as Microsoft account '{name}'.");
                true
            }
            BackgroundEvent::MicrosoftAuthFinished(Err(err)) => {
                self.device_code_prompt = None;
                self.last_error = Some(err.clone());
                self.status_message = format!("Microsoft sign-in failed: {err}");
                true
            }
            BackgroundEvent::LoaderVersionsLoaded {
                mc_version,
                kind,
                result: Ok(versions),
            } => {
                let count = versions.len();
                let first = versions.first().cloned();
                self.available_loader_versions = Some((mc_version, kind, versions, 0));
                self.last_error = None;
                self.status_message = match first {
                    Some(v) => format!("Loaded {count} {} build(s). Selected: {v}.", kind.label()),
                    None => format!(
                        "No {} builds found for this Minecraft version.",
                        kind.label()
                    ),
                };
                true
            }
            BackgroundEvent::LoaderVersionsLoaded {
                kind,
                result: Err(err),
                ..
            } => {
                self.last_error = Some(err.clone());
                self.status_message = format!("Failed to fetch {} builds: {err}", kind.label());
                true
            }
            BackgroundEvent::LoaderInstalled {
                instance_id,
                result,
            } => {
                self.install_cancel = None;
                match result {
                    Ok(loader) => {
                        let label = loader.label();
                        if let Some(inst) = self
                            .instances
                            .instances
                            .iter_mut()
                            .find(|i| i.id == instance_id)
                        {
                            inst.loader = loader;
                        }
                        self.persist_instances();
                        self.last_error = None;
                        self.status_message = format!("Attached {label} loader to instance.");
                    }
                    Err(err) => {
                        self.last_error = Some(err.clone());
                        self.status_message = format!("Loader install failed: {err}");
                    }
                }
                true
            }
            BackgroundEvent::ModsSearched(Ok(results)) => {
                let count = results.len();
                self.mod_search_results = results;
                self.last_error = None;
                self.status_message = format!("Found {count} mod(s).");
                true
            }
            BackgroundEvent::ModsSearched(Err(err)) => {
                self.last_error = Some(err.clone());
                self.status_message = err;
                true
            }
            BackgroundEvent::ModDownloaded(Ok((filename, deps_installed))) => {
                self.refresh_installed_mods();
                self.last_error = None;
                self.status_message = if deps_installed > 0 {
                    format!(
                        "Installed mod '{filename}' (+ {deps_installed} required dependency mod(s))."
                    )
                } else {
                    format!("Installed mod '{filename}'.")
                };
                true
            }
            BackgroundEvent::ModDownloaded(Err(err)) => {
                self.last_error = Some(err.clone());
                self.status_message = err;
                true
            }
            BackgroundEvent::ImportFolderPicked(Some(path)) => {
                self.instance_input = path.to_string_lossy().into_owned();
                match inspect_import_source(&path) {
                    Ok(preview) => {
                        self.last_error = None;
                        self.status_message = format!(
                            "Preview ready for '{}': {} world(s), {} mod(s). Choose Copy or Reference In-Place.",
                            preview.suggested_name, preview.world_count, preview.mod_count
                        );
                        self.import_preview = Some(preview);
                        self.import_strategy = None;
                    }
                    Err(err) => {
                        self.import_preview = None;
                        self.import_strategy = None;
                        self.last_error = Some(err.to_string());
                        self.status_message = err.to_string();
                    }
                }
                true
            }
            BackgroundEvent::ImportFolderPicked(None) => {
                self.status_message = String::from("Folder selection cancelled.");
                true
            }
            BackgroundEvent::WorldsOptimized(Ok(summary)) => {
                self.last_error = None;
                self.status_message = summary;
                true
            }
            BackgroundEvent::WorldsOptimized(Err(err)) => {
                self.last_error = Some(err.clone());
                self.status_message = err;
                true
            }
            BackgroundEvent::UpdateChecked(Ok(Some(staged))) => {
                self.status_message = format!(
                    "Update v{} downloaded and verified. Confirm restart to apply.",
                    staged.version
                );
                self.staged_update = Some(staged);
                true
            }
            BackgroundEvent::UpdateChecked(Ok(None)) => {
                self.status_message = String::from("Launcher is up to date.");
                true
            }
            BackgroundEvent::UpdateChecked(Err(err)) => {
                self.last_error = Some(err.clone());
                self.status_message = format!("Update check failed: {err}");
                true
            }
            BackgroundEvent::GameStarted { instance_id, pid } => {
                if let Some(slot) = self.running_instances.get_mut(&instance_id) {
                    *slot = Some(pid);
                }
                true
            }
            BackgroundEvent::GameExited {
                instance_id,
                result: Ok(code),
            } => {
                self.running_instances.remove(&instance_id);
                let inst_name = self
                    .instances
                    .instances
                    .iter()
                    .find(|i| i.id == instance_id)
                    .map(|inst| {
                        if inst.uses_shared_data() {
                            let _ = sync_instance_shared_links(&self.paths, inst);
                        }
                        inst.name.clone()
                    })
                    .unwrap_or_else(|| instance_id.clone());
                let remaining = self.running_instances.len();
                self.status_message = if remaining > 0 {
                    format!(
                        "'{inst_name}' exited with status code {code} ({remaining} instance(s) still running)."
                    )
                } else {
                    format!("'{inst_name}' exited with status code {code}.")
                };
                true
            }
            BackgroundEvent::GameExited {
                instance_id,
                result: Err(err),
            } => {
                self.running_instances.remove(&instance_id);
                if let Some(inst) = self
                    .instances
                    .instances
                    .iter()
                    .find(|i| i.id == instance_id)
                    && inst.uses_shared_data()
                {
                    let _ = sync_instance_shared_links(&self.paths, inst);
                }
                self.last_error = Some(err.clone());
                self.status_message = format!("Launch failed: {err}");
                true
            }
        }
    }

    pub fn apply(&mut self, action: AppAction) -> bool {
        self.dispatch(action).changed
    }

    /// Applies a UI action and optionally returns a background command to spawn.
    pub fn dispatch(&mut self, action: AppAction) -> ActionOutcome {
        let mut command = None;
        let mut should_exit = false;
        let changed = match action {
            AppAction::SelectScreen(screen) => {
                if self.active_screen == screen {
                    false
                } else {
                    self.active_screen = screen;
                    if self.instance_editor.is_none() {
                        self.active_text_field = TextFieldId::ScreenPrimary;
                        self.text_cursor = self.active_input().chars().count();
                        self.text_select_all = false;
                    }
                    if screen == PrimaryScreen::Mods {
                        self.refresh_installed_mods();
                    }
                    self.last_error = None;
                    self.interaction_count += 1;
                    self.status_message = format!("Switched view to {}.", screen.label());
                    true
                }
            }
            AppAction::CycleLayoutMode => {
                self.mode_preference = self.mode_preference.cycle();
                self.interaction_count += 1;
                self.persist_settings();
                self.status_message =
                    format!("Layout mode saved: {}.", self.mode_preference.label());
                true
            }
            AppAction::PrimaryAction => {
                self.interaction_count += 1;
                match (
                    self.active_account().cloned(),
                    self.active_instance().cloned(),
                ) {
                    (None, _) => {
                        self.active_screen = PrimaryScreen::Accounts;
                        self.status_message =
                            String::from("Select or create an account before launching.");
                        true
                    }
                    (Some(_), None) => {
                        self.active_screen = PrimaryScreen::Instances;
                        self.status_message =
                            String::from("Create or select an instance before launching.");
                        true
                    }
                    (Some(_), Some(instance))
                        if self.running_instances.contains_key(&instance.id) =>
                    {
                        self.status_message = format!(
                            "'{}' is already running. Select another instance to launch alongside it.",
                            instance.name
                        );
                        true
                    }
                    (Some(account), Some(instance)) => {
                        // Verify cached dependencies before offline launch (FR-08)
                        let report =
                            check_offline_readiness(&self.paths, &instance, &self.java_runtimes);
                        if !report.ready {
                            let summary = report
                                .missing_items
                                .first()
                                .cloned()
                                .unwrap_or_else(|| String::from("Missing game files"));
                            self.last_error =
                                Some(format!("Cannot launch '{}': {summary}", instance.name));
                            self.status_message = self.last_error.clone().unwrap_or_default();
                            self.offline_report = Some(report);
                            true
                        } else {
                            if instance.uses_shared_data()
                                && let Err(err) = sync_instance_shared_links(&self.paths, &instance)
                            {
                                tracing::warn!(
                                    %err,
                                    "Pre-launch shared worlds/servers sync failed"
                                );
                            }
                            let existing_running = self.running_instances.len();
                            self.running_instances.insert(instance.id.clone(), None);
                            self.offline_report = Some(report);
                            self.last_error = None;
                            self.status_message = if existing_running > 0 {
                                format!(
                                    "Launching '{}' ({}) as {} alongside {} running instance(s)...",
                                    instance.name,
                                    instance.minecraft_version,
                                    account.display_name(),
                                    existing_running
                                )
                            } else {
                                format!(
                                    "Launching '{}' ({}) as {} ({})...",
                                    instance.name,
                                    instance.minecraft_version,
                                    account.display_name(),
                                    account.badge()
                                )
                            };
                            command = Some(BackgroundCommand::LaunchGame {
                                instance: Box::new(instance),
                                account,
                                client_id: Some(self.effective_azure_client_id()),
                                running_count_including_self: existing_running + 1,
                            });
                            true
                        }
                    }
                }
            }
            AppAction::ResetDemoInput => {
                let is_empty = self.active_input().is_empty();
                if is_empty {
                    false
                } else {
                    self.active_input_mut().clear();
                    self.text_cursor = 0;
                    self.text_select_all = false;
                    self.interaction_count += 1;
                    true
                }
            }
            AppAction::FocusTextField(field) => {
                self.active_text_field = field;
                self.text_cursor = self.active_input().chars().count();
                self.text_select_all = false;
                true
            }
            AppAction::AppendInputText(text) => {
                let limit = self.active_input_limit();
                if self.text_select_all {
                    self.active_input_mut().clear();
                    self.text_cursor = 0;
                    self.text_select_all = false;
                }
                let mut cursor = self.text_cursor.min(self.active_input().chars().count());
                let buf = self.active_input_mut();
                let mut appended = false;
                for ch in text.chars() {
                    if buf.chars().count() >= limit {
                        break;
                    }
                    let byte_idx = char_to_byte_idx(buf, cursor);
                    buf.insert(byte_idx, ch);
                    cursor += 1;
                    appended = true;
                }
                self.text_cursor = cursor;
                if appended {
                    self.interaction_count += 1;
                }
                appended
            }
            AppAction::BackspaceInput => {
                if self.text_select_all {
                    let was_empty = self.active_input().is_empty();
                    self.active_input_mut().clear();
                    self.text_cursor = 0;
                    self.text_select_all = false;
                    if !was_empty {
                        self.interaction_count += 1;
                        return ActionOutcome {
                            changed: true,
                            should_exit: false,
                            command: None,
                        };
                    }
                    return ActionOutcome {
                        changed: false,
                        should_exit: false,
                        command: None,
                    };
                }
                let len = self.active_input().chars().count();
                let cursor = self.text_cursor.min(len);
                if cursor > 0 {
                    let target_char = cursor - 1;
                    let buf = self.active_input_mut();
                    let start = char_to_byte_idx(buf, target_char);
                    let end = char_to_byte_idx(buf, cursor);
                    buf.replace_range(start..end, "");
                    self.text_cursor = target_char;
                    self.interaction_count += 1;
                    true
                } else {
                    false
                }
            }
            AppAction::DeleteForwardInput => {
                if self.text_select_all {
                    let was_empty = self.active_input().is_empty();
                    self.active_input_mut().clear();
                    self.text_cursor = 0;
                    self.text_select_all = false;
                    if !was_empty {
                        self.interaction_count += 1;
                    }
                    !was_empty
                } else {
                    let len = self.active_input().chars().count();
                    let cursor = self.text_cursor.min(len);
                    if cursor < len {
                        let buf = self.active_input_mut();
                        let start = char_to_byte_idx(buf, cursor);
                        let end = char_to_byte_idx(buf, cursor + 1);
                        buf.replace_range(start..end, "");
                        self.text_cursor = cursor;
                        self.interaction_count += 1;
                        true
                    } else {
                        false
                    }
                }
            }
            AppAction::MoveTextCursor { delta, home, end } => {
                let len = self.active_input().chars().count();
                let prev_cursor = self.text_cursor.min(len);
                let next_cursor = if home {
                    0
                } else if end {
                    len
                } else {
                    (prev_cursor as isize + delta).clamp(0, len as isize) as usize
                };
                let changed = self.text_select_all || next_cursor != prev_cursor;
                self.text_cursor = next_cursor;
                self.text_select_all = false;
                changed
            }
            AppAction::SelectAllInput => {
                let len = self.active_input().chars().count();
                if len == 0 {
                    false
                } else {
                    self.text_cursor = len;
                    self.text_select_all = true;
                    true
                }
            }
            AppAction::CopyActiveInput => {
                let text = self.active_input().to_string();
                if !text.is_empty() {
                    let _ = crate::app::platform::write_clipboard_text(&text);
                }
                false
            }
            AppAction::CutActiveInput => {
                let text = self.active_input().to_string();
                if text.is_empty() {
                    false
                } else {
                    let _ = crate::app::platform::write_clipboard_text(&text);
                    if self.text_select_all {
                        self.active_input_mut().clear();
                        self.text_cursor = 0;
                        self.text_select_all = false;
                    } else {
                        self.active_input_mut().clear();
                        self.text_cursor = 0;
                    }
                    self.interaction_count += 1;
                    true
                }
            }
            AppAction::CreateOfflineProfile => {
                self.interaction_count += 1;
                let candidate = self.offline_name_input.clone();
                match self.accounts.create_offline_profile(&candidate) {
                    Ok(account) => {
                        let name = account.display_name().to_string();
                        self.offline_name_input.clear();
                        self.last_error = None;
                        self.persist_accounts();
                        self.status_message = format!(
                            "Created Offline profile '{name}'. {OFFLINE_COMPATIBILITY_WARNING}"
                        );
                    }
                    Err(err) => {
                        self.last_error = Some(err.to_string());
                        self.status_message = err.to_string();
                    }
                }
                true
            }
            AppAction::StartMicrosoftSignIn => {
                self.interaction_count += 1;
                let cid = self.effective_azure_client_id();
                self.last_error = None;
                self.status_message = String::from("Requesting Microsoft device code...");
                command = Some(BackgroundCommand::StartMicrosoftAuth { client_id: cid });
                true
            }
            AppAction::SaveCurseForgeApiKey => {
                self.interaction_count += 1;
                let key = self.mod_input.trim().to_string();
                if key.is_empty() {
                    self.last_error = Some(String::from("Enter a CurseForge API key first."));
                } else if let Err(err) = self.secrets.set_secret(CURSEFORGE_SECRET_TARGET, &key) {
                    self.last_error = Some(err.to_string());
                } else {
                    self.mod_input.clear();
                    self.last_error = None;
                    self.status_message = String::from(
                        "Stored CurseForge API key securely in Windows Credential Manager.",
                    );
                }
                true
            }
            AppAction::SelectAccount(id) => {
                self.interaction_count += 1;
                match self.accounts.select_account(&id) {
                    Ok(()) => {
                        self.last_error = None;
                        self.persist_accounts();
                        if let Some(acc) = self.active_account() {
                            self.status_message = format!(
                                "Selected {} account '{}'.",
                                acc.badge(),
                                acc.display_name()
                            );
                        }
                    }
                    Err(err) => self.last_error = Some(err.to_string()),
                }
                true
            }
            AppAction::DeleteAccount(id) => {
                self.interaction_count += 1;
                let secrets = self.secrets.clone();
                match self.accounts.delete_account(&id, secrets.as_ref()) {
                    Ok(()) => {
                        self.last_error = None;
                        self.persist_accounts();
                        self.status_message = String::from("Removed account.");
                    }
                    Err(err) => self.last_error = Some(err.to_string()),
                }
                true
            }
            AppAction::CreateInstance => {
                self.interaction_count += 1;
                let ver = self
                    .selected_version_id
                    .clone()
                    .or_else(|| self.manifest.as_ref().map(|m| m.latest.release.clone()))
                    .unwrap_or_else(|| String::from("1.21.4"));
                let name = if self.instance_input.trim().is_empty() {
                    let base = format!("Minecraft {ver}");
                    let mut candidate = base.clone();
                    let mut n = 2_u32;
                    while self
                        .instances
                        .instances
                        .iter()
                        .any(|i| i.name.eq_ignore_ascii_case(&candidate))
                    {
                        candidate = format!("{base} {n}");
                        n += 1;
                    }
                    candidate
                } else {
                    self.instance_input.trim().to_string()
                };
                match self
                    .instances
                    .create_managed_instance(&self.paths, &name, &ver)
                {
                    Ok(inst) => {
                        let created_name = inst.name.clone();
                        self.instance_input.clear();
                        self.last_error = None;
                        self.persist_instances();
                        self.refresh_installed_mods();
                        self.status_message =
                            format!("Created managed instance '{created_name}' ({ver}).");
                    }
                    Err(err) => {
                        self.last_error = Some(err.to_string());
                        self.status_message = err.to_string();
                    }
                }
                true
            }
            AppAction::BrowseImportFolder => {
                self.interaction_count += 1;
                self.last_error = None;
                self.status_message = String::from("Select an existing Minecraft folder...");
                command = Some(BackgroundCommand::BrowseImportFolder);
                true
            }
            AppAction::PreviewImport => {
                self.interaction_count += 1;
                let trimmed = self.instance_input.trim();
                if trimmed.is_empty() {
                    self.last_error = None;
                    self.status_message = String::from("Select an existing Minecraft folder...");
                    command = Some(BackgroundCommand::BrowseImportFolder);
                } else {
                    let path = PathBuf::from(trimmed);
                    match inspect_import_source(&path) {
                        Ok(preview) => {
                            self.last_error = None;
                            self.status_message = format!(
                                "Preview ready: {} world(s), {} mod(s). Choose Copy Managed or Reference In-Place.",
                                preview.world_count, preview.mod_count
                            );
                            self.import_preview = Some(preview);
                            self.import_strategy = None;
                        }
                        Err(err) => {
                            self.import_preview = None;
                            self.import_strategy = None;
                            self.last_error = Some(err.to_string());
                            self.status_message = err.to_string();
                        }
                    }
                }
                true
            }
            AppAction::SelectImportStrategy(strategy) => {
                self.interaction_count += 1;
                self.import_strategy = Some(strategy);
                true
            }
            AppAction::CancelImportPreview => {
                self.interaction_count += 1;
                self.import_preview = None;
                self.import_strategy = None;
                self.status_message = String::from("Import cancelled.");
                true
            }
            AppAction::ConfirmImport(strategy) => {
                self.interaction_count += 1;
                if let Some(preview) = self.import_preview.clone() {
                    let ver = preview
                        .detected_version_hint
                        .clone()
                        .or_else(|| self.selected_version_id.clone())
                        .unwrap_or_else(|| String::from("1.21.4"));
                    let name = preview.suggested_name.clone();
                    match import_instance(
                        &mut self.instances,
                        &self.paths,
                        &preview,
                        &name,
                        &ver,
                        strategy,
                    ) {
                        Ok(inst) => {
                            let badge = inst.storage_mode.badge();
                            let n = inst.name.clone();
                            self.import_preview = None;
                            self.import_strategy = None;
                            self.instance_input.clear();
                            self.last_error = None;
                            self.persist_instances();
                            self.refresh_installed_mods();
                            self.status_message = format!("Imported '{n}' as {badge}.");
                        }
                        Err(err) => {
                            self.last_error = Some(err.to_string());
                            self.status_message = err.to_string();
                        }
                    }
                }
                true
            }
            AppAction::SelectInstance(id) => {
                self.interaction_count += 1;
                match self.instances.select_instance(&id) {
                    Ok(()) => {
                        self.last_error = None;
                        self.offline_report = None;
                        self.persist_instances();
                        self.refresh_installed_mods();
                        if let Some(inst) = self.active_instance().cloned() {
                            self.selected_version_id = Some(inst.minecraft_version);
                            self.status_message = format!(
                                "Selected instance '{}' [{}].",
                                inst.name,
                                inst.storage_mode.badge()
                            );
                        }
                    }
                    Err(err) => self.last_error = Some(err.to_string()),
                }
                true
            }
            AppAction::ToggleInstanceShared(id) => {
                self.interaction_count += 1;
                if self.running_instances.contains_key(&id) {
                    self.last_error = Some(String::from(
                        "Stop the running instance before changing Shared mode.",
                    ));
                    self.status_message = self.last_error.clone().unwrap_or_default();
                    return ActionOutcome {
                        changed: true,
                        should_exit: false,
                        command: None,
                    };
                }
                let mut outcome: Option<(String, bool)> = None;
                let mut err_msg: Option<String> = None;

                if let Some(inst) = self.instances.instances.iter_mut().find(|i| i.id == id) {
                    let prev = inst.shared_data;
                    let next = !inst.uses_shared_data();
                    inst.shared_data = Some(next);
                    let res = if next {
                        sync_instance_shared_links(&self.paths, inst)
                    } else {
                        isolate_instance_shared_links(inst)
                    };
                    match res {
                        Ok(()) => {
                            outcome = Some((inst.name.clone(), next));
                        }
                        Err(err) => {
                            inst.shared_data = prev;
                            err_msg = Some(err.to_string());
                        }
                    }
                }

                if let Some((name, next)) = outcome {
                    self.last_error = None;
                    self.persist_instances();
                    self.status_message = if next {
                        format!("Shared worlds & servers enabled for '{name}'.")
                    } else {
                        format!("Isolated worlds & servers enabled for '{name}'.")
                    };
                } else if let Some(err) = err_msg {
                    self.last_error = Some(err.clone());
                    self.status_message = format!("Failed to update shared mode: {err}");
                }
                true
            }
            AppAction::OpenInstanceEditor(id) => {
                self.interaction_count += 1;
                if let Some(inst) = self.instances.instances.iter().find(|i| i.id == id) {
                    let name_len = inst.name.chars().count();
                    self.instance_editor = Some(InstanceEditorState {
                        instance_id: inst.id.clone(),
                        minecraft_version: inst.minecraft_version.clone(),
                        loader_label: inst.loader.label().to_string(),
                        name_input: inst.name.clone(),
                        memory_mb: inst.memory_mb,
                        jvm_args_input: inst.jvm_args.clone().unwrap_or_default(),
                        java_executable: inst.java_executable.clone(),
                    });
                    self.active_text_field = TextFieldId::InstanceEditorName;
                    self.text_cursor = name_len;
                    self.text_select_all = false;
                    self.last_error = None;
                }
                true
            }
            AppAction::CloseInstanceEditor => {
                self.instance_editor = None;
                self.active_text_field = TextFieldId::ScreenPrimary;
                self.text_cursor = self.active_input().chars().count();
                self.text_select_all = false;
                self.interaction_count += 1;
                true
            }
            AppAction::AdjustInstanceEditorMemory(opt_delta) => {
                self.interaction_count += 1;
                if let Some(ed) = &mut self.instance_editor {
                    ed.memory_mb = match opt_delta {
                        None => None,
                        Some(delta) => {
                            let base = ed.memory_mb.unwrap_or(self.settings.default_memory_mb);
                            let next = (base as i32 + delta).clamp(512, 32_768) as u32;
                            Some(next)
                        }
                    };
                }
                true
            }
            AppAction::CycleInstanceEditorJava => {
                self.interaction_count += 1;
                if let Some(ed) = &mut self.instance_editor {
                    if self.java_runtimes.is_empty() {
                        ed.java_executable = None;
                    } else if let Some(current) = &ed.java_executable {
                        let idx = self
                            .java_runtimes
                            .iter()
                            .position(|r| &r.executable == current);
                        ed.java_executable = match idx {
                            Some(i) if i + 1 < self.java_runtimes.len() => {
                                Some(self.java_runtimes[i + 1].executable.clone())
                            }
                            _ => None,
                        };
                    } else {
                        ed.java_executable = Some(self.java_runtimes[0].executable.clone());
                    }
                }
                true
            }
            AppAction::SaveInstanceEditor => {
                self.interaction_count += 1;
                let Some(ed) = self.instance_editor.clone() else {
                    return ActionOutcome {
                        changed: false,
                        should_exit: false,
                        command: None,
                    };
                };
                let trimmed_name = ed.name_input.trim().to_string();
                if trimmed_name.is_empty() {
                    self.last_error = Some(String::from("Instance name cannot be empty."));
                    self.status_message = self.last_error.clone().unwrap_or_default();
                    return ActionOutcome {
                        changed: true,
                        should_exit: false,
                        command: None,
                    };
                }
                let duplicate =
                    self.instances.instances.iter().any(|i| {
                        i.id != ed.instance_id && i.name.eq_ignore_ascii_case(&trimmed_name)
                    });
                if duplicate {
                    self.last_error = Some(format!(
                        "An instance named '{trimmed_name}' already exists."
                    ));
                    self.status_message = self.last_error.clone().unwrap_or_default();
                    return ActionOutcome {
                        changed: true,
                        should_exit: false,
                        command: None,
                    };
                }
                let trimmed_jvm = ed.jvm_args_input.trim().to_string();
                if let Some(inst) = self
                    .instances
                    .instances
                    .iter_mut()
                    .find(|i| i.id == ed.instance_id)
                {
                    inst.name = trimmed_name.clone();
                    inst.memory_mb = ed.memory_mb;
                    inst.jvm_args = (!trimmed_jvm.is_empty()).then_some(trimmed_jvm);
                    inst.java_executable = ed.java_executable;
                }
                self.instance_editor = None;
                self.active_text_field = TextFieldId::ScreenPrimary;
                self.text_cursor = self.active_input().chars().count();
                self.text_select_all = false;
                self.offline_report = None;
                self.last_error = None;
                self.persist_instances();
                self.status_message = format!("Saved settings for '{trimmed_name}'.");
                true
            }
            AppAction::DuplicateInstance(id) => {
                self.interaction_count += 1;
                match self.instances.duplicate_instance(&self.paths, &id) {
                    Ok(inst) => {
                        let name = inst.name.clone();
                        self.last_error = None;
                        self.persist_instances();
                        self.status_message = format!("Duplicated instance into '{name}'.");
                    }
                    Err(err) => self.last_error = Some(err.to_string()),
                }
                true
            }
            AppAction::DeleteInstance(id) => {
                self.interaction_count += 1;
                if self.running_instances.contains_key(&id) {
                    self.last_error = Some(String::from(
                        "Stop the running instance before deleting it.",
                    ));
                    self.status_message = self.last_error.clone().unwrap_or_default();
                    return ActionOutcome {
                        changed: true,
                        should_exit: false,
                        command: None,
                    };
                }
                match self.instances.delete_instance(&self.paths, &id) {
                    Ok(()) => {
                        self.last_error = None;
                        self.offline_report = None;
                        self.persist_instances();
                        self.refresh_installed_mods();
                        self.status_message = String::from("Removed instance.");
                    }
                    Err(err) => self.last_error = Some(err.to_string()),
                }
                true
            }
            AppAction::StopInstance(id) => {
                self.interaction_count += 1;
                match self.instance_pid(&id) {
                    Some(pid) => {
                        if crate::app::platform::terminate_process(pid) {
                            self.last_error = None;
                            self.status_message =
                                format!("Stopping running instance (PID {pid})...");
                        } else {
                            self.last_error =
                                Some(format!("Unable to terminate process PID {pid}."));
                            self.status_message = self.last_error.clone().unwrap_or_default();
                        }
                    }
                    None => {
                        self.status_message = String::from(
                            "Process is still starting; wait a moment before stopping.",
                        );
                    }
                }
                true
            }
            AppAction::OpenInstanceDirectory(id) => {
                self.interaction_count += 1;
                if let Some(inst) = self.instances.instances.iter().find(|i| i.id == id) {
                    match open_directory_in_shell(&inst.game_dir) {
                        Ok(()) => {
                            self.status_message =
                                format!("Opened folder: {}", inst.game_dir.display());
                        }
                        Err(err) => {
                            self.last_error = Some(format!("Unable to open folder: {err}"));
                        }
                    }
                }
                true
            }
            AppAction::CheckOfflineReadiness => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance() {
                    let report = check_offline_readiness(&self.paths, inst, &self.java_runtimes);
                    self.status_message = if report.ready {
                        format!(
                            "Offline check passed for '{}': all cached files present.",
                            inst.name
                        )
                    } else {
                        format!(
                            "Offline check found {} missing item(s) for '{}'.",
                            report.missing_items.len(),
                            inst.name
                        )
                    };
                    self.offline_report = Some(report);
                } else {
                    self.last_error = Some(String::from("Select an instance first."));
                }
                true
            }
            AppAction::OptimizeInstanceWorlds => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    self.last_error = None;
                    self.status_message = format!(
                        "Optimizing .mca region chunks for '{}' in parallel...",
                        inst.name
                    );
                    command = Some(BackgroundCommand::OptimizeWorlds {
                        game_dir: inst.game_dir,
                        accel_dir: self.settings.rust_accel_dir.clone(),
                    });
                } else {
                    self.last_error = Some(String::from("Select an instance first."));
                }
                true
            }
            AppAction::CycleLoaderBuild(kind) => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    if let Some((mc, cached_kind, versions, idx)) =
                        &mut self.available_loader_versions
                        && mc == &inst.minecraft_version
                        && *cached_kind == kind
                        && !versions.is_empty()
                    {
                        *idx = (*idx + 1) % versions.len();
                        self.status_message =
                            format!("Selected {} build: {}.", kind.label(), versions[*idx]);
                    } else {
                        self.last_error = None;
                        self.status_message = format!(
                            "Fetching {} builds for Minecraft {}...",
                            kind.label(),
                            inst.minecraft_version
                        );
                        command = Some(BackgroundCommand::FetchLoaderVersions {
                            mc_version: inst.minecraft_version,
                            kind,
                        });
                    }
                } else {
                    self.last_error = Some(String::from("Select an instance first."));
                }
                true
            }
            AppAction::InstallLoader(kind) => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    let preferred_version = self
                        .available_loader_versions
                        .as_ref()
                        .filter(|(mc, k, _, _)| mc == &inst.minecraft_version && *k == kind)
                        .and_then(|(_, _, vers, idx)| vers.get(*idx).cloned());
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.install_cancel = Some(cancel.clone());
                    self.last_error = None;
                    self.status_message = match &preferred_version {
                        Some(v) => format!(
                            "Installing {} {v} for {} ({})...",
                            kind.label(),
                            inst.name,
                            inst.minecraft_version
                        ),
                        None => format!(
                            "Installing {} loader for {} ({})...",
                            kind.label(),
                            inst.name,
                            inst.minecraft_version
                        ),
                    };
                    command = Some(BackgroundCommand::InstallLoader {
                        instance_id: inst.id,
                        mc_version: inst.minecraft_version,
                        kind,
                        preferred_version,
                        cancel,
                    });
                } else {
                    self.last_error = Some(String::from("Select or create an instance first."));
                }
                true
            }
            AppAction::InstallLocalMod => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    let src = PathBuf::from(self.mod_input.trim());
                    match install_local_mod_jar(&src, &inst.game_dir) {
                        Ok(dest) => {
                            self.mod_input.clear();
                            self.last_error = None;
                            self.refresh_installed_mods();
                            self.status_message =
                                format!("Installed local mod: {}", dest.display());
                        }
                        Err(err) => {
                            self.last_error = Some(err.to_string());
                            self.status_message = err.to_string();
                        }
                    }
                } else {
                    self.last_error = Some(String::from("Select an instance first."));
                }
                true
            }
            AppAction::InstallDroppedMod(src) => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    match install_local_mod_jar(&src, &inst.game_dir) {
                        Ok(dest) => {
                            self.last_error = None;
                            self.refresh_installed_mods();
                            self.status_message =
                                format!("Installed dropped mod: {}", dest.display());
                        }
                        Err(err) => {
                            self.last_error = Some(err.to_string());
                            self.status_message = err.to_string();
                        }
                    }
                } else {
                    self.last_error =
                        Some(String::from("Select an instance before dropping mods."));
                }
                true
            }
            AppAction::ToggleMod(file_name) => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    match toggle_mod_enabled(&inst.game_dir, &file_name) {
                        Ok(enabled) => {
                            self.last_error = None;
                            self.refresh_installed_mods();
                            self.status_message = format!(
                                "{} {}.",
                                if enabled { "Enabled" } else { "Disabled" },
                                file_name
                            );
                        }
                        Err(err) => self.last_error = Some(err.to_string()),
                    }
                }
                true
            }
            AppAction::RemoveMod(file_name) => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    match remove_mod_file(&inst.game_dir, &file_name) {
                        Ok(()) => {
                            self.last_error = None;
                            self.refresh_installed_mods();
                            self.status_message = format!("Removed mod {file_name}.");
                        }
                        Err(err) => self.last_error = Some(err.to_string()),
                    }
                }
                true
            }
            AppAction::SearchMods(source) => {
                self.interaction_count += 1;
                if let Some(inst) = self.active_instance().cloned() {
                    self.last_error = None;
                    self.status_message = format!(
                        "Searching {} for '{}' ({} / {})...",
                        source.label(),
                        self.mod_input.trim(),
                        inst.minecraft_version,
                        inst.loader.label()
                    );
                    command = Some(BackgroundCommand::SearchMods {
                        source,
                        query: self.mod_input.clone(),
                        mc_version: inst.minecraft_version,
                        loader: inst.loader,
                    });
                } else {
                    self.last_error = Some(String::from("Select an instance first."));
                }
                true
            }
            AppAction::DownloadRemoteMod(idx) => {
                self.interaction_count += 1;
                if let (Some(inst), Some(item)) = (
                    self.active_instance().cloned(),
                    self.mod_search_results.get(idx).cloned(),
                ) {
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.last_error = None;
                    self.status_message = format!("Downloading '{}'...", item.title);
                    command = Some(BackgroundCommand::DownloadMod {
                        item,
                        mc_version: inst.minecraft_version,
                        loader: inst.loader,
                        game_dir: inst.game_dir,
                        cancel,
                    });
                }
                true
            }
            AppAction::RefreshManifest => {
                self.interaction_count += 1;
                self.last_error = None;
                self.status_message =
                    String::from("Fetching official Minecraft version manifest...");
                command = Some(BackgroundCommand::FetchManifest);
                true
            }
            AppAction::InstallVersion(version_id) => {
                self.interaction_count += 1;
                if self.install_cancel.is_some() {
                    self.status_message =
                        String::from("Another version install is already in progress.");
                    true
                } else if let Some(summary) = self
                    .manifest
                    .as_ref()
                    .and_then(|m| m.versions.iter().find(|v| v.id == version_id))
                    .cloned()
                {
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.install_cancel = Some(cancel.clone());
                    self.install_progress = Some(DownloadProgress {
                        completed: 0,
                        total: 1,
                        label: format!("Starting install for {version_id}..."),
                    });
                    self.last_error = None;
                    command = Some(BackgroundCommand::InstallVersion { summary, cancel });
                    true
                } else {
                    self.last_error = Some(format!("Version {version_id} not in manifest."));
                    true
                }
            }
            AppAction::SelectVersion(version_id) => {
                self.interaction_count += 1;
                self.selected_version_id = Some(version_id.clone());
                self.last_error = None;
                self.status_message = format!("Selected installed version {version_id}.");
                true
            }
            AppAction::CancelInstall => {
                if let Some(cancel) = &self.install_cancel {
                    cancel.store(true, Ordering::Relaxed);
                    self.status_message = String::from("Cancelling version installation...");
                    true
                } else {
                    false
                }
            }
            AppAction::ScanJavaRuntimes => {
                self.interaction_count += 1;
                self.status_message = String::from("Scanning system and managed Java runtimes...");
                command = Some(BackgroundCommand::ScanJava);
                true
            }
            AppAction::InstallJavaRuntime(major) => {
                self.interaction_count += 1;
                self.last_error = None;
                self.status_message =
                    format!("Downloading & installing Adoptium Java {major} JRE...");
                command = Some(BackgroundCommand::InstallJava(major));
                true
            }
            AppAction::OpenSetupWizard => {
                self.interaction_count += 1;
                self.last_error = None;
                self.setup_wizard = Some(SetupWizardState::from_environment(
                    &self.java_runtimes,
                    self.manifest.is_some(),
                    self.latest_adoptium_major,
                ));
                command = Some(BackgroundCommand::ResolveLatestJava);
                true
            }
            AppAction::SetupWizardToggleManifest => {
                if let Some(wizard) = &mut self.setup_wizard
                    && !wizard.running
                {
                    wizard.include_manifest = !wizard.include_manifest;
                    wizard.manifest_status = if wizard.include_manifest {
                        SetupItemStatus::Selected
                    } else if self.manifest.is_some() {
                        SetupItemStatus::DetectedOnPc
                    } else {
                        SetupItemStatus::Skipped
                    };
                    self.interaction_count += 1;
                    return ActionOutcome {
                        changed: true,
                        should_exit: false,
                        command: None,
                    };
                }
                false
            }
            AppAction::SetupWizardToggleJava(idx) => {
                if let Some(wizard) = &mut self.setup_wizard
                    && !wizard.running
                    && let Some(item) = wizard.java_targets.get_mut(idx)
                {
                    item.status = match item.status {
                        SetupItemStatus::Selected => {
                            if is_java_major_installed(&self.java_runtimes, item.major_version) {
                                SetupItemStatus::DetectedOnPc
                            } else {
                                SetupItemStatus::Skipped
                            }
                        }
                        SetupItemStatus::DetectedOnPc
                        | SetupItemStatus::Skipped
                        | SetupItemStatus::Failed(_) => SetupItemStatus::Selected,
                        SetupItemStatus::Installing | SetupItemStatus::Installed => {
                            item.status.clone()
                        }
                    };
                    self.interaction_count += 1;
                    return ActionOutcome {
                        changed: true,
                        should_exit: false,
                        command: None,
                    };
                }
                false
            }
            AppAction::StartSetupWizard => {
                self.interaction_count += 1;
                let Some(wizard) = &mut self.setup_wizard else {
                    return ActionOutcome {
                        changed: false,
                        should_exit: false,
                        command: None,
                    };
                };
                if wizard.running {
                    return ActionOutcome {
                        changed: false,
                        should_exit: false,
                        command: None,
                    };
                }
                let install_manifest =
                    wizard.include_manifest && wizard.manifest_status == SetupItemStatus::Selected;
                let java_majors: Vec<u32> = wizard
                    .java_targets
                    .iter()
                    .filter(|item| item.status == SetupItemStatus::Selected)
                    .map(|item| item.major_version)
                    .collect();
                let total = usize::from(install_manifest) + java_majors.len();
                if total == 0 {
                    self.settings.setup_completed = true;
                    self.persist_settings();
                    self.setup_wizard = None;
                    self.status_message = String::from(
                        "Setup complete: required files and Java runtimes are already present.",
                    );
                } else {
                    let cancel = Arc::new(AtomicBool::new(false));
                    wizard.running = true;
                    wizard.completed_steps = 0;
                    wizard.total_steps = total;
                    wizard.current_step = String::from("Starting launcher & Java setup...");
                    wizard.cancel = Some(cancel.clone());
                    self.last_error = None;
                    self.status_message = wizard.current_step.clone();
                    command = Some(BackgroundCommand::RunSetupInstall {
                        install_manifest,
                        java_majors,
                        cancel,
                    });
                }
                true
            }
            AppAction::SkipSetupWizard => {
                self.interaction_count += 1;
                if let Some(wizard) = &mut self.setup_wizard
                    && wizard.running
                {
                    if let Some(cancel) = &wizard.cancel {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    wizard.current_step = String::from("Cancelling setup...");
                    self.status_message = wizard.current_step.clone();
                } else {
                    self.settings.setup_completed = true;
                    self.persist_settings();
                    self.setup_wizard = None;
                    self.status_message =
                        String::from("Setup skipped. You can run it anytime from Settings.");
                }
                true
            }
            AppAction::CheckForUpdates => {
                self.interaction_count += 1;
                if let Some((url, key)) = self.effective_update_config() {
                    self.last_error = None;
                    self.status_message = String::from("Checking for verified launcher updates...");
                    command = Some(BackgroundCommand::CheckUpdates {
                        manifest_url: url,
                        public_key_hex: key,
                        cancel: Arc::new(AtomicBool::new(false)),
                    });
                } else {
                    self.status_message = String::from(
                        "Update signing public key not configured in this build or settings.json.",
                    );
                }
                true
            }
            AppAction::ConfirmAndRestartUpdate => {
                self.interaction_count += 1;
                if let Some(staged) = self.staged_update.clone() {
                    match apply_staged_update_with_confirmation(&self.paths, &staged, true) {
                        Ok(()) => {
                            should_exit = true;
                            self.status_message = format!(
                                "Restarting to apply verified update v{}...",
                                staged.version
                            );
                        }
                        Err(err) => {
                            self.last_error = Some(err.to_string());
                            self.status_message = err.to_string();
                        }
                    }
                }
                true
            }
            AppAction::DismissStagedUpdate => {
                self.interaction_count += 1;
                self.staged_update = None;
                self.status_message =
                    String::from("Update deferred. You can restart later to apply.");
                true
            }
            AppAction::AdjustMemoryMb(delta) => {
                self.interaction_count += 1;
                let next = (self.settings.default_memory_mb as i32 + delta).clamp(1024, 16_384);
                self.settings.default_memory_mb = next as u32;
                self.persist_settings();
                self.status_message = format!("Default JVM memory set to {next} MB.");
                true
            }
            AppAction::ToggleRustChunkAccel => {
                self.interaction_count += 1;
                self.settings.enable_rust_chunk_accel = !self.settings.enable_rust_chunk_accel;
                self.persist_settings();
                self.status_message = format!(
                    "Rust Chunk Accelerator (-javaagent) {}.",
                    if self.settings.enable_rust_chunk_accel {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                true
            }
            AppAction::ToggleGenerationalZgc => {
                self.interaction_count += 1;
                self.settings.enable_generational_zgc = !self.settings.enable_generational_zgc;
                self.persist_settings();
                self.status_message = format!(
                    "Generational ZGC (Java 21+ smooth chunks) {}.",
                    if self.settings.enable_generational_zgc {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                true
            }
            AppAction::ToggleMultiInstanceOptimize => {
                self.interaction_count += 1;
                self.settings.multi_instance_optimize = !self.settings.multi_instance_optimize;
                self.persist_settings();
                self.status_message = format!(
                    "Multi-instance JVM optimization {}.",
                    if self.settings.multi_instance_optimize {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                true
            }
            AppAction::ToggleBackgroundThrottle => {
                self.interaction_count += 1;
                self.settings.throttle_background_instances =
                    !self.settings.throttle_background_instances;
                self.persist_settings();
                self.status_message = format!(
                    "Windows background throttling {}.",
                    if self.settings.throttle_background_instances {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                true
            }
            AppAction::ToggleMinimizeOnLaunch => {
                self.interaction_count += 1;
                self.settings.minimize_on_launch = !self.settings.minimize_on_launch;
                self.persist_settings();
                self.status_message = format!(
                    "Auto-minimize launcher on launch {}.",
                    if self.settings.minimize_on_launch {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                true
            }
            AppAction::OpenDataDirectory => {
                self.interaction_count += 1;
                match open_directory_in_shell(&self.paths.data_dir) {
                    Ok(()) => {
                        self.status_message =
                            format!("Opened data folder: {}", self.paths.data_dir.display());
                    }
                    Err(err) => {
                        self.last_error = Some(format!("Unable to open folder: {err}"));
                    }
                }
                true
            }
            AppAction::SubmitActiveInput => {
                if self.instance_editor.is_some() {
                    return self.dispatch(AppAction::SaveInstanceEditor);
                }
                let target = match self.active_screen {
                    PrimaryScreen::Accounts => AppAction::CreateOfflineProfile,
                    PrimaryScreen::Instances => AppAction::CreateInstance,
                    PrimaryScreen::Mods => AppAction::SearchMods(ModSource::Modrinth),
                    _ => {
                        return ActionOutcome {
                            changed: false,
                            should_exit: false,
                            command: None,
                        };
                    }
                };
                return self.dispatch(target);
            }
            AppAction::SetVersionFilter(filter) => {
                if self.version_filter == filter {
                    false
                } else {
                    self.version_filter = filter;
                    self.interaction_count += 1;
                    true
                }
            }
            AppAction::SetActivityFilter(filter) => {
                if self.activity_filter == filter {
                    false
                } else {
                    self.activity_filter = filter;
                    self.interaction_count += 1;
                    true
                }
            }
            AppAction::WindowMinimize
            | AppAction::WindowMaximizeToggle
            | AppAction::WindowClose => false,
        };

        ActionOutcome {
            changed,
            should_exit,
            command,
        }
    }

    fn active_input_limit(&self) -> usize {
        match self.active_text_field {
            TextFieldId::InstanceEditorName => 64,
            TextFieldId::InstanceEditorJvmArgs => 512,
            TextFieldId::ScreenPrimary => match self.active_screen {
                PrimaryScreen::Instances | PrimaryScreen::Mods => 260,
                PrimaryScreen::Settings => 128,
                _ => 16,
            },
        }
    }

    pub fn active_input(&self) -> &str {
        match self.active_text_field {
            TextFieldId::InstanceEditorName => self
                .instance_editor
                .as_ref()
                .map(|e| e.name_input.as_str())
                .unwrap_or(""),
            TextFieldId::InstanceEditorJvmArgs => self
                .instance_editor
                .as_ref()
                .map(|e| e.jvm_args_input.as_str())
                .unwrap_or(""),
            TextFieldId::ScreenPrimary => match self.active_screen {
                PrimaryScreen::Instances => &self.instance_input,
                PrimaryScreen::Mods => &self.mod_input,
                _ => &self.offline_name_input,
            },
        }
    }

    fn active_input_mut(&mut self) -> &mut String {
        match self.active_text_field {
            TextFieldId::InstanceEditorName if self.instance_editor.is_some() => {
                &mut self
                    .instance_editor
                    .as_mut()
                    .expect("checked is_some")
                    .name_input
            }
            TextFieldId::InstanceEditorJvmArgs if self.instance_editor.is_some() => {
                &mut self
                    .instance_editor
                    .as_mut()
                    .expect("checked is_some")
                    .jvm_args_input
            }
            _ => match self.active_screen {
                PrimaryScreen::Instances => &mut self.instance_input,
                PrimaryScreen::Mods => &mut self.mod_input,
                _ => &mut self.offline_name_input,
            },
        }
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(byte, _)| byte)
        .unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_paths(tag: &str) -> LauncherPaths {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("hearth_launcher_core_{tag}_{nanos}"));
        LauncherPaths::with_roots(root.join("config"), root.join("data"))
    }

    #[test]
    fn persists_settings_instances_and_offline_profiles_across_reloads() {
        let paths = test_paths("persist");
        let secrets = Arc::new(MemorySecretStore::default());

        {
            let mut state = AppState::load_with_paths(paths.clone(), secrets.clone());
            state.apply(AppAction::AdjustMemoryMb(1024));
            state.apply(AppAction::AppendInputText(String::from("CraftUser")));
            state.apply(AppAction::CreateOfflineProfile);

            state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
            state.apply(AppAction::AppendInputText(String::from("Survival Pack")));
            state.apply(AppAction::CreateInstance);
            assert!(state.active_instance().is_some());
        }

        let reloaded = AppState::load_with_paths(paths.clone(), secrets);
        assert_eq!(reloaded.settings.default_memory_mb, 3072);
        assert_eq!(
            reloaded.active_account().unwrap().display_name(),
            "CraftUser"
        );
        assert_eq!(reloaded.active_instance().unwrap().name, "Survival Pack");

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn empty_new_instance_auto_names_and_empty_preview_triggers_browse() {
        let paths = test_paths("empty_actions");
        let secrets = Arc::new(MemorySecretStore::default());
        let mut state = AppState::load_with_paths(paths.clone(), secrets);

        state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
        assert!(state.apply(AppAction::CreateInstance));
        assert_eq!(state.active_instance().unwrap().name, "Minecraft 1.21.4");

        assert!(state.apply(AppAction::CreateInstance));
        assert_eq!(state.active_instance().unwrap().name, "Minecraft 1.21.4 2");

        let outcome = state.dispatch(AppAction::PreviewImport);
        assert!(outcome.changed);
        assert!(matches!(
            outcome.command,
            Some(BackgroundCommand::BrowseImportFolder)
        ));

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn microsoft_sign_in_uses_built_in_client_id_without_settings_setup() {
        let mut state = AppState::default();
        let outcome = state.dispatch(AppAction::StartMicrosoftSignIn);
        assert!(outcome.changed);
        match outcome.command {
            Some(BackgroundCommand::StartMicrosoftAuth { client_id }) => {
                assert_eq!(client_id, crate::auth::DEFAULT_AZURE_CLIENT_ID);
                assert!(!client_id.is_empty());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn toggle_instance_shared_persists_and_isolates() {
        let paths = test_paths("toggle_shared");
        let secrets = Arc::new(MemorySecretStore::default());

        let inst_id = {
            let mut state = AppState::load_with_paths(paths.clone(), secrets.clone());
            state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
            state.apply(AppAction::AppendInputText(String::from("SharedPack")));
            state.apply(AppAction::CreateInstance);
            let inst = state.active_instance().unwrap().clone();
            assert!(inst.uses_shared_data());
            assert!(crate::instances::is_junction_or_symlink(
                &inst.game_dir.join("saves")
            ));

            state.apply(AppAction::ToggleInstanceShared(inst.id.clone()));
            let toggled = state.active_instance().unwrap();
            assert!(!toggled.uses_shared_data());
            assert!(!crate::instances::is_junction_or_symlink(
                &toggled.game_dir.join("saves")
            ));
            inst.id
        };

        let mut reloaded = AppState::load_with_paths(paths.clone(), secrets);
        let inst = reloaded
            .instances
            .instances
            .iter()
            .find(|i| i.id == inst_id)
            .unwrap()
            .clone();
        assert!(!inst.uses_shared_data());

        reloaded.apply(AppAction::ToggleInstanceShared(inst_id));
        let re_enabled = reloaded.active_instance().unwrap();
        assert!(re_enabled.uses_shared_data());
        assert!(crate::instances::is_junction_or_symlink(
            &re_enabled.game_dir.join("saves")
        ));

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn tracks_multiple_running_instances_and_prevents_double_launch_or_delete() {
        let paths = test_paths("multi_run");
        let secrets = Arc::new(MemorySecretStore::default());
        let mut state = AppState::load_with_paths(paths.clone(), secrets);

        // Seed minimal cached version + Java runtime + offline profile so readiness passes.
        let java_exe = paths.runtimes_dir().join("java21").join("javaw.exe");
        std::fs::create_dir_all(java_exe.parent().unwrap()).unwrap();
        std::fs::write(&java_exe, b"java").unwrap();
        state.java_runtimes.push(JavaRuntime {
            executable: java_exe,
            version_string: "21.0.5".into(),
            major_version: 21,
            is_64_bit: true,
            source_label: "Test".into(),
        });

        let ver_dir = paths.versions_dir().join("1.21.4");
        std::fs::create_dir_all(&ver_dir).unwrap();
        std::fs::write(ver_dir.join("1.21.4.jar"), b"jar").unwrap();
        std::fs::write(
            ver_dir.join("1.21.4.json"),
            r#"{"id":"1.21.4","type":"release","mainClass":"net.minecraft.client.main.Main","libraries":[],"javaVersion":{"component":"java-runtime-delta","majorVersion":21}}"#,
        )
        .unwrap();

        state.apply(AppAction::AppendInputText(String::from("MultiPlayer")));
        state.apply(AppAction::CreateOfflineProfile);

        state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
        state.apply(AppAction::AppendInputText(String::from("ClientOne")));
        state.apply(AppAction::CreateInstance);
        let id1 = state.active_instance().unwrap().id.clone();

        state.apply(AppAction::AppendInputText(String::from("ClientTwo")));
        state.apply(AppAction::CreateInstance);
        let id2 = state.active_instance().unwrap().id.clone();

        // Launch ClientTwo
        let out2 = state.dispatch(AppAction::PrimaryAction);
        assert!(matches!(
            out2.command,
            Some(BackgroundCommand::LaunchGame {
                running_count_including_self: 1,
                ..
            })
        ));
        assert!(state.is_instance_running(&id2));
        assert!(state.is_active_instance_running());

        // Same instance cannot be launched twice simultaneously.
        let dup_out = state.dispatch(AppAction::PrimaryAction);
        assert!(dup_out.command.is_none());

        // Deleting or toggling Shared mode on a running instance is rejected.
        state.apply(AppAction::DeleteInstance(id2.clone()));
        assert!(state.instances.instances.iter().any(|i| i.id == id2));
        let prev_shared = state
            .instances
            .instances
            .iter()
            .find(|i| i.id == id2)
            .unwrap()
            .uses_shared_data();
        state.apply(AppAction::ToggleInstanceShared(id2.clone()));
        assert_eq!(
            state
                .instances
                .instances
                .iter()
                .find(|i| i.id == id2)
                .unwrap()
                .uses_shared_data(),
            prev_shared
        );

        // Selecting ClientOne allows launching alongside ClientTwo.
        state.apply(AppAction::SelectInstance(id1.clone()));
        assert!(!state.is_active_instance_running());
        let out1 = state.dispatch(AppAction::PrimaryAction);
        assert!(matches!(
            out1.command,
            Some(BackgroundCommand::LaunchGame {
                running_count_including_self: 2,
                ..
            })
        ));
        assert_eq!(state.running_instance_count(), 2);

        // Exiting ClientTwo leaves ClientOne running.
        state.handle_background_event(BackgroundEvent::GameExited {
            instance_id: id2.clone(),
            result: Ok(0),
        });
        assert!(!state.is_instance_running(&id2));
        assert!(state.is_instance_running(&id1));
        assert_eq!(state.running_instance_count(), 1);

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn text_cursor_editing_and_select_all_work() {
        let mut state = AppState::default();
        state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
        state.apply(AppAction::AppendInputText(String::from("abde")));
        assert_eq!(state.instance_input, "abde");
        assert_eq!(state.text_cursor, 4);

        // Move left twice and insert 'c' between 'b' and 'd'.
        state.apply(AppAction::MoveTextCursor {
            delta: -2,
            home: false,
            end: false,
        });
        state.apply(AppAction::AppendInputText(String::from("c")));
        assert_eq!(state.instance_input, "abcde");

        // Delete forward removes 'd'.
        state.apply(AppAction::DeleteForwardInput);
        assert_eq!(state.instance_input, "abce");

        // Ctrl+A followed by typing replaces entire text.
        state.apply(AppAction::SelectAllInput);
        assert!(state.text_select_all);
        state.apply(AppAction::AppendInputText(String::from("Fresh")));
        assert_eq!(state.instance_input, "Fresh");
        assert!(!state.text_select_all);
    }

    #[test]
    fn instance_editor_saves_name_ram_java_and_jvm_args() {
        let paths = test_paths("editor");
        let secrets = Arc::new(MemorySecretStore::default());
        let inst_id = {
            let mut state = AppState::load_with_paths(paths.clone(), secrets.clone());
            state.java_runtimes.push(JavaRuntime {
                executable: PathBuf::from("C:/Java21/bin/javaw.exe"),
                version_string: "21.0.5".into(),
                major_version: 21,
                is_64_bit: true,
                source_label: "Adoptium".into(),
            });
            state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
            state.apply(AppAction::AppendInputText(String::from("Original")));
            state.apply(AppAction::CreateInstance);
            let id = state.active_instance().unwrap().id.clone();

            state.apply(AppAction::OpenInstanceEditor(id.clone()));
            assert!(state.instance_editor.is_some());
            state.apply(AppAction::SelectAllInput);
            state.apply(AppAction::AppendInputText(String::from("RenamedPack")));
            state.apply(AppAction::AdjustInstanceEditorMemory(Some(1024)));
            state.apply(AppAction::CycleInstanceEditorJava);
            state.apply(AppAction::FocusTextField(
                TextFieldId::InstanceEditorJvmArgs,
            ));
            state.apply(AppAction::AppendInputText(String::from("-XX:+UseG1GC")));
            state.apply(AppAction::SaveInstanceEditor);

            assert!(state.instance_editor.is_none());
            assert_eq!(state.active_text_field, TextFieldId::ScreenPrimary);
            id
        };

        let reloaded = AppState::load_with_paths(paths.clone(), secrets);
        let inst = reloaded
            .instances
            .instances
            .iter()
            .find(|i| i.id == inst_id)
            .unwrap();
        assert_eq!(inst.name, "RenamedPack");
        assert_eq!(inst.memory_mb, Some(3072));
        assert_eq!(
            inst.java_executable,
            Some(PathBuf::from("C:/Java21/bin/javaw.exe"))
        );
        assert_eq!(inst.jvm_args.as_deref(), Some("-XX:+UseG1GC"));

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }

    #[test]
    fn dispatches_java_install_loader_cycle_and_pid_tracking() {
        let mut state = AppState::default();
        state.apply(AppAction::SelectScreen(PrimaryScreen::Instances));
        state.apply(AppAction::AppendInputText(String::from("Modded")));
        state.apply(AppAction::CreateInstance);
        let id = state.active_instance().unwrap().id.clone();

        state.running_instances.insert(id.clone(), None);
        state.handle_background_event(BackgroundEvent::GameStarted {
            instance_id: id.clone(),
            pid: 4242,
        });
        assert_eq!(state.instance_pid(&id), Some(4242));

        let java_out = state.dispatch(AppAction::InstallJavaRuntime(21));
        assert!(matches!(
            java_out.command,
            Some(BackgroundCommand::InstallJava(21))
        ));

        let loader_out = state.dispatch(AppAction::CycleLoaderBuild(LoaderKind::Fabric));
        assert!(matches!(
            loader_out.command,
            Some(BackgroundCommand::FetchLoaderVersions {
                kind: LoaderKind::Fabric,
                ..
            })
        ));
    }

    #[test]
    fn setup_wizard_skips_detected_java_and_runs_only_missing() {
        let paths = test_paths("setup_wizard");
        let secrets = Arc::new(MemorySecretStore::default());
        let mut state = AppState::load_with_paths(paths.clone(), secrets);

        let java17_exe = paths.runtimes_dir().join("java17").join("javaw.exe");
        std::fs::create_dir_all(java17_exe.parent().unwrap()).unwrap();
        std::fs::write(&java17_exe, b"java17").unwrap();
        let existing_rt = JavaRuntime {
            executable: java17_exe,
            version_string: "17.0.11".into(),
            major_version: 17,
            is_64_bit: true,
            source_label: "System".into(),
        };

        state.latest_adoptium_major = 25;
        state.force_setup_wizard = true;
        state.handle_background_event(BackgroundEvent::JavaDiscovered(vec![existing_rt]));

        let wizard = state
            .setup_wizard
            .as_ref()
            .expect("setup wizard should open");
        let j17 = wizard
            .java_targets
            .iter()
            .find(|t| t.major_version == 17)
            .unwrap();
        assert_eq!(j17.status, SetupItemStatus::DetectedOnPc);
        let j25 = wizard
            .java_targets
            .iter()
            .find(|t| t.major_version == 25)
            .unwrap();
        assert_eq!(j25.status, SetupItemStatus::Selected);

        let outcome = state.dispatch(AppAction::StartSetupWizard);
        match outcome.command {
            Some(BackgroundCommand::RunSetupInstall {
                install_manifest,
                java_majors,
                ..
            }) => {
                assert!(install_manifest);
                assert_eq!(java_majors, vec![8, 21, 25]);
            }
            other => panic!("expected RunSetupInstall command, got {other:?}"),
        }

        state.handle_background_event(BackgroundEvent::SetupFinished {
            errors: Vec::new(),
            cancelled: false,
        });
        assert!(state.setup_wizard.is_none());
        assert!(state.settings.setup_completed);

        let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
    }
}
