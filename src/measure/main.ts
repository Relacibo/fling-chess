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
import { fileOf, rankOf, type Color } from '../chess/engine';
import { API_BASE } from '../online/api';
import {
  Flight,
  FLING_MIN_KICK,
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
// The keys keep the old name: historischer Präfix, bleibt — renaming them would
// throw away recorded measurements.
const STORE_KEY = GUIDED ? 'arrowchess:measure:guided' : 'arrowchess:measure';

/** One part of the guided test. */
interface Section {
  key: string;
  task: Task;
  count: number;
  /** Board size for this part (1 = as on the online page). */
  scale: number;
  title: string;
  text: string;
}

/** The guided protocol, in this order. Changing it means a new `GUIDED_PROTOCOL`. */
const GUIDED_PROTOCOL = 'guided-v1';
const SECTIONS: readonly Section[] = [
  {
    key: 'ziel-100',
    task: 'target',
    count: 30,
    scale: 1,
    title: 'Ziel',
    text: 'Wirf die Dame auf das blau markierte Feld: anfassen, in Richtung Ziel wischen, loslassen. Wirf so, wie es sich natürlich anfühlt – daneben ist völlig okay.',
  },
  {
    key: 'wiederholung',
    task: 'repeat',
    count: 16,
    scale: 1,
    title: 'Wiederholung',
    text: 'Zweimal acht Würfe auf dasselbe Ziel. Versuch, jedes Mal genau gleich zu werfen.',
  },
  {
    key: 'ziel-70',
    task: 'target',
    count: 30,
    scale: 0.7,
    title: 'Ziel, kleineres Brett',
    text: 'Wie im ersten Teil, nur ist das Brett jetzt kleiner.',
  },
  {
    key: 'absicht',
    task: 'intent',
    count: 15,
    scale: 1,
    title: 'Absicht',
    text: 'Kein Ziel mehr: wirf schwach, mittel oder stark, so wie es dasteht. Wie weit das ist, entscheidest du selbst.',
  },
];
const GUIDED_REPEAT = 8;
/** Throws per block in the status line. */
const BLOCK_SIZE = 30;
/** How often a "Wiederholung" task repeats the same start/target pair. */
const REPEAT_COUNT = GUIDED ? GUIDED_REPEAT : 10;
/** Friction of the online page — the eval script uses the same value. */
const FRICTION = 0.1;
/** Share of "Ziel" tasks that ask for a knight jump instead of a line. */
const KNIGHT_SHARE = 0.2;
/** Restitution at the board edge when "Abprallen am Rand" is on (0 = off). */
const WALL_BOUNCE = 0.6;
const BOUNCE_KEY = 'arrowchess:measure:bounce';
const SCALE_KEY = 'arrowchess:measure:scale';
/** Pause between the rest position and the next task, in ms. */
const NEXT_DELAY = 850;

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
  physics?: { wallBounce: number };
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
}

const INTENT_NAME: Record<Intent, string> = { weak: 'schwach', medium: 'mittel', strong: 'stark' };
const TASK_HINT: Record<Task, string> = {
  target:
    'Zufälliges Startfeld, Ziel 1–7 Felder entfernt (gerade oder diagonal) oder ein Springer-Sprung. Treffer = Mittelpunkt der Figur im Zielfeld. Es zählt nur das Tempo der letzten 0,11 s vor dem Loslassen; die Haltezeit ist egal. Heute reicht die Weite höchstens 5,25 Felder (6 und 7 sind unerreichbar, die Gesten zählen trotzdem).',
  intent:
    'Kein Ziel, mit Absicht: wirf so schwach, mittel oder stark, wie es dasteht – die Weite ist deine Sache. Gemessen wird, wie gleichmäßig du die drei Stufen triffst. Optional.',
  repeat: `10× dasselbe Start/Ziel hintereinander – so sieht man die Streuung der Hand.`,
};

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
  if (distance === 'knight') return 'Springer';
  return `${distance} ${distance === 1 ? 'Feld' : 'Felder'}`;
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
    return {
      version: 1,
      name: typeof parsed.name === 'string' ? parsed.name : '',
      created: typeof parsed.created === 'string' ? parsed.created : fresh.created,
      throws: parsed.throws as ThrowRecord[],
      guide: parsed.guide,
      invite: typeof parsed.invite === 'string' && parsed.invite ? parsed.invite : undefined,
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
  input.title = 'Der Name ist in der Einladung festgelegt.';
  input.classList.add('locked');
}

/* ------------------------------------------------------------------ *
 * DOM
 * ------------------------------------------------------------------ */

const boardEl = document.getElementById('board') as HTMLDivElement;
boardEl.innerHTML = `
  <div class="squares"></div>
  <div class="pieces"></div>
  <svg class="overlay" viewBox="0 0 8 8" aria-hidden="true">
    <g class="measure-wallhits"></g>
    <circle class="measure-rest is-hidden" r="0.09" />
  </svg>
`;

const squaresEl = boardEl.querySelector<HTMLDivElement>('.squares')!;
const piecesEl = boardEl.querySelector<HTMLDivElement>('.pieces')!;
const restDot = boardEl.querySelector<SVGCircleElement>('.measure-rest')!;
const wallHitsEl = boardEl.querySelector<SVGGElement>('.measure-wallhits')!;

const WALL_NAME: Record<WallHit['wall'], string> = {
  left: 'links',
  right: 'rechts',
  top: 'oben',
  bottom: 'unten',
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
    : ` · ${hits.length}× Rand (${hits
        .map((hit) => `${WALL_NAME[hit.wall]} bei ${squareName(squareAtUnit(Math.min(7.99, hit.x), Math.min(7.99, hit.y)) ?? 0)}, ${fmt(hit.speed, 1)} F/s`)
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
    `Feld: ${Math.round(square)} px` +
    (dpr !== 1 ? ` (${Math.round(square * dpr)} Geräte-px bei ${fmt(dpr)}× Zoom/DPI)` : '') +
    ` · Brett: ${Math.round(rect.width)} px. Wird bei jedem Wurf mitgespeichert.`;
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
 * today's release model — exactly `sampleVelocity` from src/online/board.ts
 * ------------------------------------------------------------------ */

function sampleVelocity(
  samples: readonly Sample[],
  now: number,
): { vx: number; vy: number; speed: number } {
  const newest = samples.at(-1);
  if (!newest || now - newest.t > 80) return { vx: 0, vy: 0, speed: 0 };
  const recent = samples.filter((sample) => now - sample.t <= 110);
  if (recent.length < 2) return { vx: 0, vy: 0, speed: 0 };
  const first = recent[0];
  const last = recent[recent.length - 1];
  const dt = (last.t - first.t) / 1000;
  if (dt <= 0.008) return { vx: 0, vy: 0, speed: 0 };
  return clampImpulse((last.x - first.x) / dt, (last.y - first.y) / dt);
}

/** The samples the game would have seen: the down point and every dispatched event. */
const gameSamples = (samples: readonly Sample[]): Sample[] =>
  samples.filter((sample, index) => index === 0 || sample.f === 1);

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
  if (current.task === 'intent') return `Absicht: ${INTENT_NAME[intent ?? 'medium']}`;
  if (current.task === 'repeat') {
    const attempt = Math.min(repeatDone + 1, REPEAT_COUNT);
    return `Wiederholung ${attempt}/${REPEAT_COUNT}: ${squareName(from)} → ${squareName(target ?? from)} (${distanceLabel(from, target ?? from)})`;
  }
  return `Ziel: ${squareName(from)} → ${squareName(target ?? from)} (${distanceLabel(from, target ?? from)})`;
}

function paintBoard(): void {
  for (const el of squareEls) el.classList.remove('origin', 'target');
  squareEls[current.from].classList.add('origin');
  if (current.target !== null) squareEls[current.target].classList.add('target');
  placeOn(pieceEl, current.from);
  taskTextEl.textContent = taskLabel();
  taskHintEl.textContent = TASK_HINT[task];
  for (const button of taskButtons) button.classList.toggle('is-active', button.dataset.task === task);
  if (GUIDED && guide().started) paintGuide();
}

/* ------------------------------------------------------------------ *
 * status: block, hit rate, hit rate by distance
 * ------------------------------------------------------------------ */

const DIST_COLUMNS: readonly (number | 'knight')[] = [1, 2, 3, 4, 5, 6, 7, 'knight'];
const distCells = new Map<string, { count: HTMLElement; rate: HTMLElement }>();

function buildDistTable(): void {
  const header = DIST_COLUMNS.map((column) => `<th>${column === 'knight' ? 'Spr' : column}</th>`);
  const cells = DIST_COLUMNS.map(() => '<td>–</td>');
  distTableEl.innerHTML = `
    <thead><tr><th>Distanz</th>${header.join('')}</tr></thead>
    <tbody>
      <tr><th>n</th>${cells.join('')}</tr>
      <tr><th>Treffer</th>${cells.join('')}</tr>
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
    `${total} Würfe gespeichert`,
    `${counts.target} Ziel`,
    `${counts.intent} Absicht`,
    `${counts.repeat} Wiederholung`,
  ];
  storeInfoEl.textContent = `${parts.join(' · ')} – gespeichert unter ${STORE_KEY}`;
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
  const stillNote = still > 80 ? ` · vor dem Loslassen ${fmt(still / 1000)} s still → Tempo 0` : '';
  return `Halten ${fmt((up.t - g.down.t) / 1000)} s · Wischweg ${fmt(path, 1)} F · Tempo ${fmt(speed, 1)} F/s${stillNote}`;
}

function reportResult(
  job: Job,
  outcome: FlightOutcome,
  speed: number,
  restSquare: number | null,
  off: number | null,
): void {
  const sp = `${fmt(speed, 1)} Felder/s`;
  const where = restSquare === null ? 'außerhalb' : squareName(restSquare);
  lastResultEl.dataset.state = 'idle';
  if (job.task === 'intent') {
    lastResultEl.textContent = `Absicht ${INTENT_NAME[job.intent ?? 'medium']} – ${sp}`;
    return;
  }
  if (speed < FLING_MIN_KICK) {
    lastResultEl.dataset.state = 'miss';
    lastResultEl.textContent = `zu schwach (${sp}) – gespeichert`;
    return;
  }
  const offText = off === null ? '' : `, ${fmt(off)} F von der Mitte`;
  if (job.target !== null && outcome.kind === 'move' && outcome.to === job.target) {
    const close = off !== null && off > CLOSE_CALL;
    lastResultEl.dataset.state = close ? 'close' : 'hit';
    lastResultEl.textContent = `${close ? 'knapp getroffen' : 'Treffer'} (${squareName(job.target)}${offText}) – ${sp}`;
    return;
  }
  lastResultEl.dataset.state = 'miss';
  const missOff = off === null ? '' : `, ${fmt(off)} F vom Ziel`;
  lastResultEl.textContent = `daneben (${where}${missOff}) – ${sp} – gespeichert`;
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

function finishThrow(g: Gesture, up: Sample): void {
  // like the game: one sample per dispatched pointermove, plus the down point
  const { vx, vy, speed } = sampleVelocity(gameSamples(g.samples), up.t);
  const impulse = clampImpulse(vx, vy);
  const job = g.job;
  busy = true;
  gesture = null;
  pieceEl.classList.remove('ghost', 'is-held');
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
    physics: { wallBounce: wallBounce() },
  };
  if (job.intent) record.intent = job.intent;
  if (GUIDED) {
    record.protocol = GUIDED_PROTOCOL;
    record.section = SECTIONS[guide().section]?.key;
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
  gesture = {
    pointerId: event.pointerId,
    job: { ...current },
    down,
    samples: [down],
    boardPx: rect.width,
    pointerType: event.pointerType,
  };
  try {
    boardEl.setPointerCapture(event.pointerId);
  } catch {
    // synthetic events have no active pointer to capture
  }
  pieceEl.classList.add('ghost', 'is-held');
  squareEls[current.from].classList.add('origin');
  clearMarks();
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
    // can replay exactly what the game (one sample per pointermove) sees
    if (index === batch.length - 1) active.samples.push({ t: sample.timeStamp, x, y, f: 1 });
    else active.samples.push({ t: sample.timeStamp, x, y });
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
    gesture = null;
    pieceEl.classList.remove('ghost', 'is-held');
    squareEls[current.from].classList.remove('origin');
    lastResultEl.dataset.state = 'idle';
    lastResultEl.textContent = 'kein Wurf – bitte ziehen';
    updateCursor(event.clientX, event.clientY);
    return;
  }
  finishThrow(active, up);
  updateCursor(event.clientX, event.clientY);
});

boardEl.addEventListener('pointercancel', () => {
  const active = gesture;
  gesture = null;
  pieceEl.classList.remove('ghost', 'is-held');
  if (active) squareEls[active.job.from].classList.remove('origin');
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'abgebrochen';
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
    lastResultEl.textContent = 'bereit';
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
  lastResultEl.textContent = 'letzter Wurf verworfen';
  paintStats();
});

clearEl.addEventListener('click', () => {
  if (!window.confirm('Alle gespeicherten Würfe löschen?')) return;
  store.throws = [];
  store.uploaded = undefined;
  store.created = new Date().toISOString();
  save();
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'alles gelöscht';
  paintStats();
});

function localDate(): string {
  const now = new Date();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  return `${now.getFullYear()}-${month}-${day}`;
}

function exportName(): string {
  const slug = (store.name.trim() || 'ohne-name')
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return `measure-${GUIDED ? 'test-' : ''}${slug || 'ohne-name'}-${localDate()}.json`;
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
  lastResultEl.textContent = `${store.throws.length} Würfe exportiert`;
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
  guidePartEl.textContent = `Teil ${index + 1} von ${SECTIONS.length}: ${section.title}`;
  guideTextEl.textContent = section.text;
  guideCountEl.textContent = `Wurf ${Math.min(done + 1, section.count)} von ${section.count}`;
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
  task = section.task;
  repeatPair = null;
  repeatDone = 0;
  setScale(section.scale);
  guideScreenEl.hidden = true;
  guidePlayEl.hidden = false;
  lastResultEl.dataset.state = 'idle';
  lastResultEl.textContent = 'bereit';
  gestureInfoEl.textContent = '';
  prepareNext();
  paintGuide();
  busy = false;
  updateCursor(lastPointer.x, lastPointer.y);
}

function showEnd(): void {
  const invited = Boolean(store.invite);
  showScreen(
    `<h2>Fertig – danke!</h2>
     <p>Du hast ${store.throws.length} Würfe gemacht. ${
       invited
         ? 'Am Ende lädst du das Ergebnis mit einem Klick hoch.'
         : 'Lade die Datei herunter und schick sie an die Person, von der du den Link hast.'
     }</p>
     <p class="guide-upload" id="uploadState" hidden></p>`,
    null,
  );
  const stateEl = guideScreenEl.querySelector<HTMLElement>('#uploadState')!;

  // the download is the only way without an invite, and the fallback after an
  // upload error — so it always exists, just hidden while the button is enough
  const download = screenButton(
    'Datei herunterladen',
    invited ? 'guide-link' : 'guide-button',
    exportThrows,
  );
  download.hidden = invited;

  if (store.uploaded) {
    download.hidden = false;
    stateEl.hidden = false;
    stateEl.dataset.state = 'ok';
    stateEl.textContent = `Bereits hochgeladen (${store.uploaded}).`;
  } else if (invited) {
    const upload = screenButton('Ergebnis hochladen', 'guide-button', () => {
      void uploadThrows(upload, download, stateEl);
    });
    guideScreenEl.append(upload);
  }
  guideScreenEl.append(download);

  const again = screenButton('Test neu starten (löscht deine Würfe)', 'guide-link', () => {
    if (!window.confirm('Alle Würfe dieses Tests löschen und neu anfangen?')) return;
    store.throws = [];
    store.guide = { section: 0, started: false };
    store.uploaded = undefined;
    store.created = new Date().toISOString();
    save();
    showIntro();
  });
  guideScreenEl.append(again);
}

/** Turns a failed upload into a sentence the test person understands. */
function uploadProblem(status: number, detail?: string): string {
  if (status === 401) return 'Einladungslink ungültig oder abgelaufen.';
  if (status === 403) return 'Dieser Einladungslink ist nicht mehr gültig (zurückgezogen oder abgelaufen).';
  if (status === 413) return 'Die Datei ist zu groß für den Server.';
  if (status === 429) return 'Für diesen Link sind schon genug Ergebnisse hochgeladen.';
  if (status === 503) return 'Der Server nimmt gerade keine Messungen an.';
  if (status >= 500) return `Der Server hatte ein Problem (${status}).`;
  if (detail) return `Der Upload wurde abgelehnt (${status}): ${detail}`;
  return `Der Upload wurde abgelehnt (${status}).`;
}

/**
 * Sends the same payload as `exportThrows` to `POST /api/measurements`, with
 * the invite from the link. On success the file name is remembered, so a reload
 * shows "Bereits hochgeladen" instead of uploading twice.
 */
async function uploadThrows(
  button: HTMLButtonElement,
  download: HTMLButtonElement,
  stateEl: HTMLElement,
): Promise<void> {
  const invite = store.invite;
  if (!invite) return;
  button.disabled = true;
  button.textContent = 'wird hochgeladen …';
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
      stateEl.textContent = 'Hochgeladen – danke!';
      return;
    }
    problem = uploadProblem(response.status, answer?.error);
  } catch {
    problem = 'Keine Verbindung zum Server.';
  }

  button.disabled = false;
  button.textContent = 'Ergebnis hochladen';
  download.hidden = false;
  stateEl.hidden = false;
  stateEl.dataset.state = 'miss';
  stateEl.textContent = `${problem} Du kannst die Datei stattdessen herunterladen und schicken.`;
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
    `<h2>Teil ${state.section} geschafft</h2>
     <p>Als Nächstes: <b>${next.title}</b> (${next.count} Würfe).</p>
     <p>${next.text}</p>`,
    'Weiter',
    startSection,
  );
  return true;
}

function showIntro(): void {
  const invited = Boolean(store.invite);
  showScreen(
    `<h2>Wurf-Test</h2>
     <p>Hier wird gemessen, wie Menschen eine Schachfigur werfen – damit sich das Werfen im
     Spiel natürlicher anfühlt. Du wirfst eine Dame mit der Maus auf markierte Felder.</p>
     <p>Es gibt ${SECTIONS.length} kurze Teile, zusammen ${TOTAL} Würfe, etwa 10 Minuten.
     ${
       invited
         ? 'Am Ende lädst du das Ergebnis mit einem Klick hoch.'
         : 'Am Ende lädst du eine Datei herunter und schickst sie zurück.'
     }</p>
     <p class="guide-small">Gespeichert werden nur die Mausbewegungen auf dem Brett, die
     Brettgröße und der Browser – keine persönlichen Daten außer dem Namen, falls du einen
     angibst. Der Fortschritt bleibt im Browser, du kannst also neu laden.</p>
     <label class="guide-name"><span>${fixedName ? 'Name (aus der Einladung)' : 'Name (optional)'}</span>
       <input type="text" id="guideName" autocomplete="off" spellcheck="false" /></label>`,
    'Los geht’s',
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
applyScale();
prepareNext();

if (GUIDED) {
  document.documentElement.classList.add('measure-guided');
  guideEl.hidden = false;
  // the result lines live in the guide column in this mode
  guideResultEl.append(lastResultEl, gestureInfoEl);
  scaleEl.disabled = true;
  bounceEl.checked = true;
  const state = guide();
  if (!state.started) showIntro();
  else if (!SECTIONS[state.section]) showEnd();
  else startSection();
}
