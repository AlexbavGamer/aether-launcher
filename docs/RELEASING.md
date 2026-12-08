# Publicando uma release do Stratus Launcher

Como cortar uma release no GitHub com os binários (Windows + Linux).
Tudo aqui foi escrito a partir dos arquivos atuais — cada caminho,
workflow e comando citados existe com esse nome. Se algo divergir,
o código está certo e este documento está desatualizado: corrija o
documento.

Docs relacionados (não duplicados aqui):

- `README.md` — visão geral, build, layout de dados.
- `docs/EXTENDING.md` — como estender o launcher.
- `.github/workflows/release.yml` — o workflow de release.
- `.github/workflows/build.yml` — o CI (testes, lint e builds).

## 1. O que uma release é (e o que não é)

Uma release é uma **GitHub Release** no repositório
`AlexbavGamer/stratus-launcher` com os binários anexados para
download manual. O usuário baixa o instalador (ou o `.exe` direto)
na página da release e roda.

**Não há auto-updater**: o launcher não verifica nem baixa
atualizações sozinho (documentado, sem endpoint ou chaves
inventadas). Quem quiser a versão nova baixa da release.

O repositório é **público** desde 2026-12-07
(`AlexbavGamer/stratus-launcher`): a release aparece para
qualquer pessoa. Versão atual: **0.1.75** (head `4034d46e`,
commit 75) — a próxima release é a tag **`v0.1.75`** (via
`release.bat`, que calcula a tag pelo número de commits).

## 2. Versão: quem manda é a tag

O esquema de versão é `0.1.<N>`, onde `N` é o número de commits
do branch (o mesmo esquema do script de auto-versão do
`build-all.bat`). A **tag** é a fonte da verdade:

- A tag `v0.1.123` significa a versão `0.1.123`.
- O workflow grava a versão da tag nos arquivos de versão antes
  de buildar (`scripts/set-version.mjs`): `apps/desktop/tauri.conf.json`,
  `frontend/package.json` e o `version` de `[workspace.package]` no
  `Cargo.toml`. Os arquivos commitados podem estar defasados — não
  importa, a tag manda.
- A versão que a página Sobre mostra vem do `package.json` (o Vite
  injeta em `__APP_VERSION__`, veja `frontend/vite.config.ts`), então
  ela também sai da tag. `frontend/src/version.ts` não precisa de
  edição.

Nunca edite a versão na mão para cortar uma release: crie a tag
certa e deixe o workflow fazer o resto.

## 3. Como cortar uma release

### 3.1. Via `release.bat` (recomendado, no Windows)

Na raiz do repo:

```
.\release.bat
```

O script:

1. Conta os commits (`git rev-list --count HEAD`) e calcula a
   versão (`0.1.<N>`) e a tag (`v0.1.<N>`).
2. Recusa se a tag já existir (local ou no GitHub) — versão já
   lançada; faça um commit novo e rode de novo.
3. Avisa se a árvore estiver suja (não trava: a tag aponta para o
   HEAD atual, sem as alterações locais).
4. Mostra versão e tag, pede confirmação (`S`/`N`).
5. Cria a tag e dá `git push origin v0.1.<N>` — o push dispara o
   workflow "Release".

Antes de rodar: `git pull` (para a tag apontar para o HEAD atual)
e confira que o CI da `main` está verde. O workflow de release
também roda um gate de testes e lint antes de buildar (job `test`
em `.github/workflows/release.yml`): se os testes falharem, nada
é publicado — mas o CI verde continua sendo o sinal de que a tag
aponta para um commit são.

### 3.2. Via tag manual

O mesmo que o `.bat` faz, na mão:

```powershell
git pull
git tag v0.1.123
git push origin v0.1.123
```

A versão da tag tem que ser `v0.1.<N>` — o workflow recusa
qualquer outro formato e falha.

### 3.3. Via dispatch manual (rascunho para testar)

Para testar o workflow sem publicar nada:

1. No GitHub: Actions → **Release** → **Run workflow**.
2. Preencha `version` (ex.: `0.1.123`, sem o `v`), deixe `draft`
   marcado e rode.
3. O workflow roda o gate de testes antes de buildar e cria a
   release como **rascunho** (não publicada): revise os anexos e
   as notas, e publique o rascunho na interface do GitHub quando
   estiver certo. Publicar o rascunho cria a tag `v0.1.123` no
   commit atual.

## 4. O que o workflow faz

`.github/workflows/release.yml` (gatilhos: push de tag `v0.1.*`
e `workflow_dispatch` — **nunca** dispara em push comum na `main`):

| Job | O que faz |
| --- | --- |
| `prepare` | Calcula versão e tag (da tag ou do input do dispatch) e valida o formato `0.1.N`. Tag push publica de verdade (`draft: false`); dispatch cria rascunho por padrão. |
| `test` (gate) | Roda **antes** dos builds, só no Linux (`ubuntu-24.04`): `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` e `npm run build`. Sem `continue-on-error`: se qualquer passo falhar, os builds nem começam e nada é publicado. |
| `build` (matriz) | Windows (`windows-latest`) e Linux (`ubuntu-24.04`), espelhando o setup do `build.yml`: Node 24, Rust stable, cache, dependências do Tauri no Linux, Tauri CLI, `npm ci`, `scripts/set-version.mjs <versão>`, `npm run build`, `cargo tauri build` (Windows: `--bundles nsis,msi`; Linux: `--bundles deb,appimage`). Só roda se `prepare` e `test` passarem (`needs: [prepare, test]`). |
| `release` | Baixa os artefatos dos dois builds, gera um arquivo `.sha256` ao lado de cada binário (`sha256sum`, dos bytes exatos que serão publicados) e cria a GitHub Release (`softprops/action-gh-release@v3`) com as notas geradas pelo GitHub a partir dos commits — nada de changelog inventado. |

Permissão mínima: o workflow roda com `contents: read`; só o job
`release` tem `contents: write`.

## 5. Anexos da release

| SO | Arquivos |
| --- | --- |
| Windows | `stratus-launcher.exe` (o exe direto, que é como se roda hoje), `*.msi` (instalador MSI), `*-setup.exe` (instalador NSIS) |
| Linux | `*.deb`, `*.AppImage` |

Cada binário leva um arquivo de checksum ao lado, com o mesmo
nome + `.sha256` (ex.: `stratus-launcher_0.1.123_amd64.deb.sha256`),
no formato do `sha256sum` (`"<hash>  <arquivo>"`). Para conferir
um download:

```
sha256sum -c <arquivo>.sha256
```

(os dois arquivos precisam estar no mesmo diretório). Os nomes
dos arquivos trazem a versão (ex.:
`stratus-launcher_0.1.123_amd64.deb`). Se algum anexo faltar, o
workflow falha (`fail_on_unmatched_files: true`) em vez de
publicar uma release incompleta. O GitHub ainda anexa
automaticamente os dois arquivos de código-fonte (`.zip` e
`.tar.gz`); eles não são binários do launcher.

A release mais recente publicada é a **v0.1.65** (2026-12-08,
5 binários + 2 arquivos de fonte = 7 anexos) — cortada antes
do gate de testes e dos checksums existirem, então ela não tem
arquivos `.sha256`.

## 6. Se algo der errado

- **Workflow falhou no gate de testes (`test`):** nenhum build
  rodou e nada foi publicado — é o comportamento esperado. Corrija
  a falha (rode o mesmo conjunto localmente: `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, `npm run build` — nesta VM o teste é
  `cargo test --workspace --exclude stratus-launcher-desktop`,
  porque o crate do desktop não compila aqui; ver AUDIT.md, B-1),
  faça um commit novo (o número de commits muda, então a próxima
  versão é outra) e corte a release de novo. Não apague a tag para
  "tentar de novo no mesmo commit": a tag aponta para o commit com
  o teste quebrado; o gate vai falhar igual.
- **Workflow falhou no build:** corrija o problema, apague a tag
  (`git tag -d v0.1.123` + `git push origin :v0.1.123`) e corte a
  release de novo. Se a release já foi criada (rascunho ou
  publicada), apague-a na interface do GitHub antes de refazer.
- **Versão errada na release:** a versão vem da tag — não tem como
  "corrigir" a release; apague tag + release e corte de novo com a
  tag certa.
- **Tag já existe:** o `release.bat` recusa; faça um commit novo
  (o número de commits muda, então a próxima versão é outra) e
  rode de novo.
- **Re-rodar o workflow:** na aba Actions dá para re-rodar uma run
  falhada; se a release já existir, a criação falha — apague a
  release e rode de novo.
