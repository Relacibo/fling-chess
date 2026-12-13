/**
 * Websocket + REST client for the multiplayer server.
 *
 * Protocol (JSON text frames), see README "Multiplayer":
 *   client -> server  {"type":"throw","from":<sq>,"vx":<f>,"vy":<f>}
 *                     {"type":"drop","from":<sq>,"to":<sq>}
 *                     {"type":"promote","piece":"q"|"r"|"b"|"n"}
 *                     {"type":"ping"}
 *   server -> client  {"type":"welcome","seat":"w"|"b"|"spec","game":"<id>","state":{...}}
 *                     {"type":"state", ...}
 *                     {"type":"error","message":"..."}
 *                     {"type":"error","message":"..."}
 *                     {"type":"pong"}
 */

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
}

export type ServerMessage =
  | { type: 'welcome'; seat: ServerSeat; game: string; state: ServerState }
  | ({ type: 'state' } & ServerState)
  | { type: 'error'; message: string }
  | { type: 'pong' };

export interface ConnectionHandlers {
  onWelcome(seat: ServerSeat, game: string, state: ServerState): void;
  onState(state: ServerState): void;
  onError(message: string): void;
  onClose(): void;
  onOpen(): void;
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
 */
const API_BASE = (import.meta.env.VITE_API_BASE ?? '').replace(/\/+$/, '');

function wsBase(): string {
  const configured = import.meta.env.VITE_WS_BASE;
  if (configured) return configured.replace(/\/+$/, '');
  if (API_BASE) return API_BASE.replace(/^http/, 'ws');
  const protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${protocol}//${location.host}`;
}

/** Creates a game and returns its id. */
export async function createGame(): Promise<string> {
  const response = await fetch(`${API_BASE}/api/games`, { method: 'POST' });
  if (!response.ok) throw new Error(`Spiel konnte nicht erstellt werden (${response.status})`);
  const data = (await response.json()) as { id?: string };
  if (!data.id) throw new Error('Der Server hat keine Spiel-ID geliefert');
  return data.id;
}

function socketUrl(gameId: string): string {
  return `${wsBase()}/ws/${encodeURIComponent(gameId)}`;
}

export class Connection {
  private socket: WebSocket | null = null;
  private closed = false;
  private retry = 0;

  constructor(
    private readonly gameId: string,
    private readonly handlers: ConnectionHandlers,
  ) {}

  connect(): void {
    this.closed = false;
    const socket = new WebSocket(socketUrl(this.gameId));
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
          this.handlers.onError(message.message);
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

  ping(): boolean {
    return this.send({ type: 'ping' });
  }
}

export const isSeat = (value: unknown): value is 'w' | 'b' => value === 'w' || value === 'b';
