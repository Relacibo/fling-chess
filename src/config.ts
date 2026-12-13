import {
  BALL_A_MAX_MAX,
  BALL_A_MAX_MIN,
  BALL_DEFAULT_A_MAX,
  BALL_DEFAULT_TAU_MS,
  BALL_TAU_MAX,
  BALL_TAU_MIN,
  DEFAULT_THROW_MODEL,
  THROW_MODELS,
  type ThrowModel,
} from './ball';

export type TargetStyle = 'highlight' | 'arrow' | 'piece' | 'fling';

export interface InteractionConfig {
  /** What shows the intended move: a highlighted field, an arrow, the piece itself, or a real throw. */
  target: TargetStyle;
  /** Slide pieces (and fade captures) instead of snapping instantly. */
  animateMoves: boolean;
  /** Dot/ring markers on every legal destination as soon as a piece is picked up. */
  showMoveHints: boolean;
  /** Fling mode only: 0 = smooth ice, 1 = sticky concrete. */
  friction: number;
  /** Fling mode only: the piece throws itself after holdMs. */
  holdLimit: boolean;
  /** Fling mode only: maximum hold time in milliseconds. */
  holdMs: number;
  /** Fling mode only: how a release becomes an impulse (see `src/ball.ts`). */
  model: ThrowModel;
  /** Ball model only: time constant τ of the rubber band, in ms. */
  ballTau: number;
  /** Ball model only: acceleration cap aMax of the rubber band, in fields/s². */
  ballAMax: number;
}

// The keys keep the old `arrowchess:` prefix on purpose — renaming them would
// drop everybody's settings.
const KEY_TARGET = 'arrowchess:target';
const KEY_FRICTION = 'arrowchess:friction';
const KEY_HOLD = 'arrowchess:hold';
const KEY_HOLD_MS = 'arrowchess:holdms';
const KEY_MODEL = 'arrowchess:model';
const KEY_TAU = 'arrowchess:tau';
const KEY_AMAX = 'arrowchess:amax';

const HOLD_MIN = 50;
const HOLD_MAX = 1500;

const params = new URLSearchParams(window.location.search);

function flag(name: string, fallback: boolean): boolean {
  const raw = params.get(name);
  if (raw === null) return fallback;
  return raw !== '0' && raw !== 'false' && raw !== 'off';
}

function isTargetStyle(value: string | null): value is TargetStyle {
  return value === 'highlight' || value === 'arrow' || value === 'piece' || value === 'fling';
}

function clamp01(value: number): number {
  return Math.min(1, Math.max(0, value));
}

function read(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // private mode / blocked storage: just do not persist
  }
}

function initialTarget(): TargetStyle {
  const fromUrl = params.get('target');
  if (isTargetStyle(fromUrl)) return fromUrl;
  const stored = read(KEY_TARGET);
  return isTargetStyle(stored) ? stored : 'highlight';
}

function initialFriction(): number {
  const fromUrl = params.get('friction');
  if (fromUrl !== null) {
    const value = Number(fromUrl);
    if (Number.isFinite(value)) return clamp01(value);
  }
  const stored = read(KEY_FRICTION);
  if (stored !== null) {
    const value = Number(stored);
    if (Number.isFinite(value)) return clamp01(value);
  }
  return 0.5;
}

function initialHoldMs(): number {
  const fromUrl = params.get('holdms');
  if (fromUrl !== null) {
    const value = Number(fromUrl);
    if (Number.isFinite(value)) return Math.min(HOLD_MAX, Math.max(HOLD_MIN, value));
  }
  const stored = read(KEY_HOLD_MS);
  if (stored !== null) {
    const value = Number(stored);
    if (Number.isFinite(value)) return Math.min(HOLD_MAX, Math.max(HOLD_MIN, value));
  }
  return 600;
}

function initialHoldLimit(): boolean {
  const fromUrl = params.get('hold');
  if (fromUrl !== null) return fromUrl !== '0' && fromUrl !== 'false' && fromUrl !== 'off';
  return read(KEY_HOLD) === '1';
}

function isThrowModel(value: string | null): value is ThrowModel {
  return THROW_MODELS.includes(value as ThrowModel);
}

/** Number from the URL, the store or the default, clamped to [min, max]. */
function initialNumber(name: string, key: string, fallback: number, min: number, max: number): number {
  for (const raw of [params.get(name), read(key)]) {
    if (raw === null || raw === '') continue;
    const value = Number(raw);
    if (Number.isFinite(value)) return Math.min(max, Math.max(min, value));
  }
  return fallback;
}

/**
 * The throw model is `avg` by default: the average cursor velocity over the
 * movement (see `src/ball.ts`). `legacy` (straight line through the last
 * 110 ms) and `ball` (ball on a damped rubber band) stay switchable.
 */
function initialModel(): ThrowModel {
  const fromUrl = params.get('model');
  if (isThrowModel(fromUrl)) return fromUrl;
  const stored = read(KEY_MODEL);
  return isThrowModel(stored) ? stored : DEFAULT_THROW_MODEL;
}

/**
 * Defaults for the "snappier dragging" experiment: only the target field is
 * highlighted, nothing follows the cursor, nothing animates.
 *
 * Quick overrides:
 *   ?target=arrow       arrow from start to target field (magnetic snap)
 *   ?target=piece       lichess style, the piece follows the cursor
 *   ?target=fling       throw the piece across the board (physics)
 *   ?friction=0.2       0 = ice, 1 = concrete (fling mode)
 *   ?hold=1&holdms=450  fling mode: the piece throws itself after 450 ms
 *   ?model=legacy       fling mode: release model (avg = default, legacy, ball)
 *   ?tau=40&amax=300    fling mode + ball: rubber band time constant and cap
 *   ?hints=1            dots/rings on all legal destinations
 *   ?anim=1             animate the move (piece slides, captures fade out)
 */
export const config: InteractionConfig = {
  target: initialTarget(),
  animateMoves: flag('anim', false),
  showMoveHints: flag('hints', false),
  friction: initialFriction(),
  holdLimit: initialHoldLimit(),
  holdMs: initialHoldMs(),
  model: initialModel(),
  ballTau: initialNumber('tau', KEY_TAU, BALL_DEFAULT_TAU_MS, BALL_TAU_MIN, BALL_TAU_MAX),
  ballAMax: initialNumber('amax', KEY_AMAX, BALL_DEFAULT_A_MAX, BALL_A_MAX_MIN, BALL_A_MAX_MAX),
};

export function setHoldLimit(value: boolean): void {
  config.holdLimit = value;
  write(KEY_HOLD, value ? '1' : '0');
}

export function setHoldMs(value: number): void {
  config.holdMs = Math.min(HOLD_MAX, Math.max(HOLD_MIN, Math.round(value)));
  write(KEY_HOLD_MS, String(config.holdMs));
}

export function setTargetStyle(next: TargetStyle): void {
  config.target = next;
  write(KEY_TARGET, next);
}

export function setFriction(value: number): void {
  config.friction = clamp01(value);
  write(KEY_FRICTION, String(config.friction));
}

export function setThrowModel(next: ThrowModel): void {
  config.model = next;
  write(KEY_MODEL, next);
}

export function setBallTau(value: number): void {
  config.ballTau = Math.min(BALL_TAU_MAX, Math.max(BALL_TAU_MIN, Math.round(value)));
  write(KEY_TAU, String(config.ballTau));
}

export function setBallAMax(value: number): void {
  config.ballAMax = Math.min(BALL_A_MAX_MAX, Math.max(BALL_A_MAX_MIN, Math.round(value)));
  write(KEY_AMAX, String(config.ballAMax));
}
