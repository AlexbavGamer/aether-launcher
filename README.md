# Stratus Launcher

[Versão em português](README.pt-BR.md)

Independent launcher for Minecraft: Java Edition, with a Rust backend and a desktop UI in Tauri 2 + React + TypeScript.

> Status: under active development. Download the latest version from the [Releases](https://github.com/AlexbavGamer/stratus-launcher/releases) tab.

## What it does

- Minecraft Vanilla, Fabric, Quilt, Forge, and NeoForge instances, with Microsoft login (PKCE) and offline mode.
- Modpack and mod search and installation from Modrinth, CurseForge, ATLauncher, FTB, and Technic.
- `.mrpack` and ZIP import, `.mrpack` export, and modpack sharing via code (`STRATUS2-`) or link (`stratus://modpack?code=…`).
- Per-instance management of mods, resource packs, shaders, and worlds, with backup and restore.

## Prerequisites

- Windows 10/11 (main target) or Linux.
- Rust 1.100+ and Node 24+.
- On Windows: Visual Studio Build Tools (C++) and WebView2 (already included in Windows 10/11).
- On Linux, the Tauri 2 system libraries (e.g. `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`, `libsoup-3.0-dev`, `pkg-config`, `build-essential`, `curl`, `wget`, `file`, `libxdo-dev`, `patchelf`).

## Build

```sh
git clone https://github.com/AlexbavGamer/stratus-launcher.git
cd stratus-launcher
cd frontend && npm install && cd ..
```

**Windows (recommended):** run `build-all.bat` at the repository root. It runs, in order: `git pull`, version sync (`0.1.<commit count>`), frontend build, and Tauri build. The executable lands in `target/release/stratus-launcher.exe` and the installers in `target/release/bundle/`.

**Manual (any platform):** the frontend must be built before Tauri, because `cargo tauri build` does not build the frontend:

```sh
cd frontend && npm run build && cd ..
cd apps/desktop && cargo tauri build
```

To cut a release, use `release.bat` (see `docs/RELEASING.md`).

## Run

Development (Tauri + Vite):

```sh
cd apps/desktop
cargo tauri dev
```

Frontend only in the browser (no backend — the Tauri commands fail and the UI shows the error state):

```sh
cd frontend && npm run dev   # http://localhost:1420
```

Data directory: by default, the OS data directory (`~/.local/share/stratus-launcher` on Linux). For development, set `STRATUS_DATA_DIR=/tmp/stratus-dev`.

## Test

```sh
cargo test --workspace --exclude stratus-launcher-desktop
cd frontend && npm run build
```

The desktop crate does not compile directly on Linux (missing gdk/webkit); use the harness at `~/workspace/aether-desktop-typecheck/` for its `cargo check` / `clippy` / `test`.

## Structure

- `apps/desktop/` — Tauri app (commands, IPC).
- `frontend/` — React + TypeScript UI.
- `crates/` — Rust backend (`launcher-core`, `instance-manager`, `auth-manager`, `modpack-manager`, `provider-*`, among others).
- `scripts/` — build and versioning scripts.
- `docs/` — development and release documentation.

## Links

- Repository: https://github.com/AlexbavGamer/stratus-launcher
- Releases: https://github.com/AlexbavGamer/stratus-launcher/releases
- License: MIT
