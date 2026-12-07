# Compartilhamento de modpacks via código e link — especificação (extra da Fase 7)

Aprovado pelo usuário em 2026-12-05, a implementar antes da Fase 8, mesmo prazo (12:00 -03).
Sem servidor, sem código curto, sem backend novo.

## Formato

- Código: `STRATUS1-<base64url(JSON compacto)>`, versionado (`format_version: 1`).
- Compressão (ex.: flate2) apenas se já houver dependência compatível no workspace ou custo baixo.
  - Implementado: o JSON compacto é comprimido com DEFLATE (`flate2`, já dependência transitiva
    via `zip`) antes do base64url — o formato no fio é
    `STRATUS1-<base64url(deflate(JSON compacto))>`. O prefixo versionado permite evoluir o formato.
- Link: `stratus://modpack?code=<código com URL-encoding>`.
- Aceitar na importação tanto o código cru quanto o link `stratus://`.
- Não inventar domínio https próprio nem registrar protocolo fora do que o Tauri já suporta neste projeto.
- Link oficial da CurseForge continua NÃO suportado (ADR-007, endpoint indocumentado).

## Conteúdo do código

- `format_version: 1`, nome do pacote, `game_version`, loader + versão do loader.
- `files[]`: cada arquivo com provider (`modrinth`/`curseforge`), `project_id`, `file_id` (CurseForge) ou `url`+`sha1`+`size`+`path` (Modrinth).
- Só a lista de mods/jogo/loader.

## Limite honesto

- Overrides/configs NÃO vão no código. A geração deve avisar e a UI deve dizer isso.
- Fidelidade total continua sendo a exportação `.mrpack` da Fase 6.

## Validação na decodificação (antes de criar instância ou baixar qualquer coisa)

- Prefixo, base64url, JSON ≤ 256 KiB, ≤ 500 arquivos, sem caminhos absolutos nem `..`, SHA-1 em hex válido quando presente, provider só `modrinth`/`curseforge`, loader válido.
- Inválido = erro estruturado, sem instância órfã.

## Importação

- Reutilizar o pipeline existente de `import_modpack`: construir o equivalente a `ParsedModpack` em memória a partir do código decodificado e seguir o mesmo job `InstallModpack` (filhos `InstallGame`/`InstallLoader`, `resolve_files`, validação SHA-1, indisponíveis reportados).
- Registrar a origem em `instance.json`/`modpack.json` (fonte = código compartilhado, sem guardar o código cru se não for necessário).

## Implementação

- Novo módulo em `modpack-manager` (ex.: `share.rs`): `encode_share_code` / `decode_share_code`.
- Camada de instância (`instance-manager/src/modpack.rs` ou equivalente): `generate_modpack_share_code(instance_id)` e `import_modpack_from_code(code, ...)`, reutilizando a importação existente.
- Comandos Tauri novos: `generate_modpack_share_code`, `import_modpack_from_code` (o link pode ser derivado do código no frontend ou num comando que devolva código + link juntos). DTOs versionados (`api_version = 1`).
- Frontend, seguindo o mockup doc 14 v1.1 e em português: botão Compartilhar (copiar código + copiar link, com o aviso sobre overrides) e campo Importar por código na página Modpacks. Sem dados fictícios.

## Testes

- Unitários de round-trip encode→decode, rejeição de código truncado/adulterado/prefixo errado/grande demais/path traversal/provider desconhecido.
- Integração de importação a partir de código contra os fixtures locais da Fase 6, e round-trip exportar → gerar código → importar preservando jogo/loader/arquivos.

## Verificação

- `cargo test` nos crates afetados (`modpack-manager`, `instance-manager`) + `npm run build`.
- Atualizar o README com a nova seção e as limitações (sem overrides no código, sem servidor/código curto, código longo para packs grandes).

## Restrições

- Não copiar código do PrismLauncher, sem `unwrap()` em dados externos, nada do pacote é executado na importação, sem compras, contas externas, publicação ou servidor novo.
- Não mexer nos arquivos do `mod-manager` da Fase 7 em andamento salvo se for estritamente necessário; este extra vive em `modpack-manager` + `instance-manager` + frontend + comandos Tauri.
