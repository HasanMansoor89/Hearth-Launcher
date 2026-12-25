# Changelog

All notable changes and bug fixes for **Hearth Launcher** are documented in this file.

## [0.1.7] - 2026-12-25

### Added
- **Windows 11 Installer (`Hearth-Launcher-Setup`)**: Added [installer/hearth-launcher.iss](installer/hearth-launcher.iss) to install `hearth-launcher.exe` into `%APPDATA%\Hearth Launcher\` without UAC elevation, register in Windows Installed Apps (keeping `%APPDATA%\.hearth-launcher\` worlds/instances untouched on uninstall), create Start Menu / optional Desktop shortcuts, and run `hearth-launcher.exe --setup` after install.
- **In-Launcher First-Run Setup Wizard**: Added an interactive GPU setup modal (`--setup` or first launch when `setup_completed` is false, also accessible via Settings -> `Setup Wizard`) that fetches Mojang's official version manifest and installs missing **Java 8**, **Java 17**, **Java 21**, and **Latest** Eclipse Temurin runtimes from Adoptium while automatically skipping versions already detected on the PC.
- **Verified Adoptium Java Metadata & SHA-256**: Added dynamic `fetch_latest_adoptium_major` resolution (`available_releases`) and Adoptium asset SHA-256 verification before extracting managed runtimes.
- **Dual Portable + Setup Release Packaging**: Updated `.github/workflows/release.yml` to build and publish both `Hearth-Launcher-vX.Y.Z-windows-x64.exe` and `Hearth-Launcher-Setup-vX.Y.Z-windows-x64.exe` (plus `.sha256` checksums) on every tag release.

### Fixed
- **Modal `Escape` / Cancel Hit-Target Collision**: Switched backdrop scrims across the Import Preview, Instance Settings, and First-Run Setup modals to a dedicated `WidgetId::ModalScrim` so `SceneFrame::action_for` and `Escape` resolve Cancel/Skip actions reliably instead of hitting the scrim.

## [0.1.6] - 2026-12-25

### Added
- **Multi-Field Text Input, Cursor & Clipboard**: Added `TextFieldId`, `Left`/`Right`/`Home`/`End`/`Delete` cursor editing, `Ctrl+A` select-all highlighting, `Ctrl+C`/`Ctrl+X`/`Ctrl+V` clipboard support, and modal overlay text boxes.
- **Per-Instance Settings Modal**: Added an `Edit` button on each instance row to rename instances (with duplicate protection), set per-instance RAM (`Auto` / `-512` / `+512`), cycle detected Java runtimes, and configure custom JVM arguments.
- **Mod Dependencies, Drag-and-Drop `.jar` & Loader Build Picker**: Auto-downloads `required` Modrinth dependencies with cycle/duplicate guards, installs dropped `.jar` files onto the active instance (`WindowEvent::DroppedFile`), and adds a loader build picker (`Fabric`, `Forge`, `NeoForge`).
- **Signed GitHub Auto-Update Manifest Plumbing**: Added `DEFAULT_UPDATE_MANIFEST_URL`, `BUILT_IN_UPDATE_PUBLIC_KEY_HEX` (`option_env!("HEARTH_UPDATE_PUBLIC_KEY")`), and `examples/sign_manifest.rs` wired into `.github/workflows/release.yml` when `HEARTH_UPDATE_PRIVATE_KEY` is present.
- **Process PID Registry & Stop Control**: Tracked spawned Java PIDs (`GameStarted`) and replaced `Delete` with a `Stop` button on running instance cards (`platform::terminate_process`).
- **Adoptium Java Auto-Installer**: Wired `Install Java 21`, `Install Java 17`, and `Install Java 8` buttons in Settings to `install_adoptium_jre`.

### Fixed
- **Activity `Game` Log Filter**: Updated `ActivityFilter::Game` to match `minecraft::` targets so live Minecraft `stdout`/`stderr` output appears on the Game log tab.
- **Missing Addon Controls**: Hid `Optimize worlds` when `mc-pregen.exe` is absent and marked `Rust accel` unavailable (`Rust accel: Not installed`) when native accelerator artifacts are not present.

## [0.1.5] - 2026-12-25

### Changed
- **Full `hearth-launcher` Binary & Crate Rename**: Renamed package, Rust crate (`hearth_launcher`), Windows executable (`hearth-launcher.exe`), GitHub release asset build path, HTTP `User-Agent`, JVM `${launcher_name}`, GPU device label, updater staging files (`hearth-launcher.exe.verified`), and new credential targets (`hearth-launcher/ms/...`, `hearth-launcher/curseforge/api_key`).
- **Click-Anywhere Instance Card Selection**: Clicking anywhere on an instance row card now selects that instance while action buttons (`Shared: ON`, `Duplicate`, `Folder`, `Delete`) retain click priority on top; removed the redundant `Select` button for uniform card alignment and added diamond hover/focus border highlights.

### Fixed
- **Logging & Credential Continuity Across Rename**: Updated `tracing` `EnvFilter` from `mc_launcher=info` to `hearth_launcher=info` so launcher logs remain visible, and preserved automatic fallback to legacy `mc-launcher` Windows Credential Manager entries and `%APPDATA%\mc-launcher` migration.

## [0.1.4] - 2026-12-24

### Added
- **Simultaneous Multi-Instance Launching**: Replaced the single global running lock with per-instance process tracking (`running_instances`), enabling multiple distinct Minecraft instances to run at the same time.
- **Multi-Instance UI Indicators & Settings**: Added `Running` chips on active instances, an `N Running` chip in the hero banner, detected host RAM readout in Settings, and toggles for `Multi-Inst Tune`, `BG Throttle`, and `Auto-Minimize`.
- **Automatic Multi-Instance JVM Optimization**: When launching alongside another running instance, Hearth Launcher caps `-Xms` (`256M`–`512M`), scales `-Xmx` against host physical RAM (`GlobalMemoryStatusEx`), switches concurrent launches from ZGC to bounded G1GC (`ParallelGCThreads=2`, `ConcGCThreads=1`), and limits `ForkJoinPool.common.parallelism=2`.
- **Dynamic Windows Background Throttling**: Automatically lowers unfocused game windows to `BELOW_NORMAL_PRIORITY_CLASS` + Windows 11 EcoQoS after a 5-second startup grace period, restoring `NORMAL_PRIORITY_CLASS` immediately on focus.

### Fixed
- **Windows Native DLL Sharing Violation**: Skipped overwriting identical already-extracted native DLLs in `extract_native_jar` and added a per-instance `<game_dir>/natives` fallback when shared version natives are locked by another running JVM.
- **Shared Worlds Duplication Bug**:
  - Blocked `ToggleInstanceShared` while an instance is running so `saves/` junctions cannot be unlinked mid-game while Minecraft is saving chunks.
  - Updated `merge_saves_into_shared` to skip incomplete folders (missing `level.dat`) and exact duplicates rather than renaming them to `<World>_inst_<id>` inside `shared/saves/`, routing any distinct colliding world to `shared/conflicts/<instance_id>/`.
  - Preserved `source.uses_shared_data()` when duplicating instances so isolated external copies remain isolated.
- **Running Instance Deletion Guard**: Prevented deleting an instance while it is currently running.

## [0.1.3] - 2026-12-24

### Added
- **Unified `.hearth-launcher` Storage**: Moved all launcher config, instances, versions, libraries, assets, runtimes, updates, logs, and shared data into `%APPDATA%\.hearth-launcher`.
- **Automatic Legacy Migration**: Added non-destructive startup migration (`migrate_legacy_mc_launcher`) from `%APPDATA%\mc-launcher` and `%LOCALAPPDATA%\mc-launcher` with `.migrated_from_mc_launcher` tracking.
- **Default-On Shared Worlds & Multiplayer Servers**: Shared `saves/` across managed instances via unprivileged Windows NTFS directory junctions (`mklink /J`) and synced `servers.dat` via hardlink + modification-time sync under `shared/`, with per-instance `Shared: ON/OFF` toggles in the Instances view.

### Fixed
- Rewrote migrated `ManagedCopy` `game_dir` paths in `instances.json` and cleared legacy `settings.game_data_dir` overrides while preserving external referenced paths and Windows Credential Manager secrets.
- Unlinked `saves/` junctions before instance deletion and skipped reparse points during directory copies so `shared/saves/` is never deleted or recursively duplicated.

## [0.1.2] - 2026-12-20

### Added
- Smooth damped scrolling and a draggable custom scrollbar across scrollable launcher views.
- Cached installed mods scanning and row culling for smoother Mods view scrolling.

### Fixed
- Eliminated redundant filesystem rescans during frame rendering on the Mods screen.

## [0.1.1] - 2026-12-20

### Added
- Embedded Hearth Launcher icons (`assets/hearth_a.ico`, `assets/hearth_a_512.png`, `build.rs`) and renamed window/titlebar branding to **Hearth Launcher**.
- Built-in default Azure Client ID for zero-setup Microsoft sign-in (removed manual Client ID field from Settings), plus automatic browser opening and clipboard copy during Device Code authentication.

### Fixed
- Resolved Windows 11 blank white taskbar icon by deferring window visibility until Win32 `LoadImageW` / `WM_SETICON` / `GCLP_HICON` class icon binding completed and using nearest-neighbor scaling (`32x32` / `48x48`).

## [0.1.0] - 2026-12-20

### Added
- Initial Windows 11 custom-rendered Rust launcher (`winit` + `wgpu` + `glyphon`) with dark Minecraft-inspired dashboard, compact mode, Microsoft & offline profiles, Piston Meta v2 version installs, SHA-1 verified downloads, Java runtime discovery, Fabric/Forge/NeoForge installers, Modrinth/CurseForge/manual mods, non-destructive imports, Ed25519-signed background updater, and GitHub Actions Windows x64 release workflow.
