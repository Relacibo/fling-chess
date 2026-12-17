/**
 * Measurement sandbox (/measure/): records real throw gestures as raw pointer
 * data so different release models can be compared offline on exactly the same
 * gestures (`npm run measure:eval -- measure-*.json`).
 *
 * The page decides nothing: it stores every coalesced pointer sample (time in
 * ms, position in board fields) and only replays the throw with today's live
 * model from `src/fling.ts`. No gesture limit, no time limit — you throw the
 * way you would in the game, and the numbers get honest.
 */

import '../style.css';
import './measure.css';
import {
  BALL_A_MAX_MAX,
  BALL_A_MAX_MIN,
  BALL_A_MAX_STEPS,
  BALL_DEFAULT_A_MAX,
  BALL_DEFAULT_TAU_MS,
  BALL_TAU_MAX,
  BALL_TAU_MIN,
  ballAMaxFromSlider,
  ballAMaxToSlider,
  createReleaseModel,
  DEFAULT_THROW_MODEL,
  THROW_MODELS,
  type ReleaseModel,
  type ThrowModel,
} from '../ball';
import { fileOf, rankOf, type Color } from '../chess/engine';
import { Band } from '../band';
import { API_BASE } from '../online/api';
import {
  Flight,
  FLING_MIN_KICK,
  centerOf,
  clampImpulse,
  squareAtUnit,
  type FlightOutcome,
  type WallHit,
} from '../fling';

/**
 * Two modes: the guided test (default, for anybody with the link) and the free
 * mode with all switches (`?free=1`). They store separately.
 */
const GUIDED = !new URLSearchParams(window.location.search).has('free');
/**
 * The blind test (`?test=blind`, also with `&invite=`): a guided test in which
 * the queen never moves — no flight, no landing point, no hit or miss, no
 * speed. You throw at the target the way you think is right and get no feedback,
 * so the gestures are not adapted to any release model; every model can then be
 * replayed offline on the same, unbiased gestures.
 */
const BLIND = GUIDED && new URLSearchParams(window.location.search).get('test') === 'blind';
// The keys keep the old `arrowchess:` prefix on purpose — renaming them would
// throw away recorded measurements.
const STORE_KEY = BLIND
  ? 'arrowchess:measure:blind'
  : GUIDED
    ? 'arrowchess:measure:guided'
    : 'arrowchess:measure';

/** One part of the guided test. */
interface Section {
  key: string;
  task: Task;
  count: number;
  /** Board size for the whole part (1 = as on the online page). */
  scale: number;
  title: string;
  text: string;
}

/** The guided protocol, in this order. Changing it means a new `GUIDED_PROTOCOL`. */
// v3: speed cap MEASURE_MAX_SPEED instead of 16 (since v2); the board size is
// fixed per part again — the first target part at 100 %, the second at 70 %
// (v2 changed it with every throw, which was irritating). Physics: the guided
// test always throws with the *legacy* model — the free mode's model switch and
// sliders are off, so every participant measures the same model. The raw
// samples are stored, so the eval can still replay every other model (ball with
// any τ/aMax) from them.
const GUIDED_PROTOCOL = 'guided-v3';
const GUIDED_SECTIONS: readonly Section[] = [
  {
    key: 'ziel-gross',
    task: 'target',
    count: 30,
    scale: 1,
    title: 'Target',
    text: 'Throw the queen onto the square marked in blue: grab it, swipe towards the target, let go. Throw the way it feels natural – missing is perfectly fine.',
  },
  {
    key: 'wiederholung',
    task: 'repeat',
    count: 16,
    scale: 1,
    title: 'Repeat',
    text: 'Twice eight throws at the same target. Try to throw exactly the same way each time.',
  },
  {
    key: 'ziel-klein',
    task: 'target',
    count: 30,
    scale: 0.7,
    title: 'Target, smaller board',
    text: 'Once more like the first part, this time on a smaller board.',
  },
  {
    key: 'absicht',
    task: 'intent',
    count: 15,
    scale: 1,
    title: 'Intent',
    text: 'No target any more: throw weak, medium or strong, as it says. How far that is, is up to you.',
  },
];
/**
 * The blind test (see `BLIND`). Changing it means a new `BLIND_PROTOCOL`.
 * v1: 40 target throws (lines 1–7 and knight jumps) on the full board. The live
 * model is `avg`, but only to tell a throw from a still release — nothing of it
 * is shown.
 */
const BLIND_PROTOCOL = 'blind-v1';
const BLIND_SECTIONS: readonly Section[] = [
  {
    key: 'blind',
    task: 'target',
    count: 40,
    scale: 1,
    title: 'Blind',
    text: 'Throw the queen at the square marked in blue: grab it, swipe, let go – the way you think it would land there. The queen does not move and you do not see where it would land. Just throw by feel.',
  },
];
const SECTIONS: readonly Section[] = BLIND ? BLIND_SECTIONS : GUIDED_SECTIONS;
/** Protocol of the running test, stored with every throw. */
const PROTOCOL = BLIND ? BLIND_PROTOCOL : GUIDED_PROTOCOL;
const GUIDED_REPEAT = 8;
/** Throws per block in the status line. */
const BLOCK_SIZE = 30;
/** How often a "repeat" task repeats the same start/target pair. */
const REPEAT_COUNT = GUIDED ? GUIDED_REPEAT : 10;
/**
 * Speed cap of the measure page (squares per second). The game caps at
 * FLING_MAX_SPEED = 16, which with this friction reaches only ~5 squares — far
 * targets would be impossible and teach people to throw unnaturally. The raw
 * samples are stored, so any cap can be re-simulated later.
 */
const MEASURE_MAX_SPEED = 32;
/** Friction of the online page — the eval script uses the same value. */
const FRICTION = 0.1;
/** Share of "target" tasks that ask for a knight jump instead of a line. */
const KNIGHT_SHARE = 0.2;
/** Restitution at the board edge when "Abprallen am Rand" is on (0 = off). */
const WALL_BOUNCE = 0.6;
const BOUNCE_KEY = 'arrowchess:measure:bounce';
const SCALE_KEY = 'arrowchess:measure:scale';
/** Pause between the rest position and the next task, in ms. */
const NEXT_DELAY = 850;
/** Blind test: pause between a recorded throw and the next target, in ms. */
const BLIND_NEXT_DELAY = 450;

type Task = 'target' | 'intent' | 'repeat';
type Intent = 'weak' | 'medium' | 'strong';

interface Sample {
  /** `event.timeStamp` in ms. */
  t: number;
  /** Board fields, 0..8 (may leave the board while captured). */
  x: number;
  y: number;
  /** 1 = the dispatched event itself (what the game sees without coalescing). */
  f?: 1;
}

interface LiveModel {
  vx: number;
  vy: number;
  /** Where today's model let the piece come to rest. */
  restX: number;
  restY: number;
  hit: boolean;
  /** Bounces off the board edge during the live flight (empty without bounce). */
  wallHits?: WallHit[];
}

interface ThrowRecord {
  id: string;
  task: Task;
  from: number;
  target: number | null;
  intent?: Intent;
  /** Down point plus every coalesced pointermove sample. */
  samples: Sample[];
  down: Sample;
  up: Sample;
  /** Board width in CSS pixels when the gesture started. */
  boardPx: number;
  /** One field in CSS pixels (boardPx / 8). */
  squarePx: number;
  /** One field in device pixels (squarePx * dpr). */
  squareDevicePx: number;
  /** Board size slider, 1 = as big as on the online page. */
  boardScale: number;
  pointerType: string;
  dpr: number;
  userAgent: string;
  liveModel: LiveModel;
  /** Physics the live throw used; absent in old records = no wall bounce. */
  physics?: {
    wallBounce: number;
    maxSpeed?: number;
    /** Release model of the live throw; absent in old records = legacy. */
    model?: ThrowModel;
    /** Ball model only: time constant τ in ms, acceleration cap in fields/s². */
    tau?: number;
    aMax?: number;
  };
  /** Guided test only: protocol version and part. */
  protocol?: string;
  section?: string;
}

interface Store {
  version: 1;
  name: string;
  /** ISO timestamp of the first save of this collection. */
  created: string;
  throws: ThrowRecord[];
  /** Guided test: index of the current part, and whether it was started. */
  guide?: { section: number; started: boolean };
  /** Invite token from `?invite=` (never part of the export). */
  invite?: string;
  /** Server file name of a successful upload (shown instead of the button). */
  uploaded?: string;
}

interface Job {
  task: Task;
  from: number;
  target: number | null;
  intent: Intent | null;
}

interface Gesture {
  pointerId: number;
  job: Job;
  down: Sample;
  samples: Sample[];
  boardPx: number;
  pointerType: string;
  /** Release model of this gesture, built on pointerdown. */
  model: ReleaseModel;
  /** Ball settings the model was built with (stored with the throw). */
  tau: number;
  aMax: number;
  /**
   * `performance.now() − event.timeStamp` of this gesture: the model advances on
   * the pointer clock, the animation frames use `performance.now()`.
   */
  skew: number;
}

const INTENT_NAME: Record<Intent, string> = { weak: 'weak', medium: 'medium', strong: 'strong' };
/**
 * The model the live throw uses right now (`legacy` in the guided test, the
 * free mode's switch otherwise).
 */
let throwModel: ThrowModel = DEFAULT_THROW_MODEL;
let ballTau = BALL_DEFAULT_TAU_MS;
let ballAMax = BALL_DEFAULT_A_MAX;

const TASK_HINT: Record<Task, () => string> = {
  target: () =>
    `Random start square, the target 1–7 squares away (straight or diagonal) or a knight jump. A hit means the centre of the piece ends up on the target square. The throw uses ${modelName()}; how long you hold does not matter. In the game the reach is at most 5.25 squares — here the cap is higher (32 squares/s), so 6 and 7 can be reached.`,
  intent: () =>
    'No target, on purpose: throw weak, medium or strong as it says – the distance is up to you. What is measured is how consistently you hit the three levels. Optional.',
  repeat: () =>
    `10× the same start/target in a row – that shows how much the hand scatters.`,
};

/** Human name of the active release model, for the task hints. */
function modelName(): string {
  if (throwModel === 'ball') {
    return `the ball model (rubber band, τ ${ballTau} ms, aMax ${Math.round(ballAMax)} squares/s²)`;
  }
  return throwModel === 'avg'
    ? 'the average model (average mouse speed of the swipe)'
    : 'the legacy model (mouse speed of the last 0.11 s)';
}

const FILES = 'abcdefgh';
const DIRECTIONS: readonly (readonly [number, number])[] = [
  [1, 0],
  [0, 1],
  [1, 1],
  [1, -1],
  [-1, 0],
  [0, -1],
  [-1, -1],
  [-1, 1],
];
const KNIGHT_STEPS: readonly (readonly [number, number])[] = [
  [1, 2],
  [2, 1],
  [2, -1],
  [1, -2],
  [-1, -2],
  [-2, -1],
  [-2, 1],
  [-1, 2],
];

/* ------------------------------------------------------------------ *
 * small helpers
 * ------------------------------------------------------------------ */

const fmt = (value: number, digits = 2): string => value.toFixed(digits).replace('.', ',');
const percent = (rate: number): string => `${Math.round(rate * 100)} %`;

/** `d4` style name; rank 0 is the top row (Black's back rank). */
const squareName = (square: number): string => `${FILES[fileOf(square)]}${8 - rankOf(square)}`;

const randomSquare = (): number => Math.floor(Math.random() * 64);

function newId(): string {
  const cryptoApi = window.crypto;
  if (typeof cryptoApi?.randomUUID === 'function') return cryptoApi.randomUUID();
  return `t-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/** Distance in fields, or `'knight'` for a knight jump. */
function distanceOf(from: number, to: number): number | 'knight' {
  const df = Math.abs(fileOf(to) - fileOf(from));
  const dr = Math.abs(rankOf(to) - rankOf(from));
  if ((df === 1 && dr === 2) || (df === 2 && dr === 1)) return 'knight';
  return Math.max(df, dr);
}

const distanceLabel = (from: number, to: number): string => {
  const distance = distanceOf(from, to);
  if (distance === 'knight') return 'knight';
  return `${distance} ${distance === 1 ? 'square' : 'squares'}`;
};

/** A random start/target pair: 80 % straight/diagonal, 20 % knight jumps. */
function randomPair(minDistance = 1): { from: number; target: number } {
  for (let attempt = 0; attempt < 400; attempt++) {
    if (minDistance > 1) {
      const pair = randomPair();
      const distance = distanceOf(pair.from, pair.target);
      if (distance !== 'knight' && distance >= minDistance) return pair;
      continue;
    }
    const from = randomSquare();
    if (Math.random() < KNIGHT_SHARE) {
      const [dx, dy] = KNIGHT_STEPS[Math.floor(Math.random() * KNIGHT_STEPS.length)];
      const file = fileOf(from) + dx;
      const rank = rankOf(from) + dy;
      if (file >= 0 && file < 8 && rank >= 0 && rank < 8) return { from, target: rank * 8 + file };
      continue;
    }
    // the distance is drawn first, so 1..7 stay evenly mixed
    const distance = 1 + Math.floor(Math.random() * 7);
    const [dx, dy] = DIRECTIONS[Math.floor(Math.random() * DIRECTIONS.length)];
    const file = fileOf(from) + dx * distance;
    const rank = rankOf(from) + dy * distance;
    if (file >= 0 && file < 8 && rank >= 0 && rank < 8) return { from, target: rank * 8 + file };
  }
  return { from: 0, target: 63 };
}

const randomIntent = (): Intent => {
  const intents: Intent[] = ['weak', 'medium', 'strong'];
  return intents[Math.floor(Math.random() * intents.length)];
};

/** All pointer events coalesced into this one (fallback: the event itself). */
function coalescedOf(event: PointerEvent): PointerEvent[] {
  if (typeof event.getCoalescedEvents !== 'function') return [event];
  try {
    const events = event.getCoalescedEvents();
    return events.length > 0 ? events : [event];
  } catch {
    return [event];
  }
}

/* ------------------------------------------------------------------ *
 * storage (localStorage, same shape as the export)
 * ------------------------------------------------------------------ */

function readStore(): Store {
  const fresh: Store = { version: 1, name: '', created: new Date().toISOString(), throws: [] };
  try {
    const raw = window.localStorage.getItem(STORE_KEY);
    if (!raw) return fresh;
    const parsed = JSON.parse(raw) as Partial<Store> | null;
    if (!parsed || typeof parsed !== 'object' || !Array.isArray(parsed.throws)) return fresh;
    const invite = typeof parsed.invite === 'string' && parsed.invite ? parsed.invite : undefined;
    // A guided test started under an older protocol cannot go on under this
    // one (other parts, other physics). Park it under its own key, so nothing
    // is lost, and start over — keeping the invite.
    const older = (parsed.throws as ThrowRecord[]).find(
      (record) => record.protocol && record.protocol !== PROTOCOL,
    )?.protocol;
    if (GUIDED && older) {
      window.localStorage.setItem(`${STORE_KEY}:${older}`, raw);
      return { ...fresh, invite };
    }
    return {
      version: 1,
      name: typeof parsed.name === 'string' ? parsed.name : '',
      created: typeof parsed.created === 'string' ? parsed.created : fresh.created,
      throws: parsed.throws as ThrowRecord[],
      guide: parsed.guide,
      invite,
      uploaded: typeof parsed.uploaded === 'string' && parsed.uploaded ? parsed.uploaded : undefined,
    };
  } catch {
    return fresh;
  }
}

const store: Store = readStore();

function save(): void {
  try {
    window.localStorage.setItem(STORE_KEY, JSON.stringify(store));
  } catch {
    // private mode / quota: keep working in memory
  }
}

/**
 * Takes `?invite=` out of the address bar: the token lives in the store from
 * now on, other parameters (like `?free=1`) stay, and the token does not end up
 * in a history entry, a screenshot or a bookmark.
 */
function takeInviteFromUrl(): string | null {
  const url = new URL(window.location.href);
  const token = url.searchParams.get('invite')?.trim();
  if (!token) return null;
  url.searchParams.delete('invite');
  window.history.replaceState(null, '', url);
  return token;
}

const invitedFromUrl = takeInviteFromUrl();

/**
 * The name inside an invite token, if it has one. Only reads the payload before
 * the dot — verification is the server's job; here it is just a prefill.
 */
function inviteName(token: string): string {
  try {
    const payload = token.split('.')[0];
    if (!payload) return '';
    const base64 = payload.replace(/-/g, '+').replace(/_/g, '/');
    const padded = base64 + '='.repeat((4 - (base64.length % 4)) % 4);
    const binary = window.atob(padded);
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    const data = JSON.parse(new TextDecoder().decode(bytes)) as { n?: unknown };
    return typeof data.n === 'string' ? data.n.trim() : '';
  } catch {
    return '';
  }
}

if (invitedFromUrl) {
  store.invite = invitedFromUrl;
  save();
}

/**
 * Name the admin put into the invite. It is fixed: the fields show it
 * read-only, and the server stores it no matter what the upload says.
 */
const fixedName = store.invite ? inviteName(store.invite) : '';
if (fixedName && store.name !== fixedName) {
  store.name = fixedName;
  save();
}

/** Shows the fixed name read-only, with a hint why it cannot be changed. */
function lockName(input: HTMLInputElement): void {
  if (!fixedName) return;
  input.value = fixedName;
  input.readOnly = true;
  input.title = 'The name is fixed by the invitation.';
  input.classList.add('locked');
}

/* ------------------------------------------------------------------ *
 * DOM
 * ------------------------------------------------------------------ */

const boardEl = document.getElementById('board') as HTMLDivElement;
boardEl.innerHTML = `
  <div class="squares"></div>
  <svg class="overlay band-layer" viewBox="0 0 8 8" aria-hidden="true"></svg>
  <div class="pieces"></div>
  <svg class="overlay" viewBox="0 0 8 8" aria-hidden="true">
    <g class="measure-wallhits"></g>
    <circle class="measure-rest is-hidden" r="0.09" />
  </svg>
  <svg class="overlay demo-layer" viewBox="0 0 8 8" aria-hidden="true"></svg>
`;

const squaresEl = boardEl.querySelector<HTMLDivElement>('.squares')!;
const piecesEl = boardEl.querySelector<HTMLDivElement>('.pieces')!;
const restDot = boardEl.querySelector<SVGCircleElement>('.measure-rest')!;
const wallHitsEl = boardEl.querySelector<SVGGElement>('.measure-wallhits')!;
const bandLayer = boardEl.querySelector<SVGSVGElement>('svg.band-layer')!;
const demoLayer = boardEl.querySelector<SVGSVGElement>('svg.demo-layer')!;
/** Visible rubber band of the ball model (same drawing as the game boards). */
const band = new Band(bandLayer);

const WALL_NAME: Record<WallHit['wall'], string> = {
  left: 'left',
  right: 'right',
  top: 'top',
  bottom: 'bottom',
};

/** Removes the rest dot and the bounce marks of the last throw. */
function clearMarks(): void {
  restDot.classList.add('is-hidden');
  restDot.classList.remove('is-hit', 'is-close');
  wallHitsEl.replaceChildren();
}

/** Marks every bounce: a ring at the contact point plus its number. */
function drawWallHits(hits: readonly WallHit[]): void {
  wallHitsEl.replaceChildren();
  const ns = 'http://www.w3.org/2000/svg';
  hits.forEach((hit, index) => {
    const ring = document.createElementNS(ns, 'circle');
    ring.setAttribute('cx', String(hit.x));
    ring.setAttribute('cy', String(hit.y));
    ring.setAttribute('r', '0.14');
    ring.setAttribute('class', 'measure-wallhit');
    const label = document.createElementNS(ns, 'text');
    label.setAttribute('x', String(hit.x));
    label.setAttribute('y', String(hit.y));
    label.setAttribute('class', 'measure-wallhit-label');
    label.textContent = String(index + 1);
    wallHitsEl.append(ring, label);
  });
}

const wallHitsText = (hits: readonly WallHit[]): string =>
  hits.length === 0
    ? ''
    : ` · ${hits.length}× wall (${hits
        .map((hit) => `${WALL_NAME[hit.wall]} at ${squareName(squareAtUnit(Math.min(7.99, hit.x), Math.min(7.99, hit.y)) ?? 0)}, ${fmt(hit.speed, 1)} sq/s`)
        .join('; ')})`;

const squareEls: HTMLDivElement[] = [];
for (let square = 0; square < 64; square++) {
  const div = document.createElement('div');
  div.className = `sq ${(fileOf(square) + rankOf(square)) % 2 === 0 ? 'light' : 'dark'}`;
  div.dataset.square = String(square);
  squaresEl.append(div);
  squareEls.push(div);
}

const pieceEl = document.createElement('div');
pieceEl.className = 'piece';
pieceEl.dataset.color = 'w';
pieceEl.innerHTML = '<span>♛</span>';
piecesEl.append(pieceEl);

const taskTextEl = document.getElementById('taskText') as HTMLSpanElement;
const throwCountEl = document.getElementById('throwCount') as HTMLElement;
const blockRateEl = document.getElementById('blockRate') as HTMLElement;
const lastResultEl = document.getElementById('lastResult') as HTMLElement;
const gestureInfoEl = document.getElementById('gestureInfo') as HTMLElement;
const distTableEl = document.getElementById('distTable') as HTMLTableElement;
const taskHintEl = document.getElementById('taskHint') as HTMLElement;
const taskButtons = [...document.querySelectorAll<HTMLButtonElement>('#tasks button')];
const nameInput = document.getElementById('name') as HTMLInputElement;
const exportEl = document.getElementById('export') as HTMLButtonElement;
const undoEl = document.getElementById('undo') as HTMLButtonElement;
const clearEl = document.getElementById('clear') as HTMLButtonElement;
const storeInfoEl = document.getElementById('storeInfo') as HTMLElement;
const bounceEl = document.getElementById('bounce') as HTMLInputElement;

function readBounce(): boolean {
  try {
    return window.localStorage.getItem(BOUNCE_KEY) !== '0';
  } catch {
    return true;
  }
}
bounceEl.checked = readBounce();
bounceEl.addEventListener('change', () => {
  try {
    window.localStorage.setItem(BOUNCE_KEY, bounceEl.checked ? '1' : '0');
  } catch {
    // private mode: just do not persist
  }
});
const wallBounce = (): number => (bounceEl.checked ? WALL_BOUNCE : 0);

const scaleEl = document.getElementById('scale') as HTMLInputElement;
const scaleOutEl = document.getElementById('scaleOut') as HTMLOutputElement;
const squareInfoEl = document.getElementById('squareInfo') as HTMLElement;

function readScale(): number {
  try {
    const value = Number(window.localStorage.getItem(SCALE_KEY));
    if (Number.isFinite(value) && value >= 0.4 && value <= 1) return value;
  } catch {
    // ignore
  }
  return 1;
}

let boardScale = readScale();

function applyScale(): void {
  document.documentElement.style.setProperty('--board-scale', String(boardScale));
  scaleEl.value = String(boardScale);
  scaleOutEl.textContent = `${Math.round(boardScale * 100)} %`;
  refreshRect();
  const square = rect.width / 8;
  const dpr = window.devicePixelRatio || 1;
  squareInfoEl.textContent =
    `Square: ${Math.round(square)} px` +
    (dpr !== 1 ? ` (${Math.round(square * dpr)} device px at ${fmt(dpr)}× zoom/DPI)` : '') +
    ` · board: ${Math.round(rect.width)} px. Stored with every throw.`;
}

scaleEl.addEventListener('input', () => {
  if (busy || gesture) return;
  boardScale = Number(scaleEl.value);
  try {
    window.localStorage.setItem(SCALE_KEY, String(boardScale));
  } catch {
    // private mode: just do not persist
  }
  applyScale();
});

const modelBlockEl = document.getElementById('modelBlock') as HTMLElement;
const modelButtons = [...document.querySelectorAll<HTMLButtonElement>('#throwModels button')];
const tauEl = document.getElementById('tau') as HTMLInputElement;
const tauOutEl = document.getElementById('tauOut') as HTMLOutputElement;
const tauRowEl = document.getElementById('tauRow') as HTMLElement;
const aMaxEl = document.getElementById('aMax') as HTMLInputElement;
const aMaxOutEl = document.getElementById('aMaxOut') as HTMLOutputElement;
const aMaxRowEl = document.getElementById('aMaxRow') as HTMLElement;
const modelInfoEl = document.getElementById('modelInfo') as HTMLElement;

/** Paints the model switch and its two sliders (free mode only). */
function paintModel(): void {
  for (const button of modelButtons) {
    button.classList.toggle('is-active', button.dataset.model === throwModel);
  }
  const ball = throwModel === 'ball';
  tauEl.min = String(BALL_TAU_MIN);
  tauEl.max = String(BALL_TAU_MAX);
  tauEl.value = String(ballTau);
  tauEl.disabled = !ball;
  tauOutEl.textContent = `${ballTau} ms`;
  tauRowEl.classList.toggle('is-off', !ball);
  aMaxEl.min = '0';
  aMaxEl.max = String(BALL_A_MAX_STEPS);
  aMaxEl.step = '1';
  aMaxEl.value = String(ballAMaxToSlider(ballAMax));
  aMaxEl.disabled = !ball;
  // logarithmic: every slider step is the same factor, so both 20 and 3000
  // fields/s² are reachable with a fine grid in the useful range
  aMaxOutEl.textContent = `${Math.round(ballAMax)} squares/s²`;
  aMaxRowEl.classList.toggle('is-off', !ball);
  modelInfoEl.textContent = ball
    ? `Ball on a rubber band: ω = ${fmt(1000 / ballTau, 1)} 1/s, aMax ${Math.round(ballAMax)} squares/s². The piece follows the cursor with a delay; the throw uses the speed it has at release.`
    : throwModel === 'avg'
      ? 'Average: the mouse speed averaged over the swipe (from the first movement, at most the last 0.3 s), direction from its start to its end. The game default.'
      : 'Legacy: a straight line through the mouse samples of the last 0.11 s (the model before the average).';
}

for (const button of modelButtons) {
  button.addEventListener('click', () => {
    if (busy || gesture) return;
    throwModel = THROW_MODELS.find((model) => model === button.dataset.model) ?? DEFAULT_THROW_MODEL;
    saveValue(MODEL_KEY, throwModel);
    paintModel();
  });
}

tauEl.addEventListener('input', () => {
  if (busy || gesture) return;
  ballTau = Math.min(BALL_TAU_MAX, Math.max(BALL_TAU_MIN, Number(tauEl.value)));
  saveValue(TAU_KEY, String(ballTau));
  paintModel();
});

aMaxEl.addEventListener('input', () => {
  if (busy || gesture) return;
  // the slider is logarithmic (see paintModel), the value is fields/s²
  ballAMax = Math.round(ballAMaxFromSlider(Number(aMaxEl.value)));
  saveValue(AMAX_KEY, String(ballAMax));
  paintModel();
});

/* ------------------------------------------------------------------ *
 * geometry — same convention as src/online/board.ts and src/fling.ts:
 * 1 unit = 1 square, y grows downwards, rank 0 is the top row.
 * ------------------------------------------------------------------ */

const rect = { left: 0, top: 0, width: 1, height: 1 };

function refreshRect(): void {
  const box = boardEl.getBoundingClientRect();
  rect.left = box.left;
  rect.top = box.top;
  rect.width = box.width || 1;
  rect.height = box.height || 1;
}

function boardUnits(clientX: number, clientY: number): { x: number; y: number } {
  return {
    x: ((clientX - rect.left) / rect.width) * 8,
    y: ((clientY - rect.top) / rect.height) * 8,
  };
}

function placeAt(el: HTMLElement, x: number, y: number): void {
  el.style.transform = `translate(${(x - 0.5) * 100}%, ${(y - 0.5) * 100}%)`;
}

function placeOn(el: HTMLElement, square: number): void {
  el.style.transform = `translate(${fileOf(square) * 100}%, ${rankOf(square) * 100}%)`;
}

/** Last pointer position seen on the board, so a redraw can repaint the cursor. */
const lastPointer = { x: 0, y: 0 };

/**
 * Hand cursor over the piece you may grab, grabbing while a drag is active —
 * same feedback as the board on the online page.
 */
function updateCursor(clientX: number, clientY: number): void {
  lastPointer.x = clientX;
  lastPointer.y = clientY;
  let cursor = 'default';
  if (gesture) {
    cursor = 'grabbing';
  } else if (!busy) {
    refreshRect();
    const { x, y } = boardUnits(clientX, clientY);
    if (squareAtUnit(x, y) === current.from) cursor = 'grab';
  }
  boardEl.style.cursor = cursor;
}

/* ------------------------------------------------------------------ *
 * release model — where the piece is drawn and what a release does.
 * The guided test always throws the ball with the standard values; the free
 * mode can switch back to the legacy model and tune τ and aMax.
 * ------------------------------------------------------------------ */

const MODEL_KEY = 'arrowchess:measure:model';
const TAU_KEY = 'arrowchess:measure:tau';
const AMAX_KEY = 'arrowchess:measure:amax';

function storedNumber(key: string, min: number, max: number, fallback: number): number {
  try {
    const value = Number(window.localStorage.getItem(key));
    if (Number.isFinite(value) && value >= min && value <= max) return value;
  } catch {
    // private mode / blocked storage: use the default
  }
  return fallback;
}

function saveValue(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // private mode / blocked storage: just do not persist
  }
}

/** Reads the free mode's model settings; the guided test pins legacy. */
function readModelSettings(): void {
  if (BLIND) {
    // nothing of it is shown; it only tells a throw from a still release
    throwModel = 'avg';
    ballTau = BALL_DEFAULT_TAU_MS;
    ballAMax = BALL_DEFAULT_A_MAX;
    return;
  }
  if (GUIDED) {
    throwModel = 'legacy';
    ballTau = BALL_DEFAULT_TAU_MS;
    ballAMax = BALL_DEFAULT_A_MAX;
    return;
  }
  let stored: string | null = null;
  try {
    stored = window.localStorage.getItem(MODEL_KEY);
  } catch {
    stored = null;
  }
  throwModel = THROW_MODELS.find((model) => model === stored) ?? DEFAULT_THROW_MODEL;
  ballTau = storedNumber(TAU_KEY, BALL_TAU_MIN, BALL_TAU_MAX, BALL_DEFAULT_TAU_MS);
  ballAMax = storedNumber(AMAX_KEY, BALL_A_MAX_MIN, BALL_A_MAX_MAX, BALL_DEFAULT_A_MAX);
}

/* ------------------------------------------------------------------ *
 * task state
 * ------------------------------------------------------------------ */

let task: Task = 'target';
let current: Job = { task: 'target', from: randomSquare(), target: null, intent: null };
let repeatPair: { from: number; target: number } | null = null;
let repeatDone = 0;
let busy = false;
let gesture: Gesture | null = null;

function prepareNext(): void {
  if (task === 'target') {
    const pair = randomPair();
    current = { task, from: pair.from, target: pair.target, intent: null };
  } else if (task === 'intent') {
    current = { task, from: randomSquare(), target: null, intent: randomIntent() };
  } else {
    if (!repeatPair || repeatDone >= REPEAT_COUNT) {
      // a repeated short throw says little: 3 fields or more
      repeatPair = randomPair(3);
      repeatDone = 0;
    }
    current = { task, from: repeatPair.from, target: repeatPair.target, intent: null };
  }
  // the marks were visible during the pause after the throw (NEXT_DELAY)
  clearMarks();
  pieceEl.classList.remove('airborne', 'ghost', 'is-held');
  paintBoard();
  paintStats();
  updateCursor(lastPointer.x, lastPointer.y);
}

function taskLabel(): string {
  const { from, target, intent } = current;
  if (current.task === 'intent') return `Intent: ${INTENT_NAME[intent ?? 'medium']}`;
  if (current.task === 'repeat') {
    const attempt = Math.min(repeatDone + 1, REPEAT_COUNT);
    return `Repeat ${attempt}/${REPEAT_COUNT}: ${squareName(from)} → ${squareName(target ?? from)} (${distanceLabel(from, target ?? from)})`;
  }
  return `Target: ${squareName(from)} → ${squareName(target ?? from)} (${distanceLabel(from, target ?? from)})`;
}

function paintBoard(): void {
  for (const el of squareEls) el.classList.remove('origin', 'target');
  squareEls[current.from].classList.add('origin');
  if (current.target !== null) squareEls[current.target].classList.add('target');
  placeOn(pieceEl, current.from);
  taskTextEl.textContent = taskLabel();
  taskHintEl.textContent = TASK_HINT[task]();
  for (const button of taskButtons) button.classList.toggle('is-active', button.dataset.task === task);
  if (GUIDED && guide().started) paintGuide();
}

/* ------------------------------------------------------------------ *
 * status: block, hit rate, hit rate by distance
 * ------------------------------------------------------------------ */

const DIST_COLUMNS: readonly (number | 'knight')[] = [1, 2, 3, 4, 5, 6, 7, 'knight'];
const distCells = new Map<string, { count: HTMLElement; rate: HTMLElement }>();

function buildDistTable(): void {
  const header = DIST_COLUMNS.map((column) => `<th>${column === 'knight' ? 'Kn' : column}</th>`);
  const cells = DIST_COLUMNS.map(() => '<td>–</td>');
  distTableEl.innerHTML = `
    <thead><tr><th>Distance</th>${header.join('')}</tr></thead>
    <tbody>
      <tr><th>n</th>${cells.join('')}</tr>
      <tr><th>Hits</th>${cells.join('')}</tr>
    </tbody>
  `;
  const rows = [...distTableEl.querySelectorAll('tbody tr')];
  const countCells = [...rows[0].querySelectorAll<HTMLElement>('td')];
  const rateCells = [...rows[1].querySelectorAll<HTMLElement>('td')];
  DIST_COLUMNS.forEach((column, index) => {
    distCells.set(String(column), { count: countCells[index], rate: rateCells[index] });
  });
}

function paintDistTable(): void {
  const buckets = new Map<string, { n: number; hits: number }>();
  for (const column of DIST_COLUMNS) buckets.set(String(column), { n: 0, hits: 0 });
  for (const record of store.throws) {
    if (record.task !== 'target' || record.target === null) continue;
    const bucket = buckets.get(String(distanceOf(record.from, record.target)));
    if (!bucket) continue;
    bucket.n += 1;
    if (record.liveModel?.hit === true) bucket.hits += 1;
  }
  for (const column of DIST_COLUMNS) {
    const bucket = buckets.get(String(column));
    const cell = distCells.get(String(column));
    if (!bucket || !cell) continue;
    cell.count.textContent = bucket.n === 0 ? '–' : String(bucket.n);
    cell.rate.textContent = bucket.n === 0 ? '–' : percent(bucket.hits / bucket.n);
  }
}

function paintStats(): void {
  const total = store.throws.length;
  const remainder = total % BLOCK_SIZE;
  const blockStart = total === 0 ? 0 : total - (remainder === 0 ? BLOCK_SIZE : remainder);
  const block = store.throws.slice(blockStart, blockStart + BLOCK_SIZE);
  throwCountEl.textContent = `${block.length}/${BLOCK_SIZE}`;

  const scored = block.filter((record) => record.target !== null);
  const hits = scored.filter((record) => record.liveModel?.hit === true).length;
  blockRateEl.textContent = scored.length === 0 ? '–' : `${hits}/${scored.length} (${percent(hits / scored.length)})`;

  paintDistTable();

  const counts: Record<Task, number> = { target: 0, intent: 0, repeat: 0 };
  for (const record of store.throws) if (record.task in counts) counts[record.task] += 1;
  const parts = [
    `${total} throws saved`,
    `${counts.target} target`,
    `${counts.intent} intent`,
    `${counts.repeat} repeat`,
  ];
  storeInfoEl.textContent = `${parts.join(' · ')} – stored under ${STORE_KEY}`;
}

/** A hit farther than this from the target center counts as "knapp" (shown amber). */
const CLOSE_CALL = 0.35;

/** Distance of the rest point from the target center, in fields. */
function offCenter(job: Job, x: number, y: number): number | null {
  if (job.target === null) return null;
  return Math.hypot(x - (fileOf(job.target) + 0.5), y - (rankOf(job.target) + 0.5));
}

/** What the hand did: time from grabbing to release, swipe path, speed at release. */
function gestureText(g: Gesture, up: Sample, speed: number): string {
  let path = 0;
  for (let i = 1; i < g.samples.length; i++) {
    path += Math.hypot(g.samples[i].x - g.samples[i - 1].x, g.samples[i].y - g.samples[i - 1].y);
  }
  const last = g.samples[g.samples.length - 1];
  const still = up.t - last.t;
  const stillNote =
    still > 80 ? ` · still for ${fmt(still / 1000)} s before release → speed 0` : '';
  return `Hold ${fmt((up.t - g.down.t) / 1000)} s · swipe path ${fmt(path, 1)} sq · speed ${fmt(speed, 1)} sq/s${stillNote}`;
}

function reportResult(
  job: Job,
  outcome: FlightOutcome,
  speed: number,
  restSquare: number | null,
  off: number | null,
): void {
  const sp = `${fmt(speed, 1)} squares/s`;
  const where = restSquare === null ? 'off board' : squareName(restSquare);
  lastResultEl.dataset.state = 'idle';
  if (job.task === 'intent') {
    lastResultEl.textContent = `Intent ${INTENT_NAME[job.intent ?? 'medium']} – ${sp}`;
    return;
  }
  if (speed < FLING_MIN_KICK) {
    lastResultEl.dataset.state = 'miss';
    lastResultEl.textContent = `too weak (${sp}) – saved`;
    return;
  }
  const offText = off === null ? '' : `, ${fmt(off)} sq from the centre`;
  if (job.target !== null && outcome.kind === 'move' && outcome.to === job.target) {
    const close = off !== null && off > CLOSE_CALL;
    lastResultEl.dataset.state = close ? 'close' : 'hit';
    lastResultEl.textContent = `${close ? 'close call' : 'hit'} (${squareName(job.target)}${offText}) – ${sp}`;
    return;
  }
  lastResultEl.dataset.state = 'miss';
  const missOff = off === null ? '' : `, ${fmt(off)} sq off target`;
  lastResultEl.textContent = `miss (${where}${missOff}) – ${sp} – saved`;
}

/* ------------------------------------------------------------------ *
 * throwing
 * ------------------------------------------------------------------ */

/** All 64 squares; the piece flies over its own square, occupants stay empty. */
function flightTargets(from: number): number[] {
  const targets: number[] = [];
  for (let square = 0; square < 64; square++) if (square !== from) targets.push(square);
  return targets;
}

function flyThrow(
  from: number,
  vx: number,
  vy: number,
  bounce: number,
  done: (outcome: FlightOutcome, x: number, y: number, hits: WallHit[]) => void,
): void {
  const occupants: (Color | null)[] = new Array<Color | null>(64).fill(null);
  const flight = new Flight({
    from,
    vx,
    vy,
    friction: FRICTION,
    targets: flightTargets(from),
    occupants,
    moverColor: 'w',
    wallBounce: bounce,
  });
  pieceEl.classList.add('airborne');
  let last = performance.now();
  const tick = (now: number): void => {
    const dt = Math.min(0.05, Math.max(0, (now - last) / 1000));
    last = now;
    const outcome = flight.step(dt);
    placeAt(pieceEl, flight.x, flight.y);
    if (outcome) {
      done(outcome, flight.x, flight.y, flight.wallHits);
      return;
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}

/**
 * Releases slower than this (squares per second) are no throw attempt: the
 * piece was held still and let go. Recording them would store a "miss" that
 * nobody threw. Far below `FLING_MIN_KICK`, so slow short throws still count.
 * Applies to both models — with the ball, holding still means ~0 by itself.
 */
const NO_THROW_SPEED = 0.5;

/** Puts the piece back without recording anything; the same task repeats. */
function discardGesture(g: Gesture, message: string): void {
  gesture = null;
  stopHeldLoop();
  band.hide();
  pieceEl.classList.remove('ghost', 'is-held');
  placeOn(pieceEl, g.job.from);
  squareEls[g.job.from].classList.remove('origin');
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = message;
}

function finishThrow(g: Gesture, up: Sample): void {
  // the model turns the gesture into an impulse; both models are unclamped, the
  // measure page allows more than the game (MEASURE_MAX_SPEED)
  const raw = g.model.release(up.t);
  const { vx, vy, speed } = clampImpulse(raw.vx, raw.vy, MEASURE_MAX_SPEED);
  stopHeldLoop();
  // the band disappears with the release, not on the next frame
  band.hide();
  if (speed < NO_THROW_SPEED) {
    discardGesture(g, 'no throw detected – grab, swipe and let go while moving');
    return;
  }
  const impulse = { vx, vy, speed };
  const job = g.job;
  busy = true;
  gesture = null;
  pieceEl.classList.remove('ghost', 'is-held');
  // the throw starts on the start square (protocol unchanged), the ball may
  // have been drawn somewhere else while held
  placeOn(pieceEl, job.from);
  squareEls[job.from].classList.remove('origin');

  const record: ThrowRecord = {
    id: newId(),
    task: job.task,
    from: job.from,
    target: job.target,
    samples: g.samples,
    down: g.down,
    up,
    boardPx: g.boardPx,
    squarePx: g.boardPx / 8,
    squareDevicePx: (g.boardPx / 8) * (window.devicePixelRatio || 1),
    boardScale,
    pointerType: g.pointerType,
    dpr: window.devicePixelRatio,
    userAgent: navigator.userAgent,
    liveModel: { vx: impulse.vx, vy: impulse.vy, restX: 0, restY: 0, hit: false },
    physics: {
      wallBounce: wallBounce(),
      maxSpeed: MEASURE_MAX_SPEED,
      model: g.model.kind,
      ...(g.model.kind === 'ball' ? { tau: g.tau, aMax: g.aMax } : {}),
    },
  };
  if (job.intent) record.intent = job.intent;
  if (GUIDED) {
    record.protocol = PROTOCOL;
    record.section = SECTIONS[guide().section]?.key;
  }
  if (BLIND) {
    recordBlind(record);
    return;
  }

  flyThrow(record.from, record.liveModel.vx, record.liveModel.vy, record.physics?.wallBounce ?? 0, (outcome, x, y, hits) => {
    pieceEl.classList.remove('airborne');
    const restSquare = squareAtUnit(x, y);
    const hit = job.target !== null && outcome.kind === 'move' && outcome.to === job.target;
    record.liveModel = {
      vx: impulse.vx,
      vy: impulse.vy,
      restX: x,
      restY: y,
      hit,
      wallHits: hits.map((wallHit) => ({ ...wallHit })),
    };

    store.throws.push(record);
    save();

    restDot.setAttribute('cx', String(x));
    restDot.setAttribute('cy', String(y));
    restDot.classList.remove('is-hidden');
    const off = offCenter(job, x, y);
    const close = hit && off !== null && off > CLOSE_CALL;
    restDot.classList.toggle('is-hit', hit && !close);
    restDot.classList.toggle('is-close', close);

    drawWallHits(hits);
    reportResult(job, outcome, speed, restSquare, off);
    lastResultEl.textContent += wallHitsText(hits);
    gestureInfoEl.textContent = gestureText(g, up, speed);
    paintStats();
    if (job.task === 'repeat') repeatDone += 1;

    window.setTimeout(() => {
      if (GUIDED && afterGuidedThrow()) return; // a pause screen holds the board
      prepareNext();
      busy = false;
      updateCursor(lastPointer.x, lastPointer.y);
    }, NEXT_DELAY);
  });
}

/**
 * Blind test: store the throw without flying it. The queen stays on its square,
 * nothing about the throw is shown (no landing point, no hit, no speed); after a
 * short pause the next target comes.
 */
function recordBlind(record: ThrowRecord): void {
  store.throws.push(record);
  save();
  clearMarks();
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'recorded';
  gestureInfoEl.textContent = '';
  paintStats();
  window.setTimeout(() => {
    if (afterGuidedThrow()) return; // a pause screen holds the board
    prepareNext();
    busy = false;
    updateCursor(lastPointer.x, lastPointer.y);
  }, BLIND_NEXT_DELAY);
}

/* ------------------------------------------------------------------ *
 * ball frames: the simulation keeps running while the cursor stands still
 * ------------------------------------------------------------------ */

/** Frames for the ball model while a gesture is active. */
let heldRaf = 0;

/**
 * The ball lags the cursor and has to settle when the pointer rests, so its
 * simulation runs per animation frame. The held piece is drawn at the ball
 * position (not at the cursor) — that is the swing you see.
 */
function startHeldLoop(): void {
  const active = gesture;
  if (heldRaf || !active || active.model.kind !== 'ball') return;
  const tick = (): void => {
    heldRaf = 0;
    const held = gesture;
    if (!held || busy) return;
    held.model.advance(performance.now() - held.skew);
    const position = held.model.position;
    placeAt(pieceEl, position.x, position.y);
    band.update(held.model, MEASURE_MAX_SPEED);
    heldRaf = requestAnimationFrame(tick);
  };
  heldRaf = requestAnimationFrame(tick);
}

function stopHeldLoop(): void {
  if (heldRaf) {
    cancelAnimationFrame(heldRaf);
    heldRaf = 0;
  }
}

/* ------------------------------------------------------------------ *
 * pointer handling
 * ------------------------------------------------------------------ */

boardEl.addEventListener('pointerdown', (event) => {
  if (event.pointerType === 'mouse' && event.button !== 0) return;
  if (busy || gesture) return;
  refreshRect();
  const { x, y } = boardUnits(event.clientX, event.clientY);
  if (squareAtUnit(x, y) !== current.from) return;
  event.preventDefault();

  const down: Sample = { t: event.timeStamp, x, y };
  const tau = ballTau;
  const aMax = ballAMax;
  const model = createReleaseModel(throwModel, { tauMs: tau, aMax });
  model.grab(down.t, centerOf(current.from), { x: down.x, y: down.y });
  gesture = {
    pointerId: event.pointerId,
    job: { ...current },
    down,
    samples: [down],
    boardPx: rect.width,
    pointerType: event.pointerType,
    model,
    tau,
    aMax,
    skew: performance.now() - down.t,
  };
  try {
    boardEl.setPointerCapture(event.pointerId);
  } catch {
    // synthetic events have no active pointer to capture
  }
  pieceEl.classList.add('ghost', 'is-held');
  squareEls[current.from].classList.add('origin');
  clearMarks();
  startHeldLoop();
  updateCursor(event.clientX, event.clientY);
});

boardEl.addEventListener('pointermove', (event) => {
  updateCursor(event.clientX, event.clientY);
  const active = gesture;
  if (!active || active.pointerId !== event.pointerId) return;
  // every coalesced sample, not just the throttled frame position
  const batch = coalescedOf(event);
  batch.forEach((sample, index) => {
    const { x, y } = boardUnits(sample.clientX, sample.clientY);
    // the last coalesced sample is the dispatched event: mark it so the eval
    // can replay exactly what the game (one sample per pointermove) sees, and
    // feed only that one to the model — it is what the game would get
    if (index === batch.length - 1) {
      active.samples.push({ t: sample.timeStamp, x, y, f: 1 });
      active.model.pull(sample.timeStamp, { x, y });
    } else {
      active.samples.push({ t: sample.timeStamp, x, y });
    }
  });
});

boardEl.addEventListener('pointerup', (event) => {
  const active = gesture;
  if (!active || active.pointerId !== event.pointerId) return;
  if (boardEl.hasPointerCapture(event.pointerId)) boardEl.releasePointerCapture(event.pointerId);
  const { x, y } = boardUnits(event.clientX, event.clientY);
  const up: Sample = { t: event.timeStamp, x, y };

  if (active.samples.length < 2) {
    // a click without any movement is no throw attempt: discard it
    discardGesture(active, 'no throw – please drag');
    updateCursor(event.clientX, event.clientY);
    return;
  }
  finishThrow(active, up);
  updateCursor(event.clientX, event.clientY);
});

boardEl.addEventListener('pointercancel', () => {
  const active = gesture;
  gesture = null;
  stopHeldLoop();
  band.hide();
  pieceEl.classList.remove('ghost', 'is-held');
  if (active) {
    squareEls[active.job.from].classList.remove('origin');
    placeOn(pieceEl, active.job.from);
  }
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'cancelled';
  updateCursor(lastPointer.x, lastPointer.y);
});

boardEl.addEventListener('pointerleave', () => {
  if (!gesture) boardEl.style.cursor = 'default';
});

window.addEventListener('resize', applyScale);

/* ------------------------------------------------------------------ *
 * controls
 * ------------------------------------------------------------------ */

for (const button of taskButtons) {
  button.addEventListener('click', () => {
    if (busy || gesture) return;
    const next = button.dataset.task as Task | undefined;
    if (!next || next === task) return;
    task = next;
    repeatPair = null;
    repeatDone = 0;
    lastResultEl.dataset.state = 'idle';
    lastResultEl.textContent = 'ready';
    prepareNext();
  });
}

nameInput.addEventListener('input', () => {
  store.name = nameInput.value;
  save();
});

undoEl.addEventListener('click', () => {
  const removed = store.throws.pop();
  if (!removed) return;
  save();
  if (removed.task === 'repeat' && repeatDone > 0) repeatDone -= 1;
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'last throw discarded';
  paintStats();
});

clearEl.addEventListener('click', () => {
  if (!window.confirm('Delete all saved throws?')) return;
  store.throws = [];
  store.uploaded = undefined;
  store.created = new Date().toISOString();
  save();
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'everything deleted';
  paintStats();
});

function localDate(): string {
  const now = new Date();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${now.getFullYear()}-${month}-${day}`;
}

function exportName(): string {
  const slug = (store.name.trim() || 'no-name')
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return `measure-${GUIDED ? 'test-' : ''}${slug || 'no-name'}-${localDate()}.json`;
}

/** What the export contains — and exactly what the upload sends. */
function throwPayload(): Pick<Store, 'version' | 'name' | 'created' | 'throws'> {
  return { version: store.version, name: store.name, created: store.created, throws: store.throws };
}

function exportThrows(): void {
  const blob = new Blob([JSON.stringify(throwPayload(), null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = exportName();
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = `${store.throws.length} throws exported`;
}

exportEl.addEventListener('click', exportThrows);

/* ------------------------------------------------------------------ *
 * guided test: the right column only says what to do next
 * ------------------------------------------------------------------ */

const guideEl = document.getElementById('guide') as HTMLElement;
const guidePartEl = document.getElementById('guidePart') as HTMLElement;
const guideTaskEl = document.getElementById('guideTask') as HTMLElement;
const guideTextEl = document.getElementById('guideText') as HTMLElement;
const guideCountEl = document.getElementById('guideCount') as HTMLElement;
const guideBarEl = document.getElementById('guideBar') as HTMLElement;
const guideScreenEl = document.getElementById('guideScreen') as HTMLElement;
const guidePlayEl = document.getElementById('guidePlay') as HTMLElement;
const guideResultEl = document.getElementById('guideResult') as HTMLElement;
const guideResetEl = document.getElementById('guideReset') as HTMLButtonElement;

function guide(): { section: number; started: boolean } {
  if (!store.guide) store.guide = { section: 0, started: false };
  return store.guide;
}

/** Throws already made in a part. */
const doneIn = (section: Section): number =>
  store.throws.filter((record) => record.section === section.key).length;

const TOTAL = SECTIONS.reduce((sum, section) => sum + section.count, 0);

function setScale(scale: number): void {
  boardScale = scale;
  applyScale();
}

function paintGuide(): void {
  const index = guide().section;
  const section = SECTIONS[index];
  const done = section ? doneIn(section) : 0;
  const total = Math.min(TOTAL, store.throws.length);
  guideBarEl.style.width = `${(total / TOTAL) * 100}%`;
  if (!section) return;
  guidePartEl.textContent = `Part ${index + 1} of ${SECTIONS.length}: ${section.title}`;
  guideTextEl.textContent = section.text;
  guideCountEl.textContent = `Throw ${Math.min(done + 1, section.count)} of ${section.count}`;
  const { from, target, intent } = current;
  if (current.task === 'intent') {
    guideTaskEl.textContent = INTENT_NAME[intent ?? 'medium'];
  } else {
    guideTaskEl.textContent = `${squareName(from)} → ${squareName(target ?? from)}`;
  }
}

/** A button in the guide column (main button or quiet link style). */
function screenButton(
  text: string,
  className: 'guide-button' | 'guide-link',
  onClick: () => void,
): HTMLButtonElement {
  const el = document.createElement('button');
  el.type = 'button';
  el.className = className;
  el.textContent = text;
  el.addEventListener('click', onClick);
  return el;
}

/** Shows a pause screen (start, between parts, end) instead of the task. */
function showScreen(html: string, button: string | null, onClick?: () => void): void {
  busy = true;
  guidePlayEl.hidden = true;
  guideScreenEl.hidden = false;
  guideScreenEl.innerHTML = html;
  if (button && onClick) guideScreenEl.append(screenButton(button, 'guide-button', onClick));
}

function startSection(): void {
  const section = SECTIONS[guide().section];
  if (!section) return;
  hideDemo();
  guideResetEl.hidden = false;
  task = section.task;
  repeatPair = null;
  repeatDone = 0;
  setScale(section.scale);
  guideScreenEl.hidden = true;
  guidePlayEl.hidden = false;
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'ready';
  gestureInfoEl.textContent = '';
  prepareNext();
  paintGuide();
  busy = false;
  updateCursor(lastPointer.x, lastPointer.y);
}

/**
 * Clears the guided test and starts over at the intro: throws, progress and the
 * upload note go, the invite (and the name from it) stay.
 */
function resetTest(): void {
  // a running gesture or throw would write into the cleared store on landing
  if (gesture || pieceEl.classList.contains('airborne')) return;
  const made = store.throws.length;
  if (made > 0 && !window.confirm(`Delete all ${made} throws of this test and start over?`)) {
    return;
  }
  store.throws = [];
  store.guide = { section: 0, started: false };
  store.uploaded = undefined;
  store.created = new Date().toISOString();
  repeatPair = null;
  repeatDone = 0;
  clearMarks();
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'ready';
  gestureInfoEl.textContent = '';
  save();
  paintGuide();
  paintStats();
  showIntro();
}

function showEnd(): void {
  const invited = Boolean(store.invite);
  showScreen(
    `<h2>Done – thank you!</h2>
     <p>You made ${store.throws.length} throws. ${
       invited
         ? 'At the end you upload the result with one click.'
         : 'Download the file and send it to the person you got the link from.'
     }</p>
     <p class="guide-upload" id="uploadState" hidden></p>`,
    null,
  );
  const stateEl = guideScreenEl.querySelector<HTMLElement>('#uploadState')!;

  // the download is the only way without an invite, and the fallback after an
  // upload error — so it always exists, just hidden while the button is enough
  const download = screenButton(
    'Download file',
    invited ? 'guide-link' : 'guide-button',
    exportThrows,
  );
  download.hidden = invited;

  if (store.uploaded) {
    download.hidden = false;
    stateEl.hidden = false;
    stateEl.dataset.state = 'ok';
    stateEl.textContent = `Already uploaded (${store.uploaded}).`;
  } else if (invited) {
    const upload = screenButton('Upload result', 'guide-button', () => {
      void uploadThrows(upload, download, stateEl);
    });
    guideScreenEl.append(upload);
  }
  guideScreenEl.append(download);
  // afterwards: watch the own throws again, with the queen flying (also after
  // the blind test, where it never moved)
  const replay = document.createElement('a');
  replay.className = 'guide-link guide-replay';
  replay.href = `${import.meta.env.BASE_URL}measure/replay/?local=${BLIND ? 'blind' : 'guided'}`;
  replay.textContent = BLIND ? 'Watch the replay – where would your throws have landed?' : 'Watch the replay';
  guideScreenEl.append(replay);
}

/** Turns a failed upload into a sentence the test person understands. */
function uploadProblem(status: number, detail?: string): string {
  if (status === 401) return 'The invite link is invalid or has expired.';
  if (status === 403) return 'This invite link is no longer valid (withdrawn or expired).';
  if (status === 413) return 'The file is too large for the server.';
  if (status === 429) return 'Enough results have already been uploaded for this link.';
  if (status === 503) return 'The server is not accepting measurements right now.';
  if (status >= 500) return `The server had a problem (${status}).`;
  if (detail) return `The upload was rejected (${status}): ${detail}`;
  return `The upload was rejected (${status}).`;
}

/**
 * Sends the same payload as `exportThrows` to `POST /api/measurements`, with
 * the invite from the link. On success the file name is remembered, so a reload
 * shows "Already uploaded" instead of uploading twice.
 */
async function uploadThrows(
  button: HTMLButtonElement,
  download: HTMLButtonElement,
  stateEl: HTMLElement,
): Promise<void> {
  const invite = store.invite;
  if (!invite) return;
  button.disabled = true;
  button.textContent = 'uploading …';
  stateEl.hidden = true;
  stateEl.dataset.state = 'idle';
  stateEl.textContent = '';

  let problem: string;
  try {
    const response = await fetch(`${API_BASE}/api/measurements`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: `Bearer ${invite}` },
      body: JSON.stringify(throwPayload()),
    });
    const answer = (await response.json().catch(() => null)) as {
      ok?: boolean;
      file?: string;
      error?: string;
    } | null;
    if (response.ok && answer?.file) {
      store.uploaded = answer.file;
      save();
      button.remove();
      download.hidden = false;
      stateEl.hidden = false;
      stateEl.dataset.state = 'ok';
      stateEl.textContent = 'Uploaded – thank you!';
      return;
    }
    problem = uploadProblem(response.status, answer?.error);
  } catch {
    problem = 'No connection to the server.';
  }

  button.disabled = false;
  button.textContent = 'Upload result';
  download.hidden = false;
  stateEl.hidden = false;
  stateEl.dataset.state = 'miss';
  stateEl.textContent = `${problem} You can download the file instead and send it.`;
}

/** After each throw: next part or the end? Returns true when a screen is shown. */
function afterGuidedThrow(): boolean {
  const state = guide();
  const section = SECTIONS[state.section];
  paintGuide();
  if (!section || doneIn(section) < section.count) return false;
  state.section += 1;
  save();
  const next = SECTIONS[state.section];
  if (!next) {
    clearMarks();
    showEnd();
    return true;
  }
  clearMarks();
  showScreen(
    `<h2>Part ${state.section} done</h2>
     <p>Next up: <b>${next.title}</b> (${next.count} throws).</p>
     <p>${next.text}</p>`,
    'Continue',
    startSection,
  );
  return true;
}

/** Start and target square of the intro demo — the same for every test person. */
const DEMO_FROM = 3 * 8 + 1; // b5
const DEMO_TARGET = 3 * 8 + 6; // g5

/**
 * Intro screen of the guided tests: a looping slow-motion demo of one throw on
 * the real board, always b5 → g5. A finger moves onto the queen, a red dot shows
 * the pressed button, the finger curls while it swipes towards the target, and
 * lets go while still moving (the dot pops). In the normal test the queen then
 * flies to g5; in the blind test it follows the finger while dragging, drifts a
 * little further and fades out. Pure SVG + CSS
 * (`.demo-layer` in measure.css); the real piece is hidden meanwhile.
 */
function showDemo(): void {
  for (const el of squareEls) el.classList.remove('origin', 'target');
  squareEls[DEMO_FROM].classList.add('origin');
  squareEls[DEMO_TARGET].classList.add('target');
  pieceEl.style.visibility = 'hidden';
  clearMarks();
  demoLayer.innerHTML = `
    <text x="1.5" y="3.5" class="demo-queen${BLIND ? ' dragged' : ' flies'}">♛</text>
    <line x1="1.5" y1="3.5" x2="2.85" y2="3.5" class="demo-trail" />
    <circle cx="2.85" cy="3.5" r="0.14" class="demo-pop" />
    <g class="demo-hand">
      <g transform="scale(0.018)">
        <g class="demo-palm-group">
          <path class="demo-palm" d="M-8 30 q0 -6 6 -6 h20 q8 0 8 8 v14 q0 12 -12 12 h-12 q-10 0 -10 -10 z" />
          <path class="demo-thumb" d="M-8 36 q-9 -4 -10 4 q2 8 10 10 z" />
        </g>
        <rect class="demo-finger" x="-5" y="0" width="10" height="30" rx="5" />
      </g>
      <circle class="demo-dot" cx="0" cy="0" r="0.09" />
    </g>
    <g class="demo-badge">
      <rect x="6.25" y="0.12" width="1.63" height="0.36" rx="0.18" />
      <text x="7.065" y="0.3">slow motion</text>
    </g>`;
  demoLayer.classList.add('is-on');
}

/** Ends the intro demo and gives the board back to the task. */
function hideDemo(): void {
  demoLayer.classList.remove('is-on');
  demoLayer.innerHTML = '';
  pieceEl.style.visibility = '';
}

/** What the demo shows, in words (next to it on the intro screen). */
function demoCaption(): string {
  const after = BLIND
    ? 'In this test the queen only follows your drag and then disappears – it stays on its square.'
    : 'The queen then flies from its square.';
  return `<p class="guide-demo">Slow motion on the board: press on the queen (the
    <b class="demo-red">red dot</b> = button held), swipe towards the target and
    <b>let go while still moving</b>. ${after} Dragging the queen onto the target
    and stopping there is no throw. Throw as fast as feels right for the distance –
    the demo is slowed down.</p>`;
}

function showIntro(): void {
  const invited = Boolean(store.invite);
  showDemo();
  // nothing to reset yet: the button only appears once the test runs
  guideResetEl.hidden = true;
  const about = `about ${Math.max(2, Math.round(TOTAL / 9))} minutes`;
  const what = BLIND
    ? `<h2>Blind throw test</h2>
     <p>This measures how people throw a chess piece – so that throwing in the
     game feels more natural. You throw a queen with the mouse at marked squares,
     but <b>the queen does not move</b>: you never see where it would land, and
     there is no hit or miss. Just throw the way you think it would reach the
     target.</p>
     ${demoCaption()}
     <p>${TOTAL} throws, ${about}.`
    : `<h2>Throw test</h2>
     <p>This measures how people throw a chess piece – so that throwing in the
     game feels more natural. You throw a queen with the mouse onto marked squares.</p>
     ${demoCaption()}
     <p>There are ${SECTIONS.length} short parts, ${TOTAL} throws in total, ${about}.`;
  showScreen(
    `${what}
     ${
       invited
         ? 'At the end you upload the result with one click.'
         : 'At the end you download a file and send it back.'
     }</p>
     <p class="guide-small">Only the mouse movements on the board, the board size and the
     browser are stored – no personal data apart from the name, if you give one.
     The progress stays in the browser, so you can reload.</p>
     <label class="guide-name"><span>${fixedName ? 'Name (from the invite)' : 'Name (optional)'}</span>
       <input type="text" id="guideName" autocomplete="off" spellcheck="false" /></label>`,
    'Start',
    () => {
      guide().started = true;
      save();
      startSection();
    },
  );
  const input = document.getElementById('guideName') as HTMLInputElement;
  input.value = store.name;
  lockName(input);
  input.addEventListener('input', () => {
    store.name = input.value;
    save();
  });
}

/* ------------------------------------------------------------------ *
 * start
 * ------------------------------------------------------------------ */

buildDistTable();
nameInput.value = store.name;
lockName(nameInput);
readModelSettings();
paintModel();
applyScale();
prepareNext();

if (GUIDED) {
  document.documentElement.classList.add('measure-guided');
  guideEl.hidden = false;
  // the result lines live in the guide column in this mode
  guideResultEl.append(lastResultEl, gestureInfoEl);
  guideResetEl.addEventListener('click', resetTest);
  scaleEl.disabled = true;
  bounceEl.checked = true;
  // the guided tests pin their model: no switch, no sliders (see
  // GUIDED_PROTOCOL / BLIND_PROTOCOL)
  modelBlockEl.hidden = true;
  const state = guide();
  if (!state.started) showIntro();
  else if (!SECTIONS[state.section]) showEnd();
  else startSection();
}
