#!/usr/bin/env node
// set-version.mjs — grava uma versão nos arquivos de versão do Stratus.
//
// Uso: node scripts/set-version.mjs 0.1.123
//      (aceita também "v0.1.123" — o "v" da tag é descartado)
//
// Esquema de versão: 0.1.<N>, onde N = nº de commits (veja
// docs/RELEASING.md e scripts/sync-version.mjs). Só aceita esse
// esquema; qualquer outra coisa é erro.
//
// Arquivos escritos (só quando o valor muda — rodar duas vezes
// seguidas não suja a árvore):
//   - apps/desktop/tauri.conf.json  ("version": a versão do app,
//     do exe e dos instaladores MSI/NSIS)
//   - frontend/package.json         ("version": a versão que o Vite
//     injeta em __APP_VERSION__ — é ela que a página Sobre mostra;
//     frontend/src/version.ts NÃO precisa de edição, ele só lê o
//     define do Vite, veja frontend/vite.config.ts)
//   - Cargo.toml                    (version de [workspace.package])
//
// O workflow de release (.github/workflows/release.yml) chama este
// script com a versão da tag antes de buildar, porque os arquivos
// commitados podem estar defasados (o script de auto-versão muda os
// arquivos no disco sem commitar) e a tag é que manda.

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

// Esquema de versão do projeto: 0.1.<nº de commits>.
const VERSION_RE = /^v?(0\.1\.\d+)$/;

function fail(message) {
  console.error(`set-version: erro: ${message}`);
  process.exit(1);
}

function writeIfChanged(path, next) {
  const current = readFileSync(path, "utf8");
  if (current === next) return false;
  writeFileSync(path, next, "utf8");
  return true;
}

// JSON com indentação de 2 espaços + newline final (mesmo estilo
// dos arquivos commitados).
function setJsonVersion(relPath, version) {
  const path = join(ROOT, relPath);
  const data = JSON.parse(readFileSync(path, "utf8"));
  const old = data.version;
  data.version = version;
  const changed = writeIfChanged(path, `${JSON.stringify(data, null, 2)}\n`);
  console.log(
    changed
      ? `${relPath}: ${old} -> ${version}`
      : `${relPath}: já está em ${version}`,
  );
}

// Cargo.toml: só a linha `version` dentro de [workspace.package]
// (o arquivo tem dezenas de `version = ...` de dependências).
//
// O checkout no Windows usa CRLF (sem .gitattributes, o git do
// runner converte LF -> CRLF): partir só em "\n" deixaria um "\r"
// no fim de cada linha e o regex da linha `version` (com `$` no
// fim) não casaria — foi o que quebrou o build do Windows na
// release (o do Linux, com LF, passava). Por isso o split aceita
// "\r\n" e a escrita preserva o estilo de quebra original.
function setCargoVersion(version) {
  const relPath = "Cargo.toml";
  const path = join(ROOT, relPath);
  const text = readFileSync(path, "utf8");
  const newline = text.includes("\r\n") ? "\r\n" : "\n";
  const lines = text.split(/\r?\n/);
  let section = "";
  let old = null;
  let changed = false;
  for (let i = 0; i < lines.length; i++) {
    const header = lines[i].match(/^\s*\[([^\]]+)\]\s*$/);
    if (header) {
      section = header[1].trim();
      continue;
    }
    if (section !== "workspace.package") continue;
    const m = lines[i].match(/^(\s*version\s*=\s*")[^"]*(".*)$/);
    if (m) {
      old = lines[i].match(/"([^"]*)"/)[1];
      lines[i] = `${m[1]}${version}${m[2]}`;
      changed = true;
      break;
    }
  }
  if (!changed) fail("não achei `version` em [workspace.package] no Cargo.toml");
  if (writeIfChanged(path, lines.join(newline))) {
    console.log(`${relPath}: ${old} -> ${version}`);
  } else {
    console.log(`${relPath}: já está em ${version}`);
  }
}

const arg = process.argv[2];
if (!arg) {
  fail("uso: node scripts/set-version.mjs <versão> (ex.: 0.1.123)");
}
const match = arg.match(VERSION_RE);
if (!match) {
  fail(
    `versão inválida: "${arg}" (esperado 0.1.N, ex.: 0.1.123 — com ou sem o "v" da tag)`,
  );
}
const version = match[1];

setJsonVersion("apps/desktop/tauri.conf.json", version);
setJsonVersion("frontend/package.json", version);
setCargoVersion(version);
// frontend/src/version.ts: nada a fazer — a versão da UI vem de
// package.json via __APP_VERSION__ (frontend/vite.config.ts).
console.log("set-version: ok.");
