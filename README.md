# Hearth Launcher

Lightweight, fast, **Windows 11-only** launcher for **Minecraft: Java Edition**, built in Rust with a project-owned custom GUI (`winit` + `wgpu` + `glyphon`).

> Independent third-party project; not affiliated with or endorsed by Mojang or Microsoft.

## Key Features & Architecture

- **Custom GPU GUI (`src/ui/`)**: Project-owned SDF rounded-rectangle `wgpu` shader, `glyphon` text shaping/clipping, centralized dark theme tokens, demand-driven redraws (`ControlFlow::Wait`), resizable dashboard with compact mode, custom title bar/window controls, keyboard focus (`Tab` / `Shift+Tab` / `Enter` / `Space`), and mouse-wheel scrolling.
- **Platform Guard (`src/app/platform.rs`)**: Verifies Windows 11 (`build >= 22000` via `RtlGetVersion`) at startup and shows a native error dialog on Windows 10 or earlier.
- **Storage & Secrets (`src/storage/`)**: Atomic temp-file JSON persistence (`settings.json`, `accounts.json`, `instances.json`), corrupt-file backup recovery, path-traversal protection (`resolve_safe_child`, `sanitize_segment`), and **Windows Credential Manager** (`CredReadW`/`CredWriteW`/`CredDeleteW`) for OAuth tokens and API keys.
- **Accounts (`src/accounts/`, `src/auth/`)**:
  - **Microsoft Accounts**: OAuth 2.0 Device Code → Xbox Live → XSTS → Minecraft Services entitlement & profile verification, with refresh tokens stored exclusively in Windows Credential Manager. Requires configuring your own `azure_client_id` in Settings.
  - **Offline Profiles**: Validated player names with stable local UUIDs, clearly badged as **Offline**, and accompanied by online-server compatibility warnings.
- **Versions, Downloads, Java & Launching (`src/versions/`, `src/downloads/`, `src/java/`, `src/process/`)**: Piston Meta v2 version manifests, SHA-1 verified async downloads with cancellation/retries, Windows Java runtime discovery/compatibility checks + Adoptium JRE installer, zip-slip-safe natives extraction, and secret-redacted child process diagnostics.
- **Instances & Imports (`src/instances/`)**: Isolated instance directories, non-destructive import preview, explicit per-import strategy (**Copy to Managed Storage** vs **Reference In-Place**), and offline dependency readiness checks.
- **Modding (`src/loaders/`, `src/mods/`)**: Fabric, Forge, and NeoForge loader installation (`inheritsFrom` merging + headless processor execution), manual `.jar` mod management (enable/disable/delete without silent overwrites), Modrinth v2, and CurseForge Core API v1 (with `allowModDistribution` enforcement and Windows Credential Manager API key storage).
- **Verified Background Updater (`src/updater/`)**: Background update checks with mandatory Ed25519 signature + SHA-256 verification, safe staging with rollback backup, and explicit user restart confirmation (never auto-restarts).

## Build & Verification

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
cargo run
```
