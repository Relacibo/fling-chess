/**
 * Shared throw physics ("fling") — pure TypeScript, no DOM.
 *
 * The single-player board in `main.ts`, the fixture checker in
 * `scripts/flights-check.ts`, the online client (`src/online/*`) and the Rust
 * server (`server/src/fling.rs`) all use exactly these rules:
 *
 * - 1 unit = one field, square center of `sq` = `(file + 0.5, rank + 0.5)`.
 * - the impulse is a velocity in squares per second, capped at 16.
 * - below 4 sq/s a release is not a throw but a precise drop.
 * - Coulomb friction: decel = 18 + 64 * friction (squares/s^2).
 * - substeps of at most 4 ms, a frame is clamped to 50 ms; per substep:
 *   decelerate, advance, walls, collision.
 * - walls: center clamped to [0.5, 7.5] per axis, the velocity component into
 *   the wall is zeroed (no bounce). Optional `wallBounce` (experiment, measure
 *   page only, not ported to Rust): the component is reflected and scaled
 *   instead, the parallel component stays — a "V" off the wall.
 * - collision if the center enters a square (other than the start square) that
 *   holds an enemy piece: a legal target => capture and stop, otherwise the
 *   throw is blocked. Own pieces are flown over.
 * - rest (speed < 0.4 sq/s or after 1400 ms): the nearest legal target within
 *   0.8 units wins, otherwise the throw misses.
 *
 * Floating point: all operations are plain +, -, *, / and Math.sqrt, which are
 * correctly rounded and therefore bit-identical to the Rust port.
 */

import { fileOf, rankOf, type Color } from './chess/engine';

/** Impulse cap in squares per second. */
export const FLING_MAX_SPEED = 16;
/** Below this speed a release counts as a precise drop instead of a throw. */
export const FLING_MIN_KICK = 4;
/** Below this speed the piece is considered at rest. */
export const FLING_STOP_SPEED = 0.4;
/** Hard stop for a throw, in milliseconds. */
export const FLING_MAX_DURATION = 1400;
/** How sloppy a landing may be, in squares. */
export const FLING_CATCH_RADIUS = 0.8;
/** Integration substep in seconds. */
export const FLING_SUBSTEP = 0.004;
/** Longest simulated frame in seconds. */
export const FLING_MAX_FRAME = 0.05;
/** Coulomb friction: decel = base + gain * friction. */
export const FLING_DECEL_BASE = 18;
export const FLING_FRICTION_GAIN = 64;
/** Wall limits of the piece center, per axis. */
export const FLING_MIN_CENTER = 0.5;
export const FLING_MAX_CENTER = 7.5;

export type FlightOutcome =
  | { kind: 'move'; to: number }
  | { kind: 'blocked' }
  | { kind: 'miss' };

/** A barrier line in board units (0..8). */
export interface BarrierLine {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

/** One bounce off the board edge (only recorded with `wallBounce`). */
export interface WallHit {
  /** Which edge: left = file a, right = file h, top = rank 8, bottom = rank 1 (white at the bottom). */
  wall: 'left' | 'right' | 'top' | 'bottom';
  /** Piece center where it touched the edge, in board units. */
  x: number;
  y: number;
  /** Simulated time since the release, in milliseconds (substep resolution). */
  t: number;
  /** Speed just before the bounce, squares per second. */
  speed: number;
  /** Velocity just before the bounce. */
  vx: number;
  vy: number;
}

export interface FlightOptions {
  /** Start square; the piece flies over it (it is its own square). */
  from: number;
  /** Impulse in squares per second. */
  vx: number;
  vy: number;
  /** 0 = ice, 1 = concrete. */
  friction: number;
  /** Legal destination squares (values of `engine.legalMoves()`, sorted or not). */
  targets: readonly number[];
  /** Piece color per square, `null` when the square is empty. */
  occupants: readonly (Color | null)[];
  /** Color of the thrown piece. */
  moverColor: Color;
  /** Barrier lines the piece bounces off (velocity is negated). */
  barriers?: readonly BarrierLine[];
  /**
   * Experiment, not in the Rust port: restitution at the board edge (0..1).
   * Unset or 0 = today's rule (the component into the wall is zeroed).
   */
  wallBounce?: number;
}

export const speedOf = (vx: number, vy: number): number => Math.sqrt(vx * vx + vy * vy);

/** Do two line segments cross? Endpoints touching count as "no". */
export function segmentsCross(
  ax: number,
  ay: number,
  bx: number,
  by: number,
  cx: number,
  cy: number,
  dx: number,
  dy: number,
): boolean {
  const orient = (px: number, py: number, qx: number, qy: number, rx: number, ry: number): number =>
    (qx - px) * (ry - py) - (qy - py) * (rx - px);
  const d1 = orient(ax, ay, bx, by, cx, cy);
  const d2 = orient(ax, ay, bx, by, dx, dy);
  const d3 = orient(cx, cy, dx, dy, ax, ay);
  const d4 = orient(cx, cy, dx, dy, bx, by);
  return (
    ((d1 > 0 && d2 < 0) || (d1 < 0 && d2 > 0)) &&
    ((d3 > 0 && d4 < 0) || (d3 < 0 && d4 > 0))
  );
}

/** Deceleration in squares per second squared. */
export const decelerationOf = (friction: number): number =>
  FLING_DECEL_BASE + FLING_FRICTION_GAIN * friction;

/**
 * Caps an impulse at `max` (default FLING_MAX_SPEED) and returns the resulting
 * speed. The measure page passes a higher cap, so far targets are reachable.
 */
export function clampImpulse(
  vx: number,
  vy: number,
  max: number = FLING_MAX_SPEED,
): { vx: number; vy: number; speed: number } {
  let speed = speedOf(vx, vy);
  if (speed > max) {
    vx = (vx / speed) * max;
    vy = (vy / speed) * max;
    speed = max;
  }
  return { vx, vy, speed };
}

/** True when a release with this speed is a throw (otherwise it is a drop). */
export const isThrow = (speed: number): boolean => speed >= FLING_MIN_KICK;

/** Sliding distance of an ideal throw, as drawn in the trajectory preview. */
export function trajectoryDistance(speed: number, friction: number): number {
  return Math.min(FLING_MAX_CENTER, (speed * speed) / (2 * decelerationOf(friction)));
}

/** Square (0..63) containing a point in board units, `null` outside the board. */
export function squareAtUnit(x: number, y: number): number | null {
  const file = Math.floor(x);
  const rank = Math.floor(y);
  if (file < 0 || file > 7 || rank < 0 || rank > 7) return null;
  return rank * 8 + file;
}

export const centerOf = (square: number): { x: number; y: number } => ({
  x: fileOf(square) + 0.5,
  y: rankOf(square) + 0.5,
});

/**
 * Nearest legal target whose center is within FLING_CATCH_RADIUS.
 * Exact ties go to the smaller square index so both ports agree.
 */
export function restTarget(x: number, y: number, targets: readonly number[]): number | null {
  let best: number | null = null;
  let bestDistance = FLING_CATCH_RADIUS;
  for (const to of targets) {
    const center = centerOf(to);
    const distance = Math.sqrt((center.x - x) * (center.x - x) + (center.y - y) * (center.y - y));
    if (distance > FLING_CATCH_RADIUS) continue;
    if (best === null || distance < bestDistance || (distance === bestDistance && to < best)) {
      best = to;
      bestDistance = distance;
    }
  }
  return best;
}

/**
 * One throw. `step(seconds)` advances the simulation (the browser calls it once
 * per animation frame with the real frame time); the fixture generator runs it
 * with a fixed 1/60 s timestep until the outcome is known.
 */
export class Flight {
  readonly from: number;
  readonly friction: number;
  readonly targets: readonly number[];
  readonly occupants: readonly (Color | null)[];
  readonly moverColor: Color;
  readonly barriers: readonly BarrierLine[];
  readonly wallBounce: number;

  x: number;
  y: number;
  vx: number;
  vy: number;
  /** Simulated time in milliseconds. */
  elapsed = 0;
  /** True when the last step bounced off a barrier (used to reveal it). */
  hitBarrier = false;
  outcome: FlightOutcome | null = null;
  /** Bounces off the board edge, in order (only with `wallBounce`). */
  readonly wallHits: WallHit[] = [];
  /** Simulated time at the end of the current substep, in ms. */
  private clockMs = 0;

  constructor(options: FlightOptions) {
    this.from = options.from;
    this.friction = options.friction;
    this.targets = options.targets;
    this.occupants = options.occupants;
    this.moverColor = options.moverColor;
    this.barriers = options.barriers ?? [];
    this.wallBounce = options.wallBounce ?? 0;
    const center = centerOf(options.from);
    this.x = center.x;
    this.y = center.y;
    this.vx = options.vx;
    this.vy = options.vy;
  }

  get speed(): number {
    return speedOf(this.vx, this.vy);
  }

  /** Advances by `dt` seconds. Returns the outcome as soon as the throw ended. */
  step(dt: number): FlightOutcome | null {
    if (this.outcome) return this.outcome;

    this.hitBarrier = false;
    const frame = Math.min(FLING_MAX_FRAME, Math.max(0, dt));
    this.elapsed += frame * 1000;
    const deceleration = decelerationOf(this.friction);

    let remaining = frame;
    while (remaining > 0) {
      const substep = Math.min(FLING_SUBSTEP, remaining);
      remaining -= substep;
      this.clockMs += substep * 1000;
      this.integrate(substep, deceleration);
      if (this.outcome) return this.outcome;
    }

    if (this.speed < FLING_STOP_SPEED || this.elapsed > FLING_MAX_DURATION) {
      const to = restTarget(this.x, this.y, this.targets);
      this.outcome = to === null ? { kind: 'miss' } : { kind: 'move', to };
    }
    return this.outcome;
  }

  /**
   * "V" off the board edge: the overshoot is mirrored back inside, the
   * velocity component into the wall is reversed and scaled by `wallBounce`,
   * the parallel component is kept.
   */
  private bounceOffWalls(): void {
    const e = this.wallBounce;
    const before = { vx: this.vx, vy: this.vy, speed: this.speed };
    const hit = (wall: WallHit['wall'], x: number, y: number): void => {
      this.wallHits.push({ wall, x, y, t: this.clockMs, ...before });
    };
    if (this.x < FLING_MIN_CENTER) {
      if (this.vx < 0) hit('left', FLING_MIN_CENTER, this.y);
      this.x = FLING_MIN_CENTER + (FLING_MIN_CENTER - this.x) * e;
      if (this.vx < 0) this.vx = -this.vx * e;
    } else if (this.x > FLING_MAX_CENTER) {
      if (this.vx > 0) hit('right', FLING_MAX_CENTER, this.y);
      this.x = FLING_MAX_CENTER - (this.x - FLING_MAX_CENTER) * e;
      if (this.vx > 0) this.vx = -this.vx * e;
    }
    if (this.y < FLING_MIN_CENTER) {
      if (this.vy < 0) hit('top', this.x, FLING_MIN_CENTER);
      this.y = FLING_MIN_CENTER + (FLING_MIN_CENTER - this.y) * e;
      if (this.vy < 0) this.vy = -this.vy * e;
    } else if (this.y > FLING_MAX_CENTER) {
      if (this.vy > 0) hit('bottom', this.x, FLING_MAX_CENTER);
      this.y = FLING_MAX_CENTER - (this.y - FLING_MAX_CENTER) * e;
      if (this.vy > 0) this.vy = -this.vy * e;
    }
  }

  private integrate(substep: number, deceleration: number): void {
    const speed = this.speed;
    if (speed > 0) {
      const next = Math.max(0, speed - deceleration * substep);
      this.vx = (this.vx / speed) * next;
      this.vy = (this.vy / speed) * next;
    }

    const previousX = this.x;
    const previousY = this.y;
    this.x += this.vx * substep;
    this.y += this.vy * substep;

    // A barrier bounces the piece straight back: the velocity is negated and
    // the speed stays the same.
    for (const barrier of this.barriers) {
      if (
        segmentsCross(
          previousX,
          previousY,
          this.x,
          this.y,
          barrier.x1,
          barrier.y1,
          barrier.x2,
          barrier.y2,
        )
      ) {
        this.x = previousX;
        this.y = previousY;
        this.hitBarrier = true;
        this.vx = -this.vx;
        this.vy = -this.vy;
        this.x += this.vx * 0.000001;
        this.y += this.vy * 0.000001;
        break;
      }
    }

    if (this.wallBounce > 0) {
      this.bounceOffWalls();
    } else {
      if (this.x < FLING_MIN_CENTER) {
        this.x = FLING_MIN_CENTER;
        this.vx = Math.max(0, this.vx);
      } else if (this.x > FLING_MAX_CENTER) {
        this.x = FLING_MAX_CENTER;
        this.vx = Math.min(0, this.vx);
      }
      if (this.y < FLING_MIN_CENTER) {
        this.y = FLING_MIN_CENTER;
        this.vy = Math.max(0, this.vy);
      } else if (this.y > FLING_MAX_CENTER) {
        this.y = FLING_MAX_CENTER;
        this.vy = Math.min(0, this.vy);
      }
    }

    const square = squareAtUnit(this.x, this.y);
    if (square === null || square === this.from) return;
    const occupant = this.occupants[square];
    if (occupant === null || occupant === undefined || occupant === this.moverColor) return;
    this.outcome = this.targets.includes(square)
      ? { kind: 'move', to: square }
      : { kind: 'blocked' };
  }
}

/** Frame time used by the headless simulation, in seconds. */
export const SIMULATION_FRAME = 1 / 60;

/** Runs a throw to its end with a fixed timestep (fixtures, server, tests). */
export function simulate(options: FlightOptions): FlightOutcome {
  const flight = new Flight(options);
  for (let frame = 0; frame < 1000; frame++) {
    const outcome = flight.step(SIMULATION_FRAME);
    if (outcome) return outcome;
  }
  return { kind: 'miss' };
}
