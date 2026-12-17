/**
 * Websocket + REST client for the multiplayer server.
 *
 * Protocol (JSON text frames), see README "Multiplayer":
 *   client -> server  {"type":"auth","token":"…"}          (always the first frame)
 *                     {"type":"throw","from":<sq>,"vx":<f>,"vy":<f>}
 *                     {"type":"drop","from":<sq>,"to":<sq>}
 *                     {"type":"promote","piece":"q"|"r"|"b"|"n"}
 *                     {"type":"rematch"}
 *                     {"type":"barrier","x1":<f>,"y1":<f>,"x2":<f>,"y2":<f>}
 *                     {"type":"ping"}
 *   server -> client  {"type":"welcome","seat":"w"|"b"|"spec","game":"<id>","state":{...}}
 *                     {"type":"state", ...}
 *                     {"type":"error","message":"…"}
 *                     {"type":"pong"}
 *
 * The client never claims a seat: the matchmaker tells the game server which
 * identity sits where, and the welcome tells this tab what it got.
 */

import type { BarrierLine } from '../fling';
import { API_BASE } from './api';
import { authHeaders, identity } from './identity';

export type ServerSeat = 'w' | 'b' | 'spec';

export interface ServerLast {
  from: number;
  to: number | null;
  vx: number;
  vy: number;
  thrown: boolean;
  ts: number;
}

/** A pawn reached the last rank; the move waits for this choice. */
export interface ServerPromotion {
  from: number;
  to: number;
  color: 'w' | 'b';
}

export interface ServerState {
  fen: string;
  turn: 'w' | 'b';
  status: 'waiting' | 'playing' | 'over';
  result: string | null;
  clock: { w: number; b: number };
  last: ServerLast | null;
  promotion: ServerPromotion | null;
  /** Both sides must agree before the game restarts. */
  rematch: { w: boolean; b: boolean };
  /** The defender's barrier for this turn, `null` when none. */
  barrier: BarrierLine | null;
  /** Which colour each seat plays (a rematch swaps them). */
  colors: { w: 'w' | 'b'; b: 'w' | 'b' };
  /** Login names of the players per colour; `null` for guests. */
  players: { w: string | null; b: string | null };
}

export type ServerMessage =
  | { type: 'welcome'; seat: ServerSeat; game: string; state: ServerState }
  | ({ type: 'state' } & ServerState)
  | { type: 'error'; message: string; fatal?: boolean }
  | { type: 'pong' };

export interface ConnectionHandlers {
  onWelcome(seat: ServerSeat, game: string, state: ServerState): void;
  onState(state: ServerState): void;
  onError(message: string): void;
  onClose(): void;
  onOpen(): void;
  /** The seat is held by another live socket; do not reconnect. */
  onFatal?(message: string): void;
}

/**
 * Base URLs of the game server.
 *
 * Empty = same origin: in dev Vite proxies `/api` and `/ws` to the Rust
 * server, and in production Traefik sends `/api`, `/ws` and `/queue` to the
 * Rust services and everything else to the nginx container with `dist/` — one
 * host, `https://fling-chess.rcbnet.work`. Only a frontend on another host
 * needs absolute URLs:
 *
 *   VITE_API_BASE=https://fling-chess.rcbnet.work
 *   VITE_WS_BASE=wss://fling-chess.rcbnet.work
 *
 * `API_BASE` lives in `./api` (the measure page needs it without the socket).
 */
/** Game server websocket base, e.g. `wss://fling-chess.rcbnet.work`. */
export function wsBase(): string {
  const configured = import.meta.env.VITE_WS_BASE;
  if (configured) return configured.replace(/\/+$/, '');
  if (API_BASE) return API_BASE.replace(/^http/, 'ws');
  const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${protocol}//${location.host}`;
}

/** The matchmaker lives with the API, which may be a different host in dev. */
function queueBase(): string {
  if (API_BASE) return API_BASE.replace(/^http/, 'ws');
  const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${protocol}//${location.host}`;
}

/**
 * A challenge room: the creator plays white. `link` carries a signed
 * invitation for the free seat, `spectatorLink` one for watching only.
 */
export interface Room {
  game: string;
  seat: 'w' | 'b' | null;
  link: string;
  spectatorLink: string;
}

/** Asks the matchmaker for a room; it seats this session on white. */
export async function createRoom(): Promise<Room> {
  const response = await fetch(`${API_BASE}/api/rooms`, {
    method: 'POST',
    headers: await authHeaders(),
  });
  if (!response.ok) {
    const detail = (await response.json().catch(() => null)) as { error?: string } | null;
    throw new Error(detail?.error ?? `Spiel konnte nicht erstellt werden (${response.status})`);
  }
  const room = (await response.json()) as Partial<Room>;
  if (!room.game || !room.link) {
    throw new Error('The server did not return a complete game');
  }
  return {
    game: room.game,
    seat: room.seat ?? 'w',
    link: room.link,
    spectatorLink: room.spectatorLink ?? '',
  };
}

export interface JoinedRoom {
  game: string;
  /** The seat this identity got; `null` = spectator. */
  seat: 'w' | 'b' | null;
}

/**
 * Asks the matchmaker for the seat this session may take in `game`.
 *
 * `invite` is the room invitation from the link (`?i=`); without one only a
 * seat this subject already holds comes back. Idempotent either way.
 */
export async function joinRoom(game: string, invite?: string): Promise<JoinedRoom> {
  const headers = { ...(await authHeaders()), 'content-type': 'application/json' };
  const response = await fetch(`${API_BASE}/api/rooms/${encodeURIComponent(game)}/join`, {
    method: 'POST',
    headers,
    body: JSON.stringify(invite ? { invite } : {}),
  });
  if (!response.ok) {
    const detail = (await response.json().catch(() => null)) as { error?: string } | null;
    throw new Error(detail?.error ?? `Beitritt fehlgeschlagen (${response.status})`);
  }
  const room = (await response.json()) as Partial<JoinedRoom>;
  if (!room.game) throw new Error('The server did not return a game');
  return { game: room.game, seat: room.seat ?? null };
}

export interface QueueMatch {
  game: string;
  seat: 'w' | 'b';
}

export interface QueueHandle {
  close(): void;
}

/**
 * Waits in the random queue. The identity goes as the first websocket message;
 * the matchmaker answers `{type:"matched"}` with the game and this side's seat.
 */
export function joinQueue(
  onMatched: (match: QueueMatch) => void,
  onError: (message: string) => void,
  onClose: () => void,
): QueueHandle {
  const socket = new WebSocket(`${queueBase()}/queue`);
  let closed = false;

  socket.addEventListener('open', () => {
    void identity()
      .then(({ token }) => {
        if (!closed) socket.send(JSON.stringify({ type: 'auth', token }));
      })
      .catch(() => onError('Identity unavailable – please reload the page'));
  });

  socket.addEventListener('message', (event) => {
    let message: { type?: string; message?: string } & Partial<QueueMatch>;
    try {
      message = JSON.parse(String(event.data)) as typeof message;
    } catch {
      return;
    }
    if (message.type === 'matched' && message.game && message.seat) {
      onMatched(message as QueueMatch);
    } else if (message.type === 'error') {
      onError(message.message ?? 'Matchmaking failed');
    }
  });
  socket.addEventListener('error', () => {
    if (!closed) onError('Matchmaking unreachable');
  });
  socket.addEventListener('close', () => {
    if (!closed) onClose();
  });

  return {
    close() {
      closed = true;
      socket.close();
    },
  };
}

export class Connection {
  private socket: WebSocket | null = null;
  private closed = false;
  private retry = 0;
  private authed = false;

  constructor(
    private readonly game: string,
    /** Per-tab id: the server lets the same tab replace its old socket. */
    private readonly sid: string,
    private readonly handlers: ConnectionHandlers,
  ) {}

  private url(): string {
    const base = `${wsBase()}/ws/${encodeURIComponent(this.game)}`;
    return this.sid ? `${base}?sid=${encodeURIComponent(this.sid)}` : base;
  }

  connect(): void {
    this.closed = false;
    this.authed = false;
    const socket = new WebSocket(this.url());
    this.socket = socket;

    socket.addEventListener('open', () => {
      this.retry = 0;
      // The token never goes into the URL: the server waits for this frame.
      void identity()
        .then(({ token }) => {
          if (this.socket !== socket || socket.readyState !== WebSocket.OPEN) return;
          socket.send(JSON.stringify({ type: 'auth', token }));
          this.authed = true;
          this.handlers.onOpen();
        })
        .catch(() => {
          this.handlers.onError('Identity unavailable – please reload the page');
        });
    });

    socket.addEventListener('message', (event) => {
      let message: ServerMessage;
      try {
        message = JSON.parse(String(event.data)) as ServerMessage;
      } catch {
        this.handlers.onError('Unreadable message from the server');
        return;
      }
      switch (message.type) {
        case 'welcome':
          this.handlers.onWelcome(message.seat, message.game, message.state);
          break;
        case 'state':
          this.handlers.onState(message);
          break;
        case 'error':
          if (message.fatal) {
            this.closed = true;
            this.handlers.onFatal?.(message.message);
          } else {
            this.handlers.onError(message.message);
          }
          break;
        default:
          break;
      }
    });

    socket.addEventListener('close', () => {
      if (this.socket === socket) this.socket = null;
      this.handlers.onClose();
      if (this.closed) return;
      // the seat belongs to the identity, so a plain reconnect is enough
      this.retry = Math.min(this.retry + 1, 6);
      const delay = 500 * this.retry;
      window.setTimeout(() => {
        if (!this.closed) this.connect();
      }, delay);
    });

    socket.addEventListener('error', () => {
      this.handlers.onError('Could not connect to the server');
    });
  }

  close(): void {
    this.closed = true;
    this.socket?.close();
    this.socket = null;
  }

  private send(message: unknown): boolean {
    if (!this.authed) return false;
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return false;
    this.socket.send(JSON.stringify(message));
    return true;
  }

  throwPiece(from: number, vx: number, vy: number): boolean {
    return this.send({ type: 'throw', from, vx, vy });
  }

  drop(from: number, to: number): boolean {
    return this.send({ type: 'drop', from, to });
  }

  /** Picks the piece after a pawn reached the last rank. */
  promote(piece: 'q' | 'r' | 'b' | 'n'): boolean {
    return this.send({ type: 'promote', piece });
  }

  /** Votes for a rematch after the game ended. */
  rematch(): boolean {
    return this.send({ type: 'rematch' });
  }

  /** Draws the barrier for this defensive turn. */
  barrier(line: BarrierLine): boolean {
    return this.send({
      type: 'barrier',
      x1: line.x1,
      y1: line.y1,
      x2: line.x2,
      y2: line.y2,
    });
  }

  ping(): boolean {
    return this.send({ type: 'ping' });
  }
}

export const isSeat = (value: unknown): value is 'w' | 'b' => value === 'w' || value === 'b';
