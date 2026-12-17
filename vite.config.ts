import { defineConfig } from 'vite';
import { fileURLToPath } from 'node:url';

/**
 * Dev server: `/api` and `/ws` are proxied to the Rust server (PORT=8080).
 * Guest tokens (`/api/guest`), rooms (`/api/rooms`) and the queue (`/queue`)
 * belong to the matchmaker: point `FLING_CHESS_MM` at it (default: the same
 * host, which is right for the deployed setup where both live behind one
 * hostname).
 * Prod: `npm run build` writes `dist/`, which its own nginx container serves
 * (web/Dockerfile) behind Traefik, same origin as the API — so the deployed
 * build uses `BASE_URL=/` and leaves `VITE_API_BASE` / `VITE_WS_BASE` empty.
 * Only a frontend on a foreign host needs those two (absolute URLs).
 */
const serverUrl = process.env.FLING_CHESS_SERVER ?? 'http://127.0.0.1:8080';
const matchmakerUrl = process.env.FLING_CHESS_MM ?? serverUrl;

export default defineConfig({
  base: process.env.BASE_URL ?? '/',
  server: {
    proxy: {
      '^/api/(guest|rooms)': { target: matchmakerUrl, changeOrigin: true },
      '^/queue': { target: matchmakerUrl.replace(/^http/, 'ws'), ws: true },
      '/api': { target: serverUrl, changeOrigin: true },
      '/ws': { target: serverUrl.replace(/^http/, 'ws'), ws: true },
      // admin backend and login (the replay page loads uploads from there)
      '/admin': { target: serverUrl, changeOrigin: true },
      '/auth': { target: serverUrl, changeOrigin: true },
    },
  },
  build: {
    rollupOptions: {
      input: {
        main: fileURLToPath(new URL('./index.html', import.meta.url)),
        prototype: fileURLToPath(new URL('./prototype.html', import.meta.url)),
        sandbox: fileURLToPath(new URL('./sandbox/index.html', import.meta.url)),
        measure: fileURLToPath(new URL('./measure/index.html', import.meta.url)),
        replay: fileURLToPath(new URL('./measure/replay/index.html', import.meta.url)),
        account: fileURLToPath(new URL('./account.html', import.meta.url)),
      },
    },
  },
});
