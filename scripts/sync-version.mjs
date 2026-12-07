#!/usr/bin/env node
/**
 * sync-version.mjs — a versão do launcher segue o git, sozinha.
 *
 * Calcula a versão a partir do número de commits do branch atual
 * (`git rev-list --count HEAD`) e escreve `0.1.<n>` nos 4 lugares
 * onde a versão vive:
 *   - apps/desktop/tauri.conf.json  (versão do instalador/MSI/NSIS)
 *   - frontend/package.json         (versão que o Vite injeta na UI)
 *   - Cargo.toml                     ([workspace.package] version)
 *   - frontend/src/version.ts       (APP_COMMIT + APP_COMMIT_DATE)
 *
 * Regras:
 * - Base `0.1` fixa: major.minor só muda quando o usuário pedir.
 * - Mesmo commit = mesma versão: dois builds do mesmo commit dão
 *   a mesma versão (o certo — mesmo código, mesma versão).
 * - Idempotente: rodar duas vezes sem commit novo não muda nada
 *   (cada arquivo só é reescrito quando o conteúdo muda). Por
 *   isso a data gravada é a data do COMMIT (`git log -1`), e não
 *   a hora da execução — a hora da execução mudaria o arquivo
 *   a cada build e sujaria o `git status` à toa.
 * - Nunca quebra o build: sem git (ou git falhando), avisa e
 *   sai com código 0 sem tocar em nenhum arquivo — o build
 *   continua com a versão que já estava nos arquivos.
 *
 * Quem roda: `build-all.bat` (passo 2/4, depois do `git pull` e
 * antes do build do frontend). `cargo tauri dev` e o CI não
 * passam pelo script e continuam usando a versão dos arquivos.
 *
 * Aviso sobre `git pull`: o script deixa os 4 arquivos acima
 * modificados no working tree (o bump de versão local). O pull
 * seguinte continua funcionando, porque o remoto não mexe
 * nesses arquivos — mas se um dia o pull reclamar deles, basta
 * `git checkout -- <esses arquivos>` e puxar de novo; o script
 * recalcula tudo no próximo build.
 */

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const BASE = "0.1";

function git(args) {
  try {
    return execFileSync("git", args, {
      cwd: ROOT,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
  } catch {
    return null;
  }
}

function writeIfChanged(path, content) {
  let current = null;
  try {
    current = readFileSync(path, "utf8");
  } catch {
    // Arquivo ausente: o script não cria arquivos, só sincroniza
    // os que já existem.
    console.warn(`sync-version: aviso — ${path} não encontrado, ignorado`);
    return false;
  }
  if (current === content) return false;
  writeFileSync(path, content, "utf8");
  return true;
}

// --- 1. Coleta do git -------------------------------------------------------
const countRaw = git(["rev-list", "--count", "HEAD"]);
const commitRaw = git(["rev-parse", "--short", "HEAD"]);
// Dirty = mudanças não commitadas EXCETO nos 4 arquivos de versão:
// o próprio script modifica esses arquivos, então contá-los faria
// todo build parecer sujo (e uma segunda execução ligaria o
// +dirty sozinha, quebrando a idempotência). Mudanças em qualquer
// outro arquivo contam como sujo, como deve ser.
const statusRaw = git([
  "status",
  "--porcelain",
  "--",
  ".",
  ":!apps/desktop/tauri.conf.json",
  ":!frontend/package.json",
  ":!Cargo.toml",
  ":!frontend/src/version.ts",
]);
const dateRaw = git(["log", "-1", "--format=%cI"]);

if (countRaw === null || commitRaw === null || !/^\d+$/.test(countRaw) || !/^[0-9a-f]+$/.test(commitRaw)) {
  console.warn(
    "sync-version: aviso — não consegui ler o git (sem repositório ou git ausente); " +
      "mantendo a versão atual e seguindo o build.",
  );
  process.exit(0);
}

const count = Number(countRaw);
const commit = commitRaw + (statusRaw !== null && statusRaw !== "" ? "+dirty" : "");
const commitDate = dateRaw !== null && !Number.isNaN(Date.parse(dateRaw)) ? dateRaw : null;
const version = `${BASE}.${count}`;

// --- 2. tauri.conf.json (JSON round-trip, indent 2) --------------------------
const tauriPath = join(ROOT, "apps", "desktop", "tauri.conf.json");
let changed = false;
try {
  const tauri = JSON.parse(readFileSync(tauriPath, "utf8"));
  tauri.version = version;
  changed = writeIfChanged(tauriPath, JSON.stringify(tauri, null, 2) + "\n") || changed;
} catch (err) {
  console.warn(`sync-version: aviso — não consegui atualizar ${tauriPath}: ${err.message}`);
}

// --- 3. frontend/package.json (replace cirúrgico: o arquivo é minificado,
//     um round-trip JSON reformataria tudo; só o campo "version" muda) --------
const packagePath = join(ROOT, "frontend", "package.json");
try {
  const pkg = readFileSync(packagePath, "utf8");
  const next = pkg.replace(/"version"\s*:\s*"[^"]*"/, `"version": "${version}"`);
  if (next !== pkg) changed = writeIfChanged(packagePath, next) || changed;
} catch (err) {
  console.warn(`sync-version: aviso — não consegui atualizar ${packagePath}: ${err.message}`);
}

// --- 4. Cargo.toml ([workspace.package] version, só dentro da seção) ---------
const cargoPath = join(ROOT, "Cargo.toml");
try {
  const lines = readFileSync(cargoPath, "utf8").split("\n");
  let inSection = false;
  let done = false;
  for (let i = 0; i < lines.length && !done; i++) {
    if (/^\[workspace\.package\]/.test(lines[i])) {
      inSection = true;
      continue;
    }
    if (/^\[/.test(lines[i])) inSection = false;
    if (inSection && /^version\s*=\s*"[^"]*"/.test(lines[i])) {
      lines[i] = lines[i].replace(/"[^"]*"/, `"${version}"`);
      done = true;
    }
  }
  if (done) changed = writeIfChanged(cargoPath, lines.join("\n")) || changed;
} catch (err) {
  console.warn(`sync-version: aviso — não consegui atualizar ${cargoPath}: ${err.message}`);
}

// --- 5. frontend/src/version.ts (APP_COMMIT + APP_COMMIT_DATE) ---------------
const versionPath = join(ROOT, "frontend", "src", "version.ts");
const versionTs = `/**
 * App version — single source of truth (U-6).
 *
 * \`__APP_VERSION__\` is injected by Vite from \`package.json\`
 * (see \`vite.config.ts\`): the version shown in the sidebar and
 * on the About page is always the package version, never a
 * hand-typed string that drifts from it.
 *
 * \`APP_COMMIT\` / \`APP_COMMIT_DATE\` are written by
 * \`scripts/sync-version.mjs\` (run by \`build-all.bat\` before
 * the frontend build): the short git hash of the commit this
 * build came from, and that commit's committer date (ISO 8601).
 * Both are stable per commit, so re-running the script without
 * a new commit changes nothing. When git is unavailable they
 * stay as the last synced values.
 */
declare const __APP_VERSION__: string;

export const APP_VERSION: string = __APP_VERSION__;

export const APP_COMMIT: string = "${commit}";
export const APP_COMMIT_DATE: string = "${commitDate ?? ""}";
`;
changed = writeIfChanged(versionPath, versionTs) || changed;

console.log(
  `sync-version: versão ${version} (commit ${commit}${commitDate ? `, ${commitDate}` : ""})` +
    (changed ? "" : " — nada a atualizar"),
);
