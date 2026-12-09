#!/usr/bin/env node
// generate-latest-json.mjs — gera o latest.json do auto-updater
// (Tauri v2, canal stable) a partir dos artefatos assinados da
// release.
//
// Uso: node scripts/generate-latest-json.mjs <versão> <dir-artefatos> <saída>
//   versão:       0.1.123 (sem o "v") — a MESMA versão da tag da
//                 release (o job `prepare` do release.yml já a
//                 calcula da tag; nunca invente outra aqui).
//   dir-artefatos: diretório com os artefatos baixados dos builds
//                 (ex.: artifacts/, com windows/ e linux/).
//   saída:        caminho do latest.json a escrever.
//
// O updater compara a versão instalada com o `version` deste
// arquivo — por isso ele TEM que vir da tag, a mesma fonte da
// versão do app. Uma divergência entre tag e latest.json (como
// a release v0.1.81 publicada com o app em 0.1.83, em 2026-12-09)
// faz o updater oferecer a versão errada ou não oferecer nada.
//
// Artefatos usados (o instalador que o updater sabe instalar):
//   windows-x86_64: o instalador NSIS (*-setup.exe) + sua .sig
//   linux-x86_64:   o AppImage (*.AppImage) + sua .sig
// As assinaturas são o CONTEÚDO dos arquivos .sig gerados pelo
// `cargo tauri build` (quando TAURI_SIGNING_PRIVATE_KEY está no
// ambiente) — nunca um caminho ou URL.
//
// Falha (exit 1) se faltar algum artefato ou alguma .sig: uma
// release sem assinatura não pode publicar um latest.json —
// melhor falhar o workflow do que deixar os usuários sem update
// (ou com um manifesto que o updater rejeita).

import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";

const REPO = "AlexbavGamer/stratus-launcher";
const VERSION_RE = /^0\.1\.\d+$/;

function fail(message) {
  console.error(`generate-latest-json: erro: ${message}`);
  process.exit(1);
}

// Busca recursiva (sem depender da opção `recursive` do Node).
function findFiles(dir, predicate, found = []) {
  for (const entry of readdirSync(dir)) {
    const path = join(dir, entry);
    if (statSync(path).isDirectory()) findFiles(path, predicate, found);
    else if (predicate(entry)) found.push(path);
  }
  return found;
}

function findOne(dir, label, predicate) {
  const found = findFiles(dir, predicate);
  if (found.length === 0) {
    fail(
      `nenhum artefato ${label} em ${dir} — o build gerou o instalador? (a assinatura .sig só existe quando TAURI_SIGNING_PRIVATE_KEY está no ambiente do build)`,
    );
  }
  if (found.length > 1) {
    fail(`mais de um artefato ${label} em ${dir}: ${found.join(", ")}`);
  }
  return found[0];
}

function readSignature(artifactPath) {
  const sigPath = `${artifactPath}.sig`;
  try {
    return readFileSync(sigPath, "utf8").trim();
  } catch {
    fail(
      `falta a assinatura ${sigPath} — o build não assinou este artefato (TAURI_SIGNING_PRIVATE_KEY ausente no build?)`,
    );
  }
}

const [versionArg, artifactsDir, outputPath] = process.argv.slice(2);
if (!versionArg || !artifactsDir || !outputPath) {
  fail(
    "uso: node scripts/generate-latest-json.mjs <versão> <dir-artefatos> <saída> (ex.: 0.1.123 artifacts/ latest.json)",
  );
}
if (!VERSION_RE.test(versionArg)) {
  fail(`versão inválida: "${versionArg}" (esperado 0.1.N, ex.: 0.1.123)`);
}
const version = versionArg;

const nsis = findOne(artifactsDir, "NSIS (*-setup.exe)", (name) =>
  name.endsWith("-setup.exe"),
);
const appimage = findOne(artifactsDir, "AppImage (*.AppImage)", (name) =>
  name.endsWith(".AppImage"),
);

const tag = `v${version}`;
const assetUrl = (file) =>
  `https://github.com/${REPO}/releases/download/${tag}/${basename(file)}`;

const latest = {
  version,
  notes: `Veja https://github.com/${REPO}/releases/tag/${tag}`,
  pub_date: new Date().toISOString(),
  platforms: {
    "windows-x86_64": {
      signature: readSignature(nsis),
      url: assetUrl(nsis),
    },
    "linux-x86_64": {
      signature: readSignature(appimage),
      url: assetUrl(appimage),
    },
  },
};

writeFileSync(outputPath, `${JSON.stringify(latest, null, 2)}\n`, "utf8");
console.log(`generate-latest-json: ${outputPath} (versão ${version})`);
console.log(`  windows-x86_64: ${basename(nsis)}`);
console.log(`  linux-x86_64: ${basename(appimage)}`);
