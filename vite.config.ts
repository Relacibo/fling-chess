import { defineConfig } from 'vite';
import { fileURLToPath } from 'node:url';

/**
 * Dev server: `/api` and `/ws` are proxied to the Rust server (PORT=8080).
 * Guest tokens (`/api/guest`), rooms (`/api/rooms`) and the queue (`/queue`)
 * belong to the matchmaker: point `ARROW_CHESS_MM` at it (default: the same
 * host, which is right for the deployed setup where both live behind one
 * hostname).
 * Prod: `npm run build` writes `dist/`, which the Rust server serves itself —
 * except on GitHub Pages, where `BASE_URL=/fling-chess/` is needed and the
 * API lives at `VITE_API_BASE` / `VITE_WS_BASE` (absolute URLs).
 */
const serverUrl = process.env.ARROW_CHESS_SERVER ?? 'http://127.0.0.1:8080';
const matchmakerUrl = process.env.ARROW_CHESS_MM ?? serverUrl;

export default defineConfig({
  base: process.env.BASE_URL ?? '/',
  server: {
    proxy: {
      '^/api/(guest|rooms)': { target: matchmakerUrl, changeOrigin: true },
      '^/queue': { target: matchmakerUrl.replace(/^http/, 'ws'), ws: true },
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
