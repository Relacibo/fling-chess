/**
 * Replay page (`/measure/replay/`): plays recorded throws back on the board —
 * the cursor path in (slowed-down) real time, the release, and the flight with
 * any release model, optionally a second model as a black queen to compare.
 *
 * Sources:
 *   ?local=guided|blind|free  the own throws from this browser (end screen link)
 *   ?id=<n>                   an uploaded measurement (admin login, same origin)
 *   a JSON file               an export or a download from the admin backend
 *
 * The replay itself is `replay-core.ts` (pure, no DOM).
 */

import '../style.css';
import './measure.css';
import type { ThrowModel } from '../ball';
import { fileOf, rankOf } from '../chess/engine';
import { SIMULATION_FRAME } from '../fling';
import { flightMs, replayThrow, type ReplayFile, type ReplayResult, type ReplayThrow } from './replay-core';

/* ------------------------------------------------------------------ *
 * board
 * ------------------------------------------------------------------ */

const boardEl = document.getElementById('board') as HTMLDivElement;
boardEl.innerHTML = `
  <div class="squares"></div>
  <div class="pieces"></div>
  <svg class="overlay replay-layer" viewBox="0 0 8 8" aria-hidden="true">
    <polyline class="replay-trail" points="" />
    <circle class="replay-release is-a" r="0.16" />
    <circle class="replay-release is-b" r="0.22" />
    <circle class="replay-rest is-a" r="0.09" />
    <circle class="replay-rest is-b" r="0.09" />
    <circle class="replay-cursor" r="0.09" />
  </svg>
`;
const squaresEl = boardEl.querySelector<HTMLDivElement>('.squares')!;
const piecesEl = boardEl.querySelector<HTMLDivElement>('.pieces')!;
const trailEl = boardEl.querySelector<SVGPolylineElement>('.replay-trail')!;
const cursorEl = boardEl.querySelector<SVGCircleElement>('.replay-cursor')!;
const releaseEls = [...boardEl.querySelectorAll<SVGCircleElement>('.replay-release')];
const restEls = [...boardEl.querySelectorAll<SVGCircleElement>('.replay-rest')];

const squareEls: HTMLDivElement[] = [];
for (let square = 0; square < 64; square++) {
  const div = document.createElement('div');
  div.className = `sq ${(fileOf(square) + rankOf(square)) % 2 === 0 ? 'light' : 'dark'}`;
  squaresEl.append(div);
  squareEls.push(div);
}

/** Queen A (white) = the chosen model, queen B (black) = the comparison. */
const queens = (['w', 'b'] as const).map((color) => {
  const el = document.createElement('div');
  el.className = 'piece';
  el.dataset.color = color;
  el.innerHTML = '<span>♛</span>';
  piecesEl.append(el);
  return el;
});

function placeAt(el: HTMLElement, x: number, y: number): void {
  el.style.transform = `translate(${(x - 0.5) * 100}%, ${(y - 0.5) * 100}%)`;
}

function show(el: Element, on: boolean): void {
  el.classList.toggle('is-hidden', !on);
}

/* ------------------------------------------------------------------ *
 * controls
 * ------------------------------------------------------------------ */

const $ = <T extends HTMLElement>(id: string): T => document.getElementById(id) as T;
const sourceInfoEl = $('sourceInfo');
const problemEl = $('problem');
const indexEl = $('index');
const currentEl = $('current');
const summaryEl = $('summary');
const listEl = $<HTMLTableElement>('list');
const titleEl = $('throwTitle');
const playEl = $<HTMLButtonElement>('play');
const compareEl = $<HTMLSelectElement>('compare');
const onlineEl = $<HTMLInputElement>('online');
const gamePhysicsEl = $<HTMLInputElement>('gamePhysics');
const autoplayEl = $<HTMLInputElement>('autoplay');
const modelButtons = [...document.querySelectorAll<HTMLButtonElement>('#models button')];
const speedButtons = [...document.querySelectorAll<HTMLButtonElement>('#speeds button')];

const MODEL_NAME: Record<ThrowModel, string> = { avg: 'Average', legacy: 'Legacy', ball: 'Ball' };
const FILES = 'abcdefgh';
const squareName = (square: number): string => `${FILES[fileOf(square)]}${8 - rankOf(square)}`;
const fmt = (value: number, digits = 1): string => value.toFixed(digits);
const signed = (value: number): string => `${value >= 0 ? '+' : '−'}${fmt(Math.abs(value))}`;

let throws: ReplayThrow[] = [];
let index = 0;
let model: ThrowModel = 'avg';
let compare: ThrowModel | null = null;
let speed = 0.25;

/* ------------------------------------------------------------------ *
 * results: per model and options, cached for the list and the summary
 * ------------------------------------------------------------------ */

const cache = new Map<string, (ReplayResult | null)[]>();

function resultsFor(kind: ThrowModel): (ReplayResult | null)[] {
  const online = onlineEl.checked;
  const physics = gamePhysicsEl.checked ? 'game' : 'recorded';
  const key = `${kind}|${online}|${physics}`;
  let results = cache.get(key);
  if (!results) {
    results = throws.map((record) => replayThrow(record, { model: kind, online, physics }));
    cache.set(key, results);
  }
  return results;
}

const hasTarget = (record: ReplayThrow): record is ReplayThrow & { target: number } =>
  typeof record.target === 'number' && record.target >= 0 && record.target < 64;

/** One short verdict for the list. */
function verdict(record: ReplayThrow, result: ReplayResult | null): string {
  if (!result) return '–';
  if (result.weak) return 'weak';
  if (!hasTarget(record)) return `${fmt(result.speed)}/s`;
  if (result.hit) return '✓';
  if (result.along === null) return '✗';
  return result.along < 0 ? `short ${fmt(-result.along)}` : `far ${fmt(result.along)}`;
}

/** The longer sentence for the current throw. */
function describe(kind: ThrowModel, record: ReplayThrow, result: ReplayResult | null): string {
  const name = MODEL_NAME[kind];
  if (!result) return `${name}: no usable gesture`;
  if (result.weak) {
    return `${name}: too weak (${fmt(result.speed)} squares/s) – in the game no throw, the queen stays`;
  }
  const landed = result.outcome?.kind === 'move' ? squareName(result.outcome.to) : 'off a square';
  if (!hasTarget(record)) return `${name}: ${fmt(result.speed)} squares/s, landed on ${landed}`;
  const reach = result.along === null ? '' : `, reach ${signed(result.along)}`;
  return `${name}: ${result.hit ? 'hit' : `miss (${landed})`} – ${fmt(result.speed)} squares/s${reach}`;
}

function paintSummary(): void {
  const kinds = [model, ...(compare && compare !== model ? [compare] : [])];
  const targeted = throws.filter(hasTarget).length;
  if (throws.length === 0) {
    summaryEl.textContent = '–';
    return;
  }
  summaryEl.innerHTML = kinds
    .map((kind, slot) => {
      const results = resultsFor(kind);
      let hits = 0;
      let weak = 0;
      let along = 0;
      let alongCount = 0;
      throws.forEach((record, i) => {
        const result = results[i];
        if (!result || !hasTarget(record)) return;
        if (result.hit) hits += 1;
        if (result.weak) weak += 1;
        if (result.along !== null) {
          along += result.along;
          alongCount += 1;
        }
      });
      const rate = targeted ? Math.round((hits / targeted) * 100) : 0;
      const mean = alongCount ? signed(along / alongCount) : '–';
      return `<div><b>${slot === 0 ? '♕' : '♛'} ${MODEL_NAME[kind]}</b>: ${hits}/${targeted} hits (${rate} %), mean reach ${mean}, too weak ${weak}</div>`;
    })
    .join('');
}

function paintList(): void {
  const a = resultsFor(model);
  const b = compare ? resultsFor(compare) : null;
  const head = `<thead><tr><th>#</th><th>Task</th><th>${MODEL_NAME[model]}</th>${
    b && compare ? `<th>${MODEL_NAME[compare]}</th>` : ''
  }</tr></thead>`;
  const rows = throws
    .map((record, i) => {
      const task = hasTarget(record)
        ? `${squareName(record.from)}→${squareName(record.target)}`
        : record.intent
          ? `intent ${record.intent}`
          : squareName(record.from);
      const cells = [verdict(record, a[i]), ...(b ? [verdict(record, b[i])] : [])]
        .map((text) => `<td class="${text === '✓' ? 'is-hit' : ''}">${text}</td>`)
        .join('');
      return `<tr data-index="${i}" class="${i === index ? 'is-current' : ''}"><th>${i + 1}</th><td>${task}</td>${cells}</tr>`;
    })
    .join('');
  listEl.innerHTML = `${head}<tbody>${rows}</tbody>`;
  listEl.querySelector('tr.is-current')?.scrollIntoView({ block: 'nearest' });
}

listEl.addEventListener('click', (event) => {
  const row = (event.target as HTMLElement).closest<HTMLTableRowElement>('tr[data-index]');
  if (!row) return;
  select(Number(row.dataset.index), true);
});

/* ------------------------------------------------------------------ *
 * playback
 * ------------------------------------------------------------------ */

let raf = 0;
let autoTimer = 0;

function stop(): void {
  cancelAnimationFrame(raf);
  raf = 0;
  window.clearTimeout(autoTimer);
  playEl.textContent = '▶ Play';
}

/** Board in its rest state for the current throw: queens on the start square. */
function paintStill(): void {
  const record = throws[index];
  for (const el of squareEls) el.classList.remove('origin', 'target');
  trailEl.setAttribute('points', '');
  for (const el of [...releaseEls, ...restEls, cursorEl]) show(el, false);
  if (!record) {
    for (const queen of queens) queen.hidden = true;
    return;
  }
  squareEls[record.from].classList.add('origin');
  if (hasTarget(record)) squareEls[record.target].classList.add('target');
  const start = { x: fileOf(record.from) + 0.5, y: rankOf(record.from) + 0.5 };
  queens.forEach((queen, slot) => {
    queen.hidden = slot === 1 && !compare;
    placeAt(queen, start.x, start.y);
  });
}

function paintCurrent(): void {
  const record = throws[index];
  indexEl.textContent = throws.length ? `${index + 1} / ${throws.length}` : '–';
  if (!record) {
    currentEl.textContent = '–';
    titleEl.textContent = 'Throw replay';
    return;
  }
  const what = hasTarget(record)
    ? `Target ${squareName(record.from)} → ${squareName(record.target)}`
    : record.intent
      ? `Intent ${record.intent} from ${squareName(record.from)}`
      : `From ${squareName(record.from)}`;
  titleEl.textContent = what;
  const meta = [
    record.section ? `part ${record.section}` : '',
    record.protocol ?? '',
    record.boardScale && record.boardScale !== 1 ? `board ${Math.round(record.boardScale * 100)} %` : '',
    record.physics?.model ? `thrown with ${MODEL_NAME[record.physics.model] ?? record.physics.model}` : '',
  ].filter(Boolean);
  const lines = [describe(model, record, resultsFor(model)[index])];
  if (compare) lines.push(describe(compare, record, resultsFor(compare)[index]));
  currentEl.innerHTML = `<div class="replay-what">${what}</div><div class="muted">${meta.join(' · ')}</div>${lines
    .map((line, slot) => `<div>${slot === 0 ? '♕' : '♛'} ${line}</div>`)
    .join('')}`;
}

/** Plays the current throw from pointerdown to the end of the slowest flight. */
function play(): void {
  stop();
  const record = throws[index];
  if (!record) return;
  paintStill();
  const samples = record.samples ?? [];
  const down = record.down ?? samples[0];
  const up = record.up;
  if (!down || !up || samples.length === 0) return;
  const results = [resultsFor(model)[index], compare ? resultsFor(compare)[index] : null];
  const end = Math.max(
    up.t,
    ...results.map((result) => (result ? result.releaseT + flightMs(result) : 0)),
  );
  const startedAt = performance.now();
  playEl.textContent = '■ Stop';
  let shown = 0;

  const tick = (now: number): void => {
    const t = down.t + (now - startedAt) * speed;
    // the cursor: path so far, red while the button is held
    while (shown < samples.length && samples[shown].t <= t) shown += 1;
    const visible = samples.slice(0, Math.max(1, shown));
    trailEl.setAttribute('points', visible.map((sample) => `${sample.x},${sample.y}`).join(' '));
    const tip = visible[visible.length - 1];
    cursorEl.setAttribute('cx', String(tip.x));
    cursorEl.setAttribute('cy', String(tip.y));
    show(cursorEl, true);
    cursorEl.classList.toggle('is-up', t > up.t);

    results.forEach((result, slot) => {
      const queen = queens[slot];
      if (!result) return;
      const released = t >= result.releaseT;
      releaseEls[slot].setAttribute('cx', String(result.releaseX));
      releaseEls[slot].setAttribute('cy', String(result.releaseY));
      show(releaseEls[slot], released);
      if (!released || result.weak) return;
      const frame = Math.floor((t - result.releaseT) / (SIMULATION_FRAME * 1000));
      const point = result.path[Math.min(result.path.length - 1, Math.max(0, frame))];
      placeAt(queen, point.x, point.y);
      if (frame >= result.path.length - 1) {
        restEls[slot].setAttribute('cx', String(result.restX));
        restEls[slot].setAttribute('cy', String(result.restY));
        restEls[slot].classList.toggle('is-hit', result.hit);
        show(restEls[slot], true);
      }
    });

    if (t < end) {
      raf = requestAnimationFrame(tick);
      return;
    }
    raf = 0;
    playEl.textContent = '▶ Again';
    if (autoplayEl.checked && index < throws.length - 1) {
      autoTimer = window.setTimeout(() => select(index + 1, true), 700);
    }
  };
  raf = requestAnimationFrame(tick);
}

function select(next: number, autoplay: boolean): void {
  if (throws.length === 0) return;
  index = Math.min(throws.length - 1, Math.max(0, next));
  stop();
  paintStill();
  paintCurrent();
  paintList();
  if (autoplay) play();
}

/** Something changed that alters the results: recompute and repaint. */
function refresh(): void {
  stop();
  paintStill();
  paintCurrent();
  paintSummary();
  paintList();
}

playEl.addEventListener('click', () => {
  if (raf) stop();
  else play();
});
$('prev').addEventListener('click', () => select(index - 1, true));
$('next').addEventListener('click', () => select(index + 1, true));

for (const button of modelButtons) {
  button.addEventListener('click', () => {
    model = (button.dataset.model as ThrowModel) ?? 'avg';
    for (const other of modelButtons) other.classList.toggle('is-active', other === button);
    refresh();
  });
}
for (const button of speedButtons) {
  button.addEventListener('click', () => {
    speed = Number(button.dataset.speed) || 1;
    for (const other of speedButtons) other.classList.toggle('is-active', other === button);
  });
}
compareEl.addEventListener('change', () => {
  compare = (compareEl.value || null) as ThrowModel | null;
  refresh();
});
onlineEl.addEventListener('change', refresh);
gamePhysicsEl.addEventListener('change', refresh);

window.addEventListener('keydown', (event) => {
  if (event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement) return;
  if (event.key === 'ArrowLeft') select(index - 1, true);
  else if (event.key === 'ArrowRight') select(index + 1, true);
  else if (event.key === ' ') {
    event.preventDefault();
    if (raf) stop();
    else play();
  } else return;
});

/* ------------------------------------------------------------------ *
 * sources
 * ------------------------------------------------------------------ */

const LOCAL_KEYS = {
  guided: 'arrowchess:measure:guided',
  blind: 'arrowchess:measure:blind',
  free: 'arrowchess:measure',
} as const;
type LocalSource = keyof typeof LOCAL_KEYS;

function readLocal(source: LocalSource): ReplayFile | null {
  try {
    const raw = window.localStorage.getItem(LOCAL_KEYS[source]);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as ReplayFile;
    return Array.isArray(parsed.throws) && parsed.throws.length > 0 ? parsed : null;
  } catch {
    return null;
  }
}

function setProblem(html: string | null): void {
  problemEl.hidden = html === null;
  problemEl.innerHTML = html ?? '';
}

function load(file: ReplayFile, label: string): void {
  setProblem(null);
  throws = (file.throws ?? []).filter(
    (record) => typeof record.from === 'number' && Array.isArray(record.samples) && record.up,
  );
  cache.clear();
  index = 0;
  const name = file.name ? ` · ${file.name}` : '';
  const protocols = [...new Set(throws.map((record) => record.protocol).filter(Boolean))].join(', ');
  sourceInfoEl.textContent = `${label}${name}: ${throws.length} throws${protocols ? ` (${protocols})` : ''}.`;
  refresh();
  paintCurrent();
}

function loadLocal(source: LocalSource): void {
  const file = readLocal(source);
  if (!file) {
    setProblem('No throws of this kind in this browser.');
    return;
  }
  const label = { guided: 'My test', blind: 'My blind test', free: 'My free throws' }[source];
  load(file, label);
}

for (const source of Object.keys(LOCAL_KEYS) as LocalSource[]) {
  const button = $<HTMLButtonElement>(`load${source[0].toUpperCase()}${source.slice(1)}`);
  const count = readLocal(source)?.throws?.length ?? 0;
  button.disabled = count === 0;
  if (count) button.textContent += ` (${count})`;
  button.addEventListener('click', () => loadLocal(source));
}

$<HTMLInputElement>('file').addEventListener('change', async (event) => {
  const input = event.target as HTMLInputElement;
  const picked = input.files?.[0];
  if (!picked) return;
  try {
    load(JSON.parse(await picked.text()) as ReplayFile, picked.name);
  } catch {
    setProblem('That file is not a throw export (JSON).');
  }
  input.value = '';
});

/** An uploaded measurement, via the admin download (session cookie, same origin). */
async function loadUploaded(id: string): Promise<void> {
  sourceInfoEl.textContent = `Loading measurement #${id} …`;
  const back = `${window.location.pathname}${window.location.search}`;
  const login = `/auth/github/login?next=${encodeURIComponent(back)}`;
  try {
    const response = await fetch(`/admin/measurements/${encodeURIComponent(id)}`, {
      credentials: 'same-origin',
      redirect: 'manual',
    });
    if (response.type === 'opaqueredirect' || response.status === 401) {
      sourceInfoEl.textContent = 'No throws loaded.';
      setProblem(`Measurement #${id} needs an admin login: <a href="${login}">log in with GitHub</a>.`);
      return;
    }
    if (response.status === 403) {
      sourceInfoEl.textContent = 'No throws loaded.';
      setProblem('This account has no admin rights.');
      return;
    }
    if (!response.ok) {
      sourceInfoEl.textContent = 'No throws loaded.';
      setProblem(`Measurement #${id} could not be loaded (${response.status}).`);
      return;
    }
    load((await response.json()) as ReplayFile, `Measurement #${id}`);
  } catch {
    sourceInfoEl.textContent = 'No throws loaded.';
    setProblem(`Measurement #${id} could not be loaded.`);
  }
}

const params = new URLSearchParams(window.location.search);
const wanted = params.get('id');
const local = params.get('local');
if (wanted && /^\d+$/.test(wanted)) {
  void loadUploaded(wanted);
} else if (local && local in LOCAL_KEYS) {
  loadLocal(local as LocalSource);
} else {
  const first = (Object.keys(LOCAL_KEYS) as LocalSource[]).find((source) => readLocal(source));
  if (first) loadLocal(first);
  else paintStill();
}
