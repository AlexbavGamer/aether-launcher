# Estendendo o Stratus Launcher

Guia para desenvolvedores: como adicionar provedores de modpacks, configurações,
comandos Tauri, jobs e features de instância sem quebrar o que já existe.

Tudo aqui foi escrito a partir do código atual — cada caminho, tipo e função
citados existe com esse nome. Se algo divergir do código, o código está certo
e este documento está desatualizado: corrija o documento.

Docs relacionados (não duplicados aqui):

- `README.md` — visão geral, build, layout de dados.
- `AUTH_MICROSOFT.md` — fluxo de login Microsoft / Xbox / Minecraft.
- `SHARE_CODE_SPEC.md` — formato do código de compartilhamento de modpack.
- `AUDIT.md` — auditoria e correções aplicadas.
- `PRIVACY.md` — o que o launcher coleta (e o que nunca coleta).

## 1. Mapa da arquitetura

O workspace (`Cargo.toml` na raiz, edition 2024, Rust 1.85) tem o app
`apps/desktop` (Tauri 2 + React + TypeScript) e estes crates:

| Crate | O que faz |
| --- | --- |
| `crates/launcher-core` | Tipos de domínio comuns (instâncias, jobs, erros). |
| `crates/launcher-config` | Configuração global versionada (`config.json`). |
| `crates/launcher-storage` | SQLite (índice de instâncias, arquivos instalados). |
| `crates/instance-manager` | Ciclo de vida das instâncias e gerência de jobs. |
| `crates/version-manager` | Manifesto de versões da Mojang e metadados por versão. |
| `crates/metadata-parser` | Parse e validação de metadados de versão da Mojang. |
| `crates/download-manager` | Downloads resumíveis com verificação de hash. |
| `crates/java-manager` | Descoberta, probe e validação de runtimes Java. |
| `crates/java-runtime` | Download e gerência dos runtimes Java da Mojang. |
| `crates/launch-engine` | Monta a linha de comando do Java e roda o jogo. |
| `crates/library-resolver` | Resolução de bibliotecas para a plataforma. |
| `crates/asset-manager` | Índice de assets e objetos de assets do Minecraft. |
| `crates/auth-manager` | Autenticação Microsoft (loopback + device code). |
| `crates/loader-manager` | Adaptadores de loaders: Fabric, Quilt, Forge, NeoForge. |
| `crates/mod-manager` | Gerência de conteúdo local (mods, resource packs, etc.). |
| `crates/modpack-manager` | Import/export de modpacks e o contrato de provedores. |
| `crates/provider-modrinth` | Cliente da API Modrinth. |
| `crates/provider-curseforge` | Cliente da API CurseForge. |
| `crates/provider-atlauncher` | Cliente da API ATLauncher. |
| `crates/provider-ftb` | Cliente da API FTB (Feed The Beast). |
| `crates/provider-technic` | Cliente da API Technic (Platform + Solder). |

O fluxo de uma feature é sempre o mesmo:

```
frontend (React, frontend/src/pages/*.tsx)
  → api.* em frontend/src/services/tauri.ts        (invoke)
  → #[tauri::command] em apps/desktop/src/commands/mod.rs
  → AppState (apps/desktop/src/state.rs): config, instances, jobs, accounts
  → crates/* (instance-manager, auth-manager, …)
  → progresso volta por eventos Tauri (jobs) ou pelo retorno do comando
```

Regras de dependência que o código já segue — mantenha-as:

- Um provedor nunca é importado fora do registro: o resto do código só conhece
  o trait `ModpackProvider` (`crates/modpack-manager/src/model.rs`).
- `instance-manager` orquestra; `modpack-manager` só conhece manifestos e o
  contrato; os crates de provedor só conhecem a API deles.
- O frontend nunca fala com uma API externa diretamente: tudo passa por um
  comando Tauri.

## 2. Como adicionar um novo provedor de modpacks

Este é o caminho mais comum de extensão. O exemplo a seguir é o provedor
fictício "Exemplo" (`ProviderKind::Exemplo`).

### 2.1. Crie o crate do provedor

Um crate por provedor, em `crates/provider-<nome>/`, com `Cargo.toml` e
`src/lib.rs`. Espelhe `crates/provider-atlauncher/Cargo.toml`: versão, edition,
rust-version e license herdados do workspace (`version.workspace = true`, etc.),
e dependências do workspace (`async-trait`, `launcher-core`,
`modpack-manager`, `reqwest`, `serde`, `serde_json`, `thiserror`, `tokio`,
`tracing`). Adicione o crate a `members` no `Cargo.toml` da raiz.

O cliente segue este formato (cf. `ATLauncherClient`,
`crates/provider-atlauncher/src/lib.rs`):

```rust
pub struct ExemploClient {
    base_url: String,
    // ... http client, etc.
}

impl ExemploClient {
    pub fn new() -> Self { /* base_url = URL base oficial da API */ }
    /// Para os testes: aponta o cliente para o servidor de fixtures local.
    pub fn with_options(base_url: String, allow_insecure: bool) -> Self { ... }
}
```

Requisitos do cliente, todos verificáveis nos provedores existentes:

- **A URL base vive no cliente** (ex.: `ATLAUNCHER_API_BASE` =
  `"https://api.atlauncher.com"` em `crates/provider-atlauncher/src/lib.rs`).
  O construtor de teste (`with_options`) tem que aceitar outra base, senão os
  testes não conseguem apontar para o servidor de fixtures local.
- **Nunca invente endpoints.** Confirme cada rota na documentação oficial da
  API antes de codar. Se a documentação não existir ou não for verificável
  (foi o caso do feed legado do FTB, `dist.creeper.host/FTB2/modpacks.xml`,
  que devolve 404), não implemente por adivinhação: deixe como follow-up
  documentado.
- **Só aceite `https://` em produção.** URLs `http://` só são permitidas
  para `127.0.0.1`/`localhost` em teste (o `allow_insecure` do
  `with_options`); o código de validação dos provedores existentes já faz
  isso — copie o padrão.

### 2.2. Implemente o trait `ModpackProvider`

O contrato está em `crates/modpack-manager/src/model.rs`:

```rust
#[async_trait]
pub trait ModpackProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn is_configured(&self) -> bool;
    async fn search(&self, filters: &SearchFilters) -> Result<Vec<ModpackSummary>>;
    async fn get_project(&self, project_id: &str) -> Result<ModpackSummary>;
    async fn get_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<LoaderType>,
    ) -> Result<Vec<ModpackVersion>>;
    async fn get_file(&self, project_id: &str, file_id: &str) -> Result<ModpackFile>;
    // Com default (não é obrigatório implementar):
    async fn install_manifest(&self, project_id: &str, version_id: &str) -> Result<InstallPlan>;
    async fn versions_by_hash(&self, sha1s: &[String])
        -> Result<std::collections::HashMap<String, ModpackVersion>>;
}
```

Métodos obrigatórios: `kind`, `is_configured`, `search`, `get_project`,
`get_versions`, `get_file`. Métodos com default: `install_manifest` e
`versions_by_hash` (veja abaixo quando implementar cada um).

Tipos que você vai preencher (todos em `crates/modpack-manager/src/model.rs`):

- `SearchFilters` — `query`, `game_version`, `loader`, `limit`
  (`limit_or_default()` devolve 20 e fixa o intervalo em 1..=50),
  `offset` (resultados a pular, base 0 — página N de tamanho
  `limit` usa `offset = (N - 1) * limit`; `offset_or_default()`
  devolve 0) e `project_type: ProjectKind` (`Modpack` ou `Mod` — o
  mesmo trait serve para buscar mods, não só modpacks).
- `ModpackSummary` — `provider`, `project_id`, `slug`, `name`, `summary`,
  `icon_url`, `downloads: Option<u64>`, `game_versions`, `loaders`. Tudo que
  a API não devolve fica `None`/vazio — **nunca invente**: um provedor sem
  contagem de downloads mostra ausência, não um número falso.
- `ModpackVersion` — `provider`, `project_id`, `version_id`,
  `version_number`, `name`, `game_versions`, `loaders`,
  `files: Vec<ModpackFile>`, `date_published: Option<String>` (RFC 3339
  quando a API reporta; `None` quando não reporta — não invente o formato).
- `ModpackFile` — o arquivo do pack em si (o `.mrpack`/`.zip` da versão):
  `path`, `url`, `sha1`, `size`.

### 2.3. `install_manifest` ou arquivo único — decida pelo formato do provedor

Existem dois jeitos de instalar uma versão, e a escolha depende do que o
provedor publica:

- **Arquivo único** (Modrinth, CurseForge): a versão traz o archive em
  `ModpackVersion.files`. Você **não** implementa `install_manifest` — o
  default devolve `ModpackError::Unsupported` e o instalador baixa o arquivo
  e importa como ZIP.
- **Manifesto com lista de arquivos** (ATLauncher, FTB, Technic): a versão
  não tem um pack ZIP; implemente `install_manifest` e devolva um
  `InstallPlan` (`crates/modpack-manager/src/model.rs`):

```rust
pub struct InstallPlan {
    pub manifest: crate::manifest::ParsedModpack,
    /// Archive extraído sobre o diretório do jogo (`None` quando o pack
    /// é só a lista de arquivos).
    pub overrides_archive: Option<InstallArchive>,
}
```

O `ParsedModpack` (`crates/modpack-manager/src/manifest.rs`) é o que o
instalador precisa antes de tocar na rede ou no disco: `format`,
`name`, `version`, `game_version`, `loader`, `files: Vec<ModpackFileRef>`
e `overrides_dir` (o diretório dentro do ZIP cujos conteúdos vão para o
`.minecraft` da instância; padrão `overrides`).

`ModpackFileRef` é **a referência** a um arquivo (um mod JAR, um config…),
não o arquivo em si: `path` (sempre com `/`, nunca escapando do diretório
do jogo), `sha1`, `md5` (provedores que só publicam MD5, como ATLauncher e
Technic), `size`, `url` (quando o manifesto traz URL direta, como Modrinth),
`project_id`/`file_id` (quando o arquivo é resolvido pela API do provedor,
como CurseForge), `required`, `unverified`. A resolução da referência para
uma URL de download acontece em `resolve_files`
(`crates/modpack-manager/src/resolve.rs`); `get_file` do trait é o gancho
para o caso CurseForge (projeto + arquivo → `ModpackFile`).

Para montar o `ParsedModpack`, escreva um parser em
`crates/modpack-manager/src/manifest.rs`, ao lado dos existentes:

- `parse_manifest(text)` — detecta o formato pelo próprio documento
  (índice Modrinth vs manifesto CurseForge) e parseia ZIPs importados.
- `parse_atlauncher_configs(text)` — ATLauncher `Configs.json`
  (devolve `(ParsedModpack, Option<InstallArchive>)`, o archive é o
  `Configs.zip`).
- `parse_ftb_version(text, pack_name)` — FTB.
- `parse_technic_build(text, pack_name, version)` — Technic/Solder.

E adicione o formato a `ModpackFormat` (mesmo arquivo): `Modrinth`,
`CurseForge`, `ATLauncher`, `FTB`, `Technic` — com `as_str()`.

### 2.4. Registre o provedor em dois lugares

Adicione a variante a `ProviderKind`
(`crates/modpack-manager/src/model.rs` — `as_str()`, `display_name()` e
`parse()`), e registre o cliente em **ambos** os pontos — se registrar só em
um, os testes e o app passam a divergir:

1. `crates/instance-manager/src/instance_manager.rs` — em
   `InstanceManager::new`, o registro padrão usado pelos testes e por
   qualquer construção fora do app:

   ```rust
   .with_provider(Arc::new(provider_exemplo::ExemploClient::new()))
   ```

2. `apps/desktop/src/lib.rs` — no `setup`, onde o registro é reconstruído
   com a chave da CurseForge lida do ambiente/config (o único provedor com
   chave hoje).

E inclua o kind na lista de `ModpackManager::status()`
(`crates/modpack-manager/src/lib.rs`), que informa à UI quais provedores
existem e se estão configurados.

### 2.5. Aba no frontend

Em `frontend/src/components/common/providers.ts`:

- Estenda o tipo `ModpackProvider` (hoje `"modrinth" | "curseforge" |
  "atlauncher" | "ftb" | "technic"`), `PROVIDER_LABELS` e `PROVIDER_ORDER`
  (a ordem das abas e da paleta de busca global). `Modpacks.tsx`
  só importa esses valores (e usa o apelido local
  `type Provider = ModpackProvider`).
- O status de cada aba vem de `getProviderStatus()` (comando
  `get_provider_status`); o selo `"Sem chave — API pública"` é o que as
  abas de API pública mostram quando não há chave envolvida.
- **Não precisa criar comandos Tauri novos**: `search_modpacks`,
  `get_modpack_project`, `get_modpack_versions` e `import_modpack` já
  recebem o provedor como string e resolvem o kind com
  `ProviderKind::parse` (`apps/desktop/src/commands/mod.rs`) — um provedor
  novo funciona neles automaticamente depois do registro. A instalação em
  si passa por `import_modpack` com `ImportSourceDto::Provider { provider,
  project_id, version_id }` (`apps/desktop/src/commands/dto.rs`).
- O fluxo de instalação no backend é `prepare_manifest_import`
  (`crates/instance-manager/src/modpack.rs`): chama
  `modpack_manager.install_manifest`, baixa o `overrides_archive` com
  `download_archive` (hash validado), e o `ModpackInstaller::run` baixa os
  arquivos (`download_files`, com verificação SHA-1 via `sha1_file` ou MD5
  via `md5_file`, ambos em `crates/download-manager/src/lib.rs`), extrai o
  archive com `extract_archive_file` (`crates/modpack-manager/src/zip.rs`,
  com os mesmos limites de segurança dos overrides) e promove a instância.
  Arquivos ZIP de mods dentro do manifesto (caso Technic) são tratados por
  `extract_technic_zips` no mesmo arquivo.

### 2.6. Testes: servidor de fixtures local, nunca rede

Os testes dos provedores existentes não tocam na rede: cada crate tem um
`FixtureServer` nos testes (`crates/provider-atlauncher/src/lib.rs`,
linhas ~475 em diante) — um `TcpListener` em `127.0.0.1:0` (porta
efêmera) servindo um `HashMap<String, String>` de rotas → corpos JSON, e um
helper `client(&server)` que constrói o cliente com `with_options` apontado
para `http://127.0.0.1:<porta>`. Copie esse padrão: fixtures no código de
teste, corpos reais (ou recortados) da API, e asserts sobre o parse e sobre
o `InstallPlan`.

### 2.7. API pública vs com chave

- **API pública (Modrinth, ATLauncher, FTB, Technic):** `is_configured()`
  retorna sempre `true`; `status()` mostra o provedor como configurado.
- **Com chave (CurseForge):** o cliente guarda `Option<String>`; sem chave,
  `is_configured()` é `false` e as chamadas falham com
  `ModpackError::NotConfigured` (o `ModpackManager::require_provider` em
  `crates/modpack-manager/src/lib.rs` converte isso no erro que a UI mostra
  como "não configurado"). A chave vem da variável de ambiente
  `CURSEFORGE_API_KEY` (`CURSEFORGE_API_KEY_ENV` em
  `crates/provider-curseforge/src/lib.rs`, via `CurseForgeClient::from_env()`)
  ou de `providers.curseforge_api_key` no `config.json`. **Nunca embuta uma
  chave pessoal no app ou no repositório**: chave de API é por desenvolvedor
  ou por usuário, nunca distribuída (ver `README.md` e a seção de
  CurseForge dele).

### 2.8. O que acontece com export e share code

- **Export:** só Modrinth e CurseForge têm formato de export que o Stratus
  sabe escrever (`build_modrinth_export` / `build_curseforge_export` em
  `crates/modpack-manager/src/export.rs`). Um provedor novo sem formato de
  export retorna erro honesto — `export_modpack` em
  `crates/instance-manager/src/modpack.rs` devolve
  `"export to <Nome> is not supported"` — e o tipo `ExportProvider` em
  `Modpacks.tsx` continua restrito a `"modrinth" | "curseforge"`. Não
  invente um formato de export.
- **Share code (`stratus://modpack?code=...`, ver `SHARE_CODE_SPEC.md`):**
  os arquivos de um provedor novo compartilham como arquivos de URL direta,
  como os do Modrinth (`crates/modpack-manager/src/share.rs`): a URL tem que
  ser `https://` (validada na decodificação) e o código carrega só o SHA-1 —
  o MD5 não é serializado no código. Arquivos estilo CurseForge carregam
  `project_id`/`file_id` em vez de URL. Desde o formato v2 (`STRATUS2-`,
  bzip2-9) o código também embute os overrides do pacote (`config/`,
  `defaultconfigs/`, `scripts/`, `kubejs/`), até 256 KiB por arquivo e
  4 MiB de JSON — a geração usa `encode_share_code_for_record` com
  `include_overrides`.
- **`versions_by_hash`:** só implemente se o provedor tiver um endpoint de
  lookup por hash (o Modrinth tem: `POST /v2/version_files`). Sem ele, o
  default (mapa vazio) está certo: mods desse provedor aparecem como
  "origem desconhecida" no atualizador, em vez de um update adivinhado.

## 3. Como adicionar uma configuração que vale ao salvar

O padrão existe e funciona desde a correção de 2026-12-06; siga-o em vez de
reinventar.

### 3.1. O campo no `launcher-config`

Em `crates/launcher-config/src/lib.rs`, `AppConfig` é versionado
(`schema_version`, `CONFIG_SCHEMA_VERSION` em `launcher-core`) e dividido
em seções: `language`, `theme`, `data_root`, `instances_root`,
`minecraft: MinecraftSettings` (`memory_min_mb`, `memory_max_mb`,
`default_java_executable`, `default_resolution`),
`downloads: DownloadSettings` (`concurrent_downloads`,
`speed_limit_kbps`), `auth: AuthSettings` (`microsoft_client_id`),
`providers: ProviderSettings` (`curseforge_api_key`).

Passos:

1. Adicione o campo na seção certa (ou crie uma seção nova), com `#[serde(default)]`
   e valor padrão sensato.
2. Valide em `AppConfig::validate()` quando o valor tiver um intervalo
   válido (ex.: memória 256..=65536, downloads simultâneos 1..=16).
3. O arquivo é `config.json` em `<data-root>/config/` (`AppConfig::default_path`);
   `save_to`/`load_from` já cuidam de escrita atômica e migração.

### 3.2. DTO + comando

Em `apps/desktop/src/commands/dto.rs`:

- `AppConfigDto::from_config` — inclua o campo novo no DTO devolvido ao
  frontend.
- `UpdateAppConfigRequest::apply_to` — o campo é `Option<T>`; `None`
  significa "manter o valor atual". Para um campo que pode ser **limpo**
  (como `speed_limit_kbps`), use `Option<Option<T>>`: `Some(None)` (JSON
  `null`) limpa, `None` (campo ausente) mantém.

Em `apps/desktop/src/commands/mod.rs`, `update_config` já faz o ritual
completo — não copie, estenda-o se precisar:

```rust
// 1. lê state.config, clona, input.apply_to(&mut config)
// 2. config.validate()
// 3. config.save_to(&path)          (persiste em config.json)
// 4. escreve o clone em state.config
// 5. state.instances.refresh_config(config.clone())   // <-- o passo que faz valer
// 6. devolve AppConfigDto::from_config(&config)
```

O passo 5 é o que faltava antes da correção: sem ele, o valor era salvo
no disco e no `AppState.config`, mas nenhum manager via a mudança.

### 3.3. A config viva no backend

`InstanceManager` guarda duas cópias
(`crates/instance-manager/src/instance_manager.rs`):

- `config` — o snapshot do startup. Caminhos (`data_root`,
  `instances_root`) nunca mudam em runtime; continuam vindo daqui.
- `live_config: Arc<RwLock<AppConfig>>` — a config que pode mudar.
  `refresh_config(config)` substitui a config viva **e** empurra os limites
  de download para o limiter global (`download_manager::set_global_limits`).
  `live_config()` devolve um clone da config atual (com fallback para o
  snapshot se o lock estiver envenenado).

Quem consome a config viva hoje (espelhe o padrão):

- **Memória padrão de novas instâncias:** `create_instance` lê
  `self.live_config()` quando o input não traz `memory_min_mb`/`max_mb`
  (`instance_manager.rs`, perto da linha 374). Instâncias existentes não
  mudam — os valores delas vivem no `instance.json`.
- **Java padrão:** `resolve_java` em `crates/instance-manager/src/launch.rs`
  lê `self.live_config().minecraft.default_java_executable`. A ordem é:
  Java da instância → Java padrão das Settings (validado com probe por
  `probe_configured_java`, com erro claro se for inválido) → melhor
  runtime gerenciado (`select_best_java`: major exato, depois o menor
  major acima). **Só runtimes gerenciados entram**: um valor
  configurado (instância ou Settings) fora de `<data-root>/java/` é
  ignorado com aviso no log (`is_managed_java_path`, em
  `java-manager`), e `set_instance_java` / `create_instance`
  rejeitam caminhos fora do diretório gerenciado. Quando nenhum
  runtime gerenciado satisfaz o major exigido, `resolve_java`
  devolve `LauncherError::JavaRuntimeMissing` e o lançamento baixa
  o runtime da Mojang dentro do job `Launch`
  (`ensure_java_for_launch`, com `ProgressReporter` para o progresso
  e cancelamento via job) em vez de falhar. Os helpers são
  `effective_java_executable`, `probe_configured_java` e
  `runtime_component_for_version` no mesmo arquivo.
- **Limites de download:** `DownloadLimits`
  (`crates/download-manager/src/lib.rs`) é um semáforo compartilhado por
  **todos** os `DownloadManager`s do processo (`global_limits()`, um
  `OnceLock`) mais o limite de velocidade. O semáforo tem que ser global
  porque cada instalador cria o seu próprio manager — um semáforo por
  manager não limitaria nada. `set_global_limits` troca os dois limites;
  downloads em andamento mantêm o slot antigo, os próximos usam os novos.
  O throttle é por chunk (`RateLimiter`, com a matemática em `delay_for`,
  testável sem dormir). `DownloadManager::new` usa os limites globais;
  testes injetam os seus com `with_limits`. Um `0` configurado é tratado
  como sem limite (defensivo).

No startup, `apps/desktop/src/lib.rs` chama `instances.refresh_config(config.clone())`
depois de construir o `InstanceManager`, para aplicar os limites salvos na
abertura também.

### 3.4. O padrão do tema no frontend

O tema é o único setting aplicado no frontend, e o mecanismo é um evento de
janela — não um comando novo:

- `frontend/src/pages/Settings.tsx` (`handleSave`): depois de
  `api.updateConfig` ter sucesso, resolve o tema (`"system"` vira claro ou
  escuro via `window.matchMedia("(prefers-color-scheme: light)")`, porque o
  app só guarda `light`/`dark`), grava em
  `localStorage["stratus-theme"]` e dispara
  `window.dispatchEvent(new Event("stratus-theme-changed"))`.
- `frontend/src/App.tsx`: escuta `"stratus-theme-changed"` e reaplica o tema
  com `setTheme(initialTheme())`; um efeito separado persiste o tema em
  `localStorage` e em `document.documentElement.dataset.theme`. O toggle da
  sidebar continua funcionando pelo mesmo estado.

Para um setting puramente visual, copie esse padrão (evento + estado no
`App`). Para um setting de comportamento, o backend aplica — o frontend só
precisa salvar e, se for o caso, mostrar o efeito.

### 3.5. O que continua exigindo reinício (e por quê)

- **`microsoft_client_id` e `curseforge_api_key`:** os managers são
  construídos no startup com esses valores — o `AccountManager` em
  `apps/desktop/src/lib.rs` (perto da linha 133) e o registro de provedores
  (perto da linha 148). Reconstruí-los ao vivo tocaria em login/keyring e
  no registro de provedores; fora do escopo e arriscado. A mensagem de
  salvo em `Settings.tsx` já avisa: "O client ID da Microsoft e a chave da
  CurseForge só passam a valer depois de reiniciar o launcher."
- **Idioma:** existe infraestrutura de i18n desde 2026-12-07
  (`frontend/src/i18n/`, um JSON por idioma em `locales/`:
  `pt-BR`, `en-US`, `es-ES`, `fr-FR`; o pt-BR é o fallback).
  Trocar o idioma em Configurações aplica na hora, sem reinício
  (`applyLanguage` + evento `stratus-language-changed`; a nota em
  Settings diz "O idioma é aplicado na hora ao salvar"). Sem o
  idioma salvo, o app segue o idioma do navegador. Adicionar um
  idioma é só soltar um novo JSON em `locales/` — o nome de
  exibição vem do próprio arquivo.
- **Diretórios (`data_root`, `instances_root`):** só leitura na UI, definidos
  por variável de ambiente. Mudar o data root em runtime invalidaria todos
  os caminhos já abertos (banco, instâncias, logs).

## 4. Como adicionar um comando Tauri novo

Quatro toques, sempre nesta ordem:

1. **Backend — `apps/desktop/src/commands/mod.rs`:** uma função
   `#[tauri::command]` que recebe `State<'_, AppState>` e os argumentos, e
   devolve `CmdResult<T>`. Erros de entrada usam
   `CommandError::validation(...)`; erros de domínio passam por
   `map_err(map_err)` (genérico) ou `map_modpack_err` (modpacks). Argumentos
   planos chegam ao frontend como **camelCase** (o macro do Tauri renomeia)
   — confira um comando existente antes de copiar o formato.
2. **Registro — `apps/desktop/src/lib.rs`:** adicione
   `commands::seu_comando` à lista do `invoke_handler`. Sem isso o comando
   não existe para o frontend.
3. **DTO — `apps/desktop/src/commands/dto.rs`:** se o comando devolve ou
   recebe uma estrutura, crie o DTO aqui com os `From`/`TryFrom`
   correspondentes (ex.: `ModpackSummaryDto::from_summary`,
   `JobDto::from_job`). O frontend nunca vê os tipos internos dos crates.
4. **Frontend — `frontend/src/services/tauri.ts`:** um wrapper em `api`
   (`invoke<Retorno>("nome_do_comando", { args })`) e, se for o caso, o tipo
   em `frontend/src/types/index.ts`. A página chama `api.*`, nunca `invoke`
   direto.

Exemplo de comando que já existe e serve de modelo: `search_modpacks`
(`commands/mod.rs`, perto da linha 1004) — resolve o provedor com
`ProviderKind::parse`, chama `state.instances.search_modpacks`, mapeia o
erro e converte cada item com `dto::ModpackSummaryDto::from_summary`.

## 5. Como adicionar um novo tipo de job / uma feature de instância

Breve, porque o caminho é o mesmo do item 4 com mais um passo no meio:

1. **Tipo de job — `crates/launcher-core/src/jobs.rs`:** adicione a
   variante a `JobType` (ex.: `InstallModpack`, `UpdateMods`) e o nome em
   `as_str()` (`"install_modpack"`, `"update_mods"`).
2. **Execução — `crates/instance-manager/`:** o trabalho vive no manager
   (`install.rs`, `loader.rs`, `modpack.rs`, `launch.rs` conforme o caso).
   Crie o job com o `JobManager` (`crates/instance-manager/src/job_manager.rs`:
   `JobManager::new`, `update_progress(id, progress)` para o progresso,
   `complete(id)` no fim). O comando Tauri devolve o `JobDto` imediatamente;
   o progresso chega ao frontend pelos eventos de job e a instância só é
   marcada como instalada quando tudo (jogo, loader, arquivos) estiver no
   lugar — veja `import_modpack` (`commands/mod.rs`, perto da linha 1075)
   e `ModpackInstaller::run` (`crates/instance-manager/src/modpack.rs`).
3. **Comando + frontend** como no item 4. A página de Downloads já mostra
   qualquer job; uma feature nova em geral só precisa do comando e da UI
   que o dispara (ex.: o menu de servidores em `DetailsPanel.tsx` usa
   `list_instance_servers` + `launch_instance` com `--server`/`--port`).

## 6. Convenções que valem para tudo

- **Testes com fixtures, sem rede.** Testes unitários e de integração não
  acessam a rede: servidores de fixtures locais (padrão `FixtureServer` dos
  provedores), JSONs reais recortados como fixtures
  (`crates/*/tests/fixtures/`), processos falsos (um `sleep` copiado como
  `java` nos testes de attach). Se um teste precisa de rede, ele está errado.
- **Código de teste específico de plataforma precisa de `#[cfg(...)]`.**
  Lição do CI (runs 47589524047 e 47610537823, ambas Windows reprovadas no
  clippy enquanto o Linux passava): um helper, import ou teste que só é
  usado em Unix tem que ter `#[cfg(unix)]` — senão o clippy do Windows com
  `-D warnings` falha com `dead_code` / `unused_imports`. Exemplos em
  `crates/launch-engine/src/attach.rs` (helpers `fake_java_game`,
  `temp_dir`, `expectation_for` e o `use std::path::Path` do módulo de
  testes) e em `crates/instance-manager/src/profile_image.rs` (criação de
  symlink por plataforma). Verifique o mesmo para código só-Windows com
  `#[cfg(windows)]`.
- **Antes de dizer que está pronto:** `cargo test --workspace --exclude
  stratus-launcher-desktop`, `cargo fmt --check`, `cargo clippy --workspace
  --all-targets -- -D warnings` e `npm run build` no frontend. O crate
  `stratus-launcher-desktop` não compila nesta VM (faltam as dependências
  GTK/WebKit do Tauri) — código novo dele é verificado em um crate
  temporário isolado e no build do Windows (ver `AUDIT.md`, item B-1).
- **Nunca invente endpoints, dados ou chaves.** Descrição, ícone, downloads
  e versões só do que a API devolver; campo ausente mostra ausência. Endpoint
  sem confirmação na documentação oficial não é implementado.
- **Nunca coloque segredo ou token no código, em log ou em commit.**
  Tokens ficam no keyring do SO; chaves de API são por usuário (Settings)
  ou variável de ambiente. O desktop é um cliente público (PKCE, sem client
  secret).
- **Não execute conteúdo de modpack na importação.** Valide hashes (SHA-1
  via `sha1_file`, MD5 via `md5_file`, ambos em
  `crates/download-manager/src/lib.rs`) e rejeite path traversal: a
  extração de ZIP (`crates/modpack-manager/src/zip.rs`) limita entradas,
  tamanho total, tamanho por entrada e taxa de expansão
  (`MAX_ENTRIES`, `MAX_TOTAL_UNCOMPRESSED_BYTES`,
  `MAX_ENTRY_UNCOMPRESSED_BYTES`, `MAX_EXPANSION_RATIO`), e
  `ModpackFileRef.path` nunca escapa do diretório do jogo. Arquivo sem hash
  nenhum é instalado como `unverified` (nunca apresentado como verificado).
- **Frontend:** dados reais ou ausência honesta, nunca dado fictício; textos
  em pt-BR; tema escuro com acento roxo, conforme o mockup de referência
  (ver `README.md`).
