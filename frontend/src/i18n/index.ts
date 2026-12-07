/**
 * JSON-based i18n for the frontend.
 *
 * Design (as requested by the user): one JSON file per language in
 * `./locales/` — adding a new language is just dropping a new
 * `*.json` file there. The files are discovered automatically with
 * `import.meta.glob`, so no code change is needed to register a
 * language; the display name comes from the file itself
 * (`"_meta": { "label": "..." }`).
 *
 * Keys are flat dotted strings, namespaced per page/component
 * (`library.title`, `settings.language`, ...). The pt-BR file is
 * the source of truth; `scripts/check-i18n.mjs` verifies that every
 * other locale has exactly the same keys.
 *
 * Fallback chain (a missing key never shows a raw key on screen):
 * current language -> pt-BR -> a humanized last segment of the key
 * (plus a `console.warn`, so a missing key is visible in dev).
 *
 * Language switching mirrors the theme: the choice is persisted in
 * `localStorage` and an `stratus-language-changed` event is fired;
 * every component using `useTranslation()` re-renders. No provider
 * or App.tsx change is needed.
 *
 * Strings that come from the backend (Rust error messages, file
 * names, versions) are NOT translated — only interface strings.
 * Dates/numbers keep the current format for now.
 */
import { useEffect, useState } from "react";

export const LANGUAGE_CHANGED_EVENT = "stratus-language-changed";
const LANGUAGE_STORAGE_KEY = "stratus-language";
export const FALLBACK_LANGUAGE = "pt-BR";

export interface LocaleInfo {
  code: string;
  label: string;
}

interface LocaleData {
  label: string;
  messages: Record<string, string>;
}

type LocaleJson = Record<string, unknown>;

// Every `./locales/*.json` is bundled eagerly and discovered here.
// A new language file shows up in SUPPORTED_LANGUAGES with no
// code change.
const localeModules = import.meta.glob("./locales/*.json", {
  eager: true,
}) as Record<string, { default: LocaleJson }>;

function loadLocales(): Map<string, LocaleData> {
  const locales = new Map<string, LocaleData>();
  for (const [path, module] of Object.entries(localeModules)) {
    const match = /\/([^/]+)\.json$/.exec(path);
    if (!match) continue;
    const code = match[1];
    const json = module.default;
    const meta = json["_meta"] as { label?: unknown } | undefined;
    const label =
      typeof meta?.label === "string" && meta.label.length > 0
        ? meta.label
        : code;
    const messages: Record<string, string> = {};
    for (const [key, value] of Object.entries(json)) {
      if (key === "_meta") continue;
      if (typeof value === "string") {
        messages[key] = value;
      } else {
        console.warn(`[i18n] locale ${code}: key ${key} is not a string, ignored`);
      }
    }
    locales.set(code, { label, messages });
  }
  return locales;
}

const LOCALES = loadLocales();

/** Languages discovered from `./locales/*.json`, pt-BR first. */
export const SUPPORTED_LANGUAGES: LocaleInfo[] = [...LOCALES.entries()]
  .map(([code, data]) => ({ code, label: data.label }))
  .sort((a, b) => {
    if (a.code === FALLBACK_LANGUAGE) return -1;
    if (b.code === FALLBACK_LANGUAGE) return 1;
    return a.code.localeCompare(b.code);
  });

function initialLanguage(): string {
  try {
    const saved = window.localStorage.getItem(LANGUAGE_STORAGE_KEY);
    if (saved && LOCALES.has(saved)) return saved;
  } catch {
    // Storage is best-effort; fall through to detection.
  }
  try {
    // No saved choice yet: follow the OS/browser language when we
    // have that locale, otherwise pt-BR.
    const nav = window.navigator.language;
    if (nav) {
      if (LOCALES.has(nav)) return nav;
      const prefix = nav.split("-")[0];
      for (const code of LOCALES.keys()) {
        if (code.startsWith(`${prefix}-`)) return code;
      }
    }
  } catch {
    // Detection is best-effort.
  }
  return FALLBACK_LANGUAGE;
}

let currentLanguage = initialLanguage();

export function getLanguage(): string {
  return currentLanguage;
}

/**
 * Apply a language immediately: persists it and notifies every
 * `useTranslation()` subscriber (same pattern as the theme).
 * Unknown codes fall back to pt-BR.
 */
export function applyLanguage(code: string): void {
  const next = LOCALES.has(code) ? code : FALLBACK_LANGUAGE;
  if (next === currentLanguage) return;
  currentLanguage = next;
  try {
    window.localStorage.setItem(LANGUAGE_STORAGE_KEY, next);
  } catch {
    // Persistence is best-effort; the in-memory choice still applies.
  }
  window.dispatchEvent(new Event(LANGUAGE_CHANGED_EVENT));
}

export type TranslationVars = Record<
  string,
  string | number | null | undefined
>;

function interpolate(text: string, vars?: TranslationVars): string {
  if (!vars) return text;
  return text.replace(/\{(\w+)\}/g, (_match, name: string) =>
    // A null/undefined value (e.g. an error that is only set in the
    // error branch) renders as nothing, never as "null" or "{name}".
    vars[name] != null ? String(vars[name]) : "",
  );
}

/**
 * Translate a key in the given language, with fallback to pt-BR.
 * Never returns a raw key or an empty string: if the key is missing
 * everywhere, the last segment is humanized (and warned about).
 */
export function translate(
  language: string,
  key: string,
  vars?: TranslationVars,
): string {
  const text =
    LOCALES.get(language)?.messages[key] ??
    LOCALES.get(FALLBACK_LANGUAGE)?.messages[key];
  if (text != null) return interpolate(text, vars);
  console.warn(`[i18n] missing translation key: ${key}`);
  const last = key.split(".").pop() ?? key;
  const humanized = last
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/[_-]+/g, " ");
  return interpolate(
    humanized.charAt(0).toUpperCase() + humanized.slice(1),
    vars,
  );
}

/** Module-level `t` using the current language (fresh on every call). */
export function t(key: string, vars?: TranslationVars): string {
  return translate(currentLanguage, key, vars);
}

/**
 * Hook for components: returns a `t` bound to the current language
 * and re-renders the component when the language changes.
 */
export function useTranslation(): {
  t: (key: string, vars?: TranslationVars) => string;
  language: string;
  setLanguage: (code: string) => void;
} {
  const [language, setLanguageState] = useState(currentLanguage);
  useEffect(() => {
    const onChange = () => setLanguageState(currentLanguage);
    window.addEventListener(LANGUAGE_CHANGED_EVENT, onChange);
    return () =>
      window.removeEventListener(LANGUAGE_CHANGED_EVENT, onChange);
  }, []);
  return {
    t: (key, vars) => translate(currentLanguage, key, vars),
    language,
    setLanguage: applyLanguage,
  };
}
