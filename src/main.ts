import './style.css';
import {
  BALL_A_MAX_MAX,
  BALL_A_MAX_MIN,
  BALL_TAU_MAX,
  BALL_TAU_MIN,
  createReleaseModel,
  THROW_MODELS,
  type ReleaseModel,
} from './ball';
import { Band } from './band';
import {
  config,
  setBallAMax,
  setBallTau,
  setFriction,
  setHoldLimit,
  setHoldMs,
  setTargetStyle,
  setThrowModel,
} from './config';
import {
  Chess,
  fileOf,
  indexOf,
  rankOf,
  type Color,
  type Move,
  type PieceType,
} from './chess/engine';
import {
  FLING_MAX_SPEED,
  Flight,
  centerOf,
  clampImpulse,
  isThrow,
  trajectoryDistance,
} from './fling';

/** Pointer samples the legacy release model keeps (same as before). */
const LEGACY_MAX_SAMPLES = 12;

const GLYPH: Record<PieceType, string> = {
  k: '♚',
  q: '♛',
  r: '♜',
  b: '♝',
  n: '♞',
  p: '♟',
};

const COLOR_NAME: Record<Color, string> = { w: 'Weiß', b: 'Schwarz' };

const boardEl = document.getElementById('board')!;
boardEl.innerHTML = `
  <div class="squares"></div>
  <svg class="overlay band-layer" viewBox="0 0 8 8" aria-hidden="true"></svg>
  <div class="pieces"></div>
  <svg class="overlay" viewBox="0 0 8 8" aria-hidden="true">
    <g class="hints"></g>
    <g class="hold is-hidden">
      <rect class="hold-ring" rx="0.08" pathLength="100" />
    </g>
    <g class="trajectory is-hidden">
      <path class="trajectory-line" />
      <circle class="trajectory-dot" r="0.11" />
    </g>
    <g class="arrow is-hidden" data-state="free">
      <path class="arrow-line" />
      <polygon class="arrow-head" />
    </g>
  </svg>
`;

const squaresEl = boardEl.querySelector<HTMLDivElement>('.squares')!;
const piecesEl = boardEl.querySelector<HTMLDivElement>('.pieces')!;
const bandLayer = boardEl.querySelector<SVGSVGElement>('svg.band-layer')!;
/** Visible rubber band of the ball model (above the fields, below the piece). */
const band = new Band(bandLayer);
const hintsEl = boardEl.querySelector<SVGGElement>('.hints')!;
const holdEl = boardEl.querySelector<SVGGElement>('.hold')!;
const holdRing = boardEl.querySelector<SVGRectElement>('.hold-ring')!;
const trajectoryEl = boardEl.querySelector<SVGGElement>('.trajectory')!;
const trajectoryLine = boardEl.querySelector<SVGPathElement>('.trajectory-line')!;
const trajectoryDot = boardEl.querySelector<SVGCircleElement>('.trajectory-dot')!;
const arrowEl = boardEl.querySelector<SVGGElement>('.arrow')!;
const arrowLine = boardEl.querySelector<SVGPathElement>('.arrow-line')!;
const arrowHead = boardEl.querySelector<SVGPolygonElement>('.arrow-head')!;
const turnEl = document.getElementById('turn')!;
const statusEl = document.getElementById('statusText')!;
const statusWrap = document.querySelector<HTMLDivElement>('.status')!;
const resetEl = document.getElementById('reset')!;
const segButtons = [...document.querySelectorAll<HTMLButtonElement>('.seg button')];
const trayEl = document.getElementById('tray')!;
const frictionInput = document.getElementById('friction') as HTMLInputElement;
const holdLimitInput = document.getElementById('holdLimit') as HTMLInputElement;
const holdMsInput = document.getElementById('holdMs') as HTMLInputElement;
const holdOutput = document.getElementById('holdOut') as HTMLOutputElement;
const holdItem = holdLimitInput.closest('.tray-item') as HTMLElement;
const modelSelect = document.getElementById('throwModel') as HTMLSelectElement;
const ballTauInput = document.getElementById('ballTau') as HTMLInputElement;
const ballTauOutput = document.getElementById('tauOut') as HTMLOutputElement;
const ballTauItem = ballTauInput.closest('.tray-item') as HTMLElement;
const ballAMaxInput = document.getElementById('ballAMax') as HTMLInputElement;
const ballAMaxOutput = document.getElementById('aMaxOut') as HTMLOutputElement;
const ballAMaxItem = ballAMaxInput.closest('.tray-item') as HTMLElement;

const squareEls: HTMLDivElement[] = [];
for (let square = 0; square < 64; square++) {
  const div = document.createElement('div');
  div.className = `sq ${(fileOf(square) + rankOf(square)) % 2 === 0 ? 'light' : 'dark'}`;
  div.dataset.square = String(square);
  squaresEl.append(div);
  squareEls.push(div);
}

interface Selection {
  from: number;
  moves: Move[];
  pointerId: number | null;
  moved: boolean;
  downX: number;
  downY: number;
}

type ArrowState = 'legal' | 'illegal' | 'free';

const game = new Chess();
const startFen = new URLSearchParams(window.location.search).get('fen') ?? undefined;
if (startFen) game.loadFen(startFen);
const pieceEls = new Map<number, HTMLDivElement>();
let targets = new Map<number, Move[]>();
let selection: Selection | null = null;
let highlighted: number | null = null;
let floating: HTMLDivElement | null = null;
let lastPointer = { x: 0, y: 0 };

/* fling mode state */
let flung: {
  from: number;
  moves: Move[];
  el: HTMLDivElement;
  flight: Flight;
} | null = null;
let flungRaf = 0;
let flungLastT = 0;
let flingBusy = false;
let flingSeq = 0;
let holdTimer = 0;
let holdAnim: Animation | null = null;
/**
 * How the release of the current gesture becomes an impulse (`src/ball.ts`):
 * the ball on the rubber band, or the legacy straight line. Built on grab, so
 * the model cannot change mid-gesture.
 */
let releaseModel: ReleaseModel | null = null;
/** Frames for the ball model: it has to keep moving while the cursor rests. */
let heldRaf = 0;
const rectCache = { left: 0, top: 0, width: 1, height: 1 };

/** Cached board box: reading it on every pointer event would force layout each time. */
function refreshRect(): void {
  const rect = boardEl.getBoundingClientRect();
  rectCache.left = rect.left;
  rectCache.top = rect.top;
  rectCache.width = rect.width;
  rectCache.height = rect.height;
}

document.documentElement.classList.toggle('anim', config.animateMoves);

/* ------------------------------------------------------------------ *
 * pieces
 * ------------------------------------------------------------------ */

function place(el: HTMLDivElement, square: number): void {
  el.style.transform = `translate(${fileOf(square) * 100}%, ${rankOf(square) * 100}%)`;
}

function createPiece(type: PieceType, color: Color): HTMLDivElement {
  const el = document.createElement('div');
  el.className = 'piece';
  el.dataset.color = color;
  el.innerHTML = `<span>${GLYPH[type]}</span>`;
  return el;
}

function renderPosition(): void {
  piecesEl.replaceChildren();
  pieceEls.clear();
  for (let square = 0; square < 64; square++) {
    const piece = game.squares[square];
    if (!piece) continue;
    const el = createPiece(piece.type, piece.color);
    place(el, square);
    piecesEl.append(el);
    pieceEls.set(square, el);
  }
}

/* ------------------------------------------------------------------ *
 * arrow + hints
 * ------------------------------------------------------------------ */

let arrowVisible = false;
let flashTimer = 0;
let pendingPoint: { x: number; y: number } | null = null;
let frame = 0;

function showArrow(): void {
  if (arrowVisible) return;
  arrowVisible = true;
  arrowEl.classList.remove('is-hidden');
}

function hideArrow(): void {
  arrowVisible = false;
  arrowEl.classList.add('is-hidden');
}

/** Draws the arrow in board units (1 unit = one square), origin = centre of [from]. */
function drawArrow(from: number, tipX: number, tipY: number, state: ArrowState): void {
  const x0 = fileOf(from) + 0.5;
  const y0 = rankOf(from) + 0.5;
  const dx = tipX - x0;
  const dy = tipY - y0;
  const length = Math.hypot(dx, dy);

  if (length < 0.14) {
    hideArrow();
    return;
  }

  showArrow();
  arrowEl.dataset.state = state;

  const ux = dx / length;
  const uy = dy / length;
  const headLength = Math.min(0.5, Math.max(0.2, length * 0.42));
  const headHalf = Math.min(0.27, 0.12 + headLength * 0.3);
  const tailInset = Math.min(0.33, length * 0.34);

  const startX = x0 + ux * tailInset;
  const startY = y0 + uy * tailInset;
  const baseX = tipX - ux * headLength;
  const baseY = tipY - uy * headLength;

  arrowLine.setAttribute('d', `M${startX} ${startY}L${baseX} ${baseY}`);
  arrowHead.setAttribute(
    'points',
    `${tipX},${tipY} ${baseX - uy * headHalf},${baseY + ux * headHalf} ${baseX + uy * headHalf},${baseY - ux * headHalf}`,
  );
}

function boardUnits(clientX: number, clientY: number): { x: number; y: number; square: number | null } {
  const x = ((clientX - rectCache.left) / rectCache.width) * 8;
  const y = ((clientY - rectCache.top) / rectCache.height) * 8;
  const file = Math.floor(x);
  const rank = Math.floor(y);
  const inside = file >= 0 && file < 8 && rank >= 0 && rank < 8;
  return { x, y, square: inside ? rank * 8 + file : null };
}

function updatePointer(clientX: number, clientY: number): void {
  if (!selection) return;

  if (config.target === 'fling') {
    updateFlingAim(clientX, clientY);
    return;
  }

  if (config.target === 'piece') {
    followCursorWithPiece(clientX, clientY);
    return;
  }

  const { x, y, square } = boardUnits(clientX, clientY);
  const legal = square !== null && selection.moves.some((move) => move.to === square);

  if (config.target === 'arrow') {
    if (square === null) {
      drawArrow(selection.from, x, y, 'free');
    } else if (legal) {
      // magnetic: snap the tip to the centre of the square you would land on
      drawArrow(selection.from, fileOf(square) + 0.5, rankOf(square) + 0.5, 'legal');
    } else if (square === selection.from) {
      hideArrow();
    } else {
      // red only when the pointer clearly sits on something you cannot move to,
      // so that merely passing over the board does not flicker red
      drawArrow(selection.from, x, y, game.squares[square] ? 'illegal' : 'free');
    }
    return;
  }

  // highlight mode: nothing follows the cursor, only a legal target field lights up
  if (square !== null && legal) setHighlight(square);
  else setHighlight(null);
}

function setHighlight(square: number | null): void {
  if (highlighted !== null && highlighted !== square) {
    squareEls[highlighted].classList.remove('target');
  }
  highlighted = square;
  if (square !== null) squareEls[square].classList.add('target');
}

/** Hand cursor over pieces you can pick up, grabbing while a drag is active. */
function updateCursor(clientX: number, clientY: number): void {
  const { square } = boardUnits(clientX, clientY);
  let cursor = 'default';

  if (selection) {
    if (selection.pointerId !== null) {
      cursor = 'grabbing';
    } else if (square !== null && game.squares[square]?.color === game.turn) {
      cursor = 'pointer';
    } else if (square !== null && selection.moves.some((move) => move.to === square)) {
      cursor = 'pointer';
    }
  } else if (square !== null) {
    const piece = game.squares[square];
    if (piece && piece.color === game.turn && movesFrom(square).length > 0) cursor = 'grab';
  }

  boardEl.style.cursor = cursor;
}

/** Lichess-style: the piece itself follows the cursor (available as target=piece). */
function followCursorWithPiece(clientX: number, clientY: number): void {
  if (!selection || !selection.moved) return;
  const el = ensureFloating();
  if (!el) return;
  const { x, y } = boardUnits(clientX, clientY);
  positionAt(el, x, y);
}

/** The free moving piece (called lazily so a very fast gesture still gets one). */
function ensureFloating(): HTMLDivElement | null {
  if (floating) return floating;
  if (!selection) return null;
  const source = pieceEls.get(selection.from);
  if (!source) return null;
  floating = source.cloneNode(true) as HTMLDivElement;
  floating.classList.remove('ghost');
  floating.classList.add('floating');
  floating.style.transform = '';
  boardEl.append(floating);
  return floating;
}

/** Places a piece with its centre at (x, y), given in board units. */
function positionAt(el: HTMLDivElement, x: number, y: number): void {
  el.style.transform = `translate(${(x - 0.5) * 100}%, ${(y - 0.5) * 100}%) scale(1.04)`;
}

/* ------------------------------------------------------------------ *
 * fling mode: wipe across the board and the piece is thrown
 *
 * `releaseModel` (src/ball.ts) decides where the held piece is drawn and which
 * impulse a release yields: the ball on the dashed rubber band (default) or the
 * legacy pointer speed of the last ~110 ms. Both return the velocity unclamped,
 * `clampImpulse` caps it at FLING_MAX_SPEED as before.
 * ------------------------------------------------------------------ */

/**
 * Ball model: advance the simulation and draw the piece where the ball is (not
 * where the cursor is), so the lag and the swing are visible. The rubber band to
 * the target is drawn in the same frame, hiding at once once the pointer is up.
 */
function startHeldLoop(): void {
  if (heldRaf || !releaseModel) return;
  const tick = (): void => {
    heldRaf = 0;
    const model = releaseModel;
    const active = selection;
    if (!model || !active || flingBusy) return;
    model.advance(performance.now());
    if (active.pointerId === null) band.hide();
    else band.update(model, FLING_MAX_SPEED);
    if (model.kind === 'ball') {
      const el = pieceEls.get(active.from);
      if (el) {
        const position = model.position;
        positionAt(el, position.x, position.y);
      }
    }
    updateFlingAim(lastPointer.x, lastPointer.y);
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

function showTrajectory(from: number, vx: number, vy: number): void {
  const speed = Math.hypot(vx, vy);
  const distance = trajectoryDistance(speed, config.friction);
  if (distance < 0.1) {
    hideTrajectory();
    return;
  }
  const x0 = fileOf(from) + 0.5;
  const y0 = rankOf(from) + 0.5;
  const x1 = x0 + (vx / speed) * distance;
  const y1 = y0 + (vy / speed) * distance;
  trajectoryLine.setAttribute('d', `M${x0} ${y0}L${x1} ${y1}`);
  trajectoryDot.setAttribute('cx', String(x1));
  trajectoryDot.setAttribute('cy', String(y1));
  trajectoryEl.classList.remove('is-hidden');
}

function hideTrajectory(): void {
  trajectoryEl.classList.add('is-hidden');
}

/* hold limit: the piece throws itself if you keep it too long */

function clearHold(): void {
  if (holdTimer) {
    window.clearTimeout(holdTimer);
    holdTimer = 0;
  }
  holdAnim?.cancel();
  holdAnim = null;
  holdEl.classList.add('is-hidden');
}

function armHold(): void {
  clearHold();
  if (!selection || !config.holdLimit) return;

  holdRing.setAttribute('x', String(fileOf(selection.from) + 0.07));
  holdRing.setAttribute('y', String(rankOf(selection.from) + 0.07));
  holdRing.setAttribute('width', '0.86');
  holdRing.setAttribute('height', '0.86');
  holdEl.classList.remove('is-hidden');
  holdAnim = holdRing.animate(
    [{ strokeDashoffset: '0' }, { strokeDashoffset: '100' }],
    { duration: config.holdMs, easing: 'linear', fill: 'forwards' },
  );
  holdTimer = window.setTimeout(autoRelease, config.holdMs);
}

function autoRelease(): void {
  holdTimer = 0;
  clearHold();
  if (!selection) return;

  // the pointer is still down: detach it so the later pointerup does nothing
  const pointerId = selection.pointerId;
  selection.pointerId = null;
  if (pointerId !== null && boardEl.hasPointerCapture(pointerId)) {
    boardEl.releasePointerCapture(pointerId);
  }
  startFling();
}

/** While dragging: show the field under the cursor (slow) or the throw preview (fast). */
function updateFlingAim(clientX: number, clientY: number): void {
  const model = releaseModel;
  if (!selection || !model) return;
  model.advance(performance.now());
  // the same cap as the throw, so the preview cannot promise more than the
  // physics allows
  const { vx, vy, speed } = clampImpulse(model.velocity.vx, model.velocity.vy);
  const { square } = boardUnits(clientX, clientY);

  if (!isThrow(speed)) {
    hideTrajectory();
    const legal = square !== null && selection.moves.some((move) => move.to === square);
    setHighlight(legal ? square : null);
    return;
  }

  setHighlight(null);
  showTrajectory(selection.from, vx, vy);
}

function startFling(): void {
  if (!selection) return;
  clearHold();
  stopHeldLoop();
  // the release removes the band at once, not on the next frame
  band.hide();
  const now = performance.now();
  const raw = releaseModel?.release(now) ?? { vx: 0, vy: 0, speed: 0 };
  releaseModel = null;
  const { vx, vy, speed } = clampImpulse(raw.vx, raw.vy);
  hideTrajectory();

  // a slow drag is just a normal drop onto the field under the cursor
  if (!isThrow(speed)) {
    const { square } = boardUnits(lastPointer.x, lastPointer.y);
    const move = square === null ? null : pickMove(selection.moves, square);
    if (move) commit(move);
    else clearSelection();
    return;
  }

  const from = selection.from;
  const el = pieceEls.get(from);
  const mover = game.squares[from];
  if (!el || !mover) {
    clearSelection();
    return;
  }

  // the piece stays where it is and is thrown from there (the ball may have
  // been drawn somewhere else meanwhile)
  el.classList.remove('ghost');
  el.classList.add('airborne');
  el.style.transition = 'none';
  place(el, from);

  flung = {
    from,
    moves: selection.moves,
    el,
    flight: new Flight({
      from,
      vx,
      vy,
      friction: config.friction,
      targets: selection.moves.map((move) => move.to),
      occupants: game.squares.map((piece) => (piece ? piece.color : null)),
      moverColor: mover.color,
    }),
  };
  flingBusy = true;
  flungLastT = performance.now();
  flungRaf = requestAnimationFrame(stepFling);
}

function stepFling(now: number): void {
  const f = flung;
  if (!f) return;
  flungRaf = 0;

  const dt = Math.min(0.05, Math.max(0, (now - flungLastT) / 1000));
  flungLastT = now;

  // the shared physics decides where the throw ends: capture, wall block or miss
  const outcome = f.flight.step(dt);

  if (!outcome) {
    positionAt(f.el, f.flight.x, f.flight.y);
    flungRaf = requestAnimationFrame(stepFling);
    return;
  }

  const move = outcome.kind === 'move' ? pickMove(f.moves, outcome.to) : null;
  if (move) settleFling(f, move);
  else returnHome(f.el, f.from);
}

function settleFling(f: NonNullable<typeof flung>, move: Move): void {
  if (flungRaf) {
    cancelAnimationFrame(flungRaf);
    flungRaf = 0;
  }
  flung = null;
  const seq = ++flingSeq;
  f.el.style.transition = 'transform 80ms cubic-bezier(0.2, 0.7, 0.3, 1)';
  positionAt(f.el, fileOf(move.to) + 0.5, rankOf(move.to) + 0.5);
  window.setTimeout(() => {
    if (seq !== flingSeq) return;
    flingBusy = false;
    f.el.style.transition = '';
    f.el.classList.remove('airborne');
    commit(move);
  }, 80);
}

function returnHome(el: HTMLDivElement, from: number): void {
  if (flungRaf) {
    cancelAnimationFrame(flungRaf);
    flungRaf = 0;
  }
  flung = null;
  const seq = ++flingSeq;
  el.style.transition = 'transform 190ms cubic-bezier(0.4, 0, 0.2, 1)';
  positionAt(el, fileOf(from) + 0.5, rankOf(from) + 0.5);
  window.setTimeout(() => {
    if (seq !== flingSeq) return;
    flingBusy = false;
    el.style.transition = '';
    el.classList.remove('airborne');
    place(el, from);
    clearSelection();
  }, 190);
}

function removeFloating(): void {
  floating?.remove();
  floating = null;
}

function scheduleUpdate(clientX: number, clientY: number): void {
  pendingPoint = { x: clientX, y: clientY };
  if (frame) return;
  frame = requestAnimationFrame(() => {
    frame = 0;
    const point = pendingPoint;
    pendingPoint = null;
    if (point) updatePointer(point.x, point.y);
  });
}

function drawHints(moves: Move[]): void {
  const seen = new Set<number>();
  const frag = document.createDocumentFragment();
  for (const move of moves) {
    if (seen.has(move.to)) continue;
    seen.add(move.to);
    const cx = fileOf(move.to) + 0.5;
    const cy = rankOf(move.to) + 0.5;
    const el = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
    el.setAttribute('cx', String(cx));
    el.setAttribute('cy', String(cy));
    el.setAttribute('r', move.captured ? '0.435' : '0.14');
    el.setAttribute('class', move.captured ? 'hint-capture' : 'hint-dot');
    frag.append(el);
  }
  hintsEl.replaceChildren(frag);
}

/* ------------------------------------------------------------------ *
 * selection
 * ------------------------------------------------------------------ */

function movesFrom(square: number): Move[] {
  return targets.get(square) ?? [];
}

function pickMove(moves: Move[], square: number): Move | null {
  const candidates = moves.filter((move) => move.to === square);
  if (candidates.length === 0) return null;
  return candidates.find((move) => move.promotion === 'q') ?? candidates[0];
}

function startSelection(square: number, event: PointerEvent): void {
  window.clearTimeout(flashTimer);
  lastPointer = { x: event.clientX, y: event.clientY };
  const moves = movesFrom(square);
  if (moves.length === 0) return;

  selection = {
    from: square,
    moves,
    pointerId: event.pointerId,
    moved: false,
    downX: event.clientX,
    downY: event.clientY,
  };

  boardEl.setPointerCapture(event.pointerId);
  squareEls[square].classList.add('origin');
  pieceEls.get(square)?.classList.add('ghost');
  if (config.showMoveHints) drawHints(moves);
  hideArrow();
  hideTrajectory();
  armHold();
  // Both release models start at the piece: the cursor may sit anywhere on the
  // square, the grab offset keeps the ball from jumping to it.
  releaseModel = null;
  if (config.target === 'fling') {
    const start = boardUnits(event.clientX, event.clientY);
    releaseModel = createReleaseModel(config.model, {
      tauMs: config.ballTau,
      aMax: config.ballAMax,
      maxSamples: LEGACY_MAX_SAMPLES,
    });
    releaseModel.grab(performance.now(), centerOf(square), { x: start.x, y: start.y });
    startHeldLoop();
  }
}

function clearSelection(): void {
  if (!selection) return;
  if (flungRaf) {
    cancelAnimationFrame(flungRaf);
    flungRaf = 0;
  }
  flung = null;
  flingBusy = false;
  flingSeq += 1;
  stopHeldLoop();
  releaseModel = null;
  band.hide();
  const { from, pointerId } = selection;
  if (pointerId !== null && boardEl.hasPointerCapture(pointerId)) {
    boardEl.releasePointerCapture(pointerId);
  }
  squareEls[from].classList.remove('origin');
  const held = pieceEls.get(from);
  if (held) {
    // the ball model draws the held piece off its square; put it back
    place(held, from);
    held.classList.remove('ghost');
  }
  hintsEl.replaceChildren();
  setHighlight(null);
  hideTrajectory();
  clearHold();
  removeFloating();
  selection = null;
  hideArrow();
  updateCursor(lastPointer.x, lastPointer.y);
}

/* ------------------------------------------------------------------ *
 * moves
 * ------------------------------------------------------------------ */

function commit(move: Move): void {
  const capturedSquare = move.enPassant
    ? indexOf(fileOf(move.to), rankOf(move.from))
    : move.to;
  const mover = pieceEls.get(move.from);
  const victim = pieceEls.get(capturedSquare);
  const snapped = floating !== null;

  clearSelection();

  if (victim && victim !== mover) {
    if (config.animateMoves) {
      victim.classList.add('captured');
      window.setTimeout(() => victim.remove(), 150);
    } else {
      victim.remove();
    }
    pieceEls.delete(capturedSquare);
  }

  if (mover) {
    // when the piece already followed the cursor, do not slide it again
    if (snapped) {
      mover.classList.add('no-anim');
      requestAnimationFrame(() => mover.classList.remove('no-anim'));
    }
    place(mover, move.to);
    pieceEls.delete(move.from);
    pieceEls.set(move.to, mover);
    if (move.promotion) {
      const glyph = mover.querySelector('span');
      if (glyph) glyph.textContent = GLYPH[move.promotion];
    }
  }

  if (move.castle) {
    const rank = rankOf(move.from);
    const rookFrom = move.castle === 'k' ? indexOf(7, rank) : indexOf(0, rank);
    const rookTo = move.castle === 'k' ? indexOf(5, rank) : indexOf(3, rank);
    const rook = pieceEls.get(rookFrom);
    if (rook) {
      place(rook, rookTo);
      pieceEls.delete(rookFrom);
      pieceEls.set(rookTo, rook);
    }
  }

  game.makeMove(move);
  targets = groupMoves(game.legalMoves());

  if (config.target === 'arrow') {
    // the arrow stays for a blink at the target centre, then fades out
    drawArrow(move.from, fileOf(move.to) + 0.5, rankOf(move.to) + 0.5, 'legal');
    flashTimer = window.setTimeout(hideArrow, 110);
  }

  if (config.animateMoves) {
    squareEls[move.to].classList.add('landed');
    window.setTimeout(() => squareEls[move.to].classList.remove('landed'), 340);
  }

  paintSquares();
  updateStatus();
  updateCursor(lastPointer.x, lastPointer.y);
}

function groupMoves(moves: Move[]): Map<number, Move[]> {
  const map = new Map<number, Move[]>();
  for (const move of moves) {
    const list = map.get(move.from);
    if (list) list.push(move);
    else map.set(move.from, [move]);
  }
  return map;
}

/* ------------------------------------------------------------------ *
 * chrome
 * ------------------------------------------------------------------ */

function paintSquares(): void {
  for (const el of squareEls) el.classList.remove('last-move', 'in-check');
  const last = game.lastMove();
  if (last) {
    squareEls[last.from].classList.add('last-move');
    squareEls[last.to].classList.add('last-move');
  }
  if (game.inCheck()) {
    const king = game.kingSquare(game.turn);
    if (king >= 0) squareEls[king].classList.add('in-check');
  }
}

function updateStatus(): void {
  const turn = game.turn;
  turnEl.dataset.color = turn;
  const check = game.inCheck();
  statusWrap.classList.toggle('is-check', check && !game.isCheckmate);

  if (game.isCheckmate) {
    statusEl.textContent = `Schachmatt – ${COLOR_NAME[turn === 'w' ? 'b' : 'w']} gewinnt`;
  } else if (game.isStalemate) {
    statusEl.textContent = 'Patt – remis';
  } else if (check) {
    statusEl.textContent = `Schach – ${COLOR_NAME[turn]} am Zug`;
  } else {
    statusEl.textContent = `${COLOR_NAME[turn]} am Zug`;
  }
}

function reset(): void {
  clearSelection();
  game.loadFen(startFen);
  targets = groupMoves(game.legalMoves());
  renderPosition();
  paintSquares();
  updateStatus();
  updateCursor(lastPointer.x, lastPointer.y);
}

/* ------------------------------------------------------------------ *
 * pointer wiring
 * ------------------------------------------------------------------ */

function onPointerDown(event: PointerEvent): void {
  if (flingBusy) return;
  refreshRect();
  if (event.pointerType === 'mouse' && event.button !== 0) return;
  const { square } = boardUnits(event.clientX, event.clientY);
  if (square === null) return;
  event.preventDefault();

  const piece = game.squares[square];

  if (selection) {
    const move = pickMove(selection.moves, square);
    if (move) {
      commit(move);
      return;
    }
    if (square === selection.from) {
      clearSelection();
      return;
    }
    const switching = piece && piece.color === game.turn;
    clearSelection();
    if (switching) startSelection(square, event);
    return;
  }

  if (piece && piece.color === game.turn) startSelection(square, event);
}

function onPointerMove(event: PointerEvent): void {
  lastPointer = { x: event.clientX, y: event.clientY };
  updateCursor(event.clientX, event.clientY);

  if (
    config.target === 'fling' &&
    selection &&
    selection.pointerId === event.pointerId &&
    !flingBusy
  ) {
    // hand every raw pointer event to the release model (not the rAF-throttled
    // one) so the ball follows the cursor and the legacy speed stays accurate
    const { x, y } = boardUnits(event.clientX, event.clientY);
    releaseModel?.pull(performance.now(), { x, y });
  }

  if (!selection || flingBusy) return;
  if (selection.pointerId !== null) {
    if (selection.pointerId !== event.pointerId) return;
    if (!selection.moved) {
      const dx = event.clientX - selection.downX;
      const dy = event.clientY - selection.downY;
      if (Math.hypot(dx, dy) > 4) selection.moved = true;
    }
  }
  scheduleUpdate(event.clientX, event.clientY);
}

function onPointerUp(event: PointerEvent): void {
  if (!selection || selection.pointerId !== event.pointerId) return;
  lastPointer = { x: event.clientX, y: event.clientY };
  const drag = selection.moved;
  selection.pointerId = null;
  if (boardEl.hasPointerCapture(event.pointerId)) boardEl.releasePointerCapture(event.pointerId);

  if (!drag) return; // click-select: keep the piece selected, the next click moves it

  if (config.target === 'fling') {
    startFling();
    return;
  }

  const { square } = boardUnits(event.clientX, event.clientY);
  const move = square === null ? null : pickMove(selection.moves, square);
  if (move) commit(move);
  else clearSelection();
}

function onPointerCancel(): void {
  clearSelection();
}

boardEl.addEventListener('pointerdown', onPointerDown);
boardEl.addEventListener('pointermove', onPointerMove);
boardEl.addEventListener('pointerup', onPointerUp);
boardEl.addEventListener('pointercancel', onPointerCancel);
boardEl.addEventListener('pointerleave', () => {
  if (!selection) boardEl.style.cursor = 'default';
});
boardEl.addEventListener('contextmenu', (event) => {
  // right click = abort, no need to put the piece back anywhere
  event.preventDefault();
  clearSelection();
});
window.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') clearSelection();
});
resetEl.addEventListener('click', reset);

function paintControls(): void {
  const fling = config.target === 'fling';
  const active = fling ? 'fling' : 'highlight';
  for (const button of segButtons) {
    button.classList.toggle('is-active', button.dataset.target === active);
  }

  trayEl.hidden = !fling;
  document.documentElement.classList.toggle('fling', fling);

  frictionInput.value = String(Math.round(config.friction * 100));
  holdLimitInput.checked = config.holdLimit;
  holdMsInput.value = String(config.holdMs);
  holdMsInput.disabled = !config.holdLimit;
  holdItem.classList.toggle('is-off', !config.holdLimit);
  holdOutput.textContent = `${(config.holdMs / 1000).toFixed(2).replace('.', ',')} s`;

  const ball = config.model === 'ball';
  modelSelect.value = config.model;
  ballTauInput.min = String(BALL_TAU_MIN);
  ballTauInput.max = String(BALL_TAU_MAX);
  ballTauInput.value = String(config.ballTau);
  ballTauInput.disabled = !ball;
  ballTauItem.classList.toggle('is-off', !ball);
  ballTauOutput.textContent = `${config.ballTau} ms`;
  ballAMaxInput.min = String(BALL_A_MAX_MIN);
  ballAMaxInput.max = String(BALL_A_MAX_MAX);
  ballAMaxInput.value = String(config.ballAMax);
  ballAMaxInput.disabled = !ball;
  ballAMaxItem.classList.toggle('is-off', !ball);
  ballAMaxOutput.textContent = String(config.ballAMax);
}

for (const button of segButtons) {
  button.addEventListener('click', () => {
    setTargetStyle(button.dataset.target === 'fling' ? 'fling' : 'highlight');
    clearSelection();
    paintControls();
  });
}

frictionInput.addEventListener('input', () => {
  setFriction(Number(frictionInput.value) / 100);
});

holdLimitInput.addEventListener('change', () => {
  setHoldLimit(holdLimitInput.checked);
  paintControls();
  if (config.holdLimit) armHold();
  else clearHold();
});

holdMsInput.addEventListener('input', () => {
  setHoldMs(Number(holdMsInput.value));
  paintControls();
  if (config.holdLimit) armHold();
});

modelSelect.addEventListener('change', () => {
  const next = THROW_MODELS.find((model) => model === modelSelect.value);
  if (next) setThrowModel(next);
  clearSelection();
  paintControls();
});

ballTauInput.addEventListener('input', () => {
  setBallTau(Number(ballTauInput.value));
  paintControls();
});

ballAMaxInput.addEventListener('input', () => {
  setBallAMax(Number(ballAMaxInput.value));
  paintControls();
});

paintControls();
refreshRect();
window.addEventListener('resize', refreshRect);

targets = groupMoves(game.legalMoves());
renderPosition();
paintSquares();
updateStatus();
