# Stratus Launcher

[English version](README.en.md)

Launcher independente para Minecraft: Java Edition, com backend em Rust e interface desktop em Tauri 2 + React + TypeScript.

> Status: em desenvolvimento ativo. Baixe a última versão na aba [Releases](https://github.com/AlexbavGamer/stratus-launcher/releases).

## O que faz

- Instâncias de Minecraft Vanilla, Fabric, Quilt, Forge e NeoForge, com login Microsoft (PKCE) e modo offline.
- Busca e instalação de modpacks e mods em Modrinth, CurseForge, ATLauncher, FTB e Technic.
- Importação de `.mrpack` e ZIPs, exportação `.mrpack`, e compartilhamento de modpacks por código (`STRATUS2-`) ou link (`stratus://modpack?code=…`).
- Gerenciamento de mods, resource packs, shaders e mundos por instância, com backup e restauração.

## Pré-requisitos

- Windows 10/11 (alvo principal) ou Linux.
- Rust 1.100+ e Node 24+.
- No Windows: Visual Studio Build Tools (C++) e WebView2 (já vem no Windows 10/11).
- No Linux, as bibliotecas de sistema do Tauri 2 (ex.: `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`, `libsoup-3.0-dev`, `pkg-config`, `build-essential`, `curl`, `wget`, `file`, `libxdo-dev`, `patchelf`).

## Build

```sh
git clone https://github.com/AlexbavGamer/stratus-launcher.git
cd stratus-launcher
cd frontend && npm install && cd ..
```

**Windows (recomendado):** rode `build-all.bat` na raiz do repositório. Ele faz, em ordem: `git pull`, sincroniza a versão (`0.1.<nº de commits>`), build do frontend e build Tauri. O executável sai em `target/release/stratus-launcher.exe` e os instaladores em `target/release/bundle/`.

**Manual (qualquer plataforma):** o frontend precisa ser buildado antes do Tauri, porque `cargo tauri build` não constrói o frontend:

```sh
cd frontend && npm run build && cd ..
cd apps/desktop && cargo tauri build
```

Para cortar uma release, use `release.bat` (veja `docs/RELEASING.md`).

## Rodar

Desenvolvimento (Tauri + Vite):

```sh
cd apps/desktop
cargo tauri dev
```

Só o frontend no navegador (sem backend — os comandos Tauri falham e a interface mostra o estado de erro):

```sh
cd frontend && npm run dev   # http://localhost:1420
```

Diretório de dados: por padrão, o diretório de dados do SO (`~/.local/share/stratus-launcher` no Linux). Para desenvolvimento, defina `STRATUS_DATA_DIR=/tmp/stratus-dev`.

## Testar

```sh
cargo test --workspace --exclude stratus-launcher-desktop
cd frontend && npm run build
```

O crate desktop não compila direto no Linux (faltam gdk/webkit); use o harness em `~/workspace/aether-desktop-typecheck/` para `cargo check` / `clippy` / `test` dele.

## Estrutura

- `apps/desktop/` — app Tauri (comandos, IPC).
- `frontend/` — interface React + TypeScript.
- `crates/` — backend em Rust (`launcher-core`, `instance-manager`, `auth-manager`, `modpack-manager`, `provider-*`, entre outros).
- `scripts/` — scripts de build e versionamento.
- `docs/` — documentação de desenvolvimento e release.

## Links

- Repositório: https://github.com/AlexbavGamer/stratus-launcher
- Releases: https://github.com/AlexbavGamer/stratus-launcher/releases
- Licença: MIT
