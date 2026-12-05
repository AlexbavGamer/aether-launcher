/**
 * App version — single source of truth (U-6).
 *
 * `__APP_VERSION__` is injected by Vite from `package.json`
 * (see `vite.config.ts`): the version shown in the sidebar and
 * on the About page is always the package version (`0.1.0`),
 * never a hand-typed string that drifts from it.
 */
declare const __APP_VERSION__: string;

export const APP_VERSION: string = __APP_VERSION__;
