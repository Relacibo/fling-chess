/**
 * Release models: how a gesture becomes a throw impulse.
 *
 * Two models, both DOM-free and pure (same units as `src/fling.ts`: one unit is
 * one board field, time is seconds; timestamps are milliseconds on the clock of
 * `event.timeStamp` / `performance.now()`):
 *
 * - `avg` (default): the average cursor velocity over the whole movement —
 *   from the moment the cursor has left the grab point by `AVG_START_DISTANCE`
 *   up to the newest sample, at most the last `AVG_WINDOW_MS`. Direction is the
 *   chord between those two samples. Unlike `legacy` it does not depend on the
 *   last few frames, so slowing down just before letting go costs less. On the
 *   first real measurement (218 target throws) it hit 44–48 % vs. 39 % for
 *   `legacy`, and 38–40 % vs. 32 % with the online limits; the best factor was
 *   ~1, so the average is used as is.
 *
 * - `ball` (experiment, switchable): the held piece is a ball on a damped rubber band. The
 *   cursor does not move the piece directly, it moves the *target* the ball is
 *   pulled towards:
 *
 *       a     = ω²·(target − pos) − 2ω·vel        critically damped, ω = 1/τ
 *       |a|   is capped at aMax                   force is proportional but
 *                                                 limited, so wide throws need a
 *                                                 run-up instead of a twitch
 *       vel  += a·dt;  pos += vel·dt              semi-implicit Euler, fixed
 *                                                 substeps of ≤ 2 ms
 *
 *   At release the impulse is the ball's velocity. Because the ball lags the
 *   cursor by 2·v·τ in steady state, a flick does not throw far — you have to
 *   keep the ball moving. Holding still lets the ball settle, so letting go
 *   after a pause is a (nearly) motionless release.
 *
 * - `legacy`: a straight line through the pointer samples of the last 110 ms
 *   before the release — the model before `avg`.
 *
 * Both models return the velocity *unclamped*: every caller caps it with its own
 * limit (`clampImpulse`, 16 fields/s in the game, 32 on the measure page).
 * `isThrow`/`FLING_MIN_KICK` then decides throw vs. precise drop, unchanged.
 */

import { FLING_MAX_CENTER, FLING_MIN_CENTER, speedOf } from './fling';

/** Which release model computes the impulse. */
export type ThrowModel = 'avg' | 'legacy' | 'ball';

/** All models, in the order the switches show them. */
export const THROW_MODELS: readonly ThrowModel[] = ['avg', 'legacy', 'ball'];

/** The model the game uses unless a page or the user picks another. */
export const DEFAULT_THROW_MODEL: ThrowModel = 'avg';

/**
 * `avg`: the clock starts once the cursor is this far (fields) from where it
 * grabbed the piece — so holding still before the swipe does not count.
 */
export const AVG_START_DISTANCE = 0.05;
/** `avg`: the average spans at most this many ms before the newest sample. */
export const AVG_WINDOW_MS = 300;
/** A resting pointer releases at 0 when its newest sample is older (ms). */
export const RELEASE_STALE_MS = 80;

/** A point in board fields (0..8, y grows downwards, rank 0 is the top row). */
export interface Point {
  x: number;
  y: number;
}

export interface ReleaseVelocity {
  vx: number;
  vy: number;
  speed: number;
}

/** Defaults of the rubber band: τ = 40 ms, aMax = 300 fields/s². */
export const BALL_DEFAULT_TAU_MS = 40;
export const BALL_DEFAULT_A_MAX = 300;
/** What the sliders / URL parameters accept. */
export const BALL_TAU_MIN = 10;
export const BALL_TAU_MAX = 200;
export const BALL_A_MAX_MIN = 20;
export const BALL_A_MAX_MAX = 3000;
/**
 * Steps of the measure page's logarithmic aMax slider (see
 * `ballAMaxFromSlider` / `ballAMaxToSlider`).
 */
export const BALL_A_MAX_STEPS = 1000;
/**
 * Shortest gesture the ball model can be released at automatically, in fields.
 *
 * Online the board releases a held piece as soon as the cursor has travelled
 * `maxGesture` fields (0.5 today) — fine for the legacy model, impossible for
 * the ball: the force is capped at aMax, so speed needs a run-up. With the
 * default τ = 40 ms / aMax = 300 fields/s², 0.5 fields of cursor travel give at
 * most 3.8 fields/s (below `FLING_MIN_KICK` = 4, i.e. not even a throw — the
 * best case is a cursor at 8 fields/s; at 16 fields/s it is only 2.5), while
 * 2 fields reach 13 fields/s at 16 fields/s and 8 at 8 fields/s. So a ball
 * gesture is never cut short earlier than this; a larger option wins, and a
 * disabled limit (`Infinity` or 0) stays disabled.
 */
export const BALL_MIN_GESTURE = 2;
/**
 * Longest a ball gesture may take before it is released automatically, in ms.
 *
 * The 2-field minimum above has to be reachable: a hand at 5 fields/s needs
 * 400 ms just to cover 2 fields, so the online deadline of 250 ms would cut it
 * off before the run-up the model wants. 400 ms is therefore the shortest
 * deadline the ball model accepts; a larger option wins, 0 (never) stays never.
 * (A fast hand at 16 fields/s is not limited by the deadline at all — it has
 * ~15.7 fields/s after 250 ms; the swipe length is the tight limit there.)
 */
export const BALL_MIN_DEADLINE_MS = 400;
/** Integration substep in seconds (fixed, so a gesture always simulates alike). */
export const BALL_SUBSTEP = 0.002;
/**
 * Longest catch-up in one `advance`, in ms. After ~1 s (25 τ) the ball rests on
 * its target, so a stalled clock (hidden tab, busy main thread) changes nothing
 * when it is capped — it only keeps a huge time jump from costing steps.
 */
export const BALL_MAX_CATCH_UP_MS = 1000;

/**
 * The automatic release limit a page should use for `model`: a page's own
 * limit, but never below `BALL_MIN_GESTURE` while the ball model is active.
 * A disabled limit (`Infinity` or `≤ 0`) stays disabled.
 */
export function gestureLimitFor(limit: number, model: ThrowModel): number {
  if (!Number.isFinite(limit) || limit <= 0) return Infinity;
  return model === 'ball' ? Math.max(limit, BALL_MIN_GESTURE) : limit;
}

/**
 * The automatic release deadline in ms a page should use for `model`: its own
 * deadline, but at least `BALL_MIN_DEADLINE_MS` with the ball. 0 = never.
 */
export function releaseDeadlineFor(deadlineMs: number, model: ThrowModel): number {
  if (!Number.isFinite(deadlineMs) || deadlineMs <= 0) return 0;
  return model === 'ball' ? Math.max(deadlineMs, BALL_MIN_DEADLINE_MS) : deadlineMs;
}

/** Slider position (0..`BALL_A_MAX_STEPS`) → aMax in fields/s², logarithmic. */
export function ballAMaxFromSlider(position: number): number {
  const u = Math.min(1, Math.max(0, position / BALL_A_MAX_STEPS));
  return BALL_A_MAX_MIN * Math.pow(BALL_A_MAX_MAX / BALL_A_MAX_MIN, u);
}

/** aMax in fields/s² → the slider position that shows it (rounded). */
export function ballAMaxToSlider(aMax: number): number {
  const value = Math.min(BALL_A_MAX_MAX, Math.max(BALL_A_MAX_MIN, aMax));
  const u = Math.log(value / BALL_A_MAX_MIN) / Math.log(BALL_A_MAX_MAX / BALL_A_MAX_MIN);
  return Math.round(u * BALL_A_MAX_STEPS);
}

const rest = (): ReleaseVelocity => ({ vx: 0, vy: 0, speed: 0 });

/** One raw pointer position; `t` in ms, `x`/`y` in board fields. */
export interface PointerSample {
  t: number;
  x: number;
  y: number;
}

/**
 * The `ball` model as a plain object: a mass on a critically damped spring.
 *
 * Semi-implicit ("symplectic") Euler is used instead of explicit Euler because
 * it stays stable and does not pump energy into the spring at the stiff end
 * (ω = 25 1/s with τ = 40 ms, dt = 2 ms → ω·dt = 0.05).
 */
export class BallDrag {
  /** Spring stiffness ω = 1/τ in 1/s (τ from the constructor, in ms). */
  readonly omega: number;
  /** Acceleration cap in fields/s². */
  readonly aMax: number;
  /** Wall limits of the ball center, per axis. */
  readonly min: number;
  readonly max: number;

  x: number;
  y: number;
  vx = 0;
  vy = 0;
  /** Where the rubber band pulls the ball to (cursor position minus grab offset). */
  targetX: number;
  targetY: number;
  /**
   * Magnitude of the acceleration applied in the last substep, after capping.
   * Exposed so a test can prove that aMax is never exceeded.
   */
  lastAcceleration = 0;

  /** Simulated time in ms. */
  private tMs = 0;

  constructor(options: BallDragOptions = {}) {
    const tauMs = Math.max(1, options.tauMs ?? BALL_DEFAULT_TAU_MS);
    this.omega = 1000 / tauMs;
    this.aMax = Math.max(0, options.aMax ?? BALL_DEFAULT_A_MAX);
    this.min = options.min ?? FLING_MIN_CENTER;
    this.max = options.max ?? FLING_MAX_CENTER;
    this.x = 0;
    this.y = 0;
    this.targetX = 0;
    this.targetY = 0;
  }

  get position(): Point {
    return { x: this.x, y: this.y };
  }

  get velocity(): ReleaseVelocity {
    return { vx: this.vx, vy: this.vy, speed: speedOf(this.vx, this.vy) };
  }

  /** Length of the visible rubber band: distance from ball to target, in fields. */
  bandLength(): number {
    return speedOf(this.targetX - this.x, this.targetY - this.y);
  }

  /**
   * The spring force in fields/s², *before* the aMax cap — exactly the term the
   * `step` below limits. `npm run ball` uses it to check the cap; the drawing
   * does not (the visible band shows the ball speed instead, see `src/band.ts`).
   */
  rawAcceleration(): number {
    const omega = this.omega;
    const ax = omega * omega * (this.targetX - this.x) - 2 * omega * this.vx;
    const ay = omega * omega * (this.targetY - this.y) - 2 * omega * this.vy;
    return speedOf(ax, ay);
  }

  /**
   * Force relative to the cap: r = |ω²·(target − pos) − 2ω·vel| / aMax.
   * r ≥ 1 means the cap is engaged, r ≤ 0.3 a loose band. Without a cap
   * (`aMax` 0 or `Infinity`) nothing is capped, so it stays 0. Not used for
   * drawing: a steady pull has a small r although the throw is already at the
   * cap, so the band's width shows the ball speed instead (`src/band.ts`).
   */
  tension(): number {
    const aMax = this.aMax;
    if (!Number.isFinite(aMax) || aMax <= 0) return 0;
    return this.rawAcceleration() / aMax;
  }

  /** Pointer down: the ball sits where the piece is, at rest, target on it. */
  grab(t: number, x: number, y: number): void {
    this.x = x;
    this.y = y;
    this.targetX = x;
    this.targetY = y;
    this.vx = 0;
    this.vy = 0;
    this.lastAcceleration = 0;
    this.tMs = t;
    this.clampToBoard();
  }

  /**
   * The rubber band's target moves to (x, y). The simulation runs with the old
   * target until `t` first, so a sample always acts at its own timestamp.
   */
  pull(t: number, x: number, y: number): void {
    this.advance(t);
    this.targetX = x;
    this.targetY = y;
  }

  /** Simulates up to `t` (ms). A stale clock is caught up by at most 1 s. */
  advance(t: number): void {
    const elapsed = t - this.tMs;
    if (!(elapsed > 0)) return;
    this.tMs = t;
    let remaining = Math.min(elapsed, BALL_MAX_CATCH_UP_MS) / 1000;
    while (remaining > 0) {
      const dt = Math.min(BALL_SUBSTEP, remaining);
      remaining -= dt;
      this.step(dt);
    }
  }

  /** Lets go at `t`: the impulse is the ball's velocity (unclamped). */
  release(t: number): ReleaseVelocity {
    this.advance(t);
    return this.velocity;
  }

  /** One semi-implicit Euler substep. */
  private step(dt: number): void {
    const omega = this.omega;
    let ax = omega * omega * (this.targetX - this.x) - 2 * omega * this.vx;
    let ay = omega * omega * (this.targetY - this.y) - 2 * omega * this.vy;
    const acceleration = speedOf(ax, ay);
    if (acceleration > this.aMax) {
      const scale = this.aMax / acceleration;
      ax *= scale;
      ay *= scale;
    }
    this.lastAcceleration = Math.min(acceleration, this.aMax);

    this.vx += ax * dt;
    this.vy += ay * dt;
    this.x += this.vx * dt;
    this.y += this.vy * dt;
    this.clampToBoard();
  }

  /**
   * While holding, the ball never leaves the board: the center is clamped and
   * the velocity component into the wall is dropped (no bounce).
   */
  private clampToBoard(): void {
    if (this.x < this.min) {
      this.x = this.min;
      if (this.vx < 0) this.vx = 0;
    } else if (this.x > this.max) {
      this.x = this.max;
      if (this.vx > 0) this.vx = 0;
    }
    if (this.y < this.min) {
      this.y = this.min;
      if (this.vy < 0) this.vy = 0;
    } else if (this.y > this.max) {
      this.y = this.max;
      if (this.vy > 0) this.vy = 0;
    }
  }
}

export interface BallDragOptions {
  /** Time constant τ in ms (default 40). */
  tauMs?: number;
  /** Acceleration cap in fields/s² (default 300, `Infinity` = uncapped). */
  aMax?: number;
  /** Wall limits of the ball center (default [0.5, 7.5], as in `src/fling.ts`). */
  min?: number;
  max?: number;
}

/**
 * Today's release model, merged out of the three copies of `sampleVelocity`
 * (`src/online/board.ts`, `src/main.ts`, `src/measure/main.ts`): a straight line
 * through the samples of the last 110 ms, but only when the newest sample is at
 * most 80 ms old (a resting pointer releases at 0). Unclamped on purpose.
 */
export function legacyVelocity(samples: readonly PointerSample[], now: number): ReleaseVelocity {
  const newest = samples.at(-1);
  if (!newest || now - newest.t > RELEASE_STALE_MS) return rest();
  const recent = samples.filter((sample) => now - sample.t <= 110);
  if (recent.length < 2) return rest();
  const first = recent[0];
  const last = recent[recent.length - 1];
  const dt = (last.t - first.t) / 1000;
  if (dt <= 0.008) return rest();
  const vx = (last.x - first.x) / dt;
  const vy = (last.y - first.y) / dt;
  return { vx, vy, speed: speedOf(vx, vy) };
}

/**
 * The `avg` release model: the average velocity of the movement.
 *
 * `samples[0]` is the grab point (pointerdown). The average starts at the first
 * sample at least `AVG_START_DISTANCE` away from it — so a pause before the
 * swipe is not counted — but at most `AVG_WINDOW_MS` before the newest sample,
 * and ends at the newest sample. As with `legacy`, a pointer that has rested for
 * more than `RELEASE_STALE_MS` before `now` releases at 0. Unclamped.
 */
export function averageVelocity(samples: readonly PointerSample[], now: number): ReleaseVelocity {
  const grab = samples[0];
  const newest = samples.at(-1);
  if (!grab || !newest || now - newest.t > RELEASE_STALE_MS) return rest();
  let start = samples.findIndex(
    (sample) => speedOf(sample.x - grab.x, sample.y - grab.y) >= AVG_START_DISTANCE,
  );
  if (start < 0) return rest();
  while (start < samples.length - 1 && newest.t - samples[start].t > AVG_WINDOW_MS) start += 1;
  const first = samples[start];
  const dt = (newest.t - first.t) / 1000;
  if (dt <= 0.008) return rest();
  const vx = (newest.x - first.x) / dt;
  const vy = (newest.y - first.y) / dt;
  return { vx, vy, speed: speedOf(vx, vy) };
}

/**
 * One gesture, model-agnostically. A page creates a model on pointerdown and
 * feeds it the pointer positions; the model says where the held piece is drawn
 * and which impulse a release at a given time yields.
 */
export interface ReleaseModel {
  readonly kind: ThrowModel;
  /**
   * Pointer down at `t`: the piece sits at `ball`, the cursor is at `cursor`.
   * The difference is the grab offset — the piece never jumps to the cursor.
   */
  grab(t: number, ball: Point, cursor: Point): void;
  /** The cursor is at `cursor` at time `t` (board fields). */
  pull(t: number, cursor: Point): void;
  /** Advance the simulation to `t` without new pointer input (still cursor). */
  advance(t: number): void;
  /** Where to draw the held piece. */
  readonly position: Point;
  /**
   * Where the rubber band pulls the piece — the cursor minus the grab offset.
   * Without a band (`legacy`, `avg`) this is the piece position (there is no band).
   */
  readonly bandTarget: Point;
  /** Length of the band in fields (`0` without a band). */
  bandLength(): number;
  /** Band force relative to aMax, ≥ 1 = capped (`0` without a band); for checks, not drawing. */
  tension(): number;
  /** Velocity at the last advanced time, unclamped. */
  readonly velocity: ReleaseVelocity;
  /** Release at `t`; the velocity is unclamped, the caller caps it. */
  release(t: number): ReleaseVelocity;
}

export interface ReleaseModelOptions extends BallDragOptions {
  /**
   * How many pointer samples the `legacy` model keeps. The game keeps 12 (as
   * before), the measure page keeps all of them (as before).
   */
  maxSamples?: number;
}

/** Rubber band: the piece lags behind the cursor and carries the impulse. */
class BallModel implements ReleaseModel {
  readonly kind = 'ball' as const;
  private readonly ball: BallDrag;
  /** Cursor minus piece at pointerdown, so grabbing never jumps. */
  private offsetX = 0;
  private offsetY = 0;

  constructor(options: ReleaseModelOptions) {
    this.ball = new BallDrag(options);
  }

  grab(t: number, ball: Point, cursor: Point): void {
    this.offsetX = cursor.x - ball.x;
    this.offsetY = cursor.y - ball.y;
    this.ball.grab(t, ball.x, ball.y);
  }

  pull(t: number, cursor: Point): void {
    this.ball.pull(t, cursor.x - this.offsetX, cursor.y - this.offsetY);
  }

  advance(t: number): void {
    this.ball.advance(t);
  }

  get position(): Point {
    return this.ball.position;
  }

  get bandTarget(): Point {
    return { x: this.ball.targetX, y: this.ball.targetY };
  }

  bandLength(): number {
    return this.ball.bandLength();
  }

  tension(): number {
    return this.ball.tension();
  }

  get velocity(): ReleaseVelocity {
    return this.ball.velocity;
  }

  release(t: number): ReleaseVelocity {
    return this.ball.release(t);
  }

  /** The simulation itself (tests, debugging). */
  get drag(): BallDrag {
    return this.ball;
  }
}

/**
 * The models that only look at the cursor samples (`legacy`, `avg`); the piece
 * stays put while held.
 */
class PointerModel implements ReleaseModel {
  private readonly samples: PointerSample[] = [];
  private readonly held: Point = { x: 0, y: 0 };
  private readonly maxSamples: number;
  private readonly estimate: (samples: readonly PointerSample[], now: number) => ReleaseVelocity;
  private now = 0;

  constructor(
    readonly kind: 'legacy' | 'avg',
    options: ReleaseModelOptions,
  ) {
    // `avg` needs the grab point and the whole movement, `maxSamples` only
    // applies to `legacy` (whose 110 ms window fits in the game's 12 samples)
    this.maxSamples = kind === 'legacy' ? (options.maxSamples ?? Infinity) : Infinity;
    this.estimate = kind === 'legacy' ? legacyVelocity : averageVelocity;
  }

  grab(t: number, ball: Point, cursor: Point): void {
    this.held.x = ball.x;
    this.held.y = ball.y;
    this.samples.length = 0;
    this.samples.push({ t, x: cursor.x, y: cursor.y });
    this.now = t;
  }

  pull(t: number, cursor: Point): void {
    this.now = t;
    this.samples.push({ t, x: cursor.x, y: cursor.y });
    while (this.samples.length > this.maxSamples) this.samples.shift();
  }

  advance(t: number): void {
    this.now = t;
  }

  get position(): Point {
    return { x: this.held.x, y: this.held.y };
  }

  get bandTarget(): Point {
    return { x: this.held.x, y: this.held.y };
  }

  /** Only the ball draws a band. */
  bandLength(): number {
    return 0;
  }

  /** Only the ball draws a band. */
  tension(): number {
    return 0;
  }

  get velocity(): ReleaseVelocity {
    return this.estimate(this.samples, this.now);
  }

  release(t: number): ReleaseVelocity {
    this.now = t;
    return this.estimate(this.samples, this.now);
  }
}

/** Builds the model a page asked for (`config.model`, measure-page switch). */
export function createReleaseModel(
  kind: ThrowModel,
  options: ReleaseModelOptions = {},
): ReleaseModel {
  return kind === 'ball' ? new BallModel(options) : new PointerModel(kind, options);
}

/**
 * Replays a recorded gesture through the ball model — the same code the page
 * runs, so offline numbers match what the page would have shown.
 *
 * `samples` are the pointer positions in order (first one = pointerdown),
 * `grabAt` is where the piece sat (the center of its start square), and `upT`
 * is the release timestamp. Old records without samples yield 0.
 */
export function replayBall(
  samples: readonly PointerSample[],
  grabAt: Point,
  upT: number,
  options: BallDragOptions = {},
): ReleaseVelocity {
  const first = samples[0];
  if (!first) return rest();
  const model = new BallModel(options);
  model.grab(first.t, grabAt, { x: first.x, y: first.y });
  for (let index = 1; index < samples.length; index++) {
    model.pull(samples[index].t, { x: samples[index].x, y: samples[index].y });
  }
  return model.release(upT);
}
