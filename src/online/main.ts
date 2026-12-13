import '../style.css';
import { type Color } from '../chess/engine';
import { config } from '../config';
import { Board, type BoardLast, type RenderOverrides } from './board';
import {
  Connection,
  createRoom,
  joinQueue,
  wsBase,
  type QueueHandle,
  type ServerSeat,
  type ServerState,
} from './net';

const COLOR_NAME: Record<Color, string> = { w: 'Weiß', b: 'Schwarz' };

const params = new URLSearchParams(window.location.search);
/** Challenge link of the room this tab created (empty when we joined a link). */
let roomLink = '';

const gameEl = document.getElementById('game') as HTMLDivElement;
const lobbyEl = document.getElementById('lobby') as HTMLElement;
const boardEl = document.getElementById('board') as HTMLDivElement;
const turnEl = document.getElementById('turn') as HTMLSpanElement;
const statusEl = document.getElementById('statusText') as HTMLSpanElement;
const statusWrap = document.querySelector<HTMLDivElement>('.status')!;
const seatEl = document.getElementById('seatText') as HTMLSpanElement;
const errorEl = document.getElementById('errorText') as HTMLSpanElement;
const shareEl = document.getElementById('share') as HTMLButtonElement;
const lobbyButton = document.getElementById('lobbyButton') as HTMLButtonElement;
const clockEls = {
  w: document.getElementById('clockW') as HTMLDivElement,
  b: document.getElementById('clockB') as HTMLDivElement,
};
const newGameEl = document.getElementById('newGame') as HTMLButtonElement;
const quickGameEl = document.getElementById('quickGame') as HTMLButtonElement;
const queueRow = document.getElementById('queueRow') as HTMLDivElement;
const queueStatus = document.getElementById('queueStatus') as HTMLElement;
const cancelQueueEl = document.getElementById('cancelQueue') as HTMLButtonElement;
const afterGameEl = document.getElementById('afterGame') as HTMLDivElement;
const againEl = document.getElementById('again') as HTMLButtonElement;
const againQuickEl = document.getElementById('againQuick') as HTMLButtonElement;
const linkRow = document.getElementById('linkRow') as HTMLDivElement;
const linkEl = document.getElementById('link') as HTMLInputElement;
const copyEl = document.getElementById('copy') as HTMLButtonElement;
const openEl = document.getElementById('open') as HTMLButtonElement;
const lobbyHint = document.getElementById('lobbyHint') as HTMLParagraphElement;
const barrierHint = document.getElementById('barrierHint') as HTMLParagraphElement;
const resumeRow = document.getElementById('resumeRow') as HTMLDivElement;
const resumeGameEl = document.getElementById('resumeGame') as HTMLElement;
const resumeButton = document.getElementById('resumeButton') as HTMLButtonElement;
const forgetButton = document.getElementById('forgetButton') as HTMLButtonElement;

const LOBBY_HINT = 'Beide Spieler haben 1:00 Minute.';
/**
 * The seat ticket is kept in localStorage so a reload, a closed tab or a
 * network drop can come back to the same seat. It never goes into the address
 * bar; `fling:last` points at the newest game for the resume button.
 *
 * Stored per seat, not per game: opening your own invite link in the same
 * browser (to test it) must not overwrite your own ticket.
 */
const TICKET_PREFIX = 'fling:ws:';
const TICKET_LAST = 'fling:last';
const TICKET_TAB = 'fling:tab';
const TAB_ID_KEY = 'fling:tab-id';
const ticketKey = (id: string, seat: 'w' | 'b'): string => `${TICKET_PREFIX}${id}:${seat}`;

/** Stable id for this tab: the server lets the same tab replace its old socket. */
function tabId(): string {
  try {
    let value = sessionStorage.getItem(TAB_ID_KEY);
    if (!value) {
      value =
        typeof crypto.randomUUID === 'function'
          ? crypto.randomUUID()
          : `t${Math.random().toString(36).slice(2)}`;
      sessionStorage.setItem(TAB_ID_KEY, value);
    }
    return value;
  } catch {
    return '';
  }
}

function withTabId(url: string): string {
  const sid = tabId();
  if (!sid) return url;
  return `${url}${url.includes('?') ? '&' : '?'}sid=${encodeURIComponent(sid)}`;
}

interface TicketInfo {
  seat: 'w' | 'b';
  /** Expiry in milliseconds, from the signed payload. */
  exp: number;
}

interface StoredGame {
  game: string;
  seat: 'w' | 'b';
  url: string;
  exp: number;
}

/** Reads `{s, e}` from the ticket payload (signature is not verified here). */
function ticketInfo(ticket: string | null): TicketInfo | null {
  if (!ticket) return null;
  const payload = ticket.split('.')[0];
  try {
    const padded = payload.replace(/-/g, '+').replace(/_/g, '/');
    const json = atob(padded + '='.repeat((4 - (padded.length % 4)) % 4));
    const parsed = JSON.parse(json) as { s?: string; e?: number };
    if ((parsed.s !== 'w' && parsed.s !== 'b') || typeof parsed.e !== 'number') return null;
    return { seat: parsed.s, exp: parsed.e * 1000 };
  } catch {
    return null;
  }
}

function rememberGame(game: string, url: string): void {
  const info = ticketInfo(new URL(url, location.href).searchParams.get('ticket'));
  if (!info) return; // spectator: nothing to come back to
  try {
    localStorage.setItem(ticketKey(game, info.seat), url);
    localStorage.setItem(TICKET_LAST, JSON.stringify({ game, seat: info.seat }));
    // Which seat this tab watches: a reload must come back to that seat even
    // when another tab of the same browser opened the invite link.
    sessionStorage.setItem(TICKET_TAB, JSON.stringify({ game, seat: info.seat }));
  } catch {
    // private mode / blocked storage: reconnect still works within the tab
  }
}

/** The seat this tab had for `game` (survives a reload, not a new tab). */
function tabSeatUrl(game: string): string | null {
  try {
    const raw = sessionStorage.getItem(TICKET_TAB);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { game?: string; seat?: string };
    if (parsed.game !== game || (parsed.seat !== 'w' && parsed.seat !== 'b')) return null;
    const url = localStorage.getItem(ticketKey(game, parsed.seat));
    const info = ticketInfo(url ? new URL(url, location.href).searchParams.get('ticket') : null);
    if (!url || !info || info.exp <= Date.now()) return null;
    return url;
  } catch {
    return null;
  }
}

function storedGame(): StoredGame | null {
  try {
    // Prefer the seat this tab already knows; fall back to the newest game.
    const candidates = [sessionStorage.getItem(TICKET_TAB), localStorage.getItem(TICKET_LAST)];
    for (const raw of candidates) {
      if (!raw) continue;
      const parsed = JSON.parse(raw) as { game?: string; seat?: string };
      if (!parsed.game || (parsed.seat !== 'w' && parsed.seat !== 'b')) continue;
      const url = localStorage.getItem(ticketKey(parsed.game, parsed.seat));
      const info = ticketInfo(url ? new URL(url, location.href).searchParams.get('ticket') : null);
      if (!url || !info || info.exp <= Date.now()) continue;
      return { game: parsed.game, seat: parsed.seat, url, exp: info.exp };
    }
    return null;
  } catch {
    return null;
  }
}

function forgetGame(): void {
  try {
    const raw = localStorage.getItem(TICKET_LAST);
    const parsed = raw ? (JSON.parse(raw) as { game?: string; seat?: string }) : null;
    if (parsed?.game && (parsed.seat === 'w' || parsed.seat === 'b')) {
      localStorage.removeItem(ticketKey(parsed.game, parsed.seat));
    }
    localStorage.removeItem(TICKET_LAST);
  } catch {
    // nothing to clean up
  }
}

let seat: ServerSeat = 'spec';
/** Colour of this tab's seat; a rematch swaps it. */
let myColor: Color | null = null;
/** The thrower learns about the barrier only when he throws. */
let barrierRevealed = false;
let state: ServerState | null = null;
let receivedAt = performance.now();
/** `last.ts` of the throw that has already been animated. */
let shownTs = 0;
/** Own throw is being animated locally; do not animate the echo. */
let ownThrow = false;
let pending: ServerState | null = null;
let clockTimer = 0;
let errorTimer = 0;
let queue: QueueHandle | null = null;
/** Seat was refused because another live socket holds it: no reconnect. */
let fatal = false;
/** Websocket URL of the game this tab is looking at (carries the seat ticket). */
let activeUrl = '';

/* ------------------------------------------------------------------ *
 * lobby
 * ------------------------------------------------------------------ */

function setLobbyBusy(busy: boolean): void {
  newGameEl.disabled = busy;
  quickGameEl.disabled = busy;
}

function stopQueue(): void {
  queue?.close();
  queue = null;
  queueRow.hidden = true;
  cancelQueueEl.disabled = false;
}

function startChallenge(): void {
  setLobbyBusy(true);
  stopQueue();
  linkRow.hidden = true;
  lobbyHint.textContent = 'Spiel wird erstellt …';
  void createRoom()
    .then((room) => {
      roomLink = room.link;
      linkEl.value = room.link;
      linkRow.hidden = false;
      lobbyHint.textContent = 'Link teilen – du spielst Weiß.';
      openGame(room.game, room.ws);
    })
    .catch((error: unknown) => {
      lobbyHint.textContent = error instanceof Error ? error.message : 'Unbekannter Fehler';
    })
    .finally(() => setLobbyBusy(false));
}

function startQueue(): void {
  // Queueing means leaving the current game: free the seat and show the lobby.
  connection?.close();
  connection = null;
  activeUrl = '';
  fatal = false;
  gameEl.hidden = true;
  afterGameEl.hidden = true;
  lobbyEl.hidden = false;
  window.history.replaceState(null, '', location.pathname);
  setLobbyBusy(false);
  linkRow.hidden = true;
  lobbyHint.textContent = 'Zufälliger Gegner – beide Seiten bekommen 1:00 Minute.';
  queueRow.hidden = false;
  queueStatus.textContent = 'Suche Gegner …';
  cancelQueueEl.disabled = false;
  const handle = joinQueue(
    (match) => {
      if (queue !== handle) return;
      stopQueue();
      openGame(match.game, match.ws);
    },
    (message) => {
      if (queue !== handle) return;
      stopQueue();
      lobbyHint.textContent = message;
    },
    () => {
      if (queue !== handle) return;
      queue = null;
      queueRow.hidden = true;
      lobbyHint.textContent = 'Suche beendet – nochmal versuchen?';
    },
  );
  queue = handle;
}

function openGame(game: string, url: string): void {
  activeUrl = url;
  fatal = false;
  rememberGame(game, url);
  window.history.replaceState(null, '', `${location.pathname}?g=${game}`);
  lobbyEl.hidden = true;
  gameEl.hidden = false;
  afterGameEl.hidden = true;
  linkRow.hidden = true;
  queueRow.hidden = true;
  shareEl.hidden = !roomLink;
  document.title = `Arrow Chess – ${game}`;

  connection?.close();
  connection = new Connection(withTabId(url), {
    onWelcome,
    onState,
    onError: (message) => {
      showError(message);
      ownThrow = false;
    },
    onClose: () => {
      ownThrow = false;
      if (!fatal) showError('Verbindung getrennt – versuche erneut …');
    },
    onFatal: (message) => {
      fatal = true;
      ownThrow = false;
      seatEl.textContent = 'Sitz in einem anderen Fenster';
      statusEl.textContent = 'Hier ist keine Verbindung mehr';
      showError(message);
    },
    onOpen: () => {
      errorEl.textContent = '';
    },
  });
  connection.connect();
}

function backToLobby(): void {
  connection?.close();
  connection = null;
  activeUrl = '';
  stopQueue();
  state = null;
  seat = 'spec';
  roomLink = '';
  gameEl.hidden = true;
  afterGameEl.hidden = true;
  lobbyEl.hidden = false;
  linkRow.hidden = true;
  lobbyHint.textContent = LOBBY_HINT;
  window.history.replaceState(null, '', location.pathname);
  document.title = 'Arrow Chess – zu zweit';
  paintResume();
}

/** Offers the last game (if its ticket is still fresh) in the lobby. */
function paintResume(): void {
  const stored = storedGame();
  resumeRow.hidden = !stored;
  if (stored) resumeGameEl.textContent = stored.game;
}

resumeButton.addEventListener('click', () => {
  const stored = storedGame();
  if (!stored) {
    paintResume();
    return;
  }
  linkRow.hidden = true;
  openGame(stored.game, stored.url);
});

forgetButton.addEventListener('click', () => {
  forgetGame();
  paintResume();
});

newGameEl.addEventListener('click', startChallenge);
againEl.addEventListener('click', () => {
  connection?.rematch();
});
quickGameEl.addEventListener('click', startQueue);
againQuickEl.addEventListener('click', startQueue);
cancelQueueEl.addEventListener('click', () => {
  stopQueue();
  lobbyHint.textContent = 'Suche abgebrochen.';
});
lobbyButton.addEventListener('click', backToLobby);

copyEl.addEventListener('click', () => {
  void copyLink(linkEl.value);
});

openEl.addEventListener('click', () => {
  if (linkEl.value) window.open(linkEl.value, '_blank', 'noopener');
});

shareEl.addEventListener('click', () => {
  if (roomLink) void copyLink(roomLink);
});

async function copyLink(text: string): Promise<void> {
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    showError('Link kopiert');
  } catch {
    linkEl.value = text;
    linkEl.select();
    showError('Link markiert – bitte mit Strg+C kopieren');
  }
}

/* ------------------------------------------------------------------ *
 * board
 * ------------------------------------------------------------------ */

const board = new Board(boardEl, {
  onThrow: (from: number, vx: number, vy: number) => {
    if (!connection) return;
    ownThrow = true;
    board.playLocalThrow(from, vx, vy, flushPending);
    if (!connection.throwPiece(from, vx, vy)) {
      showError('Keine Verbindung zum Server');
      ownThrow = false;
    }
  },
  onDropBlocked: () => showError('Nur werfen – kurz wischen'),
  canMove: (color: Color) => {
    if (!state || state.status !== 'playing') return false;
    if (state.promotion) return false;
    return myColor === color && state.turn === color;
  },
  canDrawBarrier: () =>
    state !== null &&
    state.status === 'playing' &&
    myColor !== null &&
    state.turn !== myColor,
  onBarrier: (barrier) => {
    if (!connection?.barrier(barrier)) showError('Keine Verbindung zum Server');
  },
  // the thrower only learns about the barrier when his throw hits it
  onBarrierHit: () => {
    if (barrierRevealed) return;
    barrierRevealed = true;
    board.setBarrierVisible(true);
  },
}, {
  showHints: config.showMoveHints,
  // Mode: factor 1, max swipe 0.5 fields, friction 0.1, no trajectory preview.
  friction: 0.1,
  maxGesture: () => 0.5,
  // A begun fling must be released within 250 ms.
  flingDeadlineMs: 250,
});

let connection: Connection | null = null;

/* ------------------------------------------------------------------ *
 * server state
 * ------------------------------------------------------------------ */

/** The pending pawn is still on `from` in the FEN; draw it on the target. */
function promotionOverrides(next: ServerState): RenderOverrides {
  if (!next.promotion) return {};
  return {
    hide: next.promotion.from,
    show: { square: next.promotion.to, type: 'p', color: next.promotion.color },
  };
}

function onWelcome(nextSeat: ServerSeat, _game: string, nextState: ServerState): void {
  if (nextSeat === 'spec' && activeUrl.includes('?ticket=')) {
    forgetGame();
    showError('Dein Sitz ist abgelaufen – bitte neues Spiel oder Link');
    lobbyHint.textContent = 'Dein Sitz ist abgelaufen. Starte ein neues Spiel.';
  }
  seat = nextSeat;
  myColor = nextSeat !== 'spec' ? nextState.colors[nextSeat] : null;
  seatEl.textContent =
    myColor === null ? 'Du schaust zu' : `Du spielst ${COLOR_NAME[myColor]}`;
  if (nextState.last) shownTs = nextState.last.ts;
  board.setFlipped(myColor === 'b');
  gameEl.classList.toggle('is-black', myColor === 'b');
  barrierRevealed = false;
  paintBarriers(nextState);
  state = nextState;
  receivedAt = performance.now();
  board.setPosition(nextState.fen, nextState.last, promotionOverrides(nextState));
  paintHud();
  startClock();
}

/** Draws the barrier; the player on move sees it only after his own throw. */
function paintBarriers(next: ServerState): void {
  board.setBarriers(next.barrier ? [next.barrier] : []);
  const mine = myColor !== null && next.turn === myColor;
  board.setBarrierVisible(next.barrier !== null && (!mine || barrierRevealed));
}

function onState(next: ServerState): void {
  if (board.busy) {
    pending = next;
    return;
  }
  applyState(next);
}

function flushPending(): void {
  const next = pending;
  pending = null;
  if (next) applyState(next);
}

function applyState(next: ServerState): void {
  const last = next.last;
  // the echo of your own throw was already animated locally
  const animate = last !== null && last.thrown && last.ts !== shownTs && !ownThrow;

  if (last !== null) shownTs = last.ts;
  ownThrow = false;

  state = next;
  receivedAt = performance.now();
  myColor = seat !== 'spec' ? next.colors[seat] : null;
  board.setFlipped(myColor === 'b');
  gameEl.classList.toggle('is-black', myColor === 'b');
  // a new turn of mine starts with the barrier hidden again
  if (next.turn !== myColor) barrierRevealed = false;
  paintBarriers(next);

  // The pawn on its way to promotion is still on `from` in the FEN: keep it
  // drawn on the target square until the piece is picked.
  const overrides = promotionOverrides(next);

  if (!animate) {
    board.setPosition(next.fen, last, overrides);
    paintHud();
    return;
  }

  const boardLast: BoardLast = {
    from: last.from,
    to: last.to,
    vx: last.vx,
    vy: last.vy,
    thrown: last.thrown,
  };
  board.playRemoteThrow(next.fen, boardLast, () => {
    paintHud();
    flushPending();
  }, overrides);
  paintHud();
}

function paintHud(): void {
  if (!state) return;
  turnEl.dataset.color = state.turn;
  statusWrap.classList.remove('is-check');

  const pending = state.status === 'playing' ? state.promotion : null;
  if (pending) {
    statusEl.textContent =
      myColor === pending.color
        ? 'Beförderung: Figur wählen'
        : `${COLOR_NAME[pending.color]} wählt die Beförderung …`;
  } else if (state.status === 'waiting') {
    statusEl.textContent = myColor === null ? 'Warte auf Spieler …' : 'Warte auf Gegner …';
  } else if (state.status === 'over') {
    statusEl.textContent = resultText(state.result);
  } else {
    statusEl.textContent = `${COLOR_NAME[state.turn]} am Zug`;
  }
  const defending =
    state.status === 'playing' && myColor !== null && state.turn !== myColor;
  barrierHint.hidden = !defending;
  if (defending) {
    barrierHint.textContent = state.barrier
      ? 'Barriere steht – neu ziehen ersetzt sie'
      : 'Du verteidigst: kurz ziehen = Barriere (Kante oder Diagonale)';
  }

  afterGameEl.hidden = state.status !== 'over';
  // no inviting into a finished game
  shareEl.hidden = !roomLink || state.status === 'over';
  if (state.status === 'over') {
    const votes = state.rematch;
    const mine = seat === 'spec' ? false : votes[seat];
    const theirs = seat === 'w' ? votes.b : seat === 'b' ? votes.w : false;
    againEl.textContent = mine ? 'Warte auf Gegner …' : theirs ? 'Revanche annehmen' : 'Revanche';
    againEl.disabled = mine || seat === 'spec';
  }
  paintPromotion();

  if (myColor !== null) {
    seatEl.textContent =
      state.status === 'waiting'
        ? `Du spielst ${COLOR_NAME[myColor]} – warte auf Gegner`
        : `Du spielst ${COLOR_NAME[myColor]}`;
  }
  paintClocks();
}

/* ------------------------------------------------------------------ *
 * promotion picker (lichess style, on the target square)
 * ------------------------------------------------------------------ */

const PROMO_GLYPH: Record<'q' | 'r' | 'b' | 'n', string> = {
  q: '♛',
  r: '♜',
  b: '♝',
  n: '♞',
};

const PROMO_NAME: Record<'q' | 'r' | 'b' | 'n', string> = {
  q: 'Dame',
  r: 'Turm',
  b: 'Läufer',
  n: 'Springer',
};

let promoEl: HTMLDivElement | null = null;

function hidePromotion(): void {
  promoEl?.remove();
  promoEl = null;
}

function paintPromotion(): void {
  const pending = state?.status === 'playing' ? state.promotion : null;
  const mine = pending !== null && myColor !== null && pending.color === myColor;
  if (!pending || !mine) {
    hidePromotion();
    return;
  }
  if (promoEl && promoEl.dataset.to === String(pending.to)) return;
  hidePromotion();

  const el = document.createElement('div');
  el.className = 'promotion';
  el.dataset.to = String(pending.to);
  el.dataset.color = pending.color;
  const file = pending.to % 8;
  const rank = Math.floor(pending.to / 8);
  el.style.left = `${(board.flipped ? 7 - file : file) * 12.5}%`;
  el.style.top = `${(board.flipped ? 7 - rank : rank) * 12.5}%`;
  for (const kind of ['q', 'r', 'b', 'n'] as const) {
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = PROMO_GLYPH[kind];
    button.title = PROMO_NAME[kind];
    button.dataset.piece = kind;
    button.addEventListener('click', () => {
      connection?.promote(kind);
    });
    el.append(button);
  }
  board.el.append(el);
  promoEl = el;
}

function resultText(result: string | null): string {
  switch (result) {
    case '1-0':
      return 'Weiß gewinnt';
    case '0-1':
      return 'Schwarz gewinnt';
    case '1/2-1/2':
      return 'Remis';
    default:
      return 'Partie beendet';
  }
}

/* ------------------------------------------------------------------ *
 * clocks (counted locally between messages)
 * ------------------------------------------------------------------ */

function formatClock(ms: number): string {
  const clamped = Math.max(0, ms);
  const total = Math.ceil(clamped / 1000);
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${minutes}:${String(seconds).padStart(2, '0')}`;
}

function paintClocks(): void {
  if (!state) return;
  const elapsed = state.status === 'playing' ? performance.now() - receivedAt : 0;
  const values: Record<'w' | 'b', number> = { w: state.clock.w, b: state.clock.b };
  if (state.status === 'playing') {
    values[state.turn] = values[state.turn] - elapsed;
  }
  for (const color of ['w', 'b'] as const) {
    const timeEl = clockEls[color].querySelector<HTMLSpanElement>('.clock-time')!;
    timeEl.textContent = formatClock(values[color]);
    const active = state.status === 'playing' && state.turn === color;
    clockEls[color].classList.toggle('is-active', active);
    clockEls[color].classList.toggle('is-low', values[color] <= 10_000);
  }
}

function startClock(): void {
  if (clockTimer === 0) {
    clockTimer = window.setInterval(paintClocks, 200);
  }
}

function showError(message: string): void {
  errorEl.textContent = message;
  window.clearTimeout(errorTimer);
  errorTimer = window.setTimeout(() => {
    errorEl.textContent = '';
  }, 2500);
}

/* ------------------------------------------------------------------ *
 * boot
 * ------------------------------------------------------------------ */

const initialGame = params.get('g');
if (initialGame) {
  const ticket = params.get('t');
  // This tab's seat only: a bare ?g= link is a spectator view, the lobby
  // offers the last game explicitly with "Fortsetzen".
  const url = ticket
    ? `${wsBase()}/ws/${encodeURIComponent(initialGame)}?ticket=${ticket}`
    : (tabSeatUrl(initialGame) ?? `${wsBase()}/ws/${encodeURIComponent(initialGame)}`);
  openGame(initialGame, url);
} else {
  lobbyEl.hidden = false;
  gameEl.hidden = true;
  paintResume();
}
