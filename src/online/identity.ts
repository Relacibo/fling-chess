/**
 * The browser's identity: a login session from Lichess/GitHub when there is
 * one, otherwise the guest token.
 *
 * A login lives in the HttpOnly `fc_session` cookie (set by the server's OAuth
 * callback). `/auth/me` tells this page who it is and returns the signed token
 * for the matchmaker and the websocket — the cookie itself stays unreadable to
 * JavaScript. Without a login the browser gets one durable guest token
 * (`localStorage`), as before. Which seat a subject plays is decided by the
 * server, never by the client.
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
  /** Present for a real login; absent for guests. */
  login?: string;
  provider?: string;
  guest?: boolean;
}

/** What `/auth/me` knows: who is logged in and which providers exist here. */
export interface Account {
  loggedIn: boolean;
  login?: string;
  provider?: string;
  providers: string[];
  /** `true` when the server has account storage (DATABASE_URL). */
  accounts: boolean;
}

interface SessionResponse {
  loggedIn?: boolean;
  provider?: string | null;
  login?: string;
  sub?: string;
  exp?: number;
  token?: string;
  providers?: string[];
  accounts?: boolean;
}

/** Renew when less than a week is left, not when the token is already dead. */
const RENEW_BEFORE_SECS = 7 * 24 * 60 * 60;

let pending: Promise<Identity> | null = null;
let sessionPending: Promise<SessionResponse> | null = null;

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

async function fetchSession(): Promise<SessionResponse> {
  try {
    const response = await fetch('/auth/me', {
      credentials: 'same-origin',
      headers: { accept: 'application/json' },
    });
    if (!response.ok) return { loggedIn: false, providers: [] };
    const value = (await response.json()) as SessionResponse | null;
    if (!value || typeof value !== 'object') return { loggedIn: false, providers: [] };
    return value;
  } catch {
    // server unreachable: treat as guest, the guest request will report it
    return { loggedIn: false, providers: [] };
  }
}

/** The `/auth/me` answer, fetched once per page. */
export function sessionInfo(): Promise<SessionResponse> {
  if (!sessionPending) sessionPending = fetchSession();
  return sessionPending;
}

/** Who this browser is logged in as, and which login buttons make sense. */
export async function account(): Promise<Account> {
  const value = await sessionInfo();
  const providers = Array.isArray(value.providers)
    ? value.providers.filter((provider): provider is string => typeof provider === 'string')
    : [];
  const loggedIn =
    value.loggedIn === true &&
    typeof value.login === 'string' &&
    value.login !== '' &&
    typeof value.sub === 'string' &&
    typeof value.exp === 'number' &&
    typeof value.token === 'string' &&
    value.token.includes('.');
  return {
    loggedIn,
    login: loggedIn ? value.login : undefined,
    provider: loggedIn && typeof value.provider === 'string' ? value.provider : undefined,
    providers,
    accounts: value.accounts === true,
  };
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
  return { token: value.token, sub: value.sub, exp: value.exp, guest: true };
}

async function load(): Promise<Identity> {
  const session = await sessionInfo();
  if (
    session.loggedIn === true &&
    typeof session.token === 'string' &&
    session.token.includes('.') &&
    typeof session.sub === 'string' &&
    session.sub !== '' &&
    typeof session.exp === 'number' &&
    Number.isFinite(session.exp)
  ) {
    return {
      token: session.token,
      sub: session.sub,
      exp: session.exp,
      login: typeof session.login === 'string' ? session.login : undefined,
      provider: typeof session.provider === 'string' ? session.provider : undefined,
      guest: false,
    };
  }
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
