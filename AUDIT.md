# Auditoria técnica — Stratus Launcher

- **Data:** 2026-12-05 (~07:00 -03)
- **Escopo:** `~/workspace/aether-launcher/` (Rust + Tauri 2 + React + TypeScript), planejamento em `~/workspace/aether-launcher-planning/aether-launcher-planning/` (doc 14 v1.1 = mockup oficial)
- **Método:** SOMENTE LEITURA. Nenhum arquivo de código foi alterado. Comandos de verificação executados: `cargo test`, `cargo fmt --check`, `cargo clippy`, `npm run build` (este último regenerou `frontend/dist/`, artefato de build, não código-fonte). Auditoria feita em 3 frentes paralelas + verificações próprias do coordenador. Referência externa consultada somente para arbitragem de protocolo: PrismLauncher (`github.com/PrismLauncher/PrismLauncher`, clones só-leitura em `/tmp`, nada copiado); onde Prism e Stratus divergem, o veredito segue a spec oficial (Mojang/Microsoft/Forge), não o Prism.
- **Estado alegado no README (antes da auditoria):** Fases 1–8 + extra de compartilhamento concluídos; 203 testes Rust passando (4 ignorados); frontend build passando.

## Auditoria 2026-12-08 (concluída)

- **Data:** 2026-12-08 (~01:06–01:26 -03)
- **Escopo:** re-auditoria completa do repositório no head remoto `4a3b0365` (commit 68, v0.1.68) — durante o trabalho o head avançou para `09f2138e` (commit 69, v0.1.69, só `README.md`) e depois para `484ff077` (commit 70, v0.1.70, só `README.md`, versão simples). Esta seção registra **somente a área Documentação/Release**; as demais áreas foram consolidadas pelo coordenador ao final (ver "Resultados das demais áreas — consolidados pelo coordenador" abaixo).
- **Método:** leitura e verificação de cada documento contra o código atual; edição local de `.github/workflows/release.yml` e dos docs da área (nenhum push, nada enviado ao GitHub — workflows só vão via git no Windows; `README.md` não foi tocado, outro agente o reescreve). Nenhum token/segredo em arquivos; nenhum endpoint inventado; nada do PrismLauncher copiado.
- **Estado da árvore durante a verificação:** outros trabalhadores da auditoria estavam editando a mesma árvore ao mesmo tempo (arquivos de `auth-manager`, `instance-manager`, `modpack-manager`, provedores e frontend com mtime de 2026-12-08 ~01:00–01:15 -03). Vereditos abaixo que dependem de compilar/testar a árvore valem para o instante verificado, não para a árvore final — ver REL-8.

### Achados e correções — Documentação/Release

| ID | Status | Evidência |
|---|---|---|
| REL-1 | ✅ corrigido | `release.yml` não tinha gate de testes: uma tag publicava binários sem que nenhum teste tivesse rodado no workflow (só o CI, com `continue-on-error` no passo de teste do `build.yml`). Adicionado o job `test` (Linux `ubuntu-24.04`, antes dos builds): `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `npm run build`; `build` agora tem `needs: [prepare, test]` e o gate não tem `continue-on-error` — teste falho = nada publicado. |
| REL-2 | ✅ corrigido | Nenhum checksum dos artefatos publicados. O job `release` agora gera um `.sha256` ao lado de cada binário (`sha256sum`, dos bytes exatos baixados para publicar) e o `files:` do `action-gh-release` inclui `artifacts/**/*.sha256`. Snippet testado localmente com 5 arquivos fictícios (exe, msi, nsis-setup, deb, AppImage): 5 `.sha256` gerados e `sha256sum -c` OK. |
| REL-3 | ✅ corrigido | `docs/RELEASING.md` desatualizado em 3 pontos: (a) dizia "o repositório é privado" — é **público desde 2026-12-07** (confirmado: a página de releases carrega sem login, com a v0.1.65 publicada); (b) dizia que o workflow "não roda testes" — agora roda (REL-1); (c) sem versão corrente. Atualizado: público, versão atual 0.1.69 / próxima tag `v0.1.69`, tabela de jobs com `test` e `.sha256`, seção de anexos com como verificar o checksum, troubleshooting de falha do gate, dispatch menciona o gate. Versão vem da tag via `scripts/set-version.mjs` — conferido que o workflow o chama antes do build e que o script grava os 3 arquivos (`tauri.conf.json`, `package.json`, `Cargo.toml` `[workspace.package]`). |
| REL-4 | ✅ corrigido | `SHARE_CODE_SPEC.md` descrevia só o formato v1 (e "overrides NÃO vão no código"). Reescrito para o formato v2 vigente: `STRATUS2-`, bzip2-9 (26,5 KiB medidos num fixture de 442 KiB de JSON), `overrides[]` de `config/`/`defaultconfigs/`/`scripts/`/`kubejs/` (máx. 500, 256 KiB/arquivo), teto de JSON 4 MiB, `include_overrides` (padrão `true`, checkbox na UI), erro acionável acima do teto, validação na decodificação (codec por prefixo, `format_version` de acordo com o prefixo, HTTPS obrigatório nas URLs, SHA-1 conferido nos overrides), e a implementação real (`encode_share_code_v2`, `encode_share_code_for_record`, `write_share_overrides`, `parsed_modpack_from_share_code`, `source = "share-code"`). Tudo conferido em `crates/modpack-manager/src/share.rs`. |
| REL-5 | ✅ corrigido | `AUTH_MICROSOFT.md`: valores conferidos um a um em `crates/auth-manager/src/config.rs` — client ID `3f7878b8-…`, escopo, endpoints `consumers`, redirect loopback, redirect legado — todos idênticos ao documento. Desatualizado só o passo da aprovação: adicionada nota de 2026-12-08 (formulário enviado 2026-12-05; logs no Windows indicam aprovação — "account added" 6×, último 2026-12-06 12:46 -03; confirmação do usuário/e-mail da Mojang ainda pendente; 403 futuro continua explicado por esta seção). Verificados também: timeout do login pendente 10 min (`PENDING_LOGIN_TIMEOUT`), página "Login concluído" do loopback, `expired_token`/`access_denied` como terminais no device code, `slow_down` +5 s, redirect do XErr chegando ao usuário. |
| REL-6 | ✅ corrigido | `docs/EXTENDING.md` com 4 desatualizações: (a) `SearchFilters` omitia o campo `offset` (paginação) — adicionado; (b) §2.5 mandava estender o tipo `Provider` em `Modpacks.tsx` — o tipo (`ModpackProvider`) e `PROVIDER_LABELS`/`PROVIDER_ORDER` vivem em `frontend/src/components/common/providers.ts` (`Modpacks.tsx` só importa); (c) §2.8 (share code) não mencionava os overrides do v2 — adicionado; (d) §3.5 afirmava que "não existe infraestrutura de i18n" — existe desde 2026-12-07 (`frontend/src/i18n/`, 4 locales: pt-BR, en-US, es-ES, fr-FR; aplica na hora ao salvar, sem reinício). O resto conferido e correto: tabela de crates (21), edition 2024 / Rust 1.85, trait `ModpackProvider` (incl. defaults `install_manifest`/`versions_by_hash`), pontos de registro dos provedores (`instance_manager.rs:114` e `lib.rs:164`), `CURSEFORGE_API_KEY_ENV`, seções do `AppConfig`. |
| REL-7 | ⚠️ observação (outra área) | `build.yml` continua com `continue-on-error: true` no passo de teste, com o comentário citando a race do `forge_install_via_prism_meta` (job concluído antes da remoção do staging). A race **foi corrigida no código** (`crates/instance-manager/src/loader.rs`: o staging é removido *antes* de `jobs.complete`). A remoção do `continue-on-error` é da área de CI — `build.yml` não foi tocado aqui, por pertencer a outro trabalhador. |
| REL-8 | ❌ bloqueador observado (não é desta área) | **A árvore não estava verde no instante verificado (2026-12-08 ~01:15–01:25 -03):** outro trabalhador da auditoria está no meio dos upgrades de dependências (A-8) — `Cargo.toml` já diz `zip = "9"` e `rusqlite = "0.41"` (com `libsqlite3-sys` 0.39.1 no lock), e os arquivos mudavam durante a verificação. Linha do tempo observada: ~01:15 `cargo test -p auth-manager` nem compilava (`crates/modpack-manager/src/zip.rs`, 5 erros contra o `zip` 9.9.0 — `entry.name()` agora devolve `Result`); ~01:18 `cargo check --workspace --exclude stratus-launcher-desktop` falhava no build script do `libsqlite3-sys v0.39.1`; ~01:22 `cargo check -p modpack-manager` já passava sem erros (o outro trabalhador corrigiu o `zip.rs` no meio tempo). Consequência direta para esta área: **o gate de testes (REL-1) está correto no desenho, mas não foi validado verde** — nenhum `cargo test --workspace` completo passou com a árvore neste estado, e a primeira release pós-auditoria só pode ser cortada depois que a árvore voltar a compilar e os testes passarem. Numa run completa anterior 2 testes de `auth-manager` falharam (`xsts_uhs_mismatch_is_rejected`, `xsts_xerr_is_explained`), mas a árvore estava sob edição concorrente e as linhas do panic não batiam com o arquivo atual (binário de teste possivelmente desatualizado) — **não confirmado como regressão**; a área de testes/auth deve reconfirmar com a árvore estável. |
| REL-9 | ⚠️ parcial | Validação do `release.yml`: parse YAML OK (PyYAML; jobs `prepare`/`test`/`build`/`release`, `build needs [prepare, test]` conferido); snippet de checksum testado localmente (REL-2); revisão manual completa do arquivo. `actionlint` **não disponível** neste VM (não instalado) — não houve validação de schema de Actions além do parse YAML + revisão. Validação ao vivo (dispatch real) pendente — ver abaixo. |

### O que só pode ser validado no Windows / ao vivo

- **Primeiro dispatch/release real com o workflow novo** (via git no Windows, pois o GitHub App não escreve `.github/workflows/`): o job `test` tem que passar no runner (o `cargo test --workspace` lá inclui o crate do desktop, que não compila neste VM — as dependências de sistema do Tauri são instaladas no job, como no `build.yml`); os builds Windows + Linux; os `.sha256` publicados ao lado dos binários; a release criada (rascunho no dispatch, publicada na tag).
- **`release.bat` → tag `v0.1.69`** no Windows (depois do `git pull`): confirma que o cálculo da versão pelo número de commits bate com o head e que a tag dispara o workflow.
- **`set-version.mjs` em checkout CRLF no Windows**: o script já trata CRLF (correção `a2e401db`), mas a última release real (v0.1.65) foi cortada antes do gate; o primeiro build com o workflow novo é o teste vivo dessa correção junto com o gate.
- **Login Microsoft ao vivo (AU-1, externo)**: continua pendente de máquina com navegador/keyring e da confirmação do usuário sobre a aprovação da API (REL-5).

### Resultados das demais áreas — consolidados pelo coordenador

Base: head remoto `4a3b0365` (commit 68, v0.1.68; suite 577 passed, 0 failed, 6 ignored). Durante o trabalho o head remoto avançou só com `README.md`: `09f2138e` (commit 69, README longo) e `484ff077` (commit 70, v0.1.70, README simples) — nenhuma mudança de código veio do remoto. Oito trabalhadores em paralelo, com arquivos delimitados por área; as edições concorrentes na mesma árvore causaram falhas transitórias de build/teste durante a rodada (locks do `target/`, `Cargo.lock` mudando no meio de runs) — os números finais abaixo são da bateria do coordenador sobre a árvore estabilizada, não dos instantes intermediários. Nada foi enviado ao GitHub. Contas offline **não** foram implementadas (aprovadas só após a auditoria); `Account.account_type` segue `String` livre (hoje `"microsoft"`), sem validação nova que bloqueie a extensão.

#### Testes/CI (CI-1–CI-5)

| ID | Status | Evidência |
|---|---|---|
| CI-1 | ✅ corrigido | Race job-concluído-antes-da-limpeza-do-staging: o lado do loader já estava corrigido; a race **ainda existia no install Vanilla** (`install.rs`: `install_steps` marcava `Completed` e só depois `run_inner` removia o staging). Corrigido com o mesmo padrão do loader (remoção dentro de `install_steps`, antes de `jobs.complete`); staging preservado em falha/cancelamento. |
| CI-2 | ✅ corrigido | Fake-Java `#!/bin/sh` não roda no Windows: novo `crates/instance-manager/tests/support/fake_java.rs` compila um programinha Rust com `rustc` em tempo de teste (versão via `FAKE_JAVA_VERSION`, cache por versão+hash, rename atômico); removidos os `#[cfg(unix)]` dos testes `launch_downloads_missing_java_runtime` e `launch_189_downloads_java_8_not_java_17` e os `--skip` do passo Windows. |
| CI-3 | ✅ corrigido | `continue-on-error: true` removido dos dois passos de teste em `.github/workflows/build.yml` (nenhuma ocorrência restante no arquivo); o pipeline volta a falhar quando testes falham. |
| CI-4 | ✅ verificado | Suite completa no instante do trabalhador: **614 passed, 0 failed, 6 ignored** (64 suites); `forge_install_via_prism_meta` 3×, `install_vanilla_happy_path` 3×; clippy limpo, fmt limpo, harness `cargo check` OK. |
| CI-5 | ⚠️ follow-up | `crates/launch-engine/tests/launch_fake_java.rs` segue `#![cfg(unix)]` (não bloqueia o CI; portar para o fake compilado é follow-up). O warning `unused dependency sha1` em `mod-manager` foi resolvido pelo coordenador (CO-4). |

#### Segurança/dependências (DEP-1–DEP-5)

| ID | Status | Evidência |
|---|---|---|
| DEP-1 | ✅ corrigido | `cargo audit` (0.23.0): **9 vulnerabilidades + 4 "unmaintained" → 0 vulnerabilidades** (597 deps). Antes: `libsqlite3-sys` 0.35.0 (RUSTSEC-2026-0459), `serde_json` 1.0.154 (0649/0650, novos desde 2026-12-05), `zip` 4.6.1 (6 advisories, incl. 0369 crítica 9.1). Logs em `~/workspace/audit-before-2026-12-08.txt` e `audit-after-2026-12-08.txt`. |
| DEP-2 | ✅ corrigido | `zip` 4.6.1→**9.9.0**, `rusqlite` 0.37.0→**0.41.1** (`libsqlite3-sys` 0.35.0→**0.39.1**), `serde_json` 1.0.154→**1.0.157**, `keyring` 3.6.3→**4.2.0** (zbus 4.4→5.19, zvariant 4.2→5.15.1), `sha1` 0.10.7→**0.11.0**. Quebra de API do zip 9 (`ZipFile::name()` agora `Result`) ajustada em 9 call sites (`modpack-manager/zip.rs`, `library-resolver`, `mod-manager/resources.rs` e `backup.rs`) — nome inválido vira arquivo inválido, sem remover funcionalidade. `rusqlite` 0.41 não exigiu mudança de API. |
| DEP-3 | ⚠️ parcial | **4 "unmaintained" restantes, sem correção aplicável nesta rodada:** `chrono` 0.4.45 (sem fix disponível; trocar a biblioteca de datas é blast radius enorme — mantido e documentado, risco baixo, sem CVE); `zbus_names`/`zvariant`/`zvariant_derive` 5.x (sinalizados em todas as 5.x porque o upstream fundiu o desenvolvimento no `zbus` 6; nenhum keyring/secret-service usa zbus 6 hoje). A única eliminação seria trocar o backend Linux do keyring para libdbus — **não aplicado**: muda o cofre de tokens no Linux e é decisão de comportamento de auth. Recomendação: não fazer agora. |
| DEP-4 | ✅ corrigido | Duplicatas alinhadas: `sha2` só 0.11.3, `rand` só 0.10.4, `sha1` só 0.11.0 (`dbus-secret-service` removido do lock). `cargo clippy --all-targets --all-features` é no-op aqui (nenhum crate define `[features]`); com `--exclude stratus-launcher-desktop`, limpo. Não atualizados de propósito: `rusqlite` 0.43, `dirs` 7, `sysinfo` 0.40.5 (majors sem motivo de segurança); `tauri` 2.13.0 já é o último 2.x. |
| DEP-5 | ⚠️ validação Windows | `keyring` 4 no Windows (login novo + restart + `cmdkey`), `zip` 9 (import/export de modpacks), `rusqlite` 0.41 (operações de DB) e `libsqlite3-sys` 0.39 (compila C no Windows via `bundled`) só se provam no Windows/`build-all.bat`. |

#### Autenticação Microsoft (AU-7–AU-11; AU-1–AU-6 re-verificados)

| ID | Status | Evidência |
|---|---|---|
| AU-1 | ❌ externo | Segue sem validação ao vivo: fluxo só existe contra fixtures; nenhuma chamada real a token/Xbox/XSTS/Minecraft. Documentado em `flow.rs` (o que só o login real prova). Depende de aprovação da API + máquina com navegador/keyring. |
| AU-2 | ✅ já estava | Refresh sem `refresh_token` rotacionado já aceito (`require_refresh=false`); teste `refresh_without_rotated_token_keeps_old_token` passa. |
| AU-3 | ✅ já estava + endurecido | `state` validado no servidor loopback (só o 1º callback válido; `state` não vai ao frontend). Endurecido: o redirect de erro OAuth agora é detectado pela query (`error=` presente), não pelo texto da mensagem. |
| AU-4 | ✅ já estava | `Debug` manual com `<redacted>`; varredura de todos os `debug!/info!/warn!` do crate: nenhum loga token, código, verifier ou `device_code`. |
| AU-5 | ✅ corrigido | (a) header **`x-xbl-contract-version: 1` adicionado** em `xbox_live()` e `xsts()` — evidência nova: a doc oficial da Microsoft (Learn, "Xbox services sign-in for title websites") o especifica nos dois endpoints; só o teste ao vivo confirma de ponta a ponta. (b) igualdade de `uhs` já estava. (c) mapa XErr já estava (6236≠6237). (d) `Redirect` do XErr **agora é exibido** ao usuário como ação, só se for URL `https:` sem espaços/markup (`is_safe_redirect_url` + teste). |
| AU-6 | ✅ já estava | UUID conferido no refresh antes de guardar token rotacionado; `remove_account` persiste antes de apagar o keyring; `store_login` persiste antes de cachear a sessão; `AccountsFile` com `flatten`/migração/backup. |
| AU-7 | ✅ corrigido | Erros de auth voltados ao usuário traduzidos para pt-BR (variantes de `error.rs` + mensagens de `flow.rs`, `pkce.rs`, `accounts.rs`, `device_code.rs`, `store.rs`, `models.rs`, `loopback.rs`); logs seguem em inglês. Testes com textos em inglês atualizados. |
| AU-8 | ✅ corrigido (coordenador) | **D-2 resíduo:** `AuthFlow::new` construía o client reqwest sem política de redirect (https→http permitido). Adicionada a mesma política https-only dos demais clients (com exceção para redirect loopback `http://`, para os fixtures); `new_with_plain_client` tenta o builder com a política antes do fallback `Client::new()`; teste novo `redirect_policy_stops_http_downgrade_but_follows_loopback`. |

#### Gerenciamento/inicialização do Minecraft (L-1–L-6; D-1–D-12 re-verificados)

| ID | Status | Evidência |
|---|---|---|
| L-1 | ✅ corrigido | Hook Technic implementado em `prepare_manifest_import` (zip inspecionado após o download, antes de criar a instância; só preenche loader que o manifesto não declara; versão passa por `is_valid_loader_version`). Teste e2e `import_technic_single_zip_detects_loader_from_archive` (Fabric 0.16.9 detectado, record e extração conferidos). |
| L-2 | ✅ corrigido | F-1/F-2 (resíduos D-2/D-3): `java-runtime` construía client sem política de redirect (corrigido) e `get_bytes` usava `response.bytes()` sem teto (agora teto 16 MiB em chunks + fail-fast por `content_length`). |
| L-3 | ✅ corrigido | F-3/F-4/F-5 (resíduos D-1): `validate_artifact` só rejeitava `..` (`/tmp/evil.jar`, `C:\evil.jar`, `a\b\c.jar` passavam; `Path::join` com absoluto descarta o root); coordenadas Maven sem validação (`..:x:1` escapava o libraries root); **crítica F-5:** versão de loader sem validação — `profile_id` vai para caminhos e `remove_loader` faz `remove_dir_all` no diretório resultante (`1.21.1-forge-../../..` resolvia para `<data-root>/meta`). Novo `is_valid_loader_version` + guarda em `install_loader`/`remove_loader`/`validate_loader` (cobre import de modpack). Testes com versão envenenada no SQLite provam que `meta/` sobrevive. |
| L-4 | ✅ corrigido | F-6 (S-2): blocklist de args não confiáveis bloqueava `-Djava.library.path` mas não `-Dorg.lwjgl.librarypath`, `-Djna.library.path`, `-Djava.ext.dirs`, `-Djava.endorsed.dirs` — mesmo buraco de redirecionamento de carregamento nativo/código via share code/modpack. Estendida em `launcher-core/src/instance.rs` (só afeta args não confiáveis). |
| L-5 | ⚠️ limitação conhecida | **D-5 diverge do AUDIT.md §5:** o AUDIT afirma que `promote_staging` "limpa o diretório-alvo antes do merge", mas o código atual (`promote_shared_staging`) explicitamente **não** limpa nada — justificativa documentada (roots compartilhados; limpar apagaria arquivos de outra instância possivelmente com jogo rodando). Arquivos obsoletos no alvo (sobretudo natives) podem sobreviver. **Decidido não alterar** (o risco de limpar dir compartilhado com jogo rodando é maior que o resíduo); natives em staging são limpos antes da extração (`clear_natives_dir`, com guarda anti-symlink). |
| L-6 | ✅ corrigido (coordenador) | Forge universal ≤1.12.2 com versão desconhecida (`bin/modpack.jar` presente, `as_loader()` → `None`) **não instala mais como Vanilla em silêncio**: o import falha com erro acionável em pt-BR (ver CO-1). |
| — | ✅ verificado | D-4 (staging revalidado por hash/tamanho, natives re-extraídos), D-6 (limites anti-zip-bomb em `extract_natives`), D-7 (`unverified` persistido), D-8 (java-runtime completo), D-9 (tetos de alocação), D-10 (Meta PrismLauncher, sem instalador; `verify_loader_install` compara `mainClass`), D-11 (loader falho no import: decisão documentada, erro em `loader_install_error` e na UI), D-12 (links no `modlist.html`). Download-manager (resume 206/416, retry, backoff, `.part` + rename atômico), launch-engine (vetor de args, nunca shell; cadeia 1.8.9; SIGTERM + SIGKILL após 5 s) re-verificados e sólidos. |

#### Formato STRATUS2 (SH-1–SH-6)

| ID | Status | Evidência |
|---|---|---|
| SH-1 | ✅ corrigido (alta) | **Bypass de traversal no Windows via espaço/ponto final** em `validate_relative_path` (função compartilhada: overrides, downloads de mods, extração ZIP): `config/.. /.. /evil.toml`, `config/.. ./evil.toml` e `config/.../evil.toml` passavam (sem `..` literal) mas o Windows remove espaços/pontos finais de cada componente e escapa do game dir. Fix: rejeitar segmento cujo `trim_end_matches([' ', '.'])` resulte em vazio, `.` ou `..`. |
| SH-2 | ✅ corrigido (média) | **Spoof de host loopback** em `is_https_url`: `starts_with("http://127.0.0.1")` aceitava `http://127.0.0.1.evil.com/...` (HTTP puro para host de atacante, burlando D-13-S2). Fix: parse da authority; host precisa ser exatamente `127.0.0.1`, `localhost` ou `::1` (com `:porta` opcional, userinfo descartado). |
| SH-3 | ✅ corrigido | Paths duplicados em `files` e `overrides` agora são rejeitados (antes o último vencia em silêncio). |
| SH-4 | ✅ corrigido | Raiz de override com symlink (`game_dir/config` → fora) era seguida pelo `read_dir`, embutindo arquivos externos no código. Agora a raiz com symlink é pulada e listada em `skipped`. |
| SH-5 | ✅ corrigido | Escrita sem contenção symlink-aware: só havia validação léxica; um symlink pré-existente num componente intermediário seria seguido por `create_dir_all`/`fs::write`. Agora `create_dir_all(game_dir)` + canonicalização do game dir e do pai de cada destino (precisa estar contido), recusa de symlink no destino final, além do `starts_with(game_dir)` léxico. |
| SH-6 | ✅ corrigido | Nomes de dispositivo reservados do Windows (`config/nul.toml`, `con.toml`, `aux.toml`, `com1.toml`) passavam; no Windows o NUL descarta a escrita silenciosamente. Rejeitados `CON/PRN/AUX/NUL/COM1-9/LPT1-9` (qualquer case/extensão); near-misses (`console.toml`, `com10.jar`, `jei.`) seguem aceitos. |
| — | ✅ verificado | Descompressão limitada (`.take(max+1)`, sem zip-bomb; teste de bomba de ~4,3 MiB); SHA-1 dos overrides conferido no decode **e** na escrita; D-13 S1/S3 como decisões documentadas, S2 confirmado; symlink pulado na coleta e na extração ZIP; conteúdo não-UTF8 como bytes opacos; nada executado; compat v1/v2 preservada (prefixo seleciona o codec; **formato não mudou**, nenhum código v2 gerado foi invalidado). 9 testes adversariais novos. |

#### Provedores (PR-1–PR-5)

| ID | Status | Evidência |
|---|---|---|
| PR-1 | ✅ corrigido | **FTB:** busca com filtro retornava páginas curtas/vazias (fatiava ids e filtrava depois) — agora busca manifestos em lotes de 20 até encher a página filtrada (teto `MAX_SEARCH_MANIFEST_FETCHES = 100`); `get_versions` devolvia ordem crescente da API — agora newest-first (`updated` desc); `date_published` era epoch cru (`"1700000000"`) — agora RFC 3339 (`epoch_to_rfc3339`, std puro); 429 virou erro `Provider` claro. **Legacy VIÁVEL e já funciona pela API atual:** o feed XML antigo está morto (404) e o Neptune foi descomissionado, mas a API atual serve os packs legacy com o mesmo shape, marcados `meta.isLegacy: true` (verificado ao vivo: `/public/modpack/all` → 95 packs; `/public/modpack/35` Revelation → `isLegacy: true`). O provider lê `meta.isLegacy` e expõe `ModpackSummary.legacy` (novo campo, `#[serde(default)]`). |
| PR-2 | ✅ corrigido | **Technic ZIP→Vanilla (grave):** causa raiz reproduzida — a API da Platform não informa loader para packs sem Solder; `install_manifest` devolvia `loader: None` e o import criava instância Vanilla, extraindo o zip por cima (o `bin/modpack.jar` ficava inerte). Correção: `inspect_technic_zip_file` + `TechnicZipLoader`/`as_loader()` + `parse_technic_version_json`/`parse_forge_install_profile` (`bin/version.json` tem prioridade; senão `bin/modpack.jar` → Forge; sem nenhum → `loader: None`); hook aplicado em `prepare_manifest_import` (L-1); Forge universal sem versão → falha honesta (CO-1). Nada é extraído nem executado na inspeção; symlink ignorado; lixo rejeitado. |
| PR-3 | ✅ corrigido | **ATLauncher:** `RateLimiter` com intervalo mínimo de **1 s entre requisições** (limite documentado: 60 req/min), compartilhado por clones via `Arc<Mutex<Instant>>`; 429 retenta até 3× honrando `Retry-After` (teto 60 s, fallback 1 s); busca local token-AND + safeName no haystack + ranking (nome antes de descrição); respostas incompletas sem pânico (pack sem `safeName` pulado; `published` aceita float). |
| PR-4 | ✅ corrigido | **Modrinth:** paginação correta; 429 virou erro `Provider` claro. **CurseForge:** `ModResponse.data`/`ModFileResponse.data` obrigatórios — um 200 com `"data": null` falhava a desserialização com erro opaco; agora vira `NotFound`. |
| PR-5 | ⚠️ futuro | Resolução CurseForge é sequencial (1 request/arquivo); possível endpoint em lote (`POST /v1/mods/files`) **não verificado** na doc oficial — otimização futura, não implementada sem confirmação. |

#### Frontend/Tauri (FE-1–FE-4)

| ID | Status | Evidência |
|---|---|---|
| FE-1 | ✅ corrigido | **`completeAccountLogin` era código morto e foi removido:** o wrapper em `tauri.ts` invocava `complete_account_login`, que não existe no backend (zero ocorrências em `apps/` e `crates/`, ausente do `invoke_handler`) e nunca era chamado. O fluxo real é o loopback (`begin_account_login` → `finish_account_login` + `cancel_account_login`). **Contagem após a correção: 89 comandos no `invoke_handler` × 89 wrappers em `tauri.ts` — 1:1, zero órfãos.** |
| FE-2 | ✅ corrigido | `LoginStartDto.state` removido do TS (o Rust só envia `api_version` + `auth_url`; o `state` é validado no servidor loopback e nunca cruza o IPC); helper `invokeErrorCode` sem uso removido. DTOs conferidos campo a campo (37 DTOs): só essa divergência. |
| FE-3 | ✅ corrigido | Flicker de skeletons (refresh por evento colocava `status="loading"` — agora silencioso); dedup de leituras simultâneas em voo (`dedupRead` em `getInstances`/`getDownloadJobs`/`getGameVersions`); único `alert()` do frontend trocado por erro inline (`jobs.cancel_error`, 4 locales); `catch` no cancelamento da `DownloadBar`; export do menu de contexto honra o provedor de origem (`curseforge` → formato CurseForge, antes sempre `.mrpack`). Zero `any` no TS; nenhuma tela mostra sucesso antes da confirmação do backend; identidade visual preservada. |
| FE-4 | ⚠️ follow-up | `ContentManager.tsx:215` acompanha "Atualizar todos" por polling `getDownloadJobs` a cada 1,5 s em vez dos eventos de job (funciona, redundante). `Accounts.tsx` classifica erro de auth por substring da mensagem porque `map_auth_err` colapsa tudo no código genérico `"auth"` — o ideal seria o backend emitir códigos distintos; fora do escopo desta rodada. |

#### Coordenador (CO-1–CO-5; decisões e fixes finais)

| ID | Status | Evidência |
|---|---|---|
| CO-1 | ✅ corrigido | **Decisão Forge universal (L-6):** import Technic com `bin/modpack.jar` presente e loader indeterminado **falha** com erro acionável em pt-BR ("este modpack Technic usa Forge, mas a versão do Forge não pôde ser determinada… veja a versão na página do modpack e instale-a manualmente numa instância {versão}"), em vez de instalar como Vanilla em silêncio. Teste `import_technic_single_zip_unknown_forge_version_fails` (nenhuma instância criada). |
| CO-2 | ✅ corrigido | D-2 resíduo em `auth-manager/src/flow.rs` (ver AU-8). |
| CO-3 | ✅ corrigido | **`host_str()` e `"::1"`:** `url::Url::host_str()` devolve o host IPv6 **com colchetes** (`"[::1]"`), então os 11 matches `Some("::1")` nas políticas de redirect/`check_url` de 9 crates **nunca casavam** IPv6 loopback (descoberto pelo teste novo do Technic, que falhava no caso `[::1]`). Corrigido para `Some("[::1]")` em `version-manager`, `download-manager`, `loader-manager/http.rs`, `provider-modrinth`, `provider-curseforge`, `java-runtime`, `provider-atlauncher`, `provider-ftb`, `provider-technic` (2×) e `auth-manager/flow.rs`. Efeito prático antes do fix: redirect/check para `http://[::1]` era recusado mesmo com `allow_insecure` (fail-closed, seguro, mas quebrava fixtures IPv6). |
| CO-4 | ✅ corrigido | Flake `java-manager::detect_with_fake_java_home` (diretório temporário fixo `stratus-java-test-home` colidia quando vários agentes/rodadas testavam em paralelo): os 5 diretórios fixos dos testes de `java-manager` agora incluem o PID do processo. Dependência `sha1` não usada em `mod-manager` removida (warning de manifesto). |
| CO-5 | ✅ corrigido | `check_url` do Technic usava prefix match (`starts_with("http://127.0.0.1")`, mesmo spoof do SH-2): agora parse do host exato via `reqwest::Url`; o ramo single-zip de `install_manifest` passa a usar `check_url` (mantendo o erro `Unsupported` original), o que também destrava o teste e2e com client real contra fixture server. Teste `check_url_rejects_loopback_prefix_spoof`. |

#### Validação final do coordenador (§12 do briefing)

Bateria rodada sobre a árvore estabilizada (todos os 8 trabalhadores concluídos + fixes CO-1–CO-5). Log completo: `~/workspace/audit-final-validation.log`; re-run de testes: `~/workspace/audit-test-rerun.log`.

| Comando | Resultado |
|---|---|
| `cargo fmt --all -- --check` | **FAIL na bateria, corrigido e re-verificado limpo**: 4 arquivos com diffs de formatação, todos meus (CO): `auth-manager/src/flow.rs` (ordem de imports + literal de struct), `instance-manager/tests/import_modpack.rs` (assert), `java-manager/src/lib.rs` (linhas longas do sufixo de PID), `provider-technic/src/lib.rs` (asserts do teste novo). `cargo fmt -p` nos 4 crates + re-check limpo. |
| `cargo check --workspace --exclude stratus-launcher-desktop` | **PASS** (exit 0) |
| `cargo clippy --workspace --exclude stratus-launcher-desktop --all-targets -- -D warnings` | **PASS** (exit 0, zero warnings) |
| `cargo test --workspace --exclude stratus-launcher-desktop` | **Bateria: 1 falha (flake, não regressão)** — `java-manager::managed_detection_ignores_system_java` (`system.len()` 0, esperado 1). O mesmo teste passou isolado (9/9) antes da bateria e passou no re-run completo. Causa provável: carga paralela do `cargo test --workspace` (1,5 CPU) — probe do fake `java` falhando transitoriamente; diretórios temporários já são únicos por PID (CO-4). **Re-run completo com saída integral: 621 passed, 0 failed, 6 ignored, 64 suites, EXIT 0.** Baseline no head `4a3b0365`: 577 passed — +44 testes líquidos na auditoria. |
| `cargo audit` | **PASS** (exit 0): **0 vulnerabilidades**; 4 avisos "unmaintained" (chrono + zbus_names/zvariant/zvariant_derive — ver DEP-3) |
| `npm run build` (frontend) | **PASS** (exit 0; só o warning de chunk size do Vite) |
| `node frontend/scripts/check-i18n.mjs` | **PASS**: 4 locales, 693 chaves em pt-BR |
| Harness desktop (`~/workspace/aether-desktop-typecheck/`) | `cargo check` PASS, `cargo clippy --all-targets -- -D warnings` PASS, `cargo test --lib` **3 passed** |

**Não executado aqui (requer Windows/ao vivo):** login Microsoft real (AU-1), abrir o jogo 1.8.9/1.12.2, installs reais de Forge/NeoForge, persistência do keyring 4 (`cmdkey`), import/export com zip 9, operações de DB com rusqlite 0.41, primeiro dispatch do `release.yml` novo (gate + `.sha256`), install de pack FTB Legacy e Technic real, header `x-xbl-contract-version: 1` contra a Xbox Live real. Ver a lista de validação Windows no relatório final.

## Correções aplicadas (2026-12-05, após a auditoria)

Rodada de estabilização executada em 2026-12-05 (~07:06–12:00 -03) em
ondas coordenadas, na ordem da §10, sem funcionalidades novas além
das decisões abaixo. Nenhum código do PrismLauncher foi copiado
(consulta como referência de protocolo apenas). Contagem final:
**51 corrigidos, 5 parciais, 1 não corrigido (AU-1, externo)**.

### Resultado verificado após as correções

| Comando | Resultado |
|---|---|
| `cargo test --workspace --exclude stratus-launcher-desktop` | **283 passando, 0 falhando, 5 ignorados** (baseline da auditoria: 203/0/4; +80 testes) |
| `cargo fmt --check` (crates tocados) | PASS |
| `cargo clippy --workspace --exclude stratus-launcher-desktop --all-targets` | **0 erros, 0 warnings** (eram 12) |
| `npm run build` (frontend) | PASS (`tsc -b && vite build`, 1612 módulos) |
| Typecheck do desktop (harness, B-1) | PASS — `commands/mod.rs` + `dto.rs` + `state.rs` compilam contra os crates reais num crate temporário (`/tmp/aether-desktop-typecheck/`, `CARGO_TARGET_DIR` no disco persistente); o `cargo check -p stratus-launcher-desktop` real continua bloqueado pelo ambiente (ver B-1) |
| `cargo audit` (A-8) | Rodado (cargo-audit 0.23.0, 590 deps): **7 vulnerabilidades** + 4 avisos de "unmaintained" (ver A-8) |
| Comandos Tauri registrados | **58** (53 da auditoria + `get_config`, `update_config`, `list_java_runtimes`, `install_java_runtime`, `install_java_runtime_for_instance`) |

### Decisões finais (revogam as "Decisões a confirmar" da §10)
- **Forge/NeoForge:** instalação automática via **Meta do PrismLauncher** (`https://meta.prismlauncher.org/v1/`, pacotes `net.minecraftforge` / `net.neoforged`), **sem baixar nem executar o instalador oficial**. Bibliotecas vêm do Maven oficial com SHA-1/tamanho; falha honesta se o Meta estiver fora do ar (sem fallback para instalador). O pedido do Forge para não automatizar o instalador é atendido por construção. Apoio ao projeto: https://www.patreon.com/LexManos/ — registrado no README.
- **Java runtimes:** download automático **implementado** (novo crate `java-runtime`, índice público da Mojang); seleção manual continua existindo e prioritária; o lançamento nunca baixa implicitamente.
- **Comandos órfãos / Settings:** **ligados na UI** (não removidos); Settings com `get_config`/`update_config` reais e seção de runtimes Java.
- **Fonte da verdade:** **`instance.json`**, SQLite como índice, com reconciliação na startup.

### OAuth Loopback (2026-12-05, após a estabilização)

O login manual (colar a URL de retorno do redirect nativo) foi
substituído por **OAuth loopback**: servidor HTTP temporário em
`127.0.0.1` com porta efêmera, redirect `http://localhost:<porta>`
(registrado no Entra desde 2026-12-05 ~12:04; nenhuma mudança no
portal foi necessária), PKCE S256 + `state` preservados. O
redirect nativo continua registrado no Entra só para versões
antigas. A checagem de `state` do AU-3 mudou de lugar — passou
do `complete_login` (removido) para o servidor loopback, que
ignora callbacks com `state` errado e só aceita o primeiro
callback válido. Comandos Tauri: `complete_account_login`
removido; `finish_account_login` (aguarda o callback e roda a
cadeia) e `cancel_account_login` adicionados (**59 comandos** no
total). Abertura do navegador no Windows usa `rundll32
url.dll,FileProtocolHandler` (trazido do `main`, commit
`5d872eb6`): o `cmd /C start` antigo truncava a URL de
autorização nos `&` e continua relevante, porque o loopback
também abre a URL no navegador. Também reconciliados do `main`:
`tauri.conf.json` (`frontendDist` na raiz do repo), remoção do
feature `protocol-asset`, `use tauri::Manager;` em `lib.rs`,
fixture `install_java_runtime.rs` — com uma correção: o fixture
do `main` servia `bin/java.exe` até no Linux, o que quebrava o
teste aqui; o manifesto agora é condicional por plataforma
(`bin/java.exe` no Windows, `bin/java` + symlink fora dele).
Ícones placeholder em `apps/desktop/icons/` foram gerados
localmente (o commit do Windows os criou como binários, que o
conector não transfere como texto).

| Comando | Resultado |
|---|---|
| `cargo test --workspace --exclude stratus-launcher-desktop` | **295 passando, 0 falhando, 5 ignorados** (eram 283; +12 testes: 10 do servidor loopback, 1 de redirect por tentativa, 1 do comando de abertura do navegador) |
| `cargo fmt --check` | PASS |
| `cargo clippy --workspace --exclude stratus-launcher-desktop --all-targets` | **0 erros, 0 warnings** |
| `npm run build` (frontend) | PASS (`tsc -b && vite build`, 1613 módulos) |
| Typecheck do desktop (harness) | PASS — `commands/mod.rs` + `dto.rs` + `state.rs` + `events/mod.rs` compilados contra os crates reais num crate temporário com stub mínimo do Tauri (`~/workspace/aether-desktop-typecheck/`); o `cargo check -p stratus-launcher-desktop` real continua bloqueado pelo ambiente (ver B-1) |
| Comandos Tauri registrados | **59** (58 − `complete_account_login` + `finish_account_login` + `cancel_account_login`) |

### Status por achado
Legenda: ✅ corrigido · ⚠️ parcial · ❌ não corrigido. S-1–S-8 são os mesmos achados de D-1/S-2/D-2/D-3/D-6/D-7/AU-3/D-9 (ver §7); só S-9/S-10/S-11 têm linha própria.

| ID | Status | Evidência |
|---|---|---|
| B-1 | ⚠️ parcial | Harness passou (3ª vez, com `commands/mod.rs`, `dto.rs`, `state.rs` atualizados); `cargo check -p stratus-launcher-desktop` real continua falhando no VM (`gdk-3.0` ausente; apt travado por conflito `libzstd1+hatch2` vs `libzstd1` stock — correção para o dono do VM: `apt-get install --allow-downgrades libzstd1=1.5.5+dfsg2-2build1.1` e depois as deps do Tauri 2). Não prova a macro `#[tauri::command]`, o `invoke_handler` nem o `lib.rs`. |
| A-1 | ✅ | `modpack-manager/src/zip.rs`: `is_dir()` antes da validação; teste com entrada de diretório. |
| A-2 | ✅ | `download-manager/src/lib.rs`: docs dizem "1 tentativa inicial + 3 retries (4 no total)". |
| A-3 | ✅ | 12 → 0 warnings (`cargo clippy --workspace --exclude stratus-launcher-desktop --all-targets`). |
| A-4 | ✅ | `read_zip_entry` + `MAX_ZIP_ENTRY_READ_BYTES` + teste removidos de `library-resolver/src/lib.rs`. |
| A-5 | ✅ | `sha1_hex` removido de `modpack-manager/src/zip.rs` (canônico: `download-manager::sha1_hex`). |
| A-6 | ✅ | `auth-manager/src/flow.rs`: `AuthFlow::new_with_plain_client` (infalível, `Client::new()`); fallback em `accounts.rs` sem `expect`. Zero `expect` em produção. |
| A-7 | ✅ | `install.rs`: `warn!` se a task do reporter falhar; `advanced.rs`: `extracted_files` no log de restore. |
| A-8 | ⚠️ parcial | `cargo audit` rodado (0.23.0, 590 deps): 7 vulnerabilidades (`libsqlite3-sys` 0.35.0, CVE-2026-119375, corrigido em ≥0.39.0; `zip` 4.6.1, 6 advisories RUSTSEC-2026-0367/0368/0369/0429/0545/0548, corrigido em ≥9.0.0/9.0.5) + 4 "unmaintained" sem correção disponível (chrono 0.4.45, zbus_names 3.0.0, zvariant 4.2.0, zvariant_derive 4.2.0). Não corrigido nesta rodada: as correções exigem major bumps (`zip` 4→9, `rusqlite`/`libsqlite3-sys`); exposição analisada como baixa — o projeto não usa `ZipArchive::extract`/`ZipStreamReader::extract` (extração própria, entrada por entrada, com as defesas de D-6/A-1) e o SQLite só abre os próprios bancos. Duplicatas transitórias (thiserror/syn/rand/sha2/…) seguem como no ecossistema Tauri. |
| A-9 | ✅ | Cancel em duas fases: `job_manager.rs` — `cancel()` move job rodando para `Cancelling`, `mark_cancelled()` assenta (chamado pelos braços `Cancelled` de install/loader/modpack e pelo exit handler de launch); `finish()` nunca completa um job em `Cancelling`; frontend conta `cancelling` como ativo (`useJobs.ts`). Testes: `queued_job_cancels_immediately`, `cancelling_job_never_completes`, `mark_cancelled_settles_a_running_job`. |
| T-1 | ✅ | 3 comandos órfãos ligados na UI (Modpacks / DetailsPanel). |
| T-2 | ✅ | `job-stage-changed` ouvido em `useJobs.ts` / `Downloads.tsx`. |
| T-3 | ✅ | CSP `img-src` inclui `https:` (`tauri.conf.json`); confirmação no WebView real pendente (só testável no app rodando). |
| T-4 | ✅ | Erros `{code, message}` no IPC. |
| T-5 | ✅ | `JobDto.state` via `as_str()` explícito. |
| T-6 | ✅ | Sem `jvm_arguments`/`game_arguments` no `CreateInstanceRequest`, intencional e documentado. |
| P-1 | ✅ | `instance-manager/src/reconcile.rs` + `reconcile_on_startup` no setup (`apps/desktop/src/lib.rs`); 5 testes em `tests/reconcile.rs`. |
| P-2 | ✅ | `instance-manager/src/persist.rs` único (`persist_instance`: JSON atômico, depois SQLite, com releitura/verificação); rename com rollback reescrevendo o JSON antigo. |
| P-3 | ✅ | `launcher-core/src/atomic.rs` (`atomic_write`: temp + `sync_all` + rename + sync do diretório); usado por config, accounts e `instance.json`. |
| P-4 | ✅ | Delete recusa com jogo rodando; DB primeiro em transação (`installed_files` + jobs + linha), diretório depois. |
| P-5 | ✅ | Reset de `Installing` na reconciliação de startup. |
| P-6 | ✅ | `row_to_job` mapeia `install_loader`/`install_modpack`; tipo/estado desconhecido é erro; testes de round-trip dos 7 tipos. |
| P-7 | ⚠️ parcial | Config corrompido → backup `config.json.corrupt-<epoch>.bak` + `error!` com o caminho; aviso na UI **não** implementado (pendente). |
| P-8 | ✅ | `PRAGMA busy_timeout = 5000`. |
| P-9 | ✅ | `DELETE` incondicional com `instance_id` explícito em `record_all`/`replace_*`. |
| P-10 | ✅ | Tabela `settings` removida (migração v3; `STORAGE_SCHEMA_VERSION` 2→3). |
| P-11 | ⚠️ parcial | `error!` nos pontos de falha de `load_from_db` (antes `warn`/descarte silencioso); o `write().await` com timeout não é possível — `load_from_db` roda sincronamente a partir do setup do Tauri. |
| P-12 | ✅ | `AppState.config` mantido e usado (`get_config`/`update_config`); `update_config` recarrega o valor em memória via `RwLock`; `load_config` só salva quando o conteúdo muda. |
| P-13 | ✅ | `get_config`/`update_config` + formulário real em Settings + seção de runtimes Java; 5 comandos registrados no `invoke_handler`. |
| AU-1 | ❌ | Validação ao vivo de ponta a ponta; depende de aprovação da API do Minecraft + máquina com navegador/keyring (externo). |
| AU-2 | ✅ | Refresh mantém o token antigo quando a resposta não traz rotação; fixture. |
| AU-3 | ✅ | `complete_login` exige URL completa com `state`; código avulso rejeitado; `Accounts.tsx` atualizado. |
| AU-4 | ✅ | `Debug` manual com tokens redigidos (`flow.rs`). |
| AU-5 | ⚠️ parcial | (b) igualdade de `uhs` ✅; (c) mapa XErr completado (6227, 6229, 6234; 6236 separado de 6237) ✅; (a) header `x-xbl-contract-version` **não** adicionado sem evidência — só o teste ao vivo (AU-1) resolve; (d) `Redirect` ignorado como o Prism, registrado. |
| AU-6 | ✅ | UUID conferido no refresh; keyring apagado antes de mutar a memória no remove; persist-antes-da-sessão no store; `AccountsFile` com `flatten`/migração/backup de corrompido. |
| D-1 | ✅ | Validação do nome do arquivo do provedor + contenção `starts_with(mc_dir)`; teste com `../../evil.jar`. |
| D-2 | ✅ | Política de redirect https-only nos 5 builders reqwest. |
| D-3 | ✅ | Tetos: corpos de API 8 MiB, downloads 2 GiB, ZIP de importação 2 GiB. |
| D-4 | ✅ | Staging revalidado por hash antes da promoção; natives re-extraídos; staging invalidado na falha. |
| D-5 | ✅ | `promote_staging`: limpa o diretório-alvo da versão antes do merge. |
| D-6 | ✅ | Limites anti-zip-bomb + skip de symlink em `extract_natives`; destino validado antes de `create_dir_all`. |
| D-7 | ✅ | Flag `unverified` persistida para arquivos sem SHA-1 (`modpack.json`/perfil do loader); aviso na UI. |
| D-8 | ✅ | Novo crate `java-runtime`: baixa runtimes do índice público da Mojang com SHA-1/tamanho; `java-manager` detecta runtimes gerenciados (`JavaSource::Managed`); seleção manual continua prioritária; launch nunca baixa implicitamente. 12 unitários + 3 de integração. Mensagens desatualizadas em `loader.rs`/`launch.rs` corrigidas. |
| D-9 | ✅ | Teto de alocação em `mod-manager/src/metadata.rs`; `read_zip_entry` removido (A-4), eliminando o outro ponto. |
| D-10 | ✅ | Decisão final: Meta do Prism, sem instalador (`loader-manager/src/meta.rs`, `meta.prismlauncher.org/v1/`); bibliotecas do Maven oficial com SHA-1/tamanho; `mavenFiles` (installer) ignorado; gate 1.13+; falha honesta se o Meta estiver fora do ar. Fixtures JSON verbatim ao vivo (Forge 47.2.0 = 30 libs, NeoForge 21.1.133 = 45 libs). Parte menor: erro de verificação lista bibliotecas sem hash e compara `mainClass` (KnotClient/BootstrapLauncher, aceitando LaunchWrapper pré-1.13). |
| D-11 | ✅ | Banner de erro do loader na UI. |
| D-12 | ✅ | Links (`href`) no `modlist.html` exportado. |
| D-13 | ✅ | S1: aviso na geração quando arquivo Modrinth não tem SHA-1; S2: `https://` exigido em `validate_share_file`; S3: documentado como decisão. |
| S-9 | ✅ | `Debug` manual com a chave CurseForge redigida + AU-4. |
| S-10 | ✅ | Documentado em `apps/desktop/src/commands/mod.rs` (caminhos arbitrários intencionais: app desktop do próprio usuário, sem fronteira de sandbox). |
| S-11 | ✅ | Documentado em `version-manager/src/lib.rs` (`fetch_manifest`): a Mojang não publica hash do manifesto; risco só local, aceito; version JSONs verificados por SHA-1. |
| U-1 | ✅ | `icon_url` com fallback para a letra inicial. |
| U-2 | ✅ | Bytes/total + velocidade estimada + contador `+N jobs` (`DownloadBar.tsx`). |
| U-3 | ✅ | Placeholder da busca corrigido. |
| U-4 | ✅ | Chevron morto removido. |
| U-5 | ✅ | Nenhuma ação (comportamento determinado pelo doc 14 §7). |
| U-6 | ✅ | Fonte única `__APP_VERSION__` = `0.1.0` (sidebar e About). |

### Extra fora da lista da auditoria
- **Isolamento de testes em `install_loader.rs`:** `install_fake_java_on_path` altera o PATH do processo e cada teste apagava seu diretório temporário ao fim, deixando entradas do PATH apontando para diretórios deletados — falhas transitórias (`remove_loader_and_launch_guards`, `neoforge_install_via_prism_meta`) sob execução paralela. Corrigido: testes não apagam mais o diretório ao fim (o `setup` apaga no início da próxima execução com o mesmo nome); comentário SAFETY atualizado. `install_loader` 12/12 em duas execuções paralelas seguidas.
- **`/tmp` do VM (tmpfs de 512 MB) encheu durante a rodada** (build do `cargo-audit` em `/tmp`): removido; builds temporários passaram a usar o disco persistente (`~/workspace/.tmp-*`).

## 0. Verificação executada (comandos rodados nesta auditoria)

| Comando | Resultado |
|---|---|
| `cargo fmt --all -- --check` | PASS — saída vazia, exit 0 |
| `cargo test` (16 crates de domínio) | PASS — **173 passando, 0 falhando, 3 ignorados** (log `/tmp/audit_tests16.log`) |
| `cargo test -p instance-manager` (lib + 7 alvos) | PASS — **30 passando, 0 falhando, 1 ignorado** (`install_real_1_21_1`, `#[ignore]`), 2,54 s no alvo `import_modpack` |
| **Total Rust** | **203 passando, 0 falhando, 4 ignorados** — confere com o README |
| `cargo clippy --all-targets` (17 crates de domínio) | PASS — **0 erros, 12 warnings reais**, nenhum `dead_code`/`unused` (log `/tmp/audit_clippy.log`). 3 warnings em código de produção, 9 em testes (detalhes em A-3) |
| `cargo check -p stratus-launcher-desktop` | **FALHA — exit 101, erro de ambiente, não de código**: `gdk-sys` — `Package gdk-3.0 was not found` (falta `libgtk-3-dev`/equivalente; apt com pacotes quebrados). O app desktop **nunca foi compilado com tipos nesta VM** |
| `npm run build` (frontend) | PASS — `tsc -b && vite build`, 1610 módulos, 3,23 s |
| Testes `#[ignore]` de rede | NÃO executados (exigem rede real / download do jogo inteiro) |

Por crate (16 + instance-manager): asset-manager 3 · auth-manager 19 · download-manager 6 · java-manager 7 · launch-engine 10 · launcher-config 4 · launcher-core 2 · launcher-storage 4 · library-resolver 3 · loader-manager 26 · metadata-parser 7 · mod-manager 29 · modpack-manager 36 · provider-curseforge 6 · provider-modrinth 6 · version-manager 5 · instance-manager 30 (lib 3? + alvos). Toolchain: rustc/cargo 1.100.1.

## Resumo executivo

O código de domínio está em bom estado geral: 203/0/4 nos testes, `fmt` limpo, `clippy` sem erros, produção quase sem `unwrap` (1 `expect` inalcançável), defesas contra zip-slip/zip-bomb e validação de entrada externa bem implementadas na maioria dos fluxos, e a integração Tauri↔React confere 53/53 comandos. **Mas o README superestima o estado real em pontos decisivos:**

1. **O app desktop nunca compilou** — nenhum comando Tauri foi verificado por tipo; toda a integração é verificação por leitura.
2. **Auth nunca foi validada de ponta a ponta ao vivo** — só fixtures locais + página de authorize observada; aprovação da API do Minecraft pendente.
3. **Dois bugs de segurança reais:** traversal por nome de arquivo vindo da API do provedor (L2) e execução arbitrária via argumentos JVM de `instance.json` restaurado (SEC7).
4. **Persistência frágil:** `instance.json` é declarado "source of truth" mas nada o lê; escrita JSON×SQLite não é atômica e está quadruplicada; sem `fsync`; delete deixa órfãos; instância fica presa em `installing` após crash.
5. **Um bug funcional provável:** `inspect_archive` rejeita modpacks cujo ZIP tenha entradas de diretório explícitas (comum em `.mrpack` reais).

Contagem de achados: **4 bloqueadores, 23 importantes, 29 menores** (D-10 é uma decisão documentada, não um bug; a §7 reutiliza achados das seções anteriores, sem dupla contagem).

Severidades: **bloqueador** = impede declarar a estabilização concluída ou é vulnerabilidade explorável; **importante** = bug real ou lacuna que afeta funcionamento/segurança; **menor** = estilo, nit, dívida técnica ou decisão a documentar.

---

## 1. Compilação, testes e qualidade do código Rust

### B-1 — [bloqueador] [Só documentado] O app desktop nunca compilou com tipos
- **Evidência:** `cargo check -p stratus-launcher-desktop` → exit 101, `gdk-sys v0.19.0`: `Package gdk-3.0 was not found in the pkg-config search path`. `apps/desktop/src/commands/mod.rs` (53 comandos, 902 linhas) e `dto.rs` (867 linhas) foram verificados só por `cargo fmt` (parse) + revisão.
- **Impacto:** nada prova que os 53 comandos, DTOs, `AppState` e eventos compilam juntos. Erros de tipo no desktop (ex.: DTO divergente, comando com assinatura inválida) só apareceriam no primeiro build com as deps.
- **Correção:** numa máquina com as deps do Tauri 2 (ou no Windows, alvo inicial), instalar `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libsoup-3.0-dev pkg-config build-essential` e rodar `cargo check -p stratus-launcher-desktop` e `cargo tauri dev`. Arquivos: nenhum de código (só ambiente) — mas registrar o resultado no README.

### A-1 — [importante] [Bug] `inspect_archive` rejeita ZIPs com entradas de diretório explícitas
- **Evidência:** `crates/modpack-manager/src/zip.rs:71-80` — `validate_relative_path(&name)` é chamado para **toda** entrada **antes** do teste `entry.is_dir()`; `crates/modpack-manager/src/manifest.rs:470-487` — `validate_relative_path` rejeita qualquer segmento vazio (`split('/')` com `seg.is_empty()`), e o nome de uma entrada de diretório termina em `/` (ex.: `overrides/` → `["overrides", ""]` → erro `InvalidZip("archive entry has an unsafe path: 'overrides/'")`). Nenhum teste cobre ZIPs com entradas de diretório (fixtures em `crates/modpack-manager/tests/import_zip.rs` e `src/zip.rs` usam só arquivos). `extract_overrides` (`zip.rs:155-158`) e `extract_backup` (`crates/mod-manager/src/backup.rs:300-303`) **não** têm o problema — pulam `is_dir()` antes de validar.
- **Impacto:** importação de `.mrpack`/`.zip` reais que incluam entradas de diretório (comum em arquivos gerados pelo app Modrinth, Prism, packwiz) falha na inspeção, antes de qualquer extração. Prevalência em `.mrpack` reais não confirmada (nenhum `.mrpack` real testado).
- **Correção:** em `crates/modpack-manager/src/zip.rs`, mover o teste `entry.is_dir()` para antes da validação (mesmo padrão de `extract_overrides`), ou fazer `validate_relative_path` tolerar `/` final. Adicionar teste com entrada de diretório (`zip.add_directory("overrides/")`) em `crates/modpack-manager/tests/import_zip.rs`.

### A-2 — [menor] [Bug] Contagem de retries: `max_retries=3` resulta em 4 tentativas
- **Evidência:** `crates/download-manager/src/lib.rs:182-197` — `attempt` incrementa antes; o retorno só ocorre quando `attempt > max_retries` (tentativas 1–4). O comentário em `:109` diz "3 attempts". A política em si está correta (retry só para `Network`, HTTP 429/5xx; 4xx e hash/size falham de imediato; backoff `500ms * 2^(n-1)`).
- **Correção:** alinhar doc e código (`attempt >= max_retries` ou documentar "1 + 3 retries") em `crates/download-manager/src/lib.rs`.

### A-3 — [menor] [Arquitetura] `cargo clippy`: 0 erros, 12 warnings (3 em produção)
- **Evidência:** log `/tmp/audit_clippy.log`. Produção: `crates/instance-manager/src/instance_manager.rs:510` (manual `!RangeInclusive::contains`); `crates/instance-manager/src/job_manager.rs:127` (`sort_by_key`); `crates/library-resolver/src/lib.rs:329` (borrowed expression). Testes: `instance_crud.rs:22,58` (field assignment fora de inicializador), `install_loader.rs:292`, `install_vanilla.rs:318` (`assert_eq!` com bool literal), `import_share_code.rs:4-5` (doc list sem indentação), `advanced.rs:21`. Nenhum `dead_code`/`unused`.
- **Correção:** aplicar `cargo clippy --fix` nos 3 pontos de produção; corrigir os 9 de testes. Arquivos listados acima.

### A-4 — [menor] [Arquitetura] `pub fn read_zip_entry` morta (zero chamadores)
- **Evidência:** `crates/library-resolver/src/lib.rs:193` — `grep -rn 'read_zip_entry' crates apps` retorna só a definição.
- **Correção:** remover de `crates/library-resolver/src/lib.rs`, ou usá-la onde hoje se reabre o ZIP manualmente.

### A-5 — [menor] [Arquitetura] `sha1_hex` duplicado e sem uso em `modpack-manager`
- **Evidência:** `crates/modpack-manager/src/zip.rs:188` define `pub fn sha1_hex`; zero chamadores fora de `download-manager/src/lib.rs:411` (usado em `instance-manager/src/loader.rs:284,767` e `modpack.rs:1040`). Duplicação exata da mesma função.
- **Correção:** remover `sha1_hex` de `crates/modpack-manager/src/zip.rs` e, se preciso, importar de `download-manager`.

### A-6 — [menor] [Segurança] Único `expect` em código de produção
- **Evidência:** levantamento completo: 286 ocorrências de `unwrap()`/`expect(` em `crates/*/src` + `apps/desktop/src`; **285 estão dentro de módulos `#[cfg(test)]`**. Zero `panic!`/`todo!`/`unimplemented!` em `src`. A única fora de testes: `crates/auth-manager/src/accounts.rs:125` — `AuthFlow::new(AuthConfig::default()).expect("default auth config must build a client")`, dentro do fallback de `AccountManager::with_config` (a primeira tentativa já falhou e logou `warn!`). Na prática inalcançável (config default é válida) e comentado no código.
- **Correção (opcional):** trocar o `expect` por propagação de erro / `AuthFlow` default infalível, para zerar `expect` em produção. `apps/desktop/src` está limpo de `unwrap`/`expect`.

### A-7 — [menor] [Bug] Erros engolidos: maioria benigna, dois a notar
- **Evidência (benigno):** `let _ = tokio::fs::remove_file(&part_path)` em `download-manager/src/lib.rs:231,253,302,316` (limpeza best-effort); `let _ = remove_dir_all` em `instance-manager/src/instance_manager.rs:403,408,444,449` e `advanced.rs:195,200,310,315` (rollback após erro já registrado); `if let Err` com log em `auth-manager/src/accounts.rs:384`, `advanced.rs:194,199,309,314`.
- **A notar:** `crates/instance-manager/src/install.rs:332` — `let _ = reporter_handle.await;` engole panic/erro da task de progresso; `crates/instance-manager/src/advanced.rs:305` — `let _ = extracted;` descarta a lista de arquivos extraídos do backup.
- **Correção:** logar `Err` do `reporter_handle.await` com `tracing::warn!` em `install.rs:332`; em `advanced.rs:305`, registrar a contagem extraída no log de `restore_instance`.

### A-8 — [menor] [Arquitetura] Versões duplicadas de dependências no `Cargo.lock` (589 pacotes)
- **Evidência:** `thiserror 1.0.69 + 2.0.21`; `syn 2.0.119 + 3.0.10`; `rand 0.10.4 + 0.8.8`; `sha2 0.10.9 + 0.11.3`; `getrandom 0.2.17 + 0.3.4 + 0.4.3`; `hashbrown 0.12.3 + 0.15.5 + 0.17.2`; `schemars 0.8.22 + 0.9.0 + 1.2.3`; `miniz_oxide 0.8.9 + 0.9.1`; `windows-sys` 5 versões (só afeta builds Windows). Workspace usa `edition = "2024"`, `rust-version = "1.85"`, `Cargo.lock` presente e íntegro.
- **Correção:** nenhum urgente; maior parte é transitiva do ecossistema Tauri. Oportunidade futura: alinhar `sha2`/`rand` onde o workspace controla a versão direta. Não verificado se alguma versão está yanked (exigiria consulta ao registro / `cargo audit`).

### A-9 — [menor] [Bug] `JobState::Cancelling` é inalcançável
- **Evidência:** `crates/instance-manager/src/job_manager.rs:196-213` (`cancel`) vai direto para `Cancelled` via `finish`; `can_cancel` (`crates/launcher-core/src/jobs.rs`) aceita só `Queued|Running`. O estado `Cancelling` nunca é produzido, mas existe no enum e no DB. O frontend (`frontend/src/components/downloads/DownloadCard.tsx:28`, `frontend/src/hooks/useJobs.ts:40`) considera ativo só `queued|running`.
- **Correção:** remover a variante ou implementar cancel em duas fases (`Cancelling` → `Cancelled` quando o worker observar). Arquivos: `crates/launcher-core/src/jobs.rs`, `crates/instance-manager/src/job_manager.rs`.

---

## 2. Integração React ↔ Tauri

**Verificado e aprovado:** 53 comandos em `apps/desktop/src/commands/mod.rs`, todos presentes no `invoke_handler` em `apps/desktop/src/lib.rs:78-...` (nenhum faltando, nenhum extra) e todos com wrapper em `frontend/src/services/tauri.ts` (53/53). **Nenhum `invoke()` do frontend aponta para comando inexistente** e não há `invoke()` direto fora de `tauri.ts`. DTOs conferem com `frontend/src/types/index.ts` (incl. `api_version: 1`, `Option` ↔ `?: … | null`, `ImportModpackSource` tag `type: zip|provider`, `BackupSelection` com defaults `true` no backend). Eventos: os 9 de `crates/launcher-core/src/events.rs:11-34` existem (`job-created/progress/stage-changed/completed/failed/cancelled`, `instance-changed`, `game-log`, `game-exited`); `game-log`/`game-exited` são emitidos (`crates/instance-manager/src/launch.rs:326,333`). `tauri.conf.json`: janela 1440×900 (mín. 960×600), `version 0.1.0`, CSP `default-src 'self'; img-src 'self' asset: https://asset.localhost; style-src 'self' 'unsafe-inline'`. Capabilities (`capabilities/default.json`): só `core:default`, `core:window:allow-set-title`, `dialog:allow-open`. Só o plugin `dialog` é registrado (`lib.rs:29`); frontend usa `openDialog` em 3 lugares (`DetailsPanel.tsx:333`, `ContentManager.tsx:119`, `Modpacks.tsx:208`) — sem `fs`/`shell`/`opener`/`updater`.

### T-1 — [importante] [Parcial] 3 comandos órfãos: backend pronto, frontend nunca chama
- **Evidência:** `get_modpack_project`, `get_instance_modpack`, `export_modpack` — wrapper existe em `frontend/src/services/tauri.ts:85,104,110`, nunca chamado por nenhuma page/hook/componente. Ou seja: **exportar modpack e ver detalhes do projeto/record da instância não têm caminho na UI**.
- **Correção:** ligar os 3 na UI (ex.: botão Exportar no painel de detalhes / página Modpacks, `get_instance_modpack` no `DetailsPanel.tsx`) ou remover e documentar como intencional. Arquivos: `frontend/src/pages/Modpacks.tsx`, `frontend/src/components/instances/DetailsPanel.tsx`, `frontend/src/services/tauri.ts`.

### T-2 — [importante] [Parcial] `job-stage-changed` é emitido mas nunca ouvido
- **Evidência:** `crates/instance-manager/src/job_manager.rs` (`set_stage`, ~l.160-183) emite só `JobStageChanged`; `frontend/src/hooks/useJobs.ts:23-27` e `frontend/src/pages/Downloads.tsx:24` ouvem `job-created/progress/completed/failed/cancelled`, mas não `job-stage-changed`. Uma mudança só de estágio (ex.: `set_stage` durante install) não dispara `refresh()` — o `stage` exibido fica defasado até o próximo evento de progresso.
- **Correção:** ouvir `"job-stage-changed"` em `frontend/src/hooks/useJobs.ts` / `frontend/src/pages/Downloads.tsx`, ou fazer `set_stage` emitir também `JobProgress`.

### T-3 — [importante] [Bug] CSP bloqueia a foto de perfil da conta (verificar ao vivo)
- **Evidência:** `apps/desktop/tauri.conf.json` — `img-src 'self' asset: https://asset.localhost` (sem `https:` genérico); `frontend/src/pages/Accounts.tsx:178` renderiza `<img src={account.skin_url}>`, URL remota `https://…`. (`icon_url` de modpack não é renderizado — nenhum `<img>` em `Modpacks.tsx` — então só o skin é afetado.)
- **Correção:** em `apps/desktop/tauri.conf.json`, ampliar `img-src` (ex.: incluir `https:`) ou baixar a skin pelo backend e servi-la via protocolo `asset:`; confirmar no app real, pois CSP de WebView pode se comportar diferente do navegador.

### T-4 — [menor] [Arquitetura] Erros de comando perdem o código estruturado no IPC
- **Evidência:** `apps/desktop/src/commands/mod.rs:43-46` (`map_err`) retorna `String` — o `code()` é logado, mas o frontend recebe só a mensagem (`invokeErrorMessage`, `frontend/src/services/tauri.ts:189-194`). O `error_code` sobrevive em `JobDto`, mas não em rejeições de `invoke()`.
- **Correção:** retornar DTO de erro `{code, message}` nos comandos (com bump de `API_VERSION` se mudar o contrato) ou prefixar o código na string de forma parseável. Arquivos: `apps/desktop/src/commands/mod.rs`, `frontend/src/services/tauri.ts`, `frontend/src/types/index.ts`.

### T-5 — [menor] [Bug] `JobDto.state` via `Debug` é frágil a renomeação
- **Evidência:** `apps/desktop/src/commands/dto.rs` (`from_job`) — `JobDto.state` é `format!("{:?}").to_lowercase()`; funciona hoje (`queued/running/completed/failed/cancelled`), mas quebra silenciosamente se uma variante for renomeada. Preferir `as_str` explícito como em `JobType`.
- **Correção:** trocar por `as_str()` explícito em `apps/desktop/src/commands/dto.rs`.

### T-6 — [menor] [Parcial] `CreateInstanceRequest` não tem `jvm_arguments`/`game_arguments`
- **Evidência:** esses campos existem em `Instance` (`crates/launcher-core/src/instance.rs`) mas não em `CreateInstanceRequest` em nenhum dos lados — consistente, mas não editáveis por comando algum.
- **Correção:** se for requisito de produto, adicionar os campos ao DTO e ao formulário de criação; senão, documentar como intencional. Arquivos: `apps/desktop/src/commands/dto.rs`, `frontend/src/types/index.ts`, `frontend/src/pages/Library.tsx`.

---

## 3. Persistência (SQLite, config, `instance.json`)

**Verificado e aprovado:** migração SQLite: `STORAGE_SCHEMA_VERSION = 2` (`crates/launcher-core/src/lib.rs:31`); v0 cria `instances`/`settings`/`download_jobs` + `installed_files`, v1→v2 adiciona `installed_files` com backup prévio `<file>.v1.bak` (`crates/launcher-storage/src/lib.rs`, com testes); versão mais nova é rejeitada. `installed_files` usa transação (`record_all`/`replace_*`). Config: `CONFIG_SCHEMA_VERSION = 1`, `extra: flatten` preserva campos desconhecidos (com teste), `migrate()` rejeita versão mais nova, `validate()` com faixas. Cancelamento de job funciona por polling do estado (`install.rs:663-672`, `loader.rs:960-970`, `modpack.rs:1114-1120` verificam `Cancelled|Cancelling`) — não é só marcação no DB. Jobs interrompidos são marcados `Failed`/`interrupted` no reload (`job_manager.rs:60-92`, com teste).

### P-1 — [importante] [Arquitetura/Bug] `instance.json` é declarado "source of truth", mas nada o lê
- **Evidência:** `crates/launcher-core/src/instance.rs:102-104`: "The JSON file… is the source of truth… SQLite keeps an index". Na prática, `list_instances`/`get_instance` (`crates/instance-manager/src/instance_manager.rs`, via `crates/launcher-storage/src/instances.rs:95-112`) leem só `config_json` do SQLite; nenhum código de startup lê `instance.json` (só `crates/mod-manager/src/backup.rs:172` o lê, para exportar backup). Consequências: DB perdido/corrompido ⇒ instâncias invisíveis apesar dos diretórios existirem; `instance.json` editado/apagado à mão é ignorado; linha no DB apontando para diretório apagado continua listada.
- **Correção:** reconciliação na startup em `apps/desktop/src/lib.rs` (escanear `instances/`, reindexar o que falta no DB, marcar órfãos) ou inverter o modelo declarado (SQLite como verdade, JSON como derivado) e corrigir o comentário em `crates/launcher-core/src/instance.rs:102-104`.

### P-2 — [importante] [Bug] Persistência de instância não é atômica entre JSON e SQLite
- **Evidência:** `persist_instance` é `fs::write(instance.json)` e depois `instance_store::update` (SQLite), sem transação entre os dois — e está quadruplicado: `crates/instance-manager/src/instance_manager.rs:258-266`, `install.rs:629-637`, `loader.rs:929-937`, `modpack.rs:1083-1091`. Se o SQLite falhar, o JSON já mudou (divergência); `create_on_disk`/`rename_instance` têm rollback parcial, `persist_instance` não tem nenhum. `rename_instance` (`instance_manager.rs:427-449`) ainda tem rollback incompleto: ao falhar o DB, o diretório volta, mas o `instance.json` dentro dele já contém nome/diretório novos.
- **Correção:** unificar num único `persist_instance` (um só lugar), escrever JSON via temp+rename e só então o SQLite, com verificação/reparo; no rollback do rename, reescrever o JSON antigo. Arquivos: os 4 citados + `crates/instance-manager/src/instance_manager.rs:427-449`.

### P-3 — [importante] [Bug] Nenhum `fsync` em lugar algum; `instance.json` é escrito direto
- **Evidência:** grep por `fsync|sync_all|sync_data` em `crates/`+`apps/` = zero ocorrências. `AppConfig::save_to` (`crates/launcher-config/src/lib.rs`, temp+rename), `AccountManager::persist` (`crates/auth-manager/src/accounts.rs`, temp+rename) e backup (`advanced.rs`, temp+rename) fazem rename sem fsync do arquivo/diretório — queda de energia pode perder/zerar o arquivo. Pior: `instance.json` nem usa temp+rename — `std::fs::write`/`tokio::fs::write` direto em `persist_instance`, `create_on_disk`, rename, duplicate e restore.
- **Correção:** helper `atomic_write` (temp no mesmo diretório + `File::sync_all` + rename + sync do diretório) usado por config, accounts e todos os writes de `instance.json`. Arquivos: `crates/launcher-core/src/` (novo helper) + chamadores em `launcher-config`, `auth-manager`, `instance-manager`.

### P-4 — [importante] [Bug] Excluir instância deixa linhas órfãs e pode apagar o diretório antes do DB
- **Evidência:** `delete_instance` (`crates/instance-manager/src/instance_manager.rs`, ~l.476+) remove o diretório primeiro e só depois a linha em `instances`; se o `DELETE` falhar, a linha fantasma permanece apontando para um diretório inexistente. Nunca apaga `installed_files` (o helper `delete_for_instance` existe em `crates/launcher-storage/src/installed_files.rs:203`, mas só é chamado num teste em `crates/launcher-storage/src/lib.rs:289`) nem os `download_jobs` da instância; o schema não declara `FOREIGN KEY` (o `PRAGMA foreign_keys = ON` em `crates/launcher-storage/src/lib.rs` não tem efeito sem FKs). Relacionado: delete não verifica se o jogo está rodando — `require_not_running` existe (`advanced.rs:29-35`) mas só é chamado por mutações de conteúdo, não por delete.
- **Correção:** apagar `installed_files` + jobs da instância no delete (ou FK `ON DELETE CASCADE`); inverter a ordem (DB primeiro, diretório depois) ou marcar "deleting" antes; recusar delete com jogo rodando (ou parar antes). Arquivos: `crates/instance-manager/src/instance_manager.rs` (~l.476), `crates/launcher-storage/src/lib.rs` (schema), `crates/launcher-storage/src/installed_files.rs:203`.

### P-5 — [importante] [Bug] Após crash, instância fica presa em `installing`
- **Evidência:** jobs interrompidos são corretamente marcados `Failed`/`interrupted` no reload (`job_manager.rs:60-92`, com teste), mas não há reconciliação de instâncias na startup (`apps/desktop/src/lib.rs` setup só constrói `JobManager`/`InstanceManager`, sem reset). `install_status`/`loader_install_status` ficam `Installing` para sempre até a próxima tentativa de install (que é permitida porque `install_vanilla`, `instance_manager.rs:224-236`, só bloqueia se houver job não-terminal). A UI mostra "instalando" para um install morto.
- **Correção:** na startup (ou em `JobManager::load_from_db` em conjunto com o `InstanceManager`), resetar `Installing → Failed` (com `install_error = "interrupted"`) nas instâncias sem job ativo. Arquivos: `apps/desktop/src/lib.rs`, `crates/instance-manager/src/job_manager.rs`.

### P-6 — [importante] [Bug] Job `install_loader`/`install_modpack` vira `download` após reiniciar
- **Evidência:** `crates/launcher-storage/src/jobs.rs:16-24` — `row_to_job` mapeia só `create_instance`, `delete_instance`, `install_game`, `download`, `launch`; o default é `_ => JobType::Download`. Mas `crates/launcher-core/src/jobs.rs:25-34` (`JobType::as_str`) produz também `install_loader` e `install_modpack`, que são persistidos por `jobs.rs:insert`. Após reload, `frontend/src/components/instances/DetailsPanel.tsx:138-140` (filtro `job_type === "install_loader"`) e qualquer filtro por `install_modpack` deixam de achar o job; a página Downloads o rotula como download genérico.
- **Correção:** em `crates/launcher-storage/src/jobs.rs:16-24` (`row_to_job`), adicionar `"install_loader" => JobType::InstallLoader` e `"install_modpack" => JobType::InstallModpack`; trocar o default silencioso por erro (ou preservar o tipo cru) e adicionar teste de round-trip para os 7 tipos.

### P-7 — [importante] [Bug] Config corrompido é silenciosamente substituído por defaults
- **Evidência:** `apps/desktop/src/lib.rs` (`load_config`): `AppConfig::load_from(...).unwrap_or_else(|_| { warn; AppConfig::default() })` e em seguida `save_to(...)` reescreve o arquivo — um `config.json` corrompido (JSON inválido) apaga `curseforge_api_key`, `microsoft_client_id` customizado etc. sem backup. Config inválido (validação falha) também só é logado e a execução continua.
- **Correção:** antes de sobrescrever, copiar o arquivo problemático para `config.json.corrupt-<timestamp>.bak` e avisar na UI; considerar recusar startup em config inválido em vez de seguir com defaults. Arquivos: `apps/desktop/src/lib.rs`, `crates/launcher-config/src/lib.rs`.

### P-8 — [importante] [Arquitetura] Sem `busy_timeout` e com uma conexão SQLite nova por operação
- **Evidência:** `crates/launcher-storage/src/lib.rs` (`migrate`) define só `foreign_keys`, `journal_mode=WAL`, `synchronous=NORMAL` — nenhum `busy_timeout` em todo o projeto; cada operação abre uma conexão nova (`JobManager::connect`, `InstanceManager::connect` por chamada). Escritores concorrentes (progresso de install + leitura da UI + persist de instância) podem receber `database is locked` (timeout padrão 0).
- **Correção:** `PRAGMA busy_timeout = 5000` em `migrate`, ou compartilhar uma conexão (`Mutex<Connection>`/pool) em vez de abrir uma por operação. Arquivos: `crates/launcher-storage/src/lib.rs`.

### P-9 — [menor] [Bug] `record_all`/`replace_*` não limpam nada quando a lista vem vazia
- **Evidência:** `crates/launcher-storage/src/installed_files.rs` — `record_all`, `replace_loader_files`, `replace_modpack_files` só executam o `DELETE` dentro de `if let Some(first) = files.first()`; com lista vazia, as linhas antigas permanecem (índice defasado após reinstalação que registra zero arquivos).
- **Correção:** executar o `DELETE` incondicionalmente (com o `instance_id` passado como parâmetro, não inferido do primeiro item). Arquivo: `crates/launcher-storage/src/installed_files.rs`.

### P-10 — [menor] [Arquitetura] Tabela `settings` do SQLite é código morto
- **Evidência:** `crates/launcher-storage/src/settings.rs` (`get`/`set`) nunca é chamado fora do crate (só reexportado em `lib.rs:27`); as configurações vivem em `config.json` (`AppConfig`).
- **Correção:** remover a tabela (migração v3) ou usá-la de fato; manter tabela morta no schema confunde a auditoria. Arquivos: `crates/launcher-storage/src/settings.rs`, `crates/launcher-storage/src/lib.rs`.

### P-11 — [menor] [Bug] `load_from_db` engole falhas silenciosamente
- **Evidência:** `crates/instance-manager/src/job_manager.rs:60-92` — falha ao abrir/listar o DB no startup só gera `warn` e retorna `Ok(())`; se `try_write()` falhar (~l.104-110), os jobs do DB simplesmente não entram na memória (lista vazia apesar do DB intacto).
- **Correção:** logar como erro e, no caso do lock, usar `write().await` com timeout em vez de descartar silenciosamente. Arquivo: `crates/instance-manager/src/job_manager.rs:60-110`.

### P-12 — [menor] [Arquitetura] `AppState.config` é campo morto; `load_config` reescreve o arquivo a cada startup
- **Evidência:** `apps/desktop/src/state.rs` guarda `config: AppConfig`, mas nenhum comando lê `state.config` (grep sem ocorrências); `apps/desktop/src/lib.rs` (`load_config`) chama `save_to` em toda inicialização, reestampando `schema_version` e reescrevendo o arquivo mesmo sem mudança.
- **Correção:** remover o campo ou usá-lo; só salvar a config quando houver mudança real. Arquivos: `apps/desktop/src/state.rs`, `apps/desktop/src/lib.rs`.

### P-13 — [importante] [Só documentado] Não existe nenhum comando de configuração; Settings é só texto
- **Evidência:** nenhum comando `get_config`/`set_config`/`get_settings` em `apps/desktop/src/commands/mod.rs`; `frontend/src/pages/Settings.tsx` diz "a tela de edição delas chega em uma fase posterior… edite o arquivo de configuração". Campos de `AppConfig` (`crates/launcher-config/src/lib.rs`: idioma, tema, memória, downloads, `providers.curseforge_api_key`, `auth.microsoft_client_id`) só são editáveis à mão em `config.json`.
- **Correção:** adicionar comandos `get_config`/`update_config` (com validação via `AppConfig::validate`) e UI em `frontend/src/pages/Settings.tsx`; sem isso, trocar client ID ou chave CurseForge exige editar arquivo. Arquivos: `apps/desktop/src/commands/mod.rs`, `apps/desktop/src/commands/dto.rs`, `frontend/src/pages/Settings.tsx`, `frontend/src/services/tauri.ts`.

---

## 4. Autenticação Microsoft / Minecraft (Fase 4)

**Verificado e aprovado (implementado, conforme `AUTH_MICROSOFT.md`):** `crates/auth-manager/src/config.rs:15` client ID `3f7878b8-0689-4b1e-89b4-44e468963294` (o ID antigo `db66914b-…` só aparece na nota histórica de `AUTH_MICROSOFT.md:17`, não no código); `:18` redirect `https://login.microsoftonline.com/common/oauth2/nativeclient`; `:21-24` authorize/token `consumers`; `:43` scope `XboxLive.signin offline_access`; endpoints Xbox/XSTS/Minecraft/profile idênticos ao doc. PKCE: verifier 32 bytes aleatórios → 43 chars base64url, challenge S256 com vetor de teste RFC 7636 (`pkce.rs`), `state` 32 bytes, TTL do login pendente 10 min (`accounts.rs:PENDING_LOGIN_TTL`), pending consumido em `complete_login` (slot único — um segundo `begin_login` invalida o primeiro). Erros: XErr mapeado, 403 → `MinecraftNotApproved` (com `aka.ms/mce-reviewappid`), 404 → `NoMinecraftGame`. Refresh: rotação tratada (`accounts.rs:349-351`), falha marca `refresh_failed` e mantém a conta; sessão Minecraft em memória com margem de 60 s (`SESSION_REFRESH_MARGIN`); logout apaga keyring + registro (sem endpoint de revogação — documentado corretamente). **Armazenamento de tokens:** refresh token só em `store.rs` (`KeyringTokenStore`, serviço `stratus-launcher`, chave `microsoft-refresh-token:<uuid>`) e no `MemoryTokenStore` de testes; token Minecraft só em `CachedSession` em memória (`accounts.rs:71-73`); `AccountDto`/`Account` não carregam tokens; nenhum token em arquivo, SQLite, log ou diagnóstico (só `debug!("Xbox Live sign-in succeeded")` / `debug!("XSTS authorization succeeded")`, `flow.rs:236,259`). **Testes:** só fixtures locais (`crates/auth-manager/tests/flow_fixtures.rs`, `TcpListener` 127.0.0.1, cenários Success/XErr/NotApproved/NoGame/Refresh); ao vivo, só a página de authorize foi observada em 2026-12-05 ~06:37 — **nenhum login real, nenhuma chamada real a token/Xbox/XSTS/Minecraft, nenhum refresh real, e a aprovação da API do Minecraft segue pendente (403 esperado até lá).**

### AU-1 — [bloqueador] [Só documentado] Auth nunca validada ao vivo de ponta a ponta
- **Evidência:** ver parágrafo acima. Todo o fluxo Microsoft → Xbox → XSTS → Minecraft Services existe só contra fixtures. Gaps que só o teste ao vivo resolve: header `x-xbl-contract-version` (ver AU-5), comportamento real de refresh sem token rotacionado (AU-2), XErr reais (AU-5), aprovação da API (403 até lá).
- **Correção:** após a aprovação em `aka.ms/mce-reviewappid`, fazer login real com conta Microsoft numa máquina com navegador + Secret Service/Credential Manager, e registrar o resultado no README. Nada de código — validação externa.

### AU-2 — [importante] [Bug] Refresh do Microsoft falha se a resposta não trouxer `refresh_token` rotacionado
- **Evidência:** `crates/auth-manager/src/flow.rs:207-214` (`parse_microsoft_token`) exige `(Some(access), Some(refresh))`, senão `InvalidResponse("…did not return access and refresh tokens")`. Isso vale também para o grant `refresh_token` (`full_refresh`, `flow.rs:400-401`). A Microsoft rotaciona o refresh token a cada refresh e normalmente o devolve, mas clientes robustos mantêm o antigo quando a resposta o omite (o próprio `refresh_account`, `accounts.rs:349-351`, só sobrescreve `if let Some(new_refresh)` — o que mostra a intenção correta, frustrada pelo parse). Efeito: refresh bem-sucedido em `access_token` vira erro, a conta é marcada `refresh_failed` (`accounts.rs:341-347`) e o usuário precisa relogar. Os fixtures (`tests/flow_fixtures.rs`) sempre devolvem `refresh_token`, então o bug não é coberto por testes.
- **Correção:** em `parse_microsoft_token`, exigir `refresh_token` só no grant `authorization_code`; no refresh, aceitar resposta sem ele e manter o token antigo (passar o token anterior para `FullLogin` ou tratar `None` como "manter"). Adicionar fixture de refresh sem `refresh_token` em `crates/auth-manager/tests/flow_fixtures.rs`. Arquivos: `crates/auth-manager/src/flow.rs:207-214,400-401`.

### AU-3 — [importante] [Segurança] Código colado sem `state` ignora a verificação CSRF; `state` vai ao frontend sem uso
- **Evidência:** `LoginStartDto` (`apps/desktop/src/commands/dto.rs`) expõe `state` ao frontend, mas `frontend/src/pages/Accounts.tsx` só usa `auth_url` (nunca lê `login.state`). `pkce.rs:extract_code_and_state` devolve `None` para código avulso, e `accounts.rs:complete_login` só compara `state` `if let Some(pasted_state)` — colar só o código pula a checagem. O PrismLauncher, para comparação, usa reply handler de loopback ou custom scheme com `state` verificado, nunca aceitando código sem `state`. (Risco prático limitado: quem cola é o próprio usuário; mas a checagem existe justamente para amarrar o código à tentativa iniciada.)
- **Correção:** exigir a URL completa com `state` (rejeitar código avulso) ou, no mínimo, não expor `state` no DTO se ele não será usado; documentar a decisão. Arquivos: `crates/auth-manager/src/accounts.rs` (`complete_login`), `crates/auth-manager/src/pkce.rs`, `frontend/src/pages/Accounts.tsx`, `apps/desktop/src/commands/dto.rs`.

### AU-4 — [menor] [Segurança] `MicrosoftTokenResponse` e `FullLogin` derivam `Debug` com os tokens em claro
- **Evidência:** `crates/auth-manager/src/flow.rs:24,77` — structs com tokens em claro derivam `Debug`; hoje nada os loga com `{:?}`, mas qualquer `debug!` futuro vaza.
- **Correção:** implementar `Debug` manual com os tokens redigidos (ou tipo `secrecy`-like) e manter o lint contra log de `FullLogin`. Arquivo: `crates/auth-manager/src/flow.rs:24,77`.

### AU-5 — [menor] [Segurança/Parcial] Divergências vs PrismLauncher arbitradas pela spec (Stratus está certo; 3 gaps a fechar)
- **Evidência (fonte: `/tmp/prismlauncher-ref/launcher/minecraft/auth/steps/*.cpp`, leitura apenas; arbitragem contra Minecraft Wiki / wiki.vg):**
  - **Endpoint Minecraft:** Stratus usa `POST api.minecraftservices.com/authentication/login_with_xbox` com `{"identityToken": "XBL3.0 x=<uhs>;<token>"}` — o fluxo documentado para launchers terceiros. O Prism usa `POST api.minecraftservices.com/launcher/login` com `{"xtoken": …, "platform": "PC_LAUNCHER"}` — endpoint do launcher oficial, não o documentado para terceiros. **Manter o do Stratus.**
  - **Escopo:** Stratus `XboxLive.signin offline_access` é o escopo canônico documentado. O Prism usa `XboxLive.SignIn XboxLive.offline_access` — forma não-canônica, tolerada na prática. **Manter o do Stratus.**
  - **Posse do jogo:** Stratus trata profile 404 como `NoMinecraftGame` — o sinal documentado de "não possui Java Edition". O Prism tem `EntitlementsStep.cpp` e aceita perfil 404 como conta válida sem perfil. O Stratus não chama `entitlements` — diferença de produto defensável para um launcher só-Java, não bug; registrar apenas.
  - **Gaps reais:** (a) header `x-xbl-contract-version: 1` nos endpoints Xbox (Prism o envia; comentário: evitar 400) — o Stratus não envia em `flow.rs:xbox_live`/`xsts`; como o login completo nunca foi testado ao vivo, **verificar ao vivo** antes de afirmar que funciona sem ele. (b) O Prism rejeita se o `uhs` do XSTS diferir do `uhs` do Xbox user token; o Stratus descarta o uhs do Xbox (`flow.rs:full_login_from_ms_token`, `let (xbl_token, _) = …`) e usa só o do XSTS — adicionar a checagem de igualdade. (c) O Prism mapeia XErr `2148916227` (banido), `2148916229` (restrição do guardião), `2148916234` (ToS não aceito) e distingue `2148916236` (prova de idade) de `2148916237` (limite de tempo de jogo); o Stratus (`flow.rs:xsts_error_message`) cobre só 6233/6235/6236+6237 juntos/6238 e funde 6236+6237 como "conta infantil precisa de permissão" — mensagem enganosa para 6237. Completar o mapa de XErr. (d) O Prism ignora o campo `Redirect` do erro XSTS assim como o Stratus (`let _ = parsed.redirect` em `flow.rs:parse_xbox_token`) — comportamento igual; o redirect para `signup.live.com` no XErr 6233 poderia ser exibido ao usuário como ação.
- **Correção:** (a) teste ao vivo; (b) checagem de `uhs` em `crates/auth-manager/src/flow.rs`; (c) completar `xsts_error_message` em `crates/auth-manager/src/flow.rs`.

### AU-6 — [menor] [Segurança/Bug] Três ordenações frágeis em `accounts.rs`
- **Evidência:** (a) `refresh_account` (`accounts.rs:355-360`) sobrescreve `minecraft_uuid`/nome com o perfil novo sem conferir se é a mesma conta — rejeitar se o UUID mudar. (b) `remove_account` (`accounts.rs:~l.300-321`) remove da memória e só depois apaga o keyring com `?` antes de persistir — se o keyring falhar, o comando retorna erro mas a conta reaparece no restart (arquivo intacto, memória divergente). (c) `store_login` insere a sessão em memória antes de `persist()` — se persistir falhar, token no keyring + sessão em memória sem registro em disco. (d) `AccountsFile` (`accounts.rs`) tem `schema_version: 1` fixo, sem `flatten`/migração e sem backup: arquivo corrompido ⇒ log + início com zero contas, com refresh tokens órfãos no keyring sem limpeza.
- **Correção:** (a) conferir UUID em `refresh_account`; (b) apagar o keyring antes de mutar a memória, ou persistir antes de reportar; (c) persistir antes de inserir a sessão; (d) espelhar o padrão de `AppConfig` (preservar desconhecidos, backup do corrompido). Arquivo: `crates/auth-manager/src/accounts.rs`.

---

## 5. Downloads, instalação, loaders, modpacks e compartilhamento

**Verificado e aprovado (downloads):** SHA-1 + tamanho em **todo** download que tem os valores no metadado (client JAR, libs, assets, asset index, version JSON via manifesto); cache por `verify_file` (`download-manager/src/lib.rs:359`); `.part` + rename atômico só após validação; resume por `Range` com 206/416 (`:216-253`); retry só para `Network`, HTTP 429/5xx; 4xx e hash/size falham de imediato; backoff `500ms * 2^(n-1)`; HTTPS-only com exceção só para loopback em testes; asset index com hash 40-hex validado (`asset-manager/src/lib.rs:96-...`); manifesto com TTL 1h + fallback para cache stale; `write_atomic` no cache. Cancelamento cooperativo via `AtomicBool`, staging preservado para resume. `check_url` (`download-manager/src/lib.rs:135-148`) recusa não-HTTPS; `allow_insecure` só permite `http://127.0.0.1|localhost|[::1]` e **nunca é habilitado fora de testes** (grep confirma: nenhum `with_allow_insecure(true)` em `crates/*/src` ou `apps/desktop/src`; `InstanceManager::new` em `apps/desktop/src/lib.rs:39` usa o default seguro). `reqwest` com `rustls`, sem `danger_accept_invalid_certs`. Validação de URL também em `metadata-parser/src/lib.rs:374` e `loader-manager/src/profile.rs:221`. **Fabric/Quilt implementados corretamente:** profile via meta API, `inheritsFrom` confrontado com a versão do jogo (`fabric.rs:94-99`, `quilt.rs:89-92`), SHA-1/size do profile, URLs Maven validadas como HTTPS (`profile.rs:221-...`, `maven.rs`), lista de versões validada antes de instalar (`loader.rs:600-615`), cache 1h com fallback stale, teto de 100 versões listadas. **Modrinth/CurseForge implementados:** search/`get_project`/`get_versions`/`get_file` nos dois; CurseForge exige chave (env `CURSEFORGE_API_KEY` ou `providers.curseforge_api_key`), sem chave retorna `NotConfigured` honesto; 403/429 mapeados; `get_file` do Modrinth é `Unsupported` por desenho; arquivos indisponíveis reportados, não fatais (`resolve.rs:44-57`, `required` preservado) e gravados no `modpack.json`. Export round-trip coberto por testes (`export.rs:349`, `import_share_code.rs:357`).

### D-1 — [bloqueador] [Segurança] Nome de arquivo vindo da API do provedor vira caminho sem validação (traversal)
- **Evidência:** `crates/provider-curseforge/src/lib.rs:485-495` (`into_modpack_file` → `curseforge_file_path(&self.file_name)`, `crates/modpack-manager/src/resolve.rs:151-153` = `format!("mods/{file_name}")`) — `file_name` vem da resposta da API e **nunca** passa por `validate_relative_path`. `crates/instance-manager/src/modpack.rs:1007` faz `mc_dir.join(&file.path)` sem checagem de contenção. Um `file_name` como `../../evil.jar` escapa de `.minecraft`. O mesmo vale para `filename` do Modrinth em `crates/provider-modrinth/src/lib.rs:388-401` (o `path` vai para `ModpackVersion.files`; o uso atual é para baixar o ZIP do pack, mas o campo fica disponível para o mesmo join). **Contraste:** caminhos de manifesto e de ZIP **são** validados (`manifest.rs:470` `validate_relative_path`, `zip.rs`); só o caminho vindo do provedor escapa.
- **Correção:** validar o nome com `validate_relative_path` (ou rejeitar qualquer `/`, `\`, `..`) em `curseforge_file_path` e no `into_version` do Modrinth; defesa em profundidade: checar `destination.starts_with(mc_dir)` em `download_files` antes de baixar. Arquivos: `crates/provider-curseforge/src/lib.rs:485-495`, `crates/modpack-manager/src/resolve.rs:151-153`, `crates/instance-manager/src/modpack.rs:1007`. Adicionar teste com `file_name = "../../evil.jar"` em `crates/provider-curseforge/tests/curseforge_api.rs`.

### D-2 — [importante] [Segurança] Redirects: reqwest padrão permite downgrade https→http
- **Evidência:** nenhum `Client::builder()` configura política de redirect: `crates/download-manager/src/lib.rs:119-125`, `crates/version-manager/src/lib.rs:177`, `crates/loader-manager/src/http.rs:19`, `crates/provider-modrinth/src/lib.rs:56`, `crates/provider-curseforge/src/lib.rs:78`. O padrão do reqwest segue até 10 redirects, inclusive https→http. `check_url()` só valida a URL inicial (`download-manager/src/lib.rs:132-143`).
- **Impacto:** um redirect malicioso (CDN comprometido, MITM após downgrade) serve conteúdo por HTTP. O SHA-1 mitiga para arquivos com hash esperado, mas **não** para o manifesto de versões, listas de loaders e respostas de API (JSON sem hash).
- **Correção:** em todos os builders, `redirect_policy(Policy::custom(...))` rejeitando redirect para esquema ≠ https (ou `Policy::limited(10)` + revalidação do esquema da URL final); centralizar a construção do cliente num helper compartilhado. Arquivos: os 5 citados.

### D-3 — [importante] [Segurança] Sem teto de tamanho em corpos HTTP, downloads e ZIP de importação
- **Evidência:** `response.text()` sem limite em `crates/version-manager/src/lib.rs:230-...` (`get_text`), `crates/loader-manager/src/http.rs` (`text()`), `crates/provider-modrinth/src/lib.rs:86` e `provider-curseforge` (`get_json`). Em `crates/download-manager/src/lib.rs:271-...` o stream só é confrontado com `expected_size` **depois** de baixar tudo; quando `expected_size` é `None` (libs Quilt, arquivos de modpack sem `size`) não há limite algum. O ZIP de importação é lido inteiro para a RAM sem teto: `crates/instance-manager/src/modpack.rs:357-360` (`tokio::fs::read(zip_path)`), `:619` (`download_archive` lê o arquivo todo em `Vec<u8>`).
- **Correção:** `take()` com teto por tipo de resposta (ex.: manifesto/JSON ≤ poucos MB, asset index idem); no download, abortar o stream quando `downloaded > expected_size` ou acima de um teto absoluto quando não há `expected_size`; no import de ZIP, rejeitar por tamanho do arquivo antes de ler (ex.: 2 GiB) ou inspecionar por streaming. Arquivos: `crates/version-manager/src/lib.rs`, `crates/loader-manager/src/http.rs`, `crates/provider-modrinth/src/lib.rs`, `crates/provider-curseforge/src/lib.rs`, `crates/download-manager/src/lib.rs:271-...`, `crates/instance-manager/src/modpack.rs:357-360,619`.

### D-4 — [importante] [Bug] `verify_staging` só verifica existência, não hash/tamanho
- **Evidência:** `crates/instance-manager/src/install.rs:556-...` e `crates/instance-manager/src/loader.rs:890-...`: só `exists()`. O staging é **reaproveitado entre tentativas** (`prepare_staging`, `install.rs:236-252`, `loader.rs:674-...`, marcador de versão). Arquivos baixados passam por `verify_file` no cache, mas o **version JSON escrito diretamente, os natives extraídos e o profile JSON do loader nunca são revalidados** — um arquivo corrompido/adulterado no staging entre retries é promovido.
- **Correção:** antes do `merge_dir`, re-verificar SHA-1/tamanho de tudo que tem hash conhecido e re-extrair natives (ou invalidar o staging quando qualquer arquivo planejado falhar na revalidação). Arquivos: `crates/instance-manager/src/install.rs:556-...`, `crates/instance-manager/src/loader.rs:890-...`.

### D-5 — [importante] [Arquitetura] Promoção via `merge_dir` não é transacional e nunca remove arquivos obsoletos
- **Evidência:** `crates/instance-manager/src/install_common.rs:143-165` — rename arquivo a arquivo, sem rollback; falha/crash no meio deixa árvore mista (velho+novo). Além disso, nunca apaga do destino arquivos que saíram do staging (ex.: troca/downgrade de versão, natives removidos).
- **Atenuante:** a instância fica `Failed`/`NotInstalled` e o retry re-promove; o staging de versão diferente é descartado. Não é perda de dados, é inconsistência transitória.
- **Correção:** promover o diretório de versão inteiro por rename atômico quando possível; ou, antes do merge, limpar o diretório-alvo da versão; registrar a promoção como passo único no job. Arquivo: `crates/instance-manager/src/install_common.rs:143-165`.

### D-6 — [importante] [Segurança] Extração de natives sem limites anti-zip-bomb e sem checagem de symlink
- **Evidência:** `crates/library-resolver/src/lib.rs:145-189` (`extract_natives`) — `io::copy(&mut entry, &mut out)` sem checar `entry.size()` nem total acumulado, ao contrário de `crates/modpack-manager/src/zip.rs` (limites `MAX_ENTRIES`/`MAX_TOTAL_UNCOMPRESSED_BYTES`/`MAX_ENTRY_UNCOMPRESSED_BYTES`/`MAX_EXPANSION_RATIO`). Não há checagem de symlink (o `zip` crate expõe symlink como arquivo; `File::create` escreveria o conteúdo do link como arquivo regular — sem escape, mas sem a defesa explícita). A guarda de escape por `canonicalize` existe e está correta (linhas 167-183; teste `extract_natives_honours_exclusions_and_blocks_escape` cobre `../escape.txt`), mas roda **depois** de `create_dir_all(parent)`.
- **Correção:** reutilizar os mesmos limites de `crates/modpack-manager/src/zip.rs` e pular entradas symlink (mesmo `is_symlink()` de `zip.rs`); validar o destino **antes** de criar diretórios. Arquivo: `crates/library-resolver/src/lib.rs:145-189`.

### D-7 — [importante] [Segurança] Arquivos sem SHA-1 de origem são instalados sem verificação e o hash autocalculado vira "confiável"
- **Evidência:** Quilt: `crates/instance-manager/src/loader.rs:735-770` — se `artifact.sha1` vazio, tenta o sidecar `.sha1` (`loader-manager/src/lib.rs:fetch_library_sha1`); se ausente, baixa com `expected_sha1: None` e só emite `warn!`, depois (`:790-...`) preenche o profile com o hash **do próprio arquivo baixado**. O mesmo padrão em modpacks: `crates/instance-manager/src/modpack.rs:1035-1055` — arquivo sem `sha1` no manifesto (ex.: CurseForge sem hash algo 1, `provider-curseforge/src/lib.rs:427-433` retorna `None`) é baixado sem verificação e o hash autocalculado é gravado no `modpack.json`.
- **Correção:** exigir sidecar/hash ou falhar o arquivo com erro explícito; no mínimo, persistir um flag `unverified: true` no registro e exibir aviso permanente na UI da instância. Arquivos: `crates/instance-manager/src/loader.rs:735-790`, `crates/instance-manager/src/modpack.rs:1035-1055`, `crates/modpack-manager/src/record.rs`.

### D-8 — [importante] [Parcial] Sem download automático de runtime Java, com justificativa incorreta no código
- **Evidência:** `crates/instance-manager/src/loader.rs:419-425` e `launch.rs:425`: *"Mojang does not publish a documented public source for its runtimes"*. **A fonte pública existe** e é a mesma usada pelo launcher oficial e pelo Prism (verificado contra o PrismLauncher, consulta apenas): índice público em `https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json` (mesmo host do manifesto de versões), com manifesto por plataforma contendo, por arquivo, `sha1`, `size`, `url` (downloads `lzma`/`raw` em `piston-data.mojang.com`) e entradas `target` (symlinks) e `executable`. O Prism baixa automaticamente o runtime adequado desde a 9.0 ("managed Java"). "Não documentado formalmente" ≠ "não existe". Hoje o usuário precisa instalar Java manualmente (Temurin etc.).
- **Correção:** implementar o runtime manager reutilizando o download-manager (SHA-1/tamanho por arquivo, staging, contenção de caminho, tratamento de symlinks e bit executável no Unix), guardado em `<data-root>/java/`; ou, no mínimo, corrigir a mensagem para "não implementado ainda". Arquivos: `crates/instance-manager/src/loader.rs:419-425`, `launch.rs:425`, novo crate ou módulo de runtime (a decidir), `crates/java-manager/src/lib.rs`.

### D-9 — [importante] [Segurança] Alocação/leitura sem teto a partir de tamanho declarado no ZIP
- **Evidência:** `crates/library-resolver/src/lib.rs:202` — `Vec::with_capacity(entry.size() as usize)` em `read_zip_entry` (tamanho vem do cabeçalho do ZIP; valor enorme pode tentar alocar muito antes de falhar). `crates/mod-manager/src/metadata.rs:72-75` — `read_entry` faz `read_to_string` sem teto em `fabric.mod.json`/`quilt.mod.json`/`META-INF/mods.toml` de JARs vindos do disco do usuário.
- **Correção:** limitar com `.take(LIMITE)` / `read_to_end` com teto (ex. 1 MiB para metadados de mod) em ambos os arquivos. Risco baixo (arquivos locais / JARs com hash verificado), por isso importante-baixo — tratado como importante pela classe (alocação controlada por entrada externa). Arquivos: `crates/library-resolver/src/lib.rs:202`, `crates/mod-manager/src/metadata.rs:72-75`.

### D-10 — [documentado, não é bug] Forge/NeoForge: decisão de NÃO automatizar o instalador oficial — a confirmar com o usuário
- **Evidência:** `crates/loader-manager/src/forge.rs:8-16`, `neoforge.rs:10-15`, `model.rs:119-127`, `instance-manager/src/loader.rs:10-15`. `fetch_profile` retorna `LoaderError::InstallerRequired` com URL oficial do Maven, nome do installer e instruções; o usuário roda `java -jar ...` e o Stratus verifica depois. O Prism também não executa o installer JAR no cliente (instalação em um clique via meta-servidor com perfis pré-gerados; o instalador roda no pipeline de geração dos metadados, não na máquina do usuário — confiança média, sem varredura exaustiva do repositório). **A decisão do Stratus é consistente com o comportamento do Prism no cliente.** A diferença é de UX/infraestrutura: o Prism tem uma fonte confiável de perfis pré-gerados e o Stratus não. Um caminho futuro que respeita a decisão seria consumir perfis pré-gerados (meta próprio ou equivalente) — jamais rodar o installer.
- **O que `verify_loader_install` realmente checa** (`instance-manager/src/loader.rs:222-...`): profile existe em `versions/<pid>/<pid>.json`; `id` == esperado; `inheritsFrom` == versão do jogo; `mainClass` não vazia; cada biblioteca com artefato existe e, **se tiver SHA-1**, o hash confere. Gaps menores: bibliotecas sem artefato são puladas silenciosamente; bibliotecas sem SHA-1 só têm existência checada; `mainClass` não é comparada com a esperada do loader; não há checagem contra a lista upstream de bibliotecas.
- **Correção (menor):** registrar no erro quais bibliotecas sem hash ficaram só com existência checada; opcionalmente comparar `mainClass` com a conhecida de cada loader. Arquivos: `crates/instance-manager/src/loader.rs:222-...`.

### D-11 — [menor] [Arquitetura] Import de modpack completa com sucesso mesmo com loader falho
- **Evidência:** `crates/instance-manager/src/modpack.rs:759-775` — falha de loader Fabric/Quilt durante import só gera `warn!`; o job termina `Completed` com a instância `Installed` e o erro só no campo `loader_install_error`.
- **Correção:** considerar estado de job "concluído com avisos" ou, no mínimo, garantir que a UI destaque o erro do loader (o `DetailsPanel` já tem área de loader — verificar visualmente que o erro aparece). Arquivos: `crates/instance-manager/src/modpack.rs:759-775`, `frontend/src/components/instances/DetailsPanel.tsx`.

### D-12 — [menor] [Bug] Exportação: `modlist.html` sem links
- **Evidência:** `render_modlist` (`crates/modpack-manager/src/export.rs:179-187`) gera `<li>nome</li>` sem links — o `modlist.html` real do CurseForge tem links para os projetos.
- **Correção:** incluir `href` quando houver URL/projeto conhecido. Arquivo: `crates/modpack-manager/src/export.rs:179-187`.

### D-13 — [menor] [Segurança] Share code: 3 divergências menores vs `SHARE_CODE_SPEC.md`
- **Evidência:** formato `STRATUS1-<base64url(deflate(JSON))>` (`share.rs:52-...`, `share_link` → `stratus://modpack?code=`); limites 256 KiB / 500 arquivos; validação **antes** de criar instância ou baixar (`instance-manager/src/modpack.rs:239-249`, comando em `apps/desktop/src/commands/mod.rs:588`); aceita código cru e link (com percent-decoding); aviso de overrides sempre presente (`OVERRIDES_WARNING`, `share.rs:76-...`); origem `share-code` registrada em `modpack.json` e em `instance.modpack.provider`, código cru não guardado (`modpack.rs:283-306`); testes de round-trip, rejeição (prefixo, truncado, adulterado, traversal, provider desconhecido) e export→código→import (`tests/import_share_code.rs:357-471`). Divergências: **S1** — spec pede `url+sha1+size+path` para Modrinth; implementação exige só `url` (`share.rs:339-352`, `sha1`/`size` opcionais). **S2** — `is_http_url` aceita `http://` no código (`share.rs:375-380`); um código com URL `http://` passa na decodificação e só falha depois, no download. **S3** — validação do loader só checa versão não vazia (`share.rs:335-...`); o `kind` é enum (seguro), mas a versão não é confrontada com lista alguma na decodificação — a checagem real acontece só na instalação.
- **Correção:** S1 — na geração (`encode_share_code_for_record`), falhar ou avisar quando um arquivo Modrinth não tem SHA-1; documentar a leniência na decodificação. S2 — exigir `https://` em `validate_share_file`. S3 — registrar como decisão, não bug. Arquivo: `crates/modpack-manager/src/share.rs:335-380`.

---

## 6. Frontend vs mockup (doc 14 v1.1)

**Verificado e aprovado:** sidebar com os 7 itens em PT-BR na ordem do mockup, badge real de jobs, instância atual no rodapé, seletor de tema funcional (`Sidebar.tsx:14-22`); busca central real que filtra instâncias (`Library.tsx:114`, `Header.tsx`); nome da conta real ou "Convidado", sem controles de janela falsos (`Header.tsx`); hero com arte SVG própria, não a captura do Minecraft (exigência do doc 14 §7); cards de instância com Jogar dividido e borda roxa no selecionado; painel de detalhes com Jogar/Editar/Duplicar/Excluir reais; "Modpacks em Destaque" com dados reais do Modrinth; barra de download só com job ativo, com cancelar (X) e **sem** botão de pausar falso (doc 14 §9); estados loading/error/empty em Biblioteca, Modpacks, Mods, Downloads e Contas. **Nenhum dado fictício encontrado** — grep por `mock/fake/placeholder` só retorna comentários afirmando a ausência de dados falsos e placeholders de input (`/caminho/...`, `Ex.: ...`); os exemplos do mockup (DMZ Ultra, ATM 10, Better Minecraft, StoneBlock 3, "AlexbavGamer") só aparecem se existirem de verdade. Compartilhar/importar por código implementados na página Modpacks (`Modpacks.tsx:74-90, 250-306`). `frontend/dist/` estava atualizado no momento da auditoria (build re-executado aqui: 1610 módulos, PASS).

### U-1 — [menor] [Parcial] Cards em destaque usam letra inicial, não capa
- **Evidência:** `frontend/src/pages/Library.tsx:382` (`pack.name.slice(0, 1)`). O doc 14 §11 proíbe copiar capas de terceiros, mas o Modrinth fornece `icon_url` real — dá para usar a imagem oficial sem copiar nada.
- **Correção:** renderizar `icon_url` quando presente, com fallback para a letra. Arquivo: `frontend/src/pages/Library.tsx:382` (e checar `Modpacks.tsx` para o mesmo padrão).

### U-2 — [menor] [Parcial] Barra de download sem bytes/velocidade e mostra só o 1º job
- **Evidência:** `frontend/src/components/downloads/DownloadBar.tsx:22-44` — mostra rótulo + estágio, mas não "42,3 MB / 78,1 MB · 3,2 MB/s" do mockup. A ausência do pause está correta (doc 14 §9).
- **Correção:** exibir `downloaded/total` do progresso do job e velocidade calculada. Arquivo: `frontend/src/components/downloads/DownloadBar.tsx:22-44`.

### U-3 — [menor] [Bug] Placeholder da busca promete mais do que ela faz
- **Evidência:** `frontend/src/pages/../components/layout/Header.tsx:29`: "Buscar instâncias, modpacks ou versões..." — mas a busca só filtra instâncias (`Library.tsx:114`).
- **Correção:** restringir o placeholder ou estender a busca. Arquivos: `frontend/src/components/layout/Header.tsx:29`, `frontend/src/pages/Library.tsx:114`.

### U-4 — [menor] [Parcial] Chevron do Jogar dividido é um controle morto visível
- **Evidência:** `frontend/src/components/instances/InstanceCard.tsx:78-88` — botão desabilitado com título "Opções de lançamento chegam depois". Aceitável como placeholder explícito; considerar ocultar até existir a funcionalidade.
- **Correção:** ocultar o chevron até a funcionalidade existir. Arquivo: `frontend/src/components/instances/InstanceCard.tsx:78-88`.

### U-5 — [menor] [Parcial] Botão "Ver novidades" desabilitado — conforme o doc, não é bug
- **Evidência:** `frontend/src/components/layout/Hero.tsx` — desabilitado com nota explicativa; o doc 14 §7 **determina** exatamente isso até existir feed de novidades.
- **Correção:** nenhuma (registrado para não reabrir como bug).

### U-6 — [menor] [Bug] Divergência de versão no rótulo (repetida em A/B/C — uma só correção)
- **Evidência:** `frontend/src/components/layout/Sidebar.tsx:50` mostra `v1.0.0-dev`; `frontend/src/pages/About.tsx:7` — `Versão 1.0.0-dev — Fase 5 (Loaders)`; contra `version = "0.1.0"` no workspace (`Cargo.toml`), `frontend/package.json` e `apps/desktop/tauri.conf.json`.
- **Correção:** fonte única de verdade para a versão exibida (ler `package.json`/Tauri em vez de string fixa). Arquivos: `frontend/src/components/layout/Sidebar.tsx:50`, `frontend/src/pages/About.tsx:7`.

---

## 7. Segurança (síntese — ver detalhes nas seções acima)

| # | Achado | Severidade | Onde |
|---|---|---|---|
| S-1 | Traversal por nome de arquivo do provedor (D-1) | bloqueador | `provider-curseforge/src/lib.rs:485`, `resolve.rs:151`, `modpack.rs:1007` |
| S-2 | Args JVM / `java_executable` sem sanitização de `instance.json` restaurado (ver abaixo) | bloqueador | `launch-engine/src/lib.rs:101,164`, `mod-manager/src/advanced.rs:272` |
| S-3 | Redirect https→http permitido (D-2) | importante | 5 builders reqwest |
| S-4 | Sem teto de tamanho em HTTP/downloads/ZIP (D-3) | importante | version/loader/providers/download/modpack |
| S-5 | Natives sem limites anti-zip-bomb (D-6) | importante | `library-resolver/src/lib.rs:145-189` |
| S-6 | Arquivos sem SHA-1 instalados sem verificação (D-7) | importante | `loader.rs:735-790`, `modpack.rs:1035-1055` |
| S-7 | Código colado sem `state` pula CSRF (AU-3) | importante | `accounts.rs`, `pkce.rs` |
| S-8 | Alocação sem teto a partir de tamanho de ZIP (D-9) | importante | `library-resolver/src/lib.rs:202`, `metadata.rs:72-75` |
| S-9 | `Debug` com chave CurseForge / tokens em claro (ver abaixo) | menor | `provider-curseforge/src/lib.rs:52-57`, `flow.rs:24,77` |
| S-10 | Comandos Tauri aceitam caminhos arbitrários (intencional, documentar) | menor | `commands/mod.rs` (export/backup/restore/add_*) |
| S-11 | Cache do manifesto sem integridade (só ameaça local) | menor | `version-manager/src/lib.rs` |

### S-2 — [bloqueador] [Segurança] `jvm_arguments`/`game_arguments` e `java_executable` vêm do `instance.json` sem sanitização
- **Evidência:** `crates/launch-engine/src/lib.rs:101,164` anexa os args da instância ao comando Java; `set_instance_java` aceita caminho arbitrário (probado, mas executado depois no launch). Um `instance.json` malicioso — ex.: via backup restaurado (`restore_instance`, `crates/mod-manager/src/advanced.rs:272-...`, que carrega o `instance.json` do ZIP) — pode definir `-javaagent:/caminho/malicioso.jar`, `-agentlib`, `-Xbootclasspath` ou apontar `java_executable` para qualquer binário, executado no launch.
- **Correção:** sanitizar na carga/restauração: permitir apenas flags conhecidas (`-Xms/-Xmx/-D...` com allowlist) e rejeitar `-javaagent/-agentlib/-Xbootclasspath/-jar`; validar `java_executable` contra a lista de Javas detectados ou exigir confirmação. Arquivos: `crates/launch-engine/src/lib.rs:101,164`, `crates/mod-manager/src/advanced.rs:272-...`, `crates/launcher-core/src/instance.rs` (validação na carga).

### S-9 — [menor] [Segurança] `Debug` com segredos em claro
- **Evidência:** `CurseForgeClient` deriva `Debug` com o campo `api_key` (`crates/provider-curseforge/src/lib.rs:52-57`); o mesmo vale para structs de config que carregam a chave. Hoje nenhum log imprime o cliente (grep por `token/api_key` em logs não achou vazamento), mas é um footgun. O mesmo para `MicrosoftTokenResponse`/`FullLogin` (AU-4).
- **Correção:** `Debug` manual com a chave redigida (ou `secrecy::SecretString`). Arquivos: `crates/provider-curseforge/src/lib.rs:52-57`, `crates/auth-manager/src/flow.rs:24,77`.

**Verificado OK (segurança):** refresh tokens no keyring do SO (`auth-manager/src/store.rs:26-...`, nunca em arquivo/log); chave CurseForge em `config.json` local em texto claro — documentado e aceitável para arquivo local, sem envio a terceiros; launch por vetor de argumentos, sem shell (`launch-engine/src/lib.rs:443-448`; `java-manager` usa `Command::new(executável)` com args fixos); abertura de navegador com URL fixa + PKCE (`auth-manager/src/accounts.rs:463-469`); extração de ZIP de modpack com traversal/symlink/limites e nada executado (`zip.rs`); parsing do share link sem fetch de rede (sem SSRF/open-redirect); capabilities Tauri mínimas (só `core:default`, título de janela e `dialog:allow-open`, sem plugin de fs); `unsafe` só em `crates/launch-engine/src/lib.rs:636` — `libc::kill(pid, SIGTERM)` para encerrar o jogo, legítimo.

---

## 8. Verificado e aprovado (sem achado — resumo)

- Testes 203/0/4; `fmt` limpo; `clippy` 0 erros; 1 `expect` inalcançável em produção; zero `panic!`/`todo!`/`unimplemented!` em `src`.
- Integração Tauri 53/53 comandos, DTOs conferem, eventos conferem, capabilities mínimas.
- HTTPS-only (com exceção só para loopback em testes), SHA-1/tamanho em downloads com hash, retry/resume, staging transacional, zip-slip nos modpacks e backups, share-code conforme a spec (3 divergências menores).
- Auth conforme `AUTH_MICROSOFT.md` (client ID, redirect, endpoints, escopo, PKCE, keyring, logout); Fabric/Quilt corretos; Modrinth/CurseForge corretos; frontend sem dados fictícios; mockup seguido com as substituições documentadas no doc 14.

## 9. Não verificado (limites desta auditoria)

1. **Windows:** nenhum build, teste ou execução no Windows (caminhos, `cmd /C start`, Tauri desktop, Credential Manager). É o alvo inicial do projeto — a estabilização exige validação lá.
2. **Runtime do app:** janela nunca aberta; fluxos de clique-a-clique (instalar, jogar, login) não testados em execução real.
3. **Rede real:** nenhum download/instalação executado (tudo por leitura de código + testes com fixtures); testes `#[ignore]` de rede não rodados.
4. **Login Microsoft real / refresh real / XSTS real:** só fixtures + página de authorize observada; aprovação da API do Minecraft pendente.
5. **Arquivos reais:** nenhum `.mrpack` real testado (A-1 não confirmado em prevalência); backup ZIP de `mod-manager/src/backup.rs` não lido em profundidade nesta parte (só o de modpack); profundidade da redactação do diagnóstico não verificada campo a campo; se a UI exibe o erro de loader após import com loader falho (D-11) — precisa de checagem visual no app rodando.
6. **Deps:** `cargo audit` **rodado nas correções** (cargo-audit 0.23.0, 590 deps): 7 vulnerabilidades (`libsqlite3-sys` 0.35.0 CVE-2026-119375; `zip` 4.6.1, 6 advisories) + 4 "unmaintained" (chrono, zbus_names, zvariant, zvariant_derive) — ver A-8 na seção "Correções aplicadas".
7. **`cargo clippy` na Parte A:** o auditor A não conseguiu executá-lo (avisos de risco de execução do sistema); o coordenador executou depois — 0 erros, 12 warnings (ver §0/A-3).

---

## 10. Lista de tarefas priorizada para a estabilização

**Status após a rodada de correções (2026-12-05): ver a tabela na seção "Correções aplicadas" acima. Resumo: 51 corrigidos, 5 parciais (B-1, A-8, P-7, P-11, AU-5), 1 não corrigido (AU-1, externo).**

Ordem exigida: compilação/testes → integração Tauri → persistência → auth → downloads → segurança → UI. Dentro de cada grupo, por severidade.

### 10.1 Compilação e testes (bloqueador primeiro)
1. [B-1] Compilar o desktop com tipos: instalar deps Tauri 2 (Linux) ou build no Windows; rodar `cargo check -p stratus-launcher-desktop` + `cargo tauri dev`; registrar o resultado no README. **Bloqueador. — ⚠️ parcial: harness passou; build real continua bloqueado pelo ambiente (ver Correções/B-1).**
2. [A-1] Corrigir `inspect_archive` para entradas de diretório + teste com `zip.add_directory("overrides/")`. **Importante.**
3. [A-3] Zerar os 12 warnings do clippy (3 em produção primeiro). **Menor.**
4. [A-2] Alinhar doc/código dos retries (3 vs 4 tentativas). **Menor.**
5. [A-4/A-5] Remover `read_zip_entry` morta e `sha1_hex` duplicado. **Menor.**
6. [A-6/A-7] Eliminar o `expect` em `accounts.rs:125`; logar erros engolidos em `install.rs:332` e `advanced.rs:305`. **Menor.**
7. [A-9] Resolver `JobState::Cancelling` inalcançável (remover ou implementar 2 fases). **Menor.**
8. [A-8] `cargo audit` + alinhar duplicatas controláveis (`sha2`/`rand`). **Menor. — ⚠️ parcial: audit rodado (7 vulns + 4 unmaintained); upgrades exigem major bumps, pendentes (ver Correções/A-8).**

### 10.2 Integração Tauri
9. [T-1] Ligar `get_modpack_project`, `get_instance_modpack`, `export_modpack` na UI (ou remover e documentar). **Importante.**
10. [T-2] Ouvir `job-stage-changed` no frontend (ou emitir `JobProgress` junto). **Importante.**
11. [T-3] Corrigir CSP para a skin da conta (`img-src https:` ou servir via `asset:`) e confirmar no app real. **Importante.**
12. [T-4/T-5] Erro estruturado `{code, message}` no IPC; `JobDto.state` via `as_str()`. **Menor.**
13. [T-6] Decidir sobre `jvm_arguments`/`game_arguments` no `CreateInstanceRequest`. **Menor.**

### 10.3 Persistência
14. [P-1] Reconciliação na startup (`instance.json` ↔ SQLite) ou inversão do modelo declarado. **Importante.**
15. [P-2] Unificar `persist_instance` (1 lugar), escrita atômica JSON-then-SQLite, rollback completo no rename. **Importante.**
16. [P-3] Helper `atomic_write` com `fsync` para config, accounts e `instance.json`. **Importante.**
17. [P-4] Delete: apagar `installed_files` + jobs, ordem DB-antes-de-diretório, recusar com jogo rodando. **Importante.**
18. [P-5] Resetar `Installing → Failed` na startup para instâncias sem job ativo. **Importante.**
19. [P-6] Mapear `install_loader`/`install_modpack` em `row_to_job` + teste de round-trip dos 7 tipos. **Importante.**
20. [P-7] Backup de `config.json` corrompido antes de sobrescrever + aviso na UI. **Importante. — ⚠️ parcial: backup + log feitos; aviso na UI pendente.**
21. [P-8] `PRAGMA busy_timeout = 5000` (ou conexão compartilhada). **Importante.**
22. [P-9/P-10/P-11/P-12] `DELETE` incondicional em `record_all`/`replace_*`; remover tabela `settings` ou usá-la; erro em vez de `warn` em `load_from_db`; remover/usar `AppState.config` e só salvar config quando mudar. **Menor. — ⚠️ parcial: P-9/P-10/P-12 feitos; P-11 parcial (ver Correções).**

### 10.4 Auth
23. [AU-1] Validação ao vivo de ponta a ponta após aprovação da API do Minecraft (login real, Xbox, XSTS, perfil, refresh, logout). **Bloqueador (externo). — ❌ não corrigido: depende de aprovação + máquina com navegador/keyring.**
24. [AU-2] Aceitar refresh sem `refresh_token` rotacionado + fixture. **Importante.**
25. [AU-3] Exigir URL completa com `state` no `complete_account_login` (ou documentar e remover `state` do DTO). **Importante.**
26. [AU-5] Checagem de igualdade de `uhs`; completar mapa XErr; verificar header `x-xbl-contract-version` ao vivo. **Menor. — ⚠️ parcial: `uhs` e XErr feitos; header só se resolve no teste ao vivo (AU-1).**
27. [AU-4/AU-6] `Debug` manual com tokens redigidos; conferir UUID no refresh; ordenar remove/store_login; migração+backup de `accounts.json`. **Menor.**

### 10.5 Downloads, loaders e modpacks
28. [D-8] Corrigir a justificativa dos runtimes Java e implementar o download do índice público da Mojang (ou documentar "não implementado"). **Importante.**
29. [D-4] Revalidar hash/tamanho do staging antes da promoção. **Importante.**
30. [D-5] Promoção atômica do diretório de versão / limpeza do alvo antes do merge. **Importante.**
31. [D-7] Falhar (ou sinalizar `unverified`) arquivos sem SHA-1 de origem. **Importante.**
32. [D-10] Registrar no erro as bibliotecas sem hash na verificação de Forge/NeoForge; comparar `mainClass`. **Menor.**
33. [D-11] Job "concluído com avisos" ou destaque do erro de loader na UI. **Menor.**
34. [D-12] Links no `modlist.html` exportado. **Menor.**
35. [D-13] Share code: exigir `https://` (S2); SHA-1 obrigatório ou aviso na geração (S1); documentar S3. **Menor.**
36. [P-13] Comandos `get_config`/`update_config` + UI em Settings (sem isso, trocar client ID/chave exige editar arquivo). **Importante.** *(Colocado aqui por depender da UI de Settings; o backend é persistência/config.)*

### 10.6 Segurança (ordem de execução dentro do grupo)
37. [D-1/S-1] Validar nome de arquivo do provedor + contenção `starts_with(mc_dir)` + teste de traversal. **Bloqueador.**
38. [S-2] Sanitizar args JVM / `java_executable` na carga e na restauração de backup (allowlist, rejeitar `-javaagent/-agentlib/-Xbootclasspath/-jar`). **Bloqueador.**
39. [D-2/S-3] Política de redirect https-only em todos os clientes HTTP. **Importante.**
40. [D-3/S-4] Tetos de tamanho em corpos HTTP, downloads e ZIP de importação. **Importante.**
41. [D-6/S-5] Limites anti-zip-bomb + skip de symlink em `extract_natives`; validar destino antes de `create_dir_all`. **Importante.**
42. [D-9/S-8] Teto em `Vec::with_capacity` de ZIP e em `read_to_string` de metadados de mod. **Importante.**
43. [S-9] `Debug` manual com segredos redigidos (CurseForge + auth). **Menor.**
44. [S-10/S-11] Documentar a decisão de caminhos arbitrários nos comandos Tauri; aceitar ou mitigar cache de manifesto sem integridade. **Menor.**

### 10.7 UI
45. [U-6] Fonte única de verdade para a versão exibida (alinhar `v1.0.0-dev` vs `0.1.0`). **Menor.**
46. [U-1] Usar `icon_url` real do Modrinth nos cards em destaque (fallback: letra). **Menor.**
47. [U-2] Bytes/velocidade na barra de download; mostrar todos os jobs ativos (ou contador). **Menor.**
48. [U-3] Corrigir placeholder da busca (ou estender a busca). **Menor.**
49. [U-4] Ocultar o chevron morto do Jogar até a funcionalidade existir. **Menor.**
50. [U-5] Nenhuma ação (botão "Ver novidades" desabilitado é o comportamento determinado pelo doc 14 §7).

### Decisões — como ficaram (2026-12-05, ver "Correções aplicadas")
- **Forge/NeoForge:** instalação automática via **Meta do PrismLauncher, sem executar o instalador oficial**. O pedido do Forge para não automatizar o instalador é atendido por construção.
- **Java runtimes:** download automático **implementado** (índice público da Mojang).
- **Comandos órfãos / config sem UI:** **ligados na UI** (não removidos).
- **`instance.json` vs SQLite:** **`instance.json` é a fonte da verdade**; SQLite é o índice, com reconciliação na startup.
