import { defineConfig } from 'vite';
import { fileURLToPath } from 'node:url';

/**
 * Dev server: `/api` and `/ws` are proxied to the Rust server (PORT=8080).
 * Prod: `npm run build` writes `dist/`, which the Rust server serves itself —
 * except on GitHub Pages, where `BASE_URL=/fling-chess/` is needed and the
 * API lives at `VITE_API_BASE` / `VITE_WS_BASE` (absolute URLs).
 */
const serverUrl = process.env.ARROW_CHESS_SERVER ?? 'http://127.0.0.1:8080';

export default defineConfig({
  base: process.env.BASE_URL ?? '/',
  server: {
    proxy: {
      '/api': { target: serverUrl, changeOrigin: true },
      '/ws': { target: serverUrl.replace(/^http/, 'ws'), ws: true },
    },
  },
  build: {
    rollupOptions: {
      input: {
        main: fileURLToPath(new URL('./index.html', import.meta.url)),
        prototype: fileURLToPath(new URL('./prototype.html', import.meta.url)),
        sandbox: fileURLToPath(new URL('./sandbox/index.html', import.meta.url)),
        measure: fileURLToPath(new URL('./measure/index.html', import.meta.url)),
      },
    },
  },
});
