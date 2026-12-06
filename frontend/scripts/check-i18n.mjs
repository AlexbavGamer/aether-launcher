// Checks the i18n JSON files for completeness:
//  - every locale has exactly the same keys as pt-BR.json
//    (no missing keys, no extras, no duplicate keys in a file);
//  - every t("...") key used in src exists in pt-BR.json
//    (files listed in PENDING_FILES are skipped — their strings
//    are still hardcoded and will be extracted in a later pass).
//
// Usage: node scripts/check-i18n.mjs  (run from frontend/)
import { readFileSync, readdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const localesDir = join(root, "src", "i18n", "locales");
const srcDir = join(root, "src");

// Files whose strings are not extracted yet (parallel work in
// progress on Ctrl+K touches them). Their t() keys are skipped.
const PENDING_FILES = new Set([
  "src/App.tsx",
  "src/components/layout/Header.tsx",
  "src/pages/Modpacks.tsx",
  "src/components/common/Modal.tsx",
  "src/components/common/ModpackResultCard.tsx",
  "src/components/search/GlobalSearchPalette.tsx",
  "src/components/search/ModpackDetailModal.tsx",
  "src/components/search/paletteLogic.ts",
]);

let failures = 0;
const fail = (msg) => {
  failures += 1;
  console.error(`FAIL: ${msg}`);
};

function parseJsonWithDupCheck(path, label) {
  const text = readFileSync(path, "utf8");
  const seen = new Set();
  for (const m of text.matchAll(/"((?:[^"\\]|\\.)*)"\s*:/g)) {
    const key = JSON.parse(`"${m[1]}"`);
    if (seen.has(key)) fail(`${label}: duplicate key "${key}"`);
    seen.add(key);
  }
  return JSON.parse(text);
}

const localeFiles = readdirSync(localesDir)
  .filter((f) => f.endsWith(".json"))
  .sort();
if (!localeFiles.includes("pt-BR.json")) {
  fail("pt-BR.json is missing (source of truth)");
  process.exit(1);
}

const locales = new Map();
for (const file of localeFiles) {
  const json = parseJsonWithDupCheck(join(localesDir, file), file);
  delete json._meta;
  locales.set(file, new Set(Object.keys(json)));
}

const base = locales.get("pt-BR.json");
for (const [file, keys] of locales) {
  if (file === "pt-BR.json") continue;
  for (const key of base) {
    if (!keys.has(key)) fail(`${file}: missing key "${key}"`);
  }
  for (const key of keys) {
    if (!base.has(key)) fail(`${file}: extra key "${key}" (not in pt-BR.json)`);
  }
}

// Every t("...") key used in source must exist in pt-BR.json.
const keyRe = /\bt\(\s*["'`]([^"'`]+)["'`]/g;
function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(path));
    else if (/\.(ts|tsx)$/.test(entry.name)) out.push(path);
  }
  return out;
}
for (const file of walk(srcDir)) {
  const rel = file.slice(root.length + 1).replaceAll("\\", "/");
  if (PENDING_FILES.has(rel)) continue;
  const text = readFileSync(file, "utf8");
  for (const m of text.matchAll(keyRe)) {
    const key = m[1];
    if (key.includes("${")) continue; // dynamic key, checked at runtime
    if (!base.has(key)) fail(`${rel}: t("${key}") has no pt-BR entry`);
  }
}

console.log(
  `checked ${localeFiles.length} locales (${base.size} keys in pt-BR.json)`,
);
if (failures > 0) {
  console.error(`${failures} problem(s) found`);
  process.exit(1);
}
console.log("i18n OK");
