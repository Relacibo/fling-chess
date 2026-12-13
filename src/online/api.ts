/**
 * Base URL of the game/API server.
 *
 * Empty = same origin: in dev Vite proxies `/api` and `/ws` to the Rust
 * server, and in production the nginx container that serves `dist/` sits
 * behind the same Traefik host as the API (fling-chess.rcbnet.work). Only a
 * frontend on a different host needs an absolute base:
 *
 *   VITE_API_BASE=https://fling-chess.rcbnet.work
 *
 * Kept separate from `net.ts` so pages that only need REST (the measurement
 * sandbox) do not pull in the websocket client.
 */
export const API_BASE = (import.meta.env.VITE_API_BASE ?? '').replace(/\/+$/, '');
