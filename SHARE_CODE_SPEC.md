# Compartilhamento de modpacks via código e link — especificação (extra da Fase 7)

Aprovado pelo usuário em 2026-12-05, a implementar antes da Fase 8, mesmo prazo (12:00 -03).
Sem servidor, sem código curto, sem backend novo.

## Formato

- Código atual (v2): `STRATUS2-<base64url(bzip2-9(JSON compacto))>`, versionado (`format_version: 2`).
- Compressão: o JSON compacto é comprimido com **bzip2 nível 9** antes do base64url — medido num fixture realista de configs/scripts (442 KiB de JSON): 26,5 KiB de código, contra 45,7 KiB com DEFLATE nível 9, 33,5 KiB com brotli 11 e 36,8 KiB com zstd 22; a decodificação fica abaixo de 10 ms nesse fixture. O prefixo versionado permite evoluir o formato.
- Código antigo (v1): `STRATUS1-<base64url(deflate(JSON compacto))>`, `format_version: 1`, **só decodificação** — a geração não emite mais v1, mas códigos v1 antigos continuam importando (sem overrides).
- Link: `stratus://modpack?code=<código com URL-encoding>`.
- Aceitar na importação tanto o código cru quanto o link `stratus://`.
- Não inventar domínio https próprio nem registrar protocolo fora do que o Tauri já suporta neste projeto.
- Link oficial da CurseForge continua NÃO suportado (ADR-007, endpoint indocumentado).

## Conteúdo do código

- `format_version: 2`, nome do pacote, `game_version`, loader + versão do loader.
- `files[]`: cada arquivo com provider (`modrinth`/`curseforge`), `project_id`, `file_id` (CurseForge) ou `url`+`sha1`+`size`+`path` (Modrinth). Arquivos de ATLauncher, FTB e Technic compartilham como arquivos de URL direta, como os do Modrinth. Só a lista de mods/jogo/loader — os `.jar` nunca vão no código (tamanho e redistribuição).
- `overrides[]` (só v2): arquivos embutidos de `config/`, `defaultconfigs/`, `scripts/` e `kubejs/`, com conteúdo em base64url e SHA-1 quando conhecido. No máximo 500 overrides, 256 KiB por arquivo; symlinks nunca são seguidos (um symlink apontando para fora da instância não vaza arquivos do host para o código) e arquivos grandes/ilegíveis ficam de fora e são reportados.
- `include_overrides` (geração): quando `false`, o código não carrega nenhum override (lista vazia, sem avisos de override pulado). O padrão é `true` — a UI tem o checkbox "Incluir configurações e scripts", marcado por padrão.

## Limite honesto

- Tetos v2: JSON descomprimido até **4 MiB** (~250 KB de código com bzip2-9 — medido: 16,68× de compressão); código/link até **1 MiB** de caracteres; até 500 arquivos e 500 overrides. Acima de 4 MiB de JSON a geração falha com erro acionável em pt-BR: tamanho real, os 5 maiores overrides e as duas saídas — gerar sem overrides (desmarcar "Incluir configurações e scripts") ou usar a exportação `.mrpack`.
- Tetos v1 (só decodificação): JSON até 256 KiB, sem overrides.
- Arquivos sem SHA-1 vão no código mesmo assim (ex.: CurseForge resolvido sem hash, ZIP importado cujo manifesto não trazia hash) — mas a geração avisa, em português, que eles serão instalados sem verificação de hash no destino. Arquivos sem URL de download nem ids de projeto/arquivo não podem ser representados e ficam de fora, listados no aviso.
- Fidelidade total continua sendo a exportação `.mrpack` da Fase 6: o código não carrega mundos, resource packs, screenshots nem nada fora de `config/`/`defaultconfigs/`/`scripts/`/`kubejs/`.

## Validação na decodificação (antes de criar instância ou baixar qualquer coisa)

- Prefixo (`STRATUS1-` ou `STRATUS2-`, que seleciona o codec: DEFLATE ou bzip2-9), base64url, JSON ≤ 256 KiB (v1) ou ≤ 4 MiB (v2), código/link ≤ 1 MiB de caracteres, ≤ 500 arquivos, ≤ 500 overrides, override ≤ 256 KiB, sem caminhos absolutos nem `..`, overrides só sob `config/`, `defaultconfigs/`, `scripts/` ou `kubejs/`, SHA-1 em hex válido quando presente (e conferido contra o conteúdo decodificado, no caso dos overrides), provider só `modrinth`/`curseforge` (arquivos de URL direta) ou CurseForge por `project_id`/`file_id`, loader válido, e `format_version` dentro do JSON de acordo com o prefixo (um código v1 nunca carrega overrides; um v2 tem que declarar versão 2).
- URLs de download de arquivos têm que ser `https://` (com a exceção de teste para loopback `http://127.0.0.1`/`localhost` dos servidores de fixtures locais) — um `http://` público é rejeitado na decodificação, não só no download.
- Inválido = erro estruturado, sem instância órfã.

## Importação

- Reutilizar o pipeline existente de `import_modpack`: construir o equivalente a `ParsedModpack` em memória a partir do código decodificado e seguir o mesmo job `InstallModpack` (filhos `InstallGame`/`InstallLoader`, `resolve_files`, validação SHA-1, indisponíveis reportados).
- Registrar a origem em `instance.json`/`modpack.json` (fonte = código compartilhado, sem guardar o código cru se não for necessário).

## Implementação

- Novo módulo em `modpack-manager` (ex.: `share.rs`): `encode_share_code` / `decode_share_code`.
- Camada de instância (`instance-manager/src/modpack.rs` ou equivalente): `generate_modpack_share_code(instance_id)` e `import_modpack_from_code(code, ...)`, reutilizando a importação existente.
- Comandos Tauri novos: `generate_modpack_share_code`, `import_modpack_from_code` (o link pode ser derivado do código no frontend ou num comando que devolva código + link juntos). DTOs versionados (`api_version = 1`).
- Frontend, seguindo o mockup doc 14 v1.1 e em português: botão Compartilhar (copiar código + copiar link, com o aviso sobre overrides) e campo Importar por código na página Modpacks. Sem dados fictícios.

Implementado (v2, commits `431d709d` e `4a3b0365`):

- `crates/modpack-manager/src/share.rs`: `encode_share_code` (v1, só para testes/fixtures — a geração emite v2), `encode_share_code_v2`, `decode_share_code` (aceita código cru ou link `stratus://`, com percent-decoding do parâmetro `code`), `encode_share_code_for_record(record, game_dir, include_overrides)` (coleta os overrides do diretório do jogo com `collect_share_overrides`, devolve `ShareCodeOutcome` com código, link, contagens, arquivos pulados e avisos), `write_share_overrides` (grava os overrides decodificados no diretório do jogo na importação — conteúdo é dado, nunca executado) e `parsed_modpack_from_share_code` (o equivalente em memória a `ParsedModpack` + registro de importação, com `source = "share-code"`).
- `crates/instance-manager/src/modpack.rs`: `generate_modpack_share_code(instance_id, include_overrides)` — `include_overrides` padrão `true` (o comando Tauri recebe `Option<bool>` e usa `unwrap_or(true)`); a UI de Modpacks tem o checkbox "Incluir configurações e scripts".
- Na importação por código não há archive: o importador pula a extração de overrides do ZIP e grava os overrides embutidos do payload (`PreparedImport::code_overrides`).
- Constantes em `share.rs`: `SHARE_CODE_PREFIX` (`STRATUS1-`), `SHARE_CODE_PREFIX_V2` (`STRATUS2-`), `MAX_SHARE_JSON_BYTES` (256 KiB, v1), `MAX_SHARE_JSON_BYTES_V2` (4 MiB), `MAX_SHARE_FILES` (500), `MAX_SHARE_OVERRIDES` (500), `MAX_SHARE_OVERRIDE_BYTES` (256 KiB), `SHARE_OVERRIDE_ROOTS` (`config`, `defaultconfigs`, `scripts`, `kubejs`), `MAX_SHARE_CODE_CHARS` (1 MiB).

## Testes

- Unitários de round-trip encode→decode, rejeição de código truncado/adulterado/prefixo errado/grande demais/path traversal/provider desconhecido.
- Integração de importação a partir de código contra os fixtures locais da Fase 6, e round-trip exportar → gerar código → importar preservando jogo/loader/arquivos.
- v2 (`crates/modpack-manager/src/share.rs`, módulo `tests`): round-trip com overrides, v1 continua decodificando depois da v2, rejeição de prefixo trocado com codec errado (v2 em volta de DEFLATE e vice-versa), de `format_version` em desacordo com o prefixo, de override com caminho fora das raízes (`../`, absoluto, `mods/`, `screenshots/`, `config` sem arquivo), de override acima de 256 KiB, de mais de 500 overrides, payload de ~2 MiB (entre o teto antigo de 1 MiB e o novo de 4 MiB) que codifica e decodifica, e payload acima de 4 MiB que falha com o erro acionável (tamanho real, 5 maiores overrides, as duas saídas).

## Verificação

- `cargo test` nos crates afetados (`modpack-manager`, `instance-manager`) + `npm run build`.
- README atualizado com a seção de compartilhamento v2 e as limitações atuais (sem servidor/código curto, mods só por referência, overrides só de `config/`/`defaultconfigs/`/`scripts/`/`kubejs/`, teto de 4 MiB de JSON).

## Restrições

- Não copiar código do PrismLauncher, sem `unwrap()` em dados externos, nada do pacote é executado na importação, sem compras, contas externas, publicação ou servidor novo.
- Não mexer nos arquivos do `mod-manager` da Fase 7 em andamento salvo se for estritamente necessário; este extra vive em `modpack-manager` + `instance-manager` + frontend + comandos Tauri.
