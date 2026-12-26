# Hearth Launcher

Lightweight, fast, **Windows 11-only** launcher for **Minecraft: Java Edition**, built in Rust with a project-owned custom GPU GUI (`winit` + `wgpu` + `glyphon`).

> Independent third-party project; not affiliated with or endorsed by Mojang or Microsoft.

[![Download Latest Release](https://img.shields.io/github/v/release/HasanMansoor89/Hearth-Launcher?label=Download&style=for-the-badge)](https://github.com/HasanMansoor89/Hearth-Launcher/releases/latest)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg?style=for-the-badge)](LICENSE)

![Hearth Launcher Home](design/Home.png)

## Screenshots

| Instances | Versions |
|---|---|
| ![Instances](design/Instances.png) | ![Versions](design/Versions.png) |

| Mods | Accounts |
|---|---|
| ![Mods](design/Mods.png) | ![Accounts](design/Accounts.png) |

| Settings | Activity |
|---|---|
| ![Settings](design/Settings.png) | ![Activity](design/Activity.png) |

## Key Features & Architecture

- **Custom GPU GUI (`src/ui/`)**: Project-owned `wgpu` shader and `glyphon` text shaping/clipping with bundled pixel/sans/mono fonts, centralized Minecraft-themed dark palette, demand-driven redraws (`ControlFlow::Wait`), resizable dashboard with compact mode, custom title bar/window controls, multi-field text editing with cursor/clipboard (`Ctrl+A`/`C`/`X`/`V`), keyboard focus (`Tab`/`Shift+Tab`/`Enter`/`Space`), smooth scrolling, and mouse-wheel support.
- **Platform Guard (`src/app/platform.rs`)**: Verifies Windows 11 (`build >= 22000` via `RtlGetVersion`) at startup and shows a native error dialog on Windows 10 or earlier.
- **Unified Storage, Setup Wizard & Secrets (`src/storage/`, `src/java/`)**: Atomic temp-file JSON persistence under `%APPDATA%\.hearth-launcher\` (with non-destructive legacy `mc-launcher` migration), **First-Run Setup Wizard** (`--setup` or first launch) to fetch the Mojang manifest and install missing **Java 8, 17, 21, and Latest** Adoptium JREs with SHA-256 verification (skipping versions already detected on your PC), and **Windows Credential Manager** for OAuth tokens and API keys.
- **Accounts (`src/accounts/`, `src/auth/`)**:
  - **Microsoft Accounts**: Built-in Device Code → Xbox Live → XSTS → Minecraft Services entitlement & profile verification (auto-opens browser + copies code), storing refresh tokens in Windows Credential Manager.
  - **Offline Profiles**: Validated player names with stable local UUIDs, clearly badged as **Offline**, and accompanied by online-server compatibility warnings.
- **Multi-Instance Support & Shared Worlds (`src/instances/`, `src/process/`)**: Click-anywhere instance selection, per-instance Settings Editor (name, RAM, Java runtime, JVM args), default-on shared worlds (`saves/` via NTFS junctions) and multiplayer servers (`servers.dat`) with a per-instance `Shared: ON/OFF` toggle, simultaneous multi-instance launching with automatic G1GC/RAM tuning, Windows background CPU/EcoQoS throttling, running PID `Stop` control, and non-destructive imports (**Copy** vs **Reference In-Place**).
- **Versions & Downloads (`src/versions/`, `src/downloads/`)**: Piston Meta v2 version manifests, SHA-1 verified async downloads with cancellation/retries, Windows Java runtime discovery/compatibility checks, zip-slip-safe natives extraction, and secret-redacted child process diagnostics.
- **Modding (`src/loaders/`, `src/mods/`)**: Fabric, Forge, and NeoForge loader installation with build picker, drag-and-drop `.jar` installation, manual mod enable/disable/delete without silent overwrites, Modrinth v2 with required dependency auto-install, and CurseForge Core API v1 (with `allowModDistribution` enforcement).
- **Verified Background Updater (`src/updater/`)**: Background update checks with mandatory Ed25519 signature + SHA-256 verification, safe staging with rollback backup, and explicit user restart confirmation (never auto-restarts).

## Download & Installation

Grab either Windows 11 x64 build from the [Releases](https://github.com/HasanMansoor89/Hearth-Launcher/releases) page (see [CHANGELOG.md](CHANGELOG.md) for full release notes and fixes):

| Download Type | Filename Pattern | What It Does |
|---|---|---|
| **Windows Installer** *(Recommended)* | `Hearth-Launcher-Setup-<version>-windows-x64.exe` | Installs `hearth-launcher.exe` to `%APPDATA%\Hearth Launcher\` (no Admin UAC prompt), creates Start Menu & optional Desktop shortcuts, registers a Windows Installed Apps uninstaller (preserving `%APPDATA%\.hearth-launcher\` data), and opens the First-Run Setup Wizard. |
| **Portable Executable** | `Hearth-Launcher-Portable-<version>-windows-x64.exe` *(named `Hearth-Launcher-v0.1.7-windows-x64.exe` in `v0.1.7`)* | Standalone single `.exe`—run from any folder with no installation. Uses the same `%APPDATA%\.hearth-launcher\` folder and runs the First-Run Setup Wizard on first launch. |

> Both `.exe` downloads include matching `.sha256` checksum files and store all game data, shared worlds, mods, and Java runtimes in `%APPDATA%\.hearth-launcher\`.

## Build & Verification

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
# Output: target\release\hearth-launcher.exe
```

## License

Hearth Launcher is licensed under the **GNU General Public License v3.0** — see [LICENSE](LICENSE) for details. Bundled fonts in `assets/fonts/` remain under the SIL Open Font License 1.1 (see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)).
