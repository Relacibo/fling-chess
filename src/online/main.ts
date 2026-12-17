import '../style.css';
import { type Color } from '../chess/engine';
import { config } from '../config';
import { Board, type BoardLast, type RenderOverrides } from './board';
import { account, identity, type Account } from './identity';
import {
  Connection,
  createRoom,
  joinQueue,
  joinRoom,
  type QueueHandle,
  type ServerSeat,
  type ServerState,
} from './net';

const COLOR_NAME: Record<Color, string> = { w: 'White', b: 'Black' };

const params = new URLSearchParams(window.location.search);
/** Challenge link of the room this tab created (empty when we joined a link). */
let roomLink = '';
/** Link for somebody who only wants to watch the room of this tab. */
let spectatorLink = '';

const gameEl = document.getElementById('game') as HTMLDivElement;
const lobbyEl = document.getElementById('lobby') as HTMLElement;
const boardEl = document.getElementById('board') as HTMLDivElement;
const turnEl = document.getElementById('turn') as HTMLSpanElement;
const statusEl = document.getElementById('statusText') as HTMLSpanElement;
const statusWrap = document.querySelector<HTMLDivElement>('.status')!;
const seatEl = document.getElementById('seatText') as HTMLSpanElement;
const errorEl = document.getElementById('errorText') as HTMLSpanElement;
const shareEl = document.getElementById('share') as HTMLButtonElement;
const shareSpectatorEl = document.getElementById('shareSpectator') as HTMLButtonElement;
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
const accountRow = document.getElementById('accountRow') as HTMLDivElement;
const accountWho = document.getElementById('accountWho') as HTMLSpanElement;
const loginGithubEl = document.getElementById('loginGithub') as HTMLAnchorElement;
const loginLichessEl = document.getElementById('loginLichess') as HTMLAnchorElement;
const accountLinkEl = document.getElementById('accountLink') as HTMLAnchorElement;
const logoutEl = document.getElementById('logout') as HTMLButtonElement;
const clockNameEls = {
  w: clockEls.w.querySelector<HTMLSpanElement>('.clock-name')!,
  b: clockEls.b.querySelector<HTMLSpanElement>('.clock-name')!,
};

const LOBBY_HINT = 'Both players get 1:00 minute.';
// The keys keep the old `arrowchess:` prefix on purpose.
/**
 * The newest game this browser played. Only the id is stored: which seat you
 * play is decided by the server from your guest identity, so there is no seat
 * pass to keep, forge or expire in the address bar.
 */
const LAST_GAME_KEY = 'arrowchess:last-game';
const TAB_ID_KEY = 'arrowchess:tab-id';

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

function rememberGame(game: string): void {
  try {
    localStorage.setItem(LAST_GAME_KEY, game);
  } catch {
    // private mode / blocked storage: reconnect still works within the tab
  }
}

function storedGame(): string | null {
  try {
    return localStorage.getItem(LAST_GAME_KEY);
  } catch {
    return null;
  }
}

function forgetGame(): void {
  try {
    localStorage.removeItem(LAST_GAME_KEY);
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
  lobbyHint.textContent = 'Creating game …';
  void createRoom()
    .then((room) => {
      roomLink = room.link;
      spectatorLink = room.spectatorLink;
      linkEl.value = room.link;
      linkRow.hidden = false;
      lobbyHint.textContent = 'Share the link – you play White.';
      openGame(room.game);
    })
    .catch((error: unknown) => {
      lobbyHint.textContent = error instanceof Error ? error.message : 'Unknown error';
    })
    .finally(() => setLobbyBusy(false));
}

function startQueue(): void {
  // Queueing means leaving the current game: free the seat and show the lobby.
  connection?.close();
  connection = null;
  fatal = false;
  gameEl.hidden = true;
  afterGameEl.hidden = true;
  lobbyEl.hidden = false;
  window.history.replaceState(null, '', location.pathname);
  setLobbyBusy(false);
  linkRow.hidden = true;
  lobbyHint.textContent = 'Random opponent – both sides get 1:00 minute.';
  queueRow.hidden = false;
  queueStatus.textContent = 'Looking for an opponent …';
  cancelQueueEl.disabled = false;
  const handle = joinQueue(
    (match) => {
      if (queue !== handle) return;
      stopQueue();
      openGame(match.game);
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
      lobbyHint.textContent = 'Search stopped – try again?';
    },
  );
  queue = handle;
}

function openGame(game: string): void {
  fatal = false;
  rememberGame(game);
  window.history.replaceState(null, '', `${location.pathname}?g=${game}`);
  lobbyEl.hidden = true;
  gameEl.hidden = false;
  afterGameEl.hidden = true;
  linkRow.hidden = true;
  queueRow.hidden = true;
  shareEl.hidden = !roomLink;
  shareSpectatorEl.hidden = !spectatorLink;
  document.title = `Fling Chess – ${game}`;

  connection?.close();
  connection = new Connection(game, tabId(), {
    onWelcome,
    onState,
    onError: (message) => {
      showError(message);
      ownThrow = false;
    },
    onClose: () => {
      ownThrow = false;
      if (!fatal) showError('Disconnected – reconnecting …');
    },
    onFatal: (message) => {
      fatal = true;
      ownThrow = false;
      seatEl.textContent = 'Seat is in another window';
      statusEl.textContent = 'No connection here anymore';
      showError(message);
    },
    onOpen: () => {
      errorEl.textContent = '';
    },
  });
  connection.connect();
}

/**
 * Opens a game from `?g=`, the invite link or "Fortsetzen".
 *
 * The matchmaker gives this identity the free seat of that game (idempotent:
 * the seat it already holds comes back). If it cannot answer — no matchmaker,
 * unknown game — the socket is still opened; the server then decides, and that
 * is usually: spectator.
 */
async function openFromLink(game: string, invite?: string): Promise<void> {
  let problem = '';
  try {
    const joined = await joinRoom(game, invite);
    game = joined.game;
  } catch (error) {
    problem = error instanceof Error ? error.message : 'Could not join';
  }
  openGame(game);
  if (problem) showError(problem);
}

function backToLobby(): void {
  connection?.close();
  connection = null;
  stopQueue();
  state = null;
  seat = 'spec';
  roomLink = '';
  spectatorLink = '';
  gameEl.hidden = true;
  afterGameEl.hidden = true;
  lobbyEl.hidden = false;
  linkRow.hidden = true;
  lobbyHint.textContent = LOBBY_HINT;
  window.history.replaceState(null, '', location.pathname);
  document.title = 'Fling Chess – 1 vs 1';
  paintResume();
}

/** Offers the last game (the server knows the seat) in the lobby. */
function paintResume(): void {
  const game = storedGame();
  resumeRow.hidden = !game;
  if (game) resumeGameEl.textContent = game;
}

const PROVIDER_NAME: Record<string, string> = {
  github: 'GitHub',
  lichess: 'Lichess',
};

/** The login row of the lobby: who is playing and which login works here. */
async function paintAccount(): Promise<void> {
  const info = await account().catch(
    (): Account => ({ loggedIn: false, providers: [], accounts: false }),
  );
  accountRow.hidden = !info.loggedIn && info.providers.length === 0;
  if (info.loggedIn) {
    const provider = info.provider ? PROVIDER_NAME[info.provider] ?? info.provider : '';
    accountWho.textContent = provider
      ? `Signed in as ${info.login} (${provider})`
      : `Signed in as ${info.login}`;
  } else {
    accountWho.textContent = 'Playing as guest';
  }
  loginGithubEl.hidden = info.loggedIn || !info.providers.includes('github');
  loginLichessEl.hidden = info.loggedIn || !info.providers.includes('lichess');
  accountLinkEl.hidden = !info.loggedIn || !info.accounts;
  logoutEl.hidden = !info.loggedIn;

  // come back to this page after the provider redirect
  const next = `${location.pathname}${location.search}`;
  const nextQuery = encodeURIComponent(next);
  loginGithubEl.href = `/auth/github/login?next=${nextQuery}`;
  loginLichessEl.href = `/auth/lichess/login?next=${nextQuery}`;
}

logoutEl.addEventListener('click', () => {
  logoutEl.disabled = true;
  void fetch('/auth/logout', { method: 'POST', credentials: 'same-origin' }).finally(() => {
    location.assign(location.pathname);
  });
});

resumeButton.addEventListener('click', () => {
  const game = storedGame();
  if (!game) {
    paintResume();
    return;
  }
  linkRow.hidden = true;
  void openFromLink(game);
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
  lobbyHint.textContent = 'Search cancelled.';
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

shareSpectatorEl.addEventListener('click', () => {
  if (spectatorLink) void copyLink(spectatorLink);
});

async function copyLink(text: string): Promise<void> {
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    showError('Link copied');
  } catch {
    linkEl.value = text;
    linkEl.select();
    showError('Link selected – press Ctrl+C to copy');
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
      showError('No connection to the server');
      ownThrow = false;
    }
  },
  onDropBlocked: () => showError('Throwing only – short swipe'),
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
    if (!connection?.barrier(barrier)) showError('No connection to the server');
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
  seat = nextSeat;
  myColor = nextSeat !== 'spec' ? nextState.colors[nextSeat] : null;
  seatEl.textContent =
    myColor === null ? 'You are watching' : `You play ${COLOR_NAME[myColor]}`;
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

function paintPlayers(): void {
  if (!state) return;
  for (const color of ['w', 'b'] as const) {
    const name = state.players?.[color];
    clockNameEls[color].textContent =
      typeof name === 'string' && name.trim()
        ? name
        : color === 'w'
          ? 'White'
          : 'Black';
  }
}

function paintHud(): void {
  if (!state) return;
  paintPlayers();
  turnEl.dataset.color = state.turn;
  statusWrap.classList.remove('is-check');

  const pending = state.status === 'playing' ? state.promotion : null;
  if (pending) {
    statusEl.textContent =
      myColor === pending.color
        ? 'Promotion: pick a piece'
        : `${COLOR_NAME[pending.color]} is choosing a promotion …`;
  } else if (state.status === 'waiting') {
    statusEl.textContent =
      myColor === null ? 'Waiting for a player …' : 'Waiting for an opponent …';
  } else if (state.status === 'over') {
    statusEl.textContent = resultText(state.result);
  } else {
    statusEl.textContent = `${COLOR_NAME[state.turn]} to move`;
  }
  const defending =
    state.status === 'playing' && myColor !== null && state.turn !== myColor;
  barrierHint.hidden = !defending;
  if (defending) {
    barrierHint.textContent = state.barrier
      ? 'Barrier is up – draw again to replace it'
      : 'You defend: short drag = barrier (edge or diagonal)';
  }

  afterGameEl.hidden = state.status !== 'over';
  // no inviting into a finished game
  shareEl.hidden = !roomLink || state.status === 'over';
  shareSpectatorEl.hidden = !spectatorLink || state.status === 'over';
  if (state.status === 'over') {
    const votes = state.rematch;
    const mine = seat === 'spec' ? false : votes[seat];
    const theirs = seat === 'w' ? votes.b : seat === 'b' ? votes.w : false;
    againEl.textContent = mine
      ? 'Waiting for opponent …'
      : theirs
        ? 'Accept rematch'
        : 'Rematch';
    againEl.disabled = mine || seat === 'spec';
  }
  paintPromotion();

  if (myColor !== null) {
    seatEl.textContent =
      state.status === 'waiting'
        ? `You play ${COLOR_NAME[myColor]} – waiting for an opponent`
        : `You play ${COLOR_NAME[myColor]}`;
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
  q: 'Queen',
  r: 'Rook',
  b: 'Bishop',
  n: 'Knight',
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
      return 'White wins';
    case '0-1':
      return 'Black wins';
    case '1/2-1/2':
      return 'Draw';
    default:
      return 'Game over';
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

/**
 * A guest identity per browser. Without it the lobby cannot create or join
 * anything, so the buttons stay disabled and the hint says why.
 */
async function boot(): Promise<void> {
  try {
    await identity();
  } catch (error) {
    newGameEl.disabled = true;
    quickGameEl.disabled = true;
    lobbyHint.textContent =
      error instanceof Error ? error.message : 'Identity unavailable';
  }
  void paintAccount();
  const initialGame = params.get('g');
  if (initialGame) {
    // the invitation from the link (`?i=`): it names the seat, if there is one
    await openFromLink(initialGame, params.get('i') ?? undefined);
    return;
  }
  lobbyEl.hidden = false;
  gameEl.hidden = true;
  paintResume();
}

void boot();
