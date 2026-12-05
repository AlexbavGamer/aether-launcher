import pkg from "./package.json";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri dev server runs on port 1420 (see apps/desktop/tauri.conf.json).
// The app version comes from package.json and is injected as
// `__APP_VERSION__` (see `src/version.ts`) — the single source
// of truth for the version shown in the UI (U-6).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  server: {
    port: 1420,
    strictPort: true,
  },
});
