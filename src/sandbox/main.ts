/**
 * Turn-clock sandbox: the throw multiplier grows with the time spent on the
 * current turn, not with the drag. Once the turn deadline passes, the turn is
 * lost (the piece never moves) — so a too-long think is always punished.
 *
 * Purely local, no server.
 */

import '../style.css';
import { gestureLimitFor } from '../ball';
import { config } from '../config';
import { Chess, START_FEN, type Color } from '../chess/engine';
import { Board, type BoardLast } from '../online/board';

interface SandboxConfig {
  /** Multiplier active at all? */
  turbo: boolean;
  /** Grow the factor with the turn time? Off = max factor from the start. */
  factorScales: boolean;
  /** Factor at the start of a turn. */
  minFactor: number;
  /** Factor once `chargeMs` of the turn have passed. */
  maxFactor: number;
  /** 0 = linear, higher = stays low longer, then explodes. */
  curve: number;
  /** Turn time in ms until the max factor is reached. */
  chargeMs: number;
  /** Turn time in ms after which the turn is lost. */
  deadMs: number;
  /** May a turn run out at all? Otherwise the factor just stays at the max. */
  turnExpires: boolean;
  /** Maximum length of the swipe gesture, in fields. */
  maxGesture: number;
  /** Shrink `maxGesture` down to SHRINK_TO over the turn. */
  shrinkReach: boolean;
  /** 0 = ice, 1 = concrete. */
  friction: number;
  /** A throw that hits nothing legal hands the turn to the other side. */
  missPass: boolean;
  /** Show the dashed throw preview while dragging. */
  preview: boolean;
  /** Dots/rings on every legal destination on pick-up. */
  hints: boolean;
}

// The key keeps the old `arrowchess:` prefix on purpose.
const STORE_KEY = 'arrowchess:sandbox';

const DEFAULTS: SandboxConfig = {
  turbo: true,
  factorScales: false,
  minFactor: 0.7,
  maxFactor: 1.6,
  curve: 3,
  chargeMs: 2500,
  deadMs: 5000,
  turnExpires: true,
  maxGesture: 0.7,
  shrinkReach: false,
  friction: 0.15,
  missPass: false,
  preview: false,
  hints: false,
};

/** Safety cap: above this the 4 ms substeps could skip a square. */
const MAX_THROW_SPEED = 240;

/** The shrinking reach never goes below this (in fields). */
const SHRINK_TO = 0.25;

const params = new URLSearchParams(window.location.search);

/* ------------------------------------------------------------------ *
 * config (localStorage, URL params win)
 * ------------------------------------------------------------------ */

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function readStored(): Partial<SandboxConfig> {
  try {
    const raw = window.localStorage.getItem(STORE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    return parsed !== null && typeof parsed === 'object' ? (parsed as Partial<SandboxConfig>) : {};
  } catch {
    return {};
  }
}

const stored = readStored();

function storedNumber(key: keyof SandboxConfig, fallback: number): number {
  const value = stored[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function storedFlag(key: keyof SandboxConfig, fallback: boolean): boolean {
  const value = stored[key];
  return typeof value === 'boolean' ? value : fallback;
}

function flag(name: string, fallback: boolean): boolean {
  const raw = params.get(name);
  if (raw === null) return fallback;
  return raw !== '0' && raw !== 'false' && raw !== 'off';
}

function numberParam(name: string, fallback: number): number {
  const raw = params.get(name);
  if (raw === null) return fallback;
  const value = Number(raw);
  return Number.isFinite(value) ? value : fallback;
}

const cfg: SandboxConfig = {
  turbo: flag('turbo', storedFlag('turbo', DEFAULTS.turbo)),
  factorScales: flag('scale', storedFlag('factorScales', DEFAULTS.factorScales)),
  minFactor: clamp(numberParam('min', storedNumber('minFactor', DEFAULTS.minFactor)), 0.1, 2),
  maxFactor: clamp(numberParam('max', storedNumber('maxFactor', DEFAULTS.maxFactor)), 1, 30),
  curve: clamp(numberParam('curve', storedNumber('curve', DEFAULTS.curve)), 0, 8),
  chargeMs: clamp(
    numberParam('chargems', storedNumber('chargeMs', DEFAULTS.chargeMs)),
    50,
    10000,
  ),
  deadMs: clamp(numberParam('deadms', storedNumber('deadMs', DEFAULTS.deadMs)), 100, 20000),
  turnExpires: flag('expire', storedFlag('turnExpires', DEFAULTS.turnExpires)),
  maxGesture: clamp(
    numberParam('gesture', numberParam('reach', storedNumber('maxGesture', DEFAULTS.maxGesture))),
    0.3,
    3,
  ),
  shrinkReach: flag('shrink', storedFlag('shrinkReach', DEFAULTS.shrinkReach)),
  friction: clamp(numberParam('friction', storedNumber('friction', DEFAULTS.friction)), 0, 1),
  missPass: flag('misspass', storedFlag('missPass', DEFAULTS.missPass)),
  preview: flag('preview', storedFlag('preview', DEFAULTS.preview)),
  hints: flag('hints', storedFlag('hints', DEFAULTS.hints)),
};

if (cfg.maxFactor < cfg.minFactor) cfg.maxFactor = cfg.minFactor;
if (cfg.deadMs < cfg.chargeMs) cfg.deadMs = cfg.chargeMs;

function save(): void {
  try {
    window.localStorage.setItem(STORE_KEY, JSON.stringify(cfg));
  } catch {
    // private mode / blocked storage: do not persist
  }
}

/* ------------------------------------------------------------------ *
 * the multiplier
 * ------------------------------------------------------------------ */

/** Factor at progress `u` in [0, 1], independent of the turbo switch. */
function curveFactor(u: number): number {
  const k = cfg.curve;
  const shape = k < 0.001 ? u : (Math.exp(k * u) - 1) / (Math.exp(k) - 1);
  return cfg.minFactor + (cfg.maxFactor - cfg.minFactor) * shape;
}

/** Multiplier for a throw released after `turnMs` of the current turn. */
function factorAt(turnMs: number): number {
  if (!cfg.turbo) return 1;
  if (!cfg.factorScales) return cfg.maxFactor;
  return curveFactor(clamp(turnMs / cfg.chargeMs, 0, 1));
}

/** How long the swipe may get right now, in fields. */
function gestureLimitAt(turnMs: number): number {
  if (!cfg.shrinkReach) return cfg.maxGesture;
  const u = clamp(turnMs / cfg.deadMs, 0, 1);
  return cfg.maxGesture + (SHRINK_TO - cfg.maxGesture) * u;
}

/* ------------------------------------------------------------------ *
 * DOM
 * ------------------------------------------------------------------ */

const boardEl = document.getElementById('board') as HTMLDivElement;
const turnEl = document.getElementById('turn') as HTMLSpanElement;
const statusEl = document.getElementById('statusText') as HTMLSpanElement;
const statusWrap = document.querySelector<HTMLDivElement>('.status')!;

const meterEl = document.getElementById('turnmeter') as HTMLDivElement;
const meterFactorEl = document.getElementById('meterFactor') as HTMLElement;
const meterGestureEl = document.getElementById('meterGesture') as HTMLElement;
const meterTimeEl = document.getElementById('meterTime') as HTMLElement;
const meterFillEl = document.getElementById('meterFill') as HTMLDivElement;
const meterTickEl = document.getElementById('meterTick') as HTMLDivElement;

const turboEl = document.getElementById('turbo') as HTMLInputElement;
const factorScalesEl = document.getElementById('factorScales') as HTMLInputElement;
const minFactorRow = document.getElementById('minFactorRow') as HTMLElement;
const minFactorEl = document.getElementById('minFactor') as HTMLInputElement;
const minFactorOut = document.getElementById('minFactorOut') as HTMLElement;
const maxFactorEl = document.getElementById('maxFactor') as HTMLInputElement;
const maxFactorOut = document.getElementById('maxFactorOut') as HTMLElement;
const curveEl = document.getElementById('curve') as HTMLInputElement;
const curveOut = document.getElementById('curveOut') as HTMLElement;
const chargeMsEl = document.getElementById('chargeMs') as HTMLInputElement;
const chargeMsOut = document.getElementById('chargeMsOut') as HTMLElement;
const deadMsEl = document.getElementById('deadMs') as HTMLInputElement;
const deadMsOut = document.getElementById('deadMsOut') as HTMLElement;
const turnExpiresEl = document.getElementById('turnExpires') as HTMLInputElement;
const maxGestureEl = document.getElementById('maxGesture') as HTMLInputElement;
const maxGestureOut = document.getElementById('maxGestureOut') as HTMLElement;
const shrinkReachEl = document.getElementById('shrinkReach') as HTMLInputElement;
const frictionEl = document.getElementById('friction') as HTMLInputElement;
const frictionOut = document.getElementById('frictionOut') as HTMLElement;
const rangeOut = document.getElementById('rangeOut') as HTMLElement;
const missPassEl = document.getElementById('missPass') as HTMLInputElement;
const previewEl = document.getElementById('preview') as HTMLInputElement;
const hintsEl = document.getElementById('hints') as HTMLInputElement;
const defaultsEl = document.getElementById('defaults') as HTMLButtonElement;
const resetEl = document.getElementById('reset') as HTMLButtonElement;

const curveWrap = document.getElementById('curveWrap') as HTMLDivElement;
const curveLine = document.querySelector<SVGPolylineElement>('#curveLine')!;
const curveDot = document.querySelector<SVGCircleElement>('#curveDot')!;
const curveMinEl = document.getElementById('curveMin') as HTMLElement;
const curveMaxEl = document.getElementById('curveMax') as HTMLElement;

const fmt = (value: number, digits = 2): string => value.toFixed(digits).replace('.', ',');

/** Pointer path of the current gesture (fields), `null` when not dragging. */
let gestureUsed: number | null = null;

function drawCurveDot(turnMs: number, factor: number): void {
  const u = clamp(turnMs / cfg.deadMs, 0, 1);
  const span = Math.max(0.0001, cfg.maxFactor - cfg.minFactor);
  const y = 52 - clamp((factor - cfg.minFactor) / span, 0, 1) * 44;
  curveDot.setAttribute('cx', String(4 + u * 112));
  curveDot.setAttribute('cy', String(y));
}

/** Theoretical slide at the weakest/strongest throw, in fields. */
function paintRange(turnMs: number): void {
  const factor = factorAt(turnMs);
  const decel = 18 + 64 * cfg.friction;
  const low = Math.min(4 * factor, MAX_THROW_SPEED);
  const high = Math.min(16 * factor, MAX_THROW_SPEED);
  const show = (d: number) => (d >= 9.9 ? '9,9+' : fmt(d));
  rangeOut.textContent = `${show((low * low) / (2 * decel))} – ${show((high * high) / (2 * decel))}`;
}

function paintMeter(turnMs: number): void {
  const factor = factorAt(turnMs);
  // the board raises the effective limit for the ball model (run-up), the meter
  // must show the limit the gesture is really released at
  const limit = gestureLimitFor(gestureLimitAt(turnMs), config.model);
  meterFactorEl.textContent = `${fmt(factor)}×`;
  meterGestureEl.textContent =
    gestureUsed === null ? `${fmt(limit)} F` : `${fmt(gestureUsed)} / ${fmt(limit)} F`;
  meterTimeEl.textContent = cfg.turnExpires
    ? `${fmt(turnMs / 1000)} / ${fmt(cfg.deadMs / 1000)} s`
    : `${fmt(turnMs / 1000)} s`;
  meterFillEl.style.width = `${clamp(turnMs / cfg.deadMs, 0, 1) * 100}%`;
  meterTickEl.style.left = `${clamp(cfg.chargeMs / cfg.deadMs, 0, 1) * 100}%`;
  meterEl.classList.toggle('is-dead', cfg.turnExpires && turnMs >= cfg.deadMs);
  meterEl.classList.toggle('is-off', !cfg.turbo);
  drawCurveDot(turnMs, factor);
  paintRange(turnMs);
}

function drawCurve(): void {
  const span = Math.max(0.0001, cfg.maxFactor - cfg.minFactor);
  const points: string[] = [];
  for (let i = 0; i <= 40; i++) {
    const turnMs = (i / 40) * cfg.deadMs;
    const factor = factorAt(turnMs);
    const y = 52 - clamp((factor - cfg.minFactor) / span, 0, 1) * 44;
    points.push(`${(4 + (i / 40) * 112).toFixed(2)},${y.toFixed(2)}`);
  }
  curveLine.setAttribute('points', points.join(' '));
  curveMinEl.textContent = `${fmt(cfg.minFactor)}×`;
  curveMaxEl.textContent = `${fmt(cfg.maxFactor)}×`;
  curveWrap.classList.toggle('is-off', !cfg.turbo);
  paintMeter(currentTurnMs());
}

function syncPanel(): void {
  turboEl.checked = cfg.turbo;
  factorScalesEl.checked = cfg.factorScales;
  minFactorRow.classList.toggle('is-off', !cfg.turbo || !cfg.factorScales);
  minFactorEl.value = String(cfg.minFactor);
  minFactorOut.textContent = `${fmt(cfg.minFactor)}×`;
  maxFactorEl.value = String(cfg.maxFactor);
  maxFactorOut.textContent = `${fmt(cfg.maxFactor)}×`;
  curveEl.value = String(cfg.curve);
  curveOut.textContent = fmt(cfg.curve, 1);
  chargeMsEl.value = String(cfg.chargeMs);
  chargeMsOut.textContent = `${fmt(cfg.chargeMs / 1000)} s`;
  deadMsEl.value = String(cfg.deadMs);
  deadMsOut.textContent = `${fmt(cfg.deadMs / 1000)} s`;
  turnExpiresEl.checked = cfg.turnExpires;
  maxGestureEl.value = String(cfg.maxGesture);
  maxGestureOut.textContent = `${fmt(cfg.maxGesture)} Felder`;
  shrinkReachEl.checked = cfg.shrinkReach;
  frictionEl.value = String(Math.round(cfg.friction * 100));
  frictionOut.textContent = fmt(cfg.friction);
  missPassEl.checked = cfg.missPass;
  previewEl.checked = cfg.preview;
  hintsEl.checked = cfg.hints;
}

/* ------------------------------------------------------------------ *
 * turn clock
 * ------------------------------------------------------------------ */

/** Accumulated turn time, only counting while it is actually your turn. */
let turnElapsed = 0;
let turnLast = 0;
let turnActive = false;
let turnRaf = 0;

function currentTurnMs(): number {
  return turnElapsed + (turnActive ? Math.max(0, performance.now() - turnLast) : 0);
}

function stopTurn(): void {
  if (!turnActive) return;
  turnElapsed += Math.max(0, performance.now() - turnLast);
  turnActive = false;
  if (turnRaf) {
    cancelAnimationFrame(turnRaf);
    turnRaf = 0;
  }
}

function resumeTurn(): void {
  if (turnActive || gameOver) return;
  turnLast = performance.now();
  turnActive = true;
  ensureTurnLoop();
}

function startTurn(): void {
  turnElapsed = 0;
  turnLast = performance.now();
  turnActive = !gameOver;
  paintMeter(0);
  ensureTurnLoop();
}

function ensureTurnLoop(): void {
  if (turnRaf || !turnActive) return;
  turnRaf = requestAnimationFrame(tickTurn);
}

function tickTurn(): void {
  turnRaf = 0;
  if (!turnActive) return;
  const now = performance.now();
  turnElapsed += now - turnLast;
  turnLast = now;
  if (cfg.turnExpires && turnElapsed >= cfg.deadMs) {
    timeoutTurn();
    return;
  }
  paintMeter(turnElapsed);
  turnRaf = requestAnimationFrame(tickTurn);
}

/* ------------------------------------------------------------------ *
 * game (local, no server)
 * ------------------------------------------------------------------ */

let gameOver = false;
let statusTimer = 0;

function readStartFen(): string {
  const raw = params.get('fen');
  if (!raw) return START_FEN;
  try {
    return new Chess(raw).fen();
  } catch {
    console.warn('ungültige FEN – nehme die Startstellung');
    return START_FEN;
  }
}

const startFen = readStartFen();

const board: Board = new Board(
  boardEl,
  {
    canMove: (color: Color): boolean => !gameOver && color === board.game.turn,
    // throw-only: no precise drops in the sandbox
    onDropBlocked: () => updateStatus('Nur werfen'),
    onThrow: (from, vx, vy) => {
      if (cfg.turnExpires && currentTurnMs() >= cfg.deadMs) {
        timeoutTurn();
        return;
      }
      stopTurn();
      // the multiplier may be huge; keep the substep from skipping a square
      const speed = Math.hypot(vx, vy);
      const scale = speed > MAX_THROW_SPEED ? MAX_THROW_SPEED / speed : 1;
      board.playLocalThrow(from, vx * scale, vy * scale, (outcome) => {
        if (outcome.kind === 'move') {
          commit(from, outcome.to, true, { vx, vy });
          return;
        }
        handleMiss(from, vx, vy);
      });
    },
  },
  {
    showHints: cfg.hints,
    friction: cfg.friction,
    factor: () => factorAt(currentTurnMs()),
    maxGesture: () => gestureLimitAt(currentTurnMs()),
    onGesture: (used) => {
      gestureUsed = used;
      paintMeter(currentTurnMs());
    },
  },
);

function commit(
  from: number,
  to: number,
  thrown: boolean,
  impulse?: { vx: number; vy: number },
): void {
  const moves = board.game.legalMovesFrom(from);
  const move =
    moves.find((candidate) => candidate.to === to && candidate.promotion === 'q') ??
    moves.find((candidate) => candidate.to === to);
  if (!move) {
    board.setPosition(board.game.fen(), null);
    resumeTurn();
    return;
  }
  board.game.makeMove(move);
  const last: BoardLast = {
    from,
    to,
    vx: impulse?.vx ?? 0,
    vy: impulse?.vy ?? 0,
    thrown,
  };
  board.setPosition(board.game.fen(), last);
  updateStatus();
  startTurn();
}

function handleMiss(from: number, vx: number, vy: number): void {
  const last: BoardLast = { from, to: null, vx, vy, thrown: true };
  if (cfg.missPass) {
    passTurn('Fehlwurf', last);
    return;
  }
  board.setPosition(board.game.fen(), last);
  updateStatus('Fehlwurf');
  resumeTurn();
}

/** Hands the turn to the other side; the position stays as it is. */
function passTurn(label?: string, last: BoardLast | null = null): void {
  board.game.turn = board.game.turn === 'w' ? 'b' : 'w';
  board.game.ep = null;
  board.setPosition(board.game.fen(), last);
  updateStatus(label);
  startTurn();
}

function timeoutTurn(): void {
  stopTurn();
  board.cancel();
  passTurn('Zeit vorbei');
}

function updateStatus(prefix?: string): void {
  window.clearTimeout(statusTimer);
  const game = board.game;
  const name = game.turn === 'w' ? 'Weiß' : 'Schwarz';
  const moves = game.legalMoves();

  turnEl.dataset.color = game.turn;
  statusWrap.classList.toggle('is-check', moves.length > 0 && game.inCheck());

  if (moves.length === 0) {
    gameOver = true;
    statusEl.textContent = game.inCheck()
      ? `Matt – ${game.turn === 'w' ? 'Schwarz' : 'Weiß'} gewinnt`
      : 'Patt – Remis';
    stopTurn();
    paintMeter(turnElapsed);
    return;
  }

  gameOver = false;
  statusEl.textContent = prefix
    ? `${prefix} – ${name} am Zug`
    : `${name} am Zug${game.inCheck() ? ' – Schach' : ''}`;

  if (prefix) {
    statusTimer = window.setTimeout(() => updateStatus(), 2000);
  }
}

function resetGame(): void {
  stopTurn();
  gameOver = false;
  gestureUsed = null;
  board.cancel();
  board.setPosition(startFen, null);
  updateStatus();
  startTurn();
}

/* ------------------------------------------------------------------ *
 * controls
 * ------------------------------------------------------------------ */

minFactorEl.addEventListener('input', () => {
  cfg.minFactor = clamp(Number(minFactorEl.value), 0.1, 2);
  if (cfg.maxFactor < cfg.minFactor) {
    cfg.maxFactor = cfg.minFactor;
    maxFactorEl.value = String(cfg.maxFactor);
    maxFactorOut.textContent = `${fmt(cfg.maxFactor)}×`;
  }
  minFactorOut.textContent = `${fmt(cfg.minFactor)}×`;
  save();
  drawCurve();
});

maxFactorEl.addEventListener('input', () => {
  cfg.maxFactor = clamp(Number(maxFactorEl.value), 1, 30);
  if (cfg.maxFactor < cfg.minFactor) {
    cfg.minFactor = cfg.maxFactor;
    minFactorEl.value = String(cfg.minFactor);
    minFactorOut.textContent = `${fmt(cfg.minFactor)}×`;
  }
  maxFactorOut.textContent = `${fmt(cfg.maxFactor)}×`;
  save();
  drawCurve();
});

curveEl.addEventListener('input', () => {
  cfg.curve = clamp(Number(curveEl.value), 0, 8);
  curveOut.textContent = fmt(cfg.curve, 1);
  save();
  drawCurve();
});

chargeMsEl.addEventListener('input', () => {
  cfg.chargeMs = clamp(Number(chargeMsEl.value), 50, 10000);
  chargeMsOut.textContent = `${fmt(cfg.chargeMs / 1000)} s`;
  if (cfg.deadMs < cfg.chargeMs) {
    cfg.deadMs = cfg.chargeMs;
    deadMsEl.value = String(cfg.deadMs);
    deadMsOut.textContent = `${fmt(cfg.deadMs / 1000)} s`;
  }
  save();
  drawCurve();
});

deadMsEl.addEventListener('input', () => {
  const value = clamp(Number(deadMsEl.value), 100, 20000);
  // the max factor has to be reached before the turn dies
  cfg.deadMs = Math.max(cfg.chargeMs, value);
  deadMsEl.value = String(cfg.deadMs);
  deadMsOut.textContent = `${fmt(cfg.deadMs / 1000)} s`;
  save();
  drawCurve();
});

turnExpiresEl.addEventListener('change', () => {
  cfg.turnExpires = turnExpiresEl.checked;
  save();
  paintMeter(currentTurnMs());
});

maxGestureEl.addEventListener('input', () => {
  cfg.maxGesture = clamp(Number(maxGestureEl.value), 0.3, 3);
  maxGestureOut.textContent = `${fmt(cfg.maxGesture)} Felder`;
  save();
  paintMeter(currentTurnMs());
});

shrinkReachEl.addEventListener('change', () => {
  cfg.shrinkReach = shrinkReachEl.checked;
  save();
  paintMeter(currentTurnMs());
});

frictionEl.addEventListener('input', () => {
  cfg.friction = clamp(Number(frictionEl.value) / 100, 0, 1);
  frictionOut.textContent = fmt(cfg.friction);
  board.setFriction(cfg.friction);
  save();
  paintMeter(currentTurnMs());
});

turboEl.addEventListener('change', () => {
  cfg.turbo = turboEl.checked;
  minFactorRow.classList.toggle('is-off', !cfg.turbo || !cfg.factorScales);
  save();
  drawCurve();
});

factorScalesEl.addEventListener('change', () => {
  cfg.factorScales = factorScalesEl.checked;
  minFactorRow.classList.toggle('is-off', !cfg.turbo || !cfg.factorScales);
  save();
  drawCurve();
});

missPassEl.addEventListener('change', () => {
  cfg.missPass = missPassEl.checked;
  save();
});

previewEl.addEventListener('change', () => {
  cfg.preview = previewEl.checked;
  board.setPreview(cfg.preview);
  save();
});

hintsEl.addEventListener('change', () => {
  cfg.hints = hintsEl.checked;
  board.setShowHints(cfg.hints);
  save();
});

defaultsEl.addEventListener('click', () => {
  Object.assign(cfg, DEFAULTS);
  board.setFriction(cfg.friction);
  board.setPreview(cfg.preview);
  board.setShowHints(cfg.hints);
  syncPanel();
  drawCurve();
  save();
});

resetEl.addEventListener('click', resetGame);

/* ------------------------------------------------------------------ *
 * start
 * ------------------------------------------------------------------ */

syncPanel();
drawCurve();
resetGame();
