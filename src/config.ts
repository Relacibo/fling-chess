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
}

// The keys keep the old name: historischer Präfix, bleibt — renaming them would
// drop everybody's settings.
const KEY_TARGET = 'arrowchess:target';
const KEY_FRICTION = 'arrowchess:friction';
const KEY_HOLD = 'arrowchess:hold';
const KEY_HOLD_MS = 'arrowchess:holdms';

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
