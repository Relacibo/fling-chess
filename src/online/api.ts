/**
 * Base URL of the game/API server.
 *
 * Empty = same origin: in dev Vite proxies `/api` and `/ws` to the Rust
 * server, and the release server serves `dist/` itself. On GitHub Pages the
 * app lives on a different host, so the build needs an absolute URL:
 *
 *   VITE_API_BASE=https://fling-chess.rcbnet.work
 *
 * Kept separate from `net.ts` so pages that only need REST (the measurement
 * sandbox) do not pull in the websocket client.
 */
export const API_BASE = (import.meta.env.VITE_API_BASE ?? '').replace(/\/+$/, '');
