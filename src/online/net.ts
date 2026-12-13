/**
 * Websocket + REST client for the multiplayer server.
 *
 * Protocol (JSON text frames), see README "Multiplayer":
 *   client -> server  {"type":"throw","from":<sq>,"vx":<f>,"vy":<f>}
 *                     {"type":"drop","from":<sq>,"to":<sq>}
 *                     {"type":"promote","piece":"q"|"r"|"b"|"n"}
 *                     {"type":"rematch"}
 *                     {"type":"barrier","x1":<f>,"y1":<f>,"x2":<f>,"y2":<f>}
 *                     {"type":"ping"}
 *   server -> client  {"type":"welcome","seat":"w"|"b"|"spec","game":"<id>","state":{...}}
 *                     {"type":"state", ...}
 *                     {"type":"error","message":"..."}
 *                     {"type":"error","message":"..."}
 *                     {"type":"pong"}
 */

import type { BarrierLine } from '../fling';
import { API_BASE } from './api';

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
  /** Which colour each ticket seat plays (a rematch swaps them). */
  colors: { w: 'w' | 'b'; b: 'w' | 'b' };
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
 * server, and the release server serves `dist/` itself. On GitHub Pages the
 * app lives on a different host, so the build needs absolute URLs:
 *
 *   VITE_API_BASE=https://fling-chess.rcbnet.work
 *   VITE_WS_BASE=wss://fling-chess.rcbnet.work
 *   BASE_URL=/fling-chess/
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

/** A challenge room: the creator is white, the link carries the black seat. */
export interface Room {
  game: string;
  seat: 'w';
  ws: string;
  link: string;
}

/** Asks the matchmaker for a room and a signed seat. */
export async function createRoom(): Promise<Room> {
  const response = await fetch(`${API_BASE}/api/rooms`, { method: 'POST' });
  if (!response.ok) {
    const detail = (await response.json().catch(() => null)) as { error?: string } | null;
    throw new Error(detail?.error ?? `Spiel konnte nicht erstellt werden (${response.status})`);
  }
  const room = (await response.json()) as Partial<Room>;
  if (!room.game || !room.ws || !room.link) {
    throw new Error('Der Server hat keine vollständige Partie geliefert');
  }
  return room as Room;
}

export interface QueueMatch {
  game: string;
  seat: 'w' | 'b';
  ws: string;
}

export interface QueueHandle {
  close(): void;
}

/**
 * Waits in the random queue. The matchmaker answers `{type:"matched"}` with a
 * game id, a seat and the signed websocket URL for it.
 */
export function joinQueue(
  onMatched: (match: QueueMatch) => void,
  onError: (message: string) => void,
  onClose: () => void,
): QueueHandle {
  const socket = new WebSocket(`${queueBase()}/queue`);
  let closed = false;

  socket.addEventListener('message', (event) => {
    let message: { type?: string; message?: string } & Partial<QueueMatch>;
    try {
      message = JSON.parse(String(event.data)) as typeof message;
    } catch {
      return;
    }
    if (message.type === 'matched' && message.game && message.ws && message.seat) {
      onMatched(message as QueueMatch);
    } else if (message.type === 'error') {
      onError(message.message ?? 'Die Suche ist fehlgeschlagen');
    }
  });
  socket.addEventListener('error', () => {
    if (!closed) onError('Suche nicht erreichbar');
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

  constructor(
    private readonly url: string,
    private readonly handlers: ConnectionHandlers,
  ) {}

  connect(): void {
    this.closed = false;
    const socket = new WebSocket(this.url);
    this.socket = socket;

    socket.addEventListener('open', () => {
      this.retry = 0;
      this.handlers.onOpen();
    });

    socket.addEventListener('message', (event) => {
      let message: ServerMessage;
      try {
        message = JSON.parse(String(event.data)) as ServerMessage;
      } catch {
        this.handlers.onError('Unlesbare Nachricht vom Server');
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
      this.socket = null;
      this.handlers.onClose();
      if (this.closed) return;
      // seats are released on disconnect, so a plain reconnect is enough
      this.retry = Math.min(this.retry + 1, 6);
      const delay = 500 * this.retry;
      window.setTimeout(() => {
        if (!this.closed) this.connect();
      }, delay);
    });

    socket.addEventListener('error', () => {
      this.handlers.onError('Verbindung zum Server fehlgeschlagen');
    });
  }

  close(): void {
    this.closed = true;
    this.socket?.close();
    this.socket = null;
  }

  private send(message: unknown): boolean {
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
