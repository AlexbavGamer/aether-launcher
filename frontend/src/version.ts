/**
 * App version — single source of truth (U-6).
 *
 * `__APP_VERSION__` is injected by Vite from `package.json`
 * (see `vite.config.ts`): the version shown in the sidebar and
 * on the About page is always the package version, never a
 * hand-typed string that drifts from it.
 *
 * `APP_COMMIT` / `APP_COMMIT_DATE` are written by
 * `scripts/sync-version.mjs` (run by `build-all.bat` before
 * the frontend build): the short git hash of the commit this
 * build came from, and that commit's committer date (ISO 8601).
 * Both are stable per commit, so re-running the script without
 * a new commit changes nothing. When git is unavailable they
 * stay as the last synced values.
 */
declare const __APP_VERSION__: string;

export const APP_VERSION: string = __APP_VERSION__;

export const APP_COMMIT: string = "68fafe3+dirty";
export const APP_COMMIT_DATE: string = "2026-12-09T19:29:59-03:00";
