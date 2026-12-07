# Entrega final — zip do código-fonte

Pedido do usuário em 2026-12-05, a cumprir SOMENTE depois de concluir
a Fase 8 e o extra de compartilhamento, com todos os testes e o build
do frontend passando. Não gerar zip intermediário — ficaria desatualizado.

## Zip a criar

- Destino: `~/workspace/your_files/stratus-launcher.zip`
- Origem: todo o conteúdo de `~/workspace/stratus-launcher/`
  (código Rust, frontend, docs, README, AUTH_MICROSOFT.md,
  SHARE_CODE_SPEC.md, preview)

## Excluir

- `target/`
- `node_modules/`
- `frontend/dist/`
- `frontend/node_modules/`
- `.git/`
- arquivos temporários

## Verificação após criar

- Listar o conteúdo do zip e conferir o tamanho.
- Confirmar que estão dentro os arquivos principais:
  `Cargo.toml`, `Cargo.lock`, `apps/desktop`, `crates`,
  `frontend/package.json`.
- Informar no relatório final consolidado o caminho e o tamanho do zip.
