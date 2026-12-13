/**
 * The browser's guest identity.
 *
 * One signed token per browser (`localStorage`), handed out by the matchmaker
 * (`POST /api/guest`). It carries a stable `sub`; which seat that subject plays
 * is decided by the server, never by the client. Renewing keeps the `sub`, so a
 * browser keeps its seats across reloads and new tabs.
 */

import { API_BASE } from './api';

// The key keeps the old `arrowchess:` prefix on purpose — a rename would make
// every player a new guest and lose their seat and room history.
export const IDENTITY_KEY = 'arrowchess:identity';

export interface Identity {
  token: string;
  sub: string;
  /** Expiry, unix seconds (from the signed payload). */
  exp: number;
}

/** Renew when less than a week is left, not when the token is already dead. */
const RENEW_BEFORE_SECS = 7 * 24 * 60 * 60;

let pending: Promise<Identity> | null = null;

function read(): Identity | null {
  try {
    const raw = localStorage.getItem(IDENTITY_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<Identity>;
    if (typeof value.token !== 'string' || !value.token.includes('.')) return null;
    if (typeof value.sub !== 'string' || !value.sub) return null;
    if (typeof value.exp !== 'number' || !Number.isFinite(value.exp)) return null;
    return value as Identity;
  } catch {
    return null;
  }
}

function write(identity: Identity): void {
  try {
    localStorage.setItem(IDENTITY_KEY, JSON.stringify(identity));
  } catch {
    // private mode / blocked storage: the token still lives in this page
  }
}

function forget(): void {
  try {
    localStorage.removeItem(IDENTITY_KEY);
  } catch {
    // nothing to clean up
  }
}

async function request(token?: string): Promise<Identity> {
  const headers: Record<string, string> = {};
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(`${API_BASE}/api/guest`, { method: 'POST', headers });
  if (response.status === 401 && token) {
    // a token the server does not know (old secret, wiped store): start over
    forget();
    return request();
  }
  if (!response.ok) {
    const detail = (await response.json().catch(() => null)) as { error?: string } | null;
    throw new Error(detail?.error ?? `Guest token unavailable (${response.status})`);
  }
  const value = (await response.json()) as Partial<Identity>;
  if (!value.token || !value.sub || typeof value.exp !== 'number') {
    throw new Error('The server did not return a complete guest token');
  }
  return { token: value.token, sub: value.sub, exp: value.exp };
}

async function load(): Promise<Identity> {
  const known = read();
  if (known && known.exp - Date.now() / 1000 > RENEW_BEFORE_SECS) return known;
  const fresh = await request(known?.token);
  write(fresh);
  return fresh;
}

/**
 * The identity of this browser. Cached per page; call it before the first
 * matchmaker request and before opening a socket.
 */
export function identity(): Promise<Identity> {
  if (!pending) {
    pending = load().catch((error: unknown) => {
      // let the next attempt (button, reconnect) try again
      pending = null;
      throw error;
    });
  }
  return pending;
}

/** `Authorization` header for matchmaker calls. */
export async function authHeaders(): Promise<Record<string, string>> {
  const { token } = await identity();
  return { Authorization: `Bearer ${token}` };
}
