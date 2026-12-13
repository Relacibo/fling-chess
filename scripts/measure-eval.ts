/**
 * Offline evaluation of the throws recorded in the measurement sandbox
 * (`/measure/`): the same gestures are replayed through several release models,
 * each throw is run with the real physics from `src/fling.ts`, and the landing
 * points are compared with the target.
 *
 *   npm run measure:eval -- measure-name-2026-01-01.json [more.json ...]
 *
 * Models:
 *   heute       the legacy model: straight line through the last 110 ms before
 *               the release (`legacyVelocity` from src/ball.ts, the same code
 *               the page and the game run; only the samples the game sees,
 *               released at pointerup)
 *   online      like heute, but released where the online page would with the
 *               legacy model: after a 0.5-field swipe or 250 ms after pointerdown
 *   schnitt     the avg model (the game default): average speed of the swipe
 *               from the first movement on (`averageVelocity` from
 *               src/ball.ts), released at pointerup
 *   schnitt-on  like schnitt, but released where the online page would (same
 *               limits as `online`)
 *   regression  least squares of x and y over the last 60 ms before the release
 *   peak        highest smoothed speed over any 30 ms window of the swipe,
 *               direction from the down point to the up point
 *   ball τ×aMax the ball on the rubber band (`replayBall` from src/ball.ts) over
 *               a small grid of time constants and acceleration caps
 *
 * Every model returns the impulse unclamped; the cap the throw was recorded
 * with (`physics.maxSpeed`, 16 for old files) is applied afterwards.
 */

import { readFileSync } from 'node:fs';
import {
  BALL_DEFAULT_A_MAX,
  BALL_DEFAULT_TAU_MS,
  averageVelocity,
  legacyVelocity,
  replayBall,
  type ThrowModel,
} from '../src/ball';
import { fileOf, rankOf, type Color } from '../src/chess/engine';
import {
  Flight,
  FLING_MAX_SPEED,
  FLING_MIN_KICK,
  SIMULATION_FRAME,
  clampImpulse,
  speedOf,
} from '../src/fling';

/* ------------------------------------------------------------------ *
 * the recorded data (see src/measure/main.ts)
 * ------------------------------------------------------------------ */

interface Sample {
  t: number;
  x: number;
  y: number;
  /** 1 = dispatched pointermove (what the game sees); absent = coalesced extra. */
  f?: 1;
}

interface StoredThrow {
  id?: string;
  task?: string;
  from: number;
  target?: number | null;
  intent?: string;
  samples?: Sample[];
  down?: Sample;
  up?: Sample;
  /** Board width and one field in CSS pixels (squarePx is newer). */
  boardPx?: number;
  squarePx?: number;
  /** Physics of the live throw; absent = no wall bounce, cap 16, legacy. */
  physics?: { wallBounce?: number; maxSpeed?: number; model?: ThrowModel; tau?: number; aMax?: number };
}

interface StoredFile {
  version?: number;
  name?: string;
  created?: string;
  throws?: StoredThrow[];
}

/** Friction and options of the measurement sandbox (and the online page). */
const FRICTION = 0.1;
const ALL_TARGETS: readonly number[] = Array.from({ length: 64 }, (_, square) => square);

/* ------------------------------------------------------------------ *
 * formatting
 * ------------------------------------------------------------------ */

const fmt = (value: number, digits = 2): string => (Object.is(value, -0) ? 0 : value).toFixed(digits).replace('.', ',');
const signed = (value: number, digits = 2): string => `${value >= 0 ? '+' : ''}${fmt(value, digits)}`;
const pct = (rate: number): string => `${Math.round(rate * 100)} %`;
const pad = (text: string, width: number): string => text.padEnd(width);
const right = (text: string, width: number): string => text.padStart(width);

/* ------------------------------------------------------------------ *
 * release models: gesture -> impulse in fields per second
 * ------------------------------------------------------------------ */

type Model = (record: StoredThrow) => { vx: number; vy: number };

const ZERO = { vx: 0, vy: 0 };

/**
 * The samples the game sees: the down point plus one per dispatched
 * pointermove (no coalesced extras). Old files without the `f` mark: all.
 */
function gameSamples(record: StoredThrow): Sample[] {
  const samples = record.samples ?? [];
  if (!samples.some((sample) => sample.f === 1)) return samples;
  return samples.filter((sample, index) => index === 0 || sample.f === 1);
}

/** `legacyVelocity` (src/ball.ts), released at time `now`. */
function sampleVelocity(samples: readonly Sample[], now: number): { vx: number; vy: number } {
  const { vx, vy } = legacyVelocity(samples, now);
  return { vx, vy };
}

/** Today's model without the online limits: release at pointerup. */
function todayModel(record: StoredThrow): { vx: number; vy: number } {
  if (!record.up) return ZERO;
  return sampleVelocity(gameSamples(record), record.up.t);
}

/**
 * Online limits of the **legacy** model: 0.5 fields of swipe or 250 ms
 * (src/online/main.ts). The ball model asks for at least 2 fields / 400 ms —
 * see `BALL_MIN_GESTURE` / `BALL_MIN_DEADLINE_MS` in `src/ball.ts`; with less
 * run-up its capped force reaches no throw at all.
 */
const ONLINE_MAX_GESTURE = 0.5;
const ONLINE_DEADLINE_MS = 250;

type Estimate = (samples: readonly Sample[], now: number) => { vx: number; vy: number };

/**
 * Releases like the online page: as soon as the swipe path reaches 0.5 fields
 * or 250 ms after pointerdown, whatever comes first; `estimate` turns the
 * samples seen until then into the impulse.
 */
function releasedOnline(record: StoredThrow, estimate: Estimate): { vx: number; vy: number } {
  const samples = gameSamples(record);
  const down = record.down;
  const up = record.up;
  if (!down || !up || samples.length === 0) return ZERO;
  const deadline = down.t + ONLINE_DEADLINE_MS;
  const seen: Sample[] = [samples[0]];
  let path = 0;
  for (let i = 1; i < samples.length; i++) {
    const sample = samples[i];
    if (sample.t > deadline) return estimate(seen, deadline);
    const previous = seen[seen.length - 1];
    path += Math.hypot(sample.x - previous.x, sample.y - previous.y);
    seen.push(sample);
    if (path >= ONLINE_MAX_GESTURE) return estimate(seen, sample.t);
  }
  return estimate(seen, Math.min(up.t, deadline));
}

/** Legacy with the online limits. */
function onlineModel(record: StoredThrow): { vx: number; vy: number } {
  return releasedOnline(record, sampleVelocity);
}

/** `averageVelocity` (src/ball.ts) without the vector's `speed`. */
function averageOf(samples: readonly Sample[], now: number): { vx: number; vy: number } {
  const { vx, vy } = averageVelocity(samples, now);
  return { vx, vy };
}

/** The avg model (game default) without the online limits: release at pointerup. */
function averageModel(record: StoredThrow): { vx: number; vy: number } {
  if (!record.up) return ZERO;
  return averageOf(gameSamples(record), record.up.t);
}

/** The avg model with the online limits. */
function averageOnlineModel(record: StoredThrow): { vx: number; vy: number } {
  return releasedOnline(record, averageOf);
}

/** Least squares fit of x(t) and y(t) over the last 60 ms before the release. */
function regressionModel(record: StoredThrow): { vx: number; vy: number } {
  const up = record.up;
  if (!up) return ZERO;
  const points = (record.samples ?? []).filter(
    (sample) => sample.t >= up.t - 60 && sample.t <= up.t,
  );
  if (points.length < 2) return ZERO;

  let meanT = 0;
  let meanX = 0;
  let meanY = 0;
  for (const point of points) {
    meanT += point.t;
    meanX += point.x;
    meanY += point.y;
  }
  meanT /= points.length;
  meanX /= points.length;
  meanY /= points.length;

  let stt = 0;
  let stx = 0;
  let sty = 0;
  for (const point of points) {
    const dt = point.t - meanT;
    stt += dt * dt;
    stx += dt * (point.x - meanX);
    sty += dt * (point.y - meanY);
  }
  if (stt <= 0) return ZERO;
  // per millisecond -> per second
  return { vx: (stx / stt) * 1000, vy: (sty / stt) * 1000 };
}

/** Highest speed over any 30 ms window of the whole swipe. */
function peakModel(record: StoredThrow): { vx: number; vy: number } {
  const samples = record.samples ?? [];
  const down = record.down;
  const up = record.up;
  if (!down || !up || samples.length < 2) return ZERO;

  let peak = 0;
  let windowStart = 0;
  for (let i = 1; i < samples.length; i++) {
    while (windowStart < i && samples[i].t - samples[windowStart].t > 30) windowStart += 1;
    for (let k = windowStart; k < i; k++) {
      const dt = (samples[i].t - samples[k].t) / 1000;
      if (dt <= 0) continue;
      const distance = Math.hypot(samples[i].x - samples[k].x, samples[i].y - samples[k].y);
      peak = Math.max(peak, distance / dt);
    }
  }
  if (peak <= 0) return ZERO;

  const dx = up.x - down.x;
  const dy = up.y - down.y;
  const length = Math.hypot(dx, dy);
  if (length <= 0) return ZERO;
  return { vx: (dx / length) * peak, vy: (dy / length) * peak };
}

/**
 * The ball on the rubber band with the given settings, replayed from the same
 * samples the game would have seen (`replayBall` from src/ball.ts).
 */
function ballModel(tauMs: number, aMax: number): Model {
  return (record) => {
    const up = record.up;
    if (!up) return ZERO;
    const { vx, vy } = replayBall(
      gameSamples(record),
      { x: fileOf(record.from) + 0.5, y: rankOf(record.from) + 0.5 },
      up.t,
      { tauMs, aMax },
    );
    return { vx, vy };
  };
}

const MODELS: readonly { name: string; run: Model }[] = [
  { name: 'heute', run: todayModel },
  { name: 'online', run: onlineModel },
  { name: 'schnitt', run: averageModel },
  { name: 'schnitt-on', run: averageOnlineModel },
  { name: 'regression', run: regressionModel },
  { name: 'peak', run: peakModel },
];

/* ------------------------------------------------------------------ *
 * physics
 * ------------------------------------------------------------------ */

interface Landing {
  vx: number;
  vy: number;
  speed: number;
  x: number;
  y: number;
  to: number | null;
  /** Bounces off the board edge (only when the throw was recorded with bounce). */
  wallHits: number;
}

/** Runs a throw with the same options as the measurement page until the end. */
function land(record: StoredThrow, model: Model): Landing {
  const { vx: rawX, vy: rawY } = model(record);
  // the models are unclamped; cap with the limit the throw was recorded with
  const { vx, vy } = clampImpulse(
    rawX,
    rawY,
    record.physics?.maxSpeed ?? FLING_MAX_SPEED,
  );
  const flight = new Flight({
    from: record.from,
    vx,
    vy,
    friction: FRICTION,
    targets: ALL_TARGETS.filter((square) => square !== record.from),
    occupants: new Array<Color | null>(64).fill(null),
    moverColor: 'w',
    // replay with the physics the throw was recorded with
    wallBounce: record.physics?.wallBounce ?? 0,
  });
  for (let frame = 0; frame < 1000; frame++) {
    if (flight.step(SIMULATION_FRAME)) break;
  }
  const outcome = flight.outcome;
  return {
    vx,
    vy,
    speed: speedOf(vx, vy),
    x: flight.x,
    y: flight.y,
    to: outcome && outcome.kind === 'move' ? outcome.to : null,
    wallHits: flight.wallHits.length,
  };
}

/** Distance in fields, `'knight'` for a knight jump. */
function categoryOf(from: number, to: number): string {
  const df = Math.abs(fileOf(to) - fileOf(from));
  const dr = Math.abs(rankOf(to) - rankOf(from));
  if ((df === 1 && dr === 2) || (df === 2 && dr === 1)) return 'knight';
  return String(Math.max(df, dr));
}

const CATEGORIES = ['1', '2', '3', '4', '5', '6', '7', 'knight'] as const;
const categoryLabel = (key: string): string => (key === 'knight' ? 'Sprung' : key);

/* ------------------------------------------------------------------ *
 * main
 * ------------------------------------------------------------------ */

const args = process.argv.slice(2).filter((arg) => !arg.startsWith('-'));
if (args.length === 0) {
  console.error('Aufruf: npm run measure:eval -- datei1.json [datei2.json ...]');
  process.exit(1);
}

const throws: StoredThrow[] = [];
const lines: string[] = [];
for (const path of args) {
  let file: StoredFile;
  try {
    file = JSON.parse(readFileSync(path, 'utf8')) as StoredFile;
  } catch (error) {
    console.error(`✗ ${path}: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(1);
  }
  if (!file || !Array.isArray(file.throws)) {
    console.error(`✗ ${path}: keine "throws"-Liste – ist das ein Export der Mess-Sandbox?`);
    process.exit(1);
  }
  throws.push(...file.throws);
  const counts = { target: 0, intent: 0, repeat: 0 };
  for (const record of file.throws) {
    if (record.task === 'intent') counts.intent += 1;
    else if (record.task === 'repeat') counts.repeat += 1;
    else counts.target += 1;
  }
  const name = file.name ? ` (${file.name})` : '';
  lines.push(
    `${path}${name}: ${file.throws.length} Würfe – ` +
      `${counts.target} Ziel, ${counts.intent} Absicht, ${counts.repeat} Wiederholung`,
  );
}

const usable = throws.filter(
  (record) =>
    Number.isInteger(record.from) &&
    record.from >= 0 &&
    record.from < 64 &&
    Array.isArray(record.samples) &&
    record.down !== undefined &&
    record.up !== undefined,
);
const skipped = throws.length - usable.length;

console.log('=== Wurf-Auswertung (Mess-Sandbox /measure/) ===');
for (const line of lines) console.log(line);
console.log(`${throws.length} Würfe gesamt, ${usable.length} auswertbar, ${skipped} unvollständig`);
if (skipped > 0) console.log('  (unvollständig = ohne Proben, Start oder Endpunkt)');

const targetThrows = usable.filter(
  (record) => record.task !== 'intent' && typeof record.target === 'number',
);
const intentThrows = usable.filter((record) => record.task === 'intent');

interface Bucket {
  n: number;
  hits: number;
  reach: number;
  lateral: number;
  weak: number;
  /** Throws that touched the board edge, and hits among them. */
  wall: number;
  wallHitsOnTarget: number;
}

const emptyBucket = (): Bucket => ({
  n: 0,
  hits: 0,
  reach: 0,
  lateral: 0,
  weak: 0,
  wall: 0,
  wallHitsOnTarget: 0,
});

const LABEL_WIDTH = 7;
const N_WIDTH = 4;
const HIT_WIDTH = 9;
const REACH_WIDTH = 10;
const LATERAL_WIDTH = 8;
const WEAK_WIDTH = 10;
const WALL_WIDTH = 6;
const WALL_HIT_WIDTH = 15;

function tableRow(label: string, bucket: Bucket | null): string {
  if (!bucket || bucket.n === 0) {
    return [
      pad(label, LABEL_WIDTH),
      right('–', N_WIDTH),
      right('–', HIT_WIDTH),
      right('–', REACH_WIDTH),
      right('–', LATERAL_WIDTH),
      right('–', WEAK_WIDTH),
      right('–', WALL_WIDTH),
      right('–', WALL_HIT_WIDTH),
    ].join(' ');
  }
  return [
    pad(label, LABEL_WIDTH),
    right(String(bucket.n), N_WIDTH),
    right(pct(bucket.hits / bucket.n), HIT_WIDTH),
    right(signed(bucket.reach / bucket.n), REACH_WIDTH),
    right(fmt(bucket.lateral / bucket.n), LATERAL_WIDTH),
    right(pct(bucket.weak / bucket.n), WEAK_WIDTH),
    right(pct(bucket.wall / bucket.n), WALL_WIDTH),
    right(`${bucket.wallHitsOnTarget}/${bucket.hits}`, WALL_HIT_WIDTH),
  ].join(' ');
}

console.log('');
console.log(`Ziel-Würfe: ${targetThrows.length} (inklusive Wiederholung)`);

for (const model of MODELS) {
  const buckets = new Map<string, Bucket>();
  for (const key of CATEGORIES) buckets.set(key, emptyBucket());

  for (const record of targetThrows) {
    const target = record.target as number;
    if (target < 0 || target > 63) continue;
    const key = categoryOf(record.from, target);
    const bucket = buckets.get(key);
    if (!bucket) continue;
    const landing = land(record, model.run);
    bucket.n += 1;
    if (landing.to === target) bucket.hits += 1;
    if (landing.speed < FLING_MIN_KICK) bucket.weak += 1;
    if (landing.wallHits > 0) {
      bucket.wall += 1;
      if (landing.to === target) bucket.wallHitsOnTarget += 1;
    }

    // signed error along the target direction, and the sideways offset
    const ux = fileOf(target) - fileOf(record.from);
    const uy = rankOf(target) - rankOf(record.from);
    const length = Math.hypot(ux, uy) || 1;
    const ex = landing.x - (fileOf(target) + 0.5);
    const ey = landing.y - (rankOf(target) + 0.5);
    bucket.reach += (ex * ux + ey * uy) / length;
    bucket.lateral += Math.abs(ex * uy - ey * ux) / length;
  }

  const total = emptyBucket();
  for (const key of CATEGORIES) {
    const bucket = buckets.get(key)!;
    total.n += bucket.n;
    total.hits += bucket.hits;
    total.reach += bucket.reach;
    total.lateral += bucket.lateral;
    total.weak += bucket.weak;
    total.wall += bucket.wall;
    total.wallHitsOnTarget += bucket.wallHitsOnTarget;
  }

  console.log('');
  console.log(`Modell ${model.name} – ${total.n} Ziel-Würfe`);
  console.log(
    [
      pad('', LABEL_WIDTH),
      right('n', N_WIDTH),
      right('Treffer', HIT_WIDTH),
      right('Weite', REACH_WIDTH),
      right('Seite', LATERAL_WIDTH),
      right('zu schwach', WEAK_WIDTH),
      right('Rand', WALL_WIDTH),
      right('Treffer v. Rand', WALL_HIT_WIDTH),
    ].join(' '),
  );
  for (const key of CATEGORIES) console.log(tableRow(categoryLabel(key), buckets.get(key)!));
  console.log(tableRow('alle', total));
}

/* ------------------------------------------------------------------ *
 * ball model: the same gestures over a grid of τ and aMax
 * ------------------------------------------------------------------ */

/** τ in ms and aMax in fields/s²; `Infinity` = no acceleration cap. */
const TAU_GRID: readonly number[] = [20, 40, 60, 90];
const AMAX_GRID: readonly number[] = [150, 300, 600, Infinity];

function hitsFor(model: Model): string {
  let hits = 0;
  for (const record of targetThrows) {
    const target = record.target as number;
    if (target < 0 || target > 63) continue;
    if (land(record, model).to === target) hits += 1;
  }
  const total = targetThrows.filter(
    (record) => typeof record.target === 'number' && record.target >= 0 && record.target <= 63,
  ).length;
  return right(total === 0 ? '–' : pct(hits / total), 8);
}

console.log('');
console.log(
  `Ball-Modell aus denselben Gesten: Trefferquote (n = ${targetThrows.length} Ziel-Würfe)` +
    ' – Startwerte sind 40 ms / 300',
);
console.log(
  ['  ' + pad('τ \\ aMax', 10), ...AMAX_GRID.map((aMax) => right(Number.isFinite(aMax) ? String(aMax) : '∞', 8)), right('heute', 8)].join(
    ' ',
  ),
);
for (const tau of TAU_GRID) {
  const cells = AMAX_GRID.map((aMax) => hitsFor(ballModel(tau, aMax)));
  const marker = tau === BALL_DEFAULT_TAU_MS ? '*' : ' ';
  console.log([`${marker} ${pad(`${tau} ms`, 9)}`, ...cells, hitsFor(todayModel)].join(' '));
}
console.log(
  `  (heute = Legacy, Deckel wie aufgezeichnet; * = Standard-τ ${BALL_DEFAULT_TAU_MS} ms, ` +
    `Standard-aMax ${BALL_DEFAULT_A_MAX})`,
);

/* ------------------------------------------------------------------ *
 * field size: same gestures, grouped by how big one field was on screen
 * ------------------------------------------------------------------ */

/** Size buckets of one field in CSS pixels. */
const SIZE_STEP = 20;
const squarePxOf = (record: StoredThrow): number | null =>
  record.squarePx ?? (record.boardPx ? record.boardPx / 8 : null);

const sized = targetThrows.filter((record) => squarePxOf(record) !== null);
const sizeKeys = [...new Set(sized.map((record) => Math.floor(squarePxOf(record)! / SIZE_STEP)))].sort(
  (a, b) => a - b,
);

console.log('');
if (sizeKeys.length === 0) {
  console.log('Feldgröße: keine Angaben');
} else {
  console.log('Nach Feldgröße (CSS-px pro Feld): Trefferquote | mittlerer |Weitenfehler| in Feldern');
  const SIZE_COLUMN = 18;
  console.log(
    [pad('  Feld-px', 12), right('n', 4), ...MODELS.map((model) => right(model.name, SIZE_COLUMN))].join(' '),
  );
  for (const key of sizeKeys) {
    const records = sized.filter((record) => Math.floor(squarePxOf(record)! / SIZE_STEP) === key);
    const columns = MODELS.map((model) => {
      let hits = 0;
      let reach = 0;
      for (const record of records) {
        const target = record.target as number;
        const landing = land(record, model.run);
        if (landing.to === target) hits += 1;
        const ux = fileOf(target) - fileOf(record.from);
        const uy = rankOf(target) - rankOf(record.from);
        const length = Math.hypot(ux, uy) || 1;
        const ex = landing.x - (fileOf(target) + 0.5);
        const ey = landing.y - (rankOf(target) + 0.5);
        reach += Math.abs((ex * ux + ey * uy) / length);
      }
      return right(`${pct(hits / records.length)} | ${fmt(reach / records.length)}`, SIZE_COLUMN);
    });
    const label = `  ${key * SIZE_STEP}–${(key + 1) * SIZE_STEP}`;
    console.log([pad(label, 12), right(String(records.length), 4), ...columns].join(' '));
  }
}

/* ------------------------------------------------------------------ *
 * "Absicht" throws: speed per intent and model
 * ------------------------------------------------------------------ */

console.log('');
if (intentThrows.length === 0) {
  console.log('Absicht-Würfe: keine');
} else {
  console.log('Absicht-Würfe: Geschwindigkeit in Feldern/s (Mittelwert ± Standardabweichung)');
  const intents = ['weak', 'medium', 'strong'] as const;
  const intentName: Record<string, string> = { weak: 'schwach', medium: 'mittel', strong: 'stark' };
  const COLUMN = 20;
  console.log(
    [
      '  ' + pad('Absicht', 8),
      right('n', 4),
      ...MODELS.map((model) => right(model.name, COLUMN)),
    ].join(' '),
  );

  for (const intent of intents) {
    const records = intentThrows.filter((record) => record.intent === intent);
    if (records.length === 0) continue;
    const columns = MODELS.map((model) => {
      const speeds = records.map((record) => land(record, model.run).speed);
      const mean = speeds.reduce((sum, value) => sum + value, 0) / speeds.length;
      const variance =
        speeds.length < 2
          ? 0
          : speeds.reduce((sum, value) => sum + (value - mean) * (value - mean), 0) /
            (speeds.length - 1);
      const sd = Math.sqrt(variance);
      return right(`${fmt(mean)} ± ${fmt(sd)}`, COLUMN);
    });
    console.log(
      ['  ' + pad(intentName[intent], 8), right(String(records.length), 4), ...columns].join(' '),
    );
  }
}
console.log('');
