/**
 * Replay of recorded throws (measure page) — the pure part, without DOM.
 *
 * Only the input of a throw is needed: the pointer samples with their
 * timestamps (board units), the start square and the target. Every release
 * model (`src/ball.ts`) is a pure function of those samples and the flight
 * (`src/fling.ts`) runs with a fixed timestep, so a replay with any model gives
 * the same result every time — the same idea as `npm run measure:eval`.
 */

import {
  BALL_DEFAULT_A_MAX,
  BALL_DEFAULT_TAU_MS,
  averageVelocity,
  gestureLimitFor,
  legacyVelocity,
  releaseDeadlineFor,
  replayBall,
  type ThrowModel,
} from '../ball';
import { fileOf, rankOf, type Color } from '../chess/engine';
import {
  Flight,
  FLING_MAX_SPEED,
  FLING_MIN_KICK,
  SIMULATION_FRAME,
  centerOf,
  clampImpulse,
  speedOf,
  type FlightOutcome,
} from '../fling';

export interface ReplaySample {
  /** `event.timeStamp` in ms. */
  t: number;
  /** Board units, 0..8. */
  x: number;
  y: number;
  /** 1 = a dispatched pointermove (what the game sees); absent = coalesced extra. */
  f?: 1;
}

/** One stored throw, as far as the replay needs it (see `ThrowRecord` in main.ts). */
export interface ReplayThrow {
  id?: string;
  task?: string;
  from: number;
  target?: number | null;
  intent?: string;
  samples?: ReplaySample[];
  down?: ReplaySample;
  up?: ReplaySample;
  boardScale?: number;
  squarePx?: number;
  physics?: { wallBounce?: number; maxSpeed?: number; model?: ThrowModel; tau?: number; aMax?: number };
  protocol?: string;
  section?: string;
}

export interface ReplayFile {
  name?: string;
  created?: string;
  throws?: ReplayThrow[];
}

/** Online release limits of the game (src/online/main.ts), before `gestureLimitFor`. */
export const ONLINE_MAX_GESTURE = 0.5;
export const ONLINE_DEADLINE_MS = 250;
/** Friction of the online page and the measure page. */
export const REPLAY_FRICTION = 0.1;

export interface ReplayOptions {
  model: ThrowModel;
  /** Release where the online page would (swipe limit / deadline). */
  online: boolean;
  /** `recorded` = cap and wall bounce the throw was recorded with; `game` = cap 16, no bounce. */
  physics: 'recorded' | 'game';
  tauMs?: number;
  aMax?: number;
}

/** A replayed throw: where it was let go, how fast, and the whole flight. */
export interface ReplayResult {
  /** Time of the release (ms, same clock as the samples). */
  releaseT: number;
  /** Cursor position at the release (board units). */
  releaseX: number;
  releaseY: number;
  /** Impulse after the cap, fields per second. */
  vx: number;
  vy: number;
  speed: number;
  /** Below `FLING_MIN_KICK`: in the game this is no throw, the piece stays. */
  weak: boolean;
  /** Flight positions, one per `SIMULATION_FRAME` (empty when weak). */
  path: { x: number; y: number }[];
  /** Where the piece came to rest. */
  restX: number;
  restY: number;
  outcome: FlightOutcome | null;
  /** The piece ended on the target square. */
  hit: boolean;
  /** Signed reach error along the target direction in fields (+ = too far), null without a target. */
  along: number | null;
}

/**
 * The samples the game sees: the down point plus one per dispatched
 * pointermove (no coalesced extras). Old files without the `f` mark: all.
 */
export function gameSamples(record: ReplayThrow): ReplaySample[] {
  const samples = record.samples ?? [];
  if (!samples.some((sample) => sample.f === 1)) return samples;
  return samples.filter((sample, index) => index === 0 || sample.f === 1);
}

function velocityOf(
  model: ThrowModel,
  samples: readonly ReplaySample[],
  now: number,
  record: ReplayThrow,
  options: ReplayOptions,
): { vx: number; vy: number } {
  if (model === 'legacy') return legacyVelocity(samples, now);
  if (model === 'avg') return averageVelocity(samples, now);
  return replayBall(samples, centerOf(record.from), now, {
    tauMs: options.tauMs ?? BALL_DEFAULT_TAU_MS,
    aMax: options.aMax ?? BALL_DEFAULT_A_MAX,
  });
}

/**
 * When and where the throw is let go: at pointerup, or — with `online` — where
 * the online page would cut the gesture off (swipe path or deadline, both
 * raised for the ball by `gestureLimitFor` / `releaseDeadlineFor`).
 */
function releaseOf(
  record: ReplayThrow,
  options: ReplayOptions,
): { seen: ReplaySample[]; t: number } | null {
  const samples = gameSamples(record);
  const down = record.down ?? samples[0];
  const up = record.up;
  if (!down || !up || samples.length === 0) return null;
  if (!options.online) return { seen: samples.filter((sample) => sample.t <= up.t), t: up.t };
  const limit = gestureLimitFor(ONLINE_MAX_GESTURE, options.model);
  const deadlineMs = releaseDeadlineFor(ONLINE_DEADLINE_MS, options.model);
  const deadline = deadlineMs > 0 ? down.t + deadlineMs : Infinity;
  const seen: ReplaySample[] = [samples[0]];
  let path = 0;
  for (let index = 1; index < samples.length; index++) {
    const sample = samples[index];
    if (sample.t > deadline) return { seen, t: deadline };
    const previous = seen[seen.length - 1];
    path += Math.hypot(sample.x - previous.x, sample.y - previous.y);
    seen.push(sample);
    if (path >= limit) return { seen, t: sample.t };
  }
  return { seen, t: Math.min(up.t, deadline) };
}

/** Replays one throw with a model; null when the record has no usable gesture. */
export function replayThrow(record: ReplayThrow, options: ReplayOptions): ReplayResult | null {
  const release = releaseOf(record, options);
  if (!release) return null;
  const raw = velocityOf(options.model, release.seen, release.t, record, options);
  const cap = options.physics === 'game' ? FLING_MAX_SPEED : (record.physics?.maxSpeed ?? FLING_MAX_SPEED);
  const bounce = options.physics === 'game' ? 0 : (record.physics?.wallBounce ?? 0);
  const { vx, vy } = clampImpulse(raw.vx, raw.vy, cap);
  const speed = speedOf(vx, vy);
  const last = release.seen[release.seen.length - 1];
  const start = centerOf(record.from);
  const base = {
    releaseT: release.t,
    releaseX: last.x,
    releaseY: last.y,
    vx,
    vy,
    speed,
  };
  if (speed < FLING_MIN_KICK) {
    return {
      ...base,
      weak: true,
      path: [],
      restX: start.x,
      restY: start.y,
      outcome: null,
      hit: false,
      along: null,
    };
  }
  const flight = new Flight({
    from: record.from,
    vx,
    vy,
    friction: REPLAY_FRICTION,
    targets: Array.from({ length: 64 }, (_, square) => square).filter((square) => square !== record.from),
    occupants: new Array<Color | null>(64).fill(null),
    moverColor: 'w',
    wallBounce: bounce,
  });
  const path: { x: number; y: number }[] = [{ x: flight.x, y: flight.y }];
  let outcome: FlightOutcome | null = null;
  for (let frame = 0; frame < 1000 && !outcome; frame++) {
    outcome = flight.step(SIMULATION_FRAME);
    path.push({ x: flight.x, y: flight.y });
  }
  const target = typeof record.target === 'number' ? record.target : null;
  let along: number | null = null;
  if (target !== null) {
    const ux = fileOf(target) - fileOf(record.from);
    const uy = rankOf(target) - rankOf(record.from);
    const length = Math.hypot(ux, uy) || 1;
    const goal = centerOf(target);
    along = ((flight.x - goal.x) * ux + (flight.y - goal.y) * uy) / length;
  }
  return {
    ...base,
    weak: false,
    path,
    restX: flight.x,
    restY: flight.y,
    outcome,
    hit: target !== null && outcome?.kind === 'move' && outcome.to === target,
    along,
  };
}

/** Flight duration of a result in ms (0 for a weak release). */
export function flightMs(result: ReplayResult): number {
  return Math.max(0, result.path.length - 1) * SIMULATION_FRAME * 1000;
}
