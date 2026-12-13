/**
 * Board for the multiplayer page: same markup, classes and glyph pieces as the
 * single-player board in `src/main.ts`, but every move is decided by the
 * server. The client only animates the shared physics from `src/fling.ts`.
 */

import {
  Chess,
  fileOf,
  rankOf,
  type Color,
  type Move,
  type PieceType,
} from '../chess/engine';
import { createReleaseModel, gestureLimitFor, releaseDeadlineFor, type ReleaseModel } from '../ball';
import { Band } from '../band';
import { config } from '../config';
import {
  FLING_MAX_SPEED,
  Flight,
  centerOf,
  clampImpulse,
  isThrow,
  trajectoryDistance,
  type BarrierLine,
  type FlightOutcome,
} from '../fling';

/**
 * Pointer samples the legacy release model keeps. Same number as the old
 * `this.samples` buffer, so `legacy` behaves exactly as before.
 */
const LEGACY_MAX_SAMPLES = 12;

const GLYPH: Record<PieceType, string> = {
  k: '♚',
  q: '♛',
  r: '♜',
  b: '♝',
  n: '♞',
  p: '♟',
};

export interface BoardLast {
  from: number;
  to: number | null;
  vx: number;
  vy: number;
  thrown: boolean;
}

export interface BoardOptions {
  /** Draw dots / rings on every legal destination while a piece is picked up. */
  showHints?: boolean;
  /** Coulomb friction for local and remote flights; defaults to ONLINE_FRICTION. */
  friction?: number;
  /**
   * Multiplier for the release impulse and the trajectory preview. Called on
   * every use, so a factor that grows with the turn clock keeps rising while
   * the player holds/aims (sandbox). The online page has no factor.
   */
  factor?: () => number;
  /**
   * Maximum length of the drag gesture, in fields. When the pointer has
   * travelled this far the piece is released automatically — like a bowling
   * ball slipping out of the hand. The flight afterwards is not limited.
   */
  maxGesture?: () => number;
  /** Live gesture length while dragging (`null` when nothing is held). */
  onGesture?: (used: number | null) => void;
  /** A begun fling is released automatically after this many ms (0 = never). */
  flingDeadlineMs?: number;
}

export interface BoardHooks {
  /** The player released with enough speed: send the impulse. */
  onThrow(from: number, vx: number, vy: number): void;
  /**
   * The player dropped the piece precisely onto a field. Omit it for a
   * throw-only board (the sandbox); precise moves are then refused.
   */
  onDrop?(from: number, to: number): void;
  /** A precise move was attempted on a throw-only board. */
  onDropBlocked?(): void;
  /** May the player move pieces of this color right now? */
  canMove(color: Color): boolean;
  /** May the player draw a barrier right now (they are the defender)? */
  canDrawBarrier?(): boolean;
  /** A barrier was drawn and released. */
  onBarrier?(barrier: BarrierLine): void;
  /** A flight just bounced off a barrier: reveal it to the thrower. */
  onBarrierHit?(): void;
}

interface Selection {
  from: number;
  moves: Move[];
  pointerId: number | null;
  moved: boolean;
  downX: number;
  downY: number;
  /** Pointer path since pointerdown, in board fields. */
  path: number;
  /** Last pointer position in board units, for the path length. */
  lastUnitX: number;
  lastUnitY: number;
}

interface Flying {
  from: number;
  el: HTMLDivElement;
  flight: Flight;
  raf: number;
  lastT: number;
  done: (outcome: FlightOutcome) => void;
}

export interface RenderOverrides {
  /** Do not draw the piece on this square (the flying one will arrive). */
  hide?: number;
  /** Draw this piece even though the FEN has no piece here. */
  show?: { square: number; type: PieceType; color: Color };
}

/** Friction is fixed online so client and server animate the same path. */
export const ONLINE_FRICTION = 0.1;

export class Board {
  readonly el: HTMLDivElement;

  game = new Chess();

  private hooks: BoardHooks;
  private showHints: boolean;
  private preview = false;
  private friction: number;
  private factor: (() => number) | null;
  private maxGesture: (() => number) | null;
  private onGesture: ((used: number | null) => void) | null;
  private aimRaf = 0;
  private squaresEl: HTMLDivElement;
  private piecesEl: HTMLDivElement;
  private hintsEl: SVGGElement;
  private overlayEl: SVGSVGElement;
  /** Rubber band of the ball model: its own SVG below the pieces. */
  private bandSvg: SVGSVGElement;
  private band: Band;
  private flippedView = false;
  private trajectoryEl: SVGGElement;
  private trajectoryLine: SVGPathElement;
  private trajectoryDot: SVGCircleElement;
  private barriersEl: SVGGElement;
  private barrierPreviewEl: SVGLineElement;
  private barriers: readonly BarrierLine[] = [];
  /** The thrower only sees a barrier once he has thrown: hidden while aiming. */
  private barriersVisible = true;
  private barrierDrag: { pointerId: number; sx: number; sy: number; ex: number; ey: number } | null =
    null;
  private flingDeadlineMs: number;
  private deadlineTimer = 0;
  private squareEls: HTMLDivElement[] = [];
  private pieceEls = new Map<number, HTMLDivElement>();
  private targets = new Map<number, Move[]>();
  private selection: Selection | null = null;
  private highlighted: number | null = null;
  private hovered: number | null = null;
  private flying: Flying | null = null;
  /**
   * The release model of the current gesture (`ball` or `legacy`, see
   * `src/ball.ts`). Created on pointerdown from `config`, so the model of a
   * gesture cannot change while the piece is held.
   */
  private releaseModel: ReleaseModel | null = null;
  private rect = { left: 0, top: 0, width: 1, height: 1 };
  private lastPointer = { x: 0, y: 0 };
  private raf = 0;
  private pendingPoint: { x: number; y: number } | null = null;

  constructor(root: HTMLDivElement, hooks: BoardHooks, options: BoardOptions = {}) {
    this.el = root;
    this.hooks = hooks;
    this.showHints = options.showHints ?? true;
    this.friction = options.friction ?? ONLINE_FRICTION;
    this.factor = options.factor ?? null;
    this.maxGesture = options.maxGesture ?? null;
    this.onGesture = options.onGesture ?? null;
    this.flingDeadlineMs = options.flingDeadlineMs ?? 0;
    root.innerHTML = `
      <div class="squares"></div>
      <svg class="overlay band-layer" viewBox="0 0 8 8" aria-hidden="true"></svg>
      <div class="pieces"></div>
      <svg class="overlay" viewBox="0 0 8 8" aria-hidden="true">
        <g class="hints"></g>
        <g class="barriers"></g>
        <line class="barrier-preview is-hidden" />
        <g class="trajectory is-hidden">
          <path class="trajectory-line" />
          <circle class="trajectory-dot" r="0.11" />
        </g>
      </svg>
    `;
    this.squaresEl = root.querySelector<HTMLDivElement>('.squares')!;
    this.piecesEl = root.querySelector<HTMLDivElement>('.pieces')!;
    this.hintsEl = root.querySelector<SVGGElement>('.hints')!;
    this.overlayEl = root.querySelector<SVGSVGElement>('svg.overlay:not(.band-layer)')!;
    this.bandSvg = root.querySelector<SVGSVGElement>('svg.band-layer')!;
    this.band = new Band(this.bandSvg);
    this.trajectoryEl = root.querySelector<SVGGElement>('.trajectory')!;
    this.trajectoryLine = root.querySelector<SVGPathElement>('.trajectory-line')!;
    this.trajectoryDot = root.querySelector<SVGCircleElement>('.trajectory-dot')!;
    this.barriersEl = root.querySelector<SVGGElement>('.barriers')!;
    this.barrierPreviewEl = root.querySelector<SVGLineElement>('.barrier-preview')!;

    for (let square = 0; square < 64; square++) {
      const div = document.createElement('div');
      div.className = `sq ${(fileOf(square) + rankOf(square)) % 2 === 0 ? 'light' : 'dark'}`;
      div.dataset.square = String(square);
      this.squaresEl.append(div);
      this.squareEls.push(div);
    }

    root.addEventListener('pointerdown', (event) => this.onPointerDown(event));
    root.addEventListener('pointermove', (event) => this.onPointerMove(event));
    root.addEventListener('pointerup', (event) => this.onPointerUp(event));
    root.addEventListener('pointercancel', () => {
      this.clearSelection();
      this.barrierDrag = null;
      this.barrierPreviewEl.classList.add('is-hidden');
    });
    root.addEventListener('contextmenu', (event) => {
      event.preventDefault();
      this.clearSelection();
    });
    root.addEventListener('pointerleave', () => {
      if (!this.selection) root.style.cursor = 'default';
    });
    window.addEventListener('keydown', (event) => {
      if (event.key === 'Escape') this.clearSelection();
    });
    window.addEventListener('resize', () => this.refreshRect());
    this.refreshRect();
  }

  get busy(): boolean {
    return this.flying !== null;
  }

  /** True when the board is drawn from Black's side. */
  get flipped(): boolean {
    return this.flippedView;
  }

  /**
   * Show the board from Black's side: squares and pieces are turned by 180°
   * (the glyphs stay upright), the pointer is mapped back to the real square.
   */
  setFlipped(flipped: boolean): void {
    if (this.flippedView === flipped) return;
    this.flippedView = flipped;
    this.squaresEl.classList.toggle('is-flipped', flipped);
    this.piecesEl.classList.toggle('is-flipped', flipped);
    this.overlayEl.classList.toggle('is-flipped', flipped);
    this.bandSvg.classList.toggle('is-flipped', flipped);
    this.clearSelection();
  }

  /** Friction for the next flight and the trajectory preview (0 = ice, 1 = concrete). */
  setFriction(friction: number): void {
    this.friction = Math.min(1, Math.max(0, friction));
  }

  /** Drops an active selection without moving (turn timeout in the sandbox). */
  cancel(): void {
    this.clearSelection();
  }

  /** Draw move hints on pick-up (sandbox). */
  setShowHints(show: boolean): void {
    this.showHints = show;
    if (!show) this.clearHints();
  }

  /** Barrier lines of the current turn. */
  setBarriers(barriers: readonly BarrierLine[]): void {
    this.barriers = barriers;
    this.barriersEl.replaceChildren();
    this.barriersEl.classList.toggle('is-hidden', !this.barriersVisible);
    for (const barrier of barriers) {
      const line = document.createElementNS('http://www.w3.org/2000/svg', 'line');
      line.setAttribute('class', 'barrier');
      line.setAttribute('x1', String(barrier.x1));
      line.setAttribute('y1', String(barrier.y1));
      line.setAttribute('x2', String(barrier.x2));
      line.setAttribute('y2', String(barrier.y2));
      this.barriersEl.append(line);
    }
  }

  /** Shows or hides the barrier lines without changing the physics. */
  setBarrierVisible(visible: boolean): void {
    this.barriersVisible = visible;
    this.barriersEl.classList.toggle('is-hidden', !visible);
  }

  private updateBarrierPreview(): void {
    const drag = this.barrierDrag;
    if (!drag) return;
    const snapped = snapBarrier(drag.sx, drag.sy, drag.ex, drag.ey);
    if (!snapped) {
      this.barrierPreviewEl.classList.add('is-hidden');
      return;
    }
    this.barrierPreviewEl.setAttribute('x1', String(snapped.x1));
    this.barrierPreviewEl.setAttribute('y1', String(snapped.y1));
    this.barrierPreviewEl.setAttribute('x2', String(snapped.x2));
    this.barrierPreviewEl.setAttribute('y2', String(snapped.y2));
    this.barrierPreviewEl.classList.remove('is-hidden');
  }

  private finishBarrier(): void {
    const drag = this.barrierDrag;
    this.barrierDrag = null;
    this.barrierPreviewEl.classList.add('is-hidden');
    if (!drag) return;
    if (drag.pointerId !== null && this.el.hasPointerCapture(drag.pointerId)) {
      this.el.releasePointerCapture(drag.pointerId);
    }
    const snapped = snapBarrier(drag.sx, drag.sy, drag.ex, drag.ey);
    if (snapped) this.hooks.onBarrier?.(snapped);
  }

  /** Show the dashed throw preview while dragging (sandbox). */
  setPreview(show: boolean): void {
    this.preview = show;
    if (!show) this.trajectoryEl.classList.add('is-hidden');
  }

  private clearHints(): void {
    this.hintsEl.replaceChildren();
  }

  /** Renders a server position. */
  setPosition(fen: string, last: BoardLast | null, overrides: RenderOverrides = {}): void {
    this.game = new Chess(fen);
    this.targets = groupMoves(this.game.captureMoves());
    this.renderPosition(overrides);
    this.paintSquares(last);
  }

  /**
   * Animates a throw the opponent made. Must be called *before* the new
   * position is shown: the old position supplies the flying piece and the
   * occupancy the authorities used.
   */
  playRemoteThrow(
    fen: string,
    last: BoardLast,
    done: () => void,
    final: RenderOverrides = {},
  ): void {
    const mover = this.game.squares[last.from];
    if (!mover || this.flying) {
      this.setPosition(fen, last, final);
      done();
      return;
    }
    const occupants = this.game.squares.map((piece) => (piece ? piece.color : null));

    this.setPosition(fen, last, {
      hide: last.to ?? undefined,
      show: { square: last.from, type: mover.type, color: mover.color },
    });
    const el = this.pieceEls.get(last.from);
    if (!el) {
      this.setPosition(fen, last, final);
      done();
      return;
    }
    this.startFlight(
      el,
      new Flight({
        from: last.from,
        vx: last.vx,
        vy: last.vy,
        friction: this.friction,
        targets: last.to === null ? [] : [last.to],
        occupants,
        moverColor: mover.color,
        barriers: this.barriers,
      }),
      () => {
        this.setPosition(fen, last, final);
        done();
      },
    );
  }

  /** Animates the player's own throw; the callback receives the physics outcome. */
  playLocalThrow(
    from: number,
    vx: number,
    vy: number,
    done: (outcome: FlightOutcome) => void,
  ): void {
    const mover = this.game.squares[from];
    const el = this.pieceEls.get(from);
    if (!mover || !el) {
      done({ kind: 'miss' });
      return;
    }
    const moves = this.targets.get(from) ?? [];
    const targets: number[] = [];
    for (const move of moves) if (!targets.includes(move.to)) targets.push(move.to);
    const occupants = this.game.squares.map((piece) => (piece ? piece.color : null));

    this.clearSelection();
    this.startFlight(
      el,
      new Flight({
        from,
        vx,
        vy,
        friction: this.friction,
        targets,
        occupants,
        moverColor: mover.color,
        barriers: this.barriers,
      }),
      done,
    );
  }

  private startFlight(
    el: HTMLDivElement,
    flight: Flight,
    done: (outcome: FlightOutcome) => void,
  ): void {
    el.classList.remove('ghost');
    el.classList.add('airborne');
    el.style.transition = 'none';
    const flying: Flying = {
      from: flight.from,
      el,
      flight,
      raf: 0,
      lastT: performance.now(),
      done,
    };
    this.flying = flying;
    const tick = (now: number): void => {
      if (this.flying !== flying) return;
      const dt = Math.min(0.05, Math.max(0, (now - flying.lastT) / 1000));
      flying.lastT = now;
      const outcome = flying.flight.step(dt);
      if (flying.flight.hitBarrier) this.hooks.onBarrierHit?.();
      if (!outcome) {
        this.positionAt(el, flying.flight.x, flying.flight.y);
        flying.raf = requestAnimationFrame(tick);
        return;
      }
      flying.raf = 0;
      this.flying = null;
      const target = outcome.kind === 'move' ? outcome.to : null;
      this.settle(el, flying.from, target);
      done(outcome);
    };
    flying.raf = requestAnimationFrame(tick);
  }

  /** Snaps the flying piece to `to` (or back to its start) and releases it. */
  private settle(el: HTMLDivElement, from: number, to: number | null): void {
    if (to === null) {
      el.style.transition = 'transform 190ms cubic-bezier(0.4, 0, 0.2, 1)';
      this.positionAt(el, fileOf(from) + 0.5, rankOf(from) + 0.5);
      window.setTimeout(() => el.classList.remove('airborne'), 200);
      return;
    }
    el.style.transition = 'transform 80ms cubic-bezier(0.2, 0.7, 0.3, 1)';
    this.positionAt(el, fileOf(to) + 0.5, rankOf(to) + 0.5);
  }

  /* ---------------------------------------------------------------- *
   * rendering
   * ---------------------------------------------------------------- */

  private renderPosition(overrides: RenderOverrides = {}): void {
    this.piecesEl.replaceChildren();
    this.pieceEls.clear();
    for (let square = 0; square < 64; square++) {
      if (overrides.hide === square) continue;
      const piece = this.game.squares[square];
      if (!piece) continue;
      const el = createPiece(piece.type, piece.color);
      place(el, square);
      this.piecesEl.append(el);
      this.pieceEls.set(square, el);
    }
    if (overrides.show && !this.pieceEls.has(overrides.show.square)) {
      const el = createPiece(overrides.show.type, overrides.show.color);
      place(el, overrides.show.square);
      this.piecesEl.append(el);
      this.pieceEls.set(overrides.show.square, el);
    }
  }

  private paintSquares(last: BoardLast | null): void {
    for (const el of this.squareEls) el.classList.remove('last-move', 'in-check');
    if (last) {
      this.squareEls[last.from].classList.add('last-move');
      if (last.to !== null) this.squareEls[last.to].classList.add('last-move');
    }
  }

  private positionAt(el: HTMLDivElement, x: number, y: number): void {
    el.style.transform = `translate(${(x - 0.5) * 100}%, ${(y - 0.5) * 100}%) scale(1.04)`;
  }

  /* ---------------------------------------------------------------- *
   * pointer handling
   * ---------------------------------------------------------------- */

  private refreshRect(): void {
    const rect = this.el.getBoundingClientRect();
    this.rect.left = rect.left;
    this.rect.top = rect.top;
    this.rect.width = rect.width;
    this.rect.height = rect.height;
  }

  private boardUnits(clientX: number, clientY: number): { x: number; y: number; square: number | null } {
    let x = ((clientX - this.rect.left) / this.rect.width) * 8;
    let y = ((clientY - this.rect.top) / this.rect.height) * 8;
    if (this.flippedView) {
      x = 8 - x;
      y = 8 - y;
    }
    const file = Math.floor(x);
    const rank = Math.floor(y);
    const inside = file >= 0 && file < 8 && rank >= 0 && rank < 8;
    return { x, y, square: inside ? rank * 8 + file : null };
  }

  /**
   * Pointer position in board units *without* the flipped-board mirror: piece
   * transforms, the flight and the release model all work in this space (the
   * CSS turns the layers by 180° for Black), so the ball and its band land on
   * the field the player actually points at.
   */
  private modelPoint(clientX: number, clientY: number): { x: number; y: number } {
    return {
      x: ((clientX - this.rect.left) / this.rect.width) * 8,
      y: ((clientY - this.rect.top) / this.rect.height) * 8,
    };
  }

  private movesFrom(square: number): Move[] {
    return this.targets.get(square) ?? [];
  }

  private pickMove(moves: Move[], square: number): Move | null {
    const candidates = moves.filter((move) => move.to === square);
    if (candidates.length === 0) return null;
    return candidates.find((move) => move.promotion === 'q') ?? candidates[0];
  }

  private onPointerDown(event: PointerEvent): void {
    if (this.busy) return;
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    this.refreshRect();
    this.lastPointer = { x: event.clientX, y: event.clientY };
    const { square, x, y } = this.boardUnits(event.clientX, event.clientY);
    if (square === null) return;
    const piece = this.game.squares[square];

    // The defender draws a barrier instead of moving a piece.
    if (!this.selection && !this.barrierDrag && this.hooks.canDrawBarrier?.()) {
      event.preventDefault();
      this.barrierDrag = { pointerId: event.pointerId, sx: x, sy: y, ex: x, ey: y };
      try {
        this.el.setPointerCapture(event.pointerId);
      } catch {
        // synthetic events have no active pointer to capture
      }
      this.updateBarrierPreview();
      return;
    }

    if (this.selection) {
      const move = this.pickMove(this.selection.moves, square);
      if (move) {
        const from = this.selection.from;
        this.clearSelection();
        if (this.hooks.onDrop) this.hooks.onDrop(from, move.to);
        else this.hooks.onDropBlocked?.();
        return;
      }
      if (square === this.selection.from) {
        this.clearSelection();
        return;
      }
      const switching = piece && this.hooks.canMove(piece.color);
      this.clearSelection();
      if (switching) this.startSelection(square, event);
      return;
    }

    if (piece && this.hooks.canMove(piece.color)) this.startSelection(square, event);
  }

  private startSelection(square: number, event: PointerEvent): void {
    event.preventDefault();
    const moves = this.movesFrom(square);
    if (moves.length === 0) return;
    const start = this.modelPoint(event.clientX, event.clientY);
    this.selection = {
      from: square,
      moves,
      pointerId: event.pointerId,
      moved: false,
      downX: event.clientX,
      downY: event.clientY,
      path: 0,
      lastUnitX: start.x,
      lastUnitY: start.y,
    };
    try {
      this.el.setPointerCapture(event.pointerId);
    } catch {
      // synthetic events have no active pointer to capture
    }
    this.squareEls[square].classList.add('origin');
    this.pieceEls.get(square)?.classList.add('ghost', 'is-held');
    if (this.showHints) this.drawHints(moves);
    // The piece itself is the ball: it sits on its square at pointerdown and
    // the grab offset keeps the cursor from "jumping" it, whatever the model.
    this.releaseModel = createReleaseModel(config.model, {
      tauMs: config.ballTau,
      aMax: config.ballAMax,
      maxSamples: LEGACY_MAX_SAMPLES,
    });
    this.releaseModel.grab(performance.now(), centerOf(square), { x: start.x, y: start.y });
    this.onGesture?.(0);
    this.startAimLoop();
    this.updateCursor(event.clientX, event.clientY);
    // The ball model's capped force needs a run-up, so its gesture gets a
    // longer deadline than a legacy one (see BALL_MIN_DEADLINE_MS).
    const deadlineMs = releaseDeadlineFor(this.flingDeadlineMs, this.releaseModel.kind);
    if (deadlineMs > 0) {
      // Like the gesture length cap: release the piece with the current
      // velocity instead of cancelling the throw.
      this.deadlineTimer = window.setTimeout(() => {
        this.deadlineTimer = 0;
        if (this.selection) this.finishDrag();
      }, deadlineMs);
    }
  }

  private clearSelection(): void {
    const selection = this.selection;
    this.selection = null;
    this.releaseModel = null;
    if (this.deadlineTimer) {
      window.clearTimeout(this.deadlineTimer);
      this.deadlineTimer = 0;
    }
    this.stopAimLoop();
    this.band.hide();
    this.onGesture?.(null);
    this.clearHints();
    this.setHighlight(null);
    this.trajectoryEl.classList.add('is-hidden');
    if (!selection) return;
    if (selection.pointerId !== null && this.el.hasPointerCapture(selection.pointerId)) {
      this.el.releasePointerCapture(selection.pointerId);
    }
    this.squareEls[selection.from].classList.remove('origin');
    const held = this.pieceEls.get(selection.from);
    if (held) {
      // An active release model may have moved the held piece (ball); put it
      // back on its square. With the legacy model this is a no-op.
      place(held, selection.from);
      held.classList.remove('ghost', 'is-held');
    }
    this.updateCursor(this.lastPointer.x, this.lastPointer.y);
  }

  private onPointerMove(event: PointerEvent): void {
    this.lastPointer = { x: event.clientX, y: event.clientY };
    this.refreshRect();
    this.updateCursor(event.clientX, event.clientY);

    const barrier = this.barrierDrag;
    if (barrier && barrier.pointerId === event.pointerId) {
      const { x, y } = this.boardUnits(event.clientX, event.clientY);
      barrier.ex = Math.min(8, Math.max(0, x));
      barrier.ey = Math.min(8, Math.max(0, y));
      this.updateBarrierPreview();
      return;
    }

    const selection = this.selection;
    if (!selection || this.busy || selection.pointerId !== event.pointerId) return;

    const { x, y } = this.boardUnits(event.clientX, event.clientY);
    // the model (and the band) work in unmirrored board units
    this.releaseModel?.pull(performance.now(), this.modelPoint(event.clientX, event.clientY));

    if (!selection.moved) {
      const dx = event.clientX - selection.downX;
      const dy = event.clientY - selection.downY;
      if (Math.hypot(dx, dy) > 4) selection.moved = true;
    }

    // a short swipe: release the piece once the gesture is long enough
    selection.path += Math.hypot(x - selection.lastUnitX, y - selection.lastUnitY);
    selection.lastUnitX = x;
    selection.lastUnitY = y;
    this.onGesture?.(selection.path);
    if (selection.path >= this.gestureLimit()) {
      this.finishDrag();
      return;
    }

    if (this.raf === 0) {
      this.pendingPoint = { x: event.clientX, y: event.clientY };
      this.raf = requestAnimationFrame(() => {
        this.raf = 0;
        const point = this.pendingPoint;
        this.pendingPoint = null;
        if (point) this.updateAim(point.x, point.y);
      });
    }
  }

  private updateAim(clientX: number, clientY: number): void {
    const selection = this.selection;
    const model = this.releaseModel;
    if (!selection || !model) return;
    const now = performance.now();
    model.advance(now);
    // same cap as the throw itself, so the preview cannot promise more than the
    // physics allows (the ball model's release velocity is unclamped)
    const { vx, vy, speed } = clampImpulse(model.velocity.vx, model.velocity.vy);
    const { square } = this.boardUnits(clientX, clientY);

    // turbo only scales a real throw; a slow release stays a precise drop
    if (!isThrow(speed)) {
      this.trajectoryEl.classList.add('is-hidden');
      // without precise drops the field under the cursor is not a destination
      const legal =
        this.hooks.onDrop !== undefined &&
        square !== null &&
        selection.moves.some((move) => move.to === square);
      this.setHighlight(legal ? square : null);
      return;
    }
    const factor = this.factorAt();
    this.setHighlight(null);
    this.showTrajectory(selection.from, vx * factor, vy * factor);
  }

  private showTrajectory(from: number, vx: number, vy: number): void {
    const speed = Math.hypot(vx, vy);
    const distance = trajectoryDistance(speed, this.friction);
    if (!this.preview || distance < 0.1) {
      this.trajectoryEl.classList.add('is-hidden');
      return;
    }
    const x0 = fileOf(from) + 0.5;
    const y0 = rankOf(from) + 0.5;
    const x1 = x0 + (vx / speed) * distance;
    const y1 = y0 + (vy / speed) * distance;
    this.trajectoryLine.setAttribute('d', `M${x0} ${y0}L${x1} ${y1}`);
    this.trajectoryDot.setAttribute('cx', String(x1));
    this.trajectoryDot.setAttribute('cy', String(y1));
    this.trajectoryEl.classList.remove('is-hidden');
  }

  private onPointerUp(event: PointerEvent): void {
    if (this.barrierDrag && this.barrierDrag.pointerId === event.pointerId) {
      const { x, y } = this.boardUnits(event.clientX, event.clientY);
      this.barrierDrag.ex = Math.min(8, Math.max(0, x));
      this.barrierDrag.ey = Math.min(8, Math.max(0, y));
      this.finishBarrier();
      return;
    }
    const selection = this.selection;
    if (!selection || selection.pointerId !== event.pointerId) return;
    this.lastPointer = { x: event.clientX, y: event.clientY };
    this.finishDrag();
  }

  /** Ends the gesture: a precise drop or a throw, depending on the speed. */
  private finishDrag(): void {
    const selection = this.selection;
    if (!selection) return;
    const pointerId = selection.pointerId;
    const wasDragged = selection.moved;
    selection.pointerId = null;
    // the band vanishes with the release, not one frame later
    this.band.hide();
    if (pointerId !== null && this.el.hasPointerCapture(pointerId)) {
      this.el.releasePointerCapture(pointerId);
    }

    if (!wasDragged) {
      // click to select, click again to drop — meaningless without drops
      if (!this.hooks.onDrop) this.clearSelection();
      return;
    }

    const now = performance.now();
    const raw = this.releaseModel?.release(now) ?? { vx: 0, vy: 0, speed: 0 };
    const { vx, vy, speed } = clampImpulse(raw.vx, raw.vy);
    const { square } = this.boardUnits(this.lastPointer.x, this.lastPointer.y);
    const from = selection.from;
    const move = square === null ? null : this.pickMove(selection.moves, square);
    this.trajectoryEl.classList.add('is-hidden');

    if (!isThrow(speed) || square === null) {
      // a slow drag would be a precise drop onto the field under the cursor
      if (move) {
        this.clearSelection();
        if (this.hooks.onDrop) this.hooks.onDrop(from, move.to);
        else this.hooks.onDropBlocked?.();
      } else {
        this.clearSelection();
      }
      return;
    }

    const impulse = clampImpulse(vx, vy);
    const factor = this.factorAt();
    this.hooks.onThrow(from, impulse.vx * factor, impulse.vy * factor);
  }

  /* ---------------------------------------------------------------- *
   * growing factor (sandbox)
   * ---------------------------------------------------------------- */

  private factorAt(): number {
    return this.factor ? this.factor() : 1;
  }

  /**
   * Current gesture length limit in fields (`Infinity` when unlimited). The
   * ball model never lets a gesture be cut short before `BALL_MIN_GESTURE`: its
   * capped force needs a run-up, otherwise the automatic release is no throw.
   */
  private gestureLimit(): number {
    const option = this.maxGesture ? this.maxGesture() : Infinity;
    return gestureLimitFor(option, this.releaseModel?.kind ?? 'legacy');
  }

  /** Repaints the preview every frame while a piece is selected. */
  private startAimLoop(): void {
    const model = this.releaseModel;
    // The ball has to keep moving (and come to rest) while the cursor stands
    // still, so it needs frames even without a growing turbo factor.
    const animated = this.factor !== null || (model !== null && model.kind === 'ball');
    if (!animated || this.aimRaf) return;
    const tick = (): void => {
      this.aimRaf = 0;
      if (!this.selection || !this.releaseModel) return;
      this.updateAim(this.lastPointer.x, this.lastPointer.y);
      this.paintHeld();
      this.aimRaf = requestAnimationFrame(tick);
    };
    this.aimRaf = requestAnimationFrame(tick);
  }

  /**
   * Ball model: draw the held piece where the ball is (not where the cursor
   * is), so the lag and the swing are visible, and draw the rubber band from
   * it to the band target. The legacy model leaves the piece on its square and
   * has no band, exactly as before.
   */
  private paintHeld(): void {
    const selection = this.selection;
    const model = this.releaseModel;
    if (!selection || !model) {
      this.band.hide();
      return;
    }
    // Only while the pointer is down: a click-select holds nothing.
    if (selection.pointerId === null) this.band.hide();
    else this.band.update(model, FLING_MAX_SPEED);
    if (model.kind !== 'ball') return;
    const el = this.pieceEls.get(selection.from);
    if (!el) return;
    const position = model.position;
    this.positionAt(el, position.x, position.y);
  }

  private stopAimLoop(): void {
    if (this.aimRaf) {
      cancelAnimationFrame(this.aimRaf);
      this.aimRaf = 0;
    }
  }

  private updateCursor(clientX: number, clientY: number): void {
    const { square } = this.boardUnits(clientX, clientY);
    let cursor = 'default';
    let hover: number | null = null;
    if (this.selection && this.selection.pointerId !== null) {
      cursor = 'grabbing';
    } else if (this.barrierDrag) {
      cursor = 'crosshair';
    } else if (this.hooks.canDrawBarrier?.()) {
      cursor = 'crosshair';
    } else if (square !== null) {
      const piece = this.game.squares[square];
      if (piece && this.hooks.canMove(piece.color) && this.movesFrom(square).length > 0) {
        cursor = 'grab';
        hover = square;
      }
    }
    if (!this.busy) this.el.style.cursor = cursor;
    this.setHover(hover);
  }

  /** Glow on the piece under the cursor: the one you could influence next. */
  private setHover(square: number | null): void {
    if (this.hovered === square) return;
    if (this.hovered !== null) this.pieceEls.get(this.hovered)?.classList.remove('is-hover');
    this.hovered = square;
    if (square !== null) this.pieceEls.get(square)?.classList.add('is-hover');
  }

  private setHighlight(square: number | null): void {
    if (this.highlighted !== null && this.highlighted !== square) {
      this.squareEls[this.highlighted].classList.remove('target');
    }
    this.highlighted = square;
    if (square !== null) this.squareEls[square].classList.add('target');
  }

  private drawHints(moves: Move[]): void {
    const seen = new Set<number>();
    const frag = document.createDocumentFragment();
    for (const move of moves) {
      if (seen.has(move.to)) continue;
      seen.add(move.to);
      const el = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
      el.setAttribute('cx', String(fileOf(move.to) + 0.5));
      el.setAttribute('cy', String(rankOf(move.to) + 0.5));
      el.setAttribute('r', move.captured ? '0.435' : '0.14');
      el.setAttribute('class', move.captured ? 'hint-capture' : 'hint-dot');
      frag.append(el);
    }
    this.hintsEl.replaceChildren(frag);
  }

}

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

/**
 * Snaps a barrier gesture to the allowed shapes: an axis edge between two
 * corners of one square, or a diagonal between two diagonally adjacent centers.
 */
function snapBarrier(sx: number, sy: number, ex: number, ey: number): BarrierLine | null {
  const dx = ex - sx;
  const dy = ey - sy;
  const adx = Math.abs(dx);
  const ady = Math.abs(dy);
  if (Math.max(adx, ady) < 0.35) return null;
  const signX = dx >= 0 ? 1 : -1;
  const signY = dy >= 0 ? 1 : -1;

  if (adx > ady * 2) {
    const y = Math.min(8, Math.max(0, Math.round((sy + ey) / 2)));
    const base = Math.round(sx);
    const x1 = signX > 0 ? Math.min(7, Math.max(0, base)) : Math.min(8, Math.max(1, base));
    return { x1, y1: y, x2: x1 + signX, y2: y };
  }
  if (ady > adx * 2) {
    const x = Math.min(8, Math.max(0, Math.round((sx + ex) / 2)));
    const base = Math.round(sy);
    const y1 = signY > 0 ? Math.min(7, Math.max(0, base)) : Math.min(8, Math.max(1, base));
    return { x1: x, y1, x2: x, y2: y1 + signY };
  }

  const fx = Math.min(7, Math.max(0, Math.floor(sx)));
  const fy = Math.min(7, Math.max(0, Math.floor(sy)));
  const tx = fx + signX;
  const ty = fy + signY;
  if (tx < 0 || tx > 7 || ty < 0 || ty > 7) return null;
  return { x1: fx + 0.5, y1: fy + 0.5, x2: tx + 0.5, y2: ty + 0.5 };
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
