/**
 * The visible rubber band of the `ball` release model (`src/ball.ts`).
 *
 * While a piece is held, one line runs from the ball (the held piece) to the
 * band target (cursor minus grab offset). It shows one thing:
 *
 * - **thickness = throw strength:** the speed the ball has right now, i.e. the
 *   impulse a release would give this instant, relative to the speed cap of the
 *   page (16 fields/s in the game, `MEASURE_MAX_SPEED` on the measure page).
 *   Thick while the ball is slow, thin at the cap — thin therefore means
 *   "pulling harder does not help any more".
 *
 * The colour is fixed: hue would have to follow either the spring force or the
 * speed, and the force is misleading (a steady pull has a small force although
 * the throw is already at the cap), so only the width carries the information.
 *
 * The line is drawn in the board SVG in field units, above the squares and below
 * the held piece (the pages put the band's `<svg>` between those two layers).
 * Below `BAND_MIN_LENGTH` it is not drawn at all, and on release it disappears
 * immediately.
 *
 * The geometry helpers are pure and DOM-free, so `npm run ball` can check them;
 * `Band` only needs the SVG parent element. Styles are set as attributes on the
 * elements instead of a stylesheet: the shared `src/style.css` belongs to
 * another change, and inline attributes work on every page.
 */

import type { ReleaseModel } from './ball';

/** Below this length the band is not drawn at all, in fields. */
export const BAND_MIN_LENGTH = 0.05;
/** Thickness while the ball is (nearly) at rest — a weak throw, in fields. */
export const BAND_WIDTH_WEAK = 0.14;
/** Thickness at the speed cap — a throw that cannot get any stronger. */
export const BAND_WIDTH_STRONG = 0.04;
/** Colour of the band: one fixed tone with a dark edge, readable on both square colours. */
export const BAND_COLOR = '#f4ecd8';
const BAND_EDGE_COLOR = 'rgba(24, 20, 16, 0.38)';

/**
 * Thickness of the band for a ball speed (fields/s) and the speed cap of the
 * page: thick (0.14) at rest, thin (0.04) at and above the cap, linear in
 * between. A cap of 0 or less means "unknown" and draws the thick end, because
 * a missing scale is no reason to claim the throw is at its limit.
 */
export function bandWidth(speed: number, maxSpeed: number): number {
  const u = maxSpeed > 0 ? Math.min(1, Math.max(0, speed / maxSpeed)) : 0;
  return BAND_WIDTH_WEAK + (BAND_WIDTH_STRONG - BAND_WIDTH_WEAK) * u;
}

const SVG_NS = 'http://www.w3.org/2000/svg';

/**
 * Draws the band into an SVG overlay whose viewBox is the board (0..8).
 * `update` is meant for the same animation frame that moves the ball and
 * expects the speed cap the release will be clamped to; `hide` drops the line
 * at once (release, cancel, legacy model).
 */
export class Band {
  private readonly group: SVGGElement;
  private readonly edge: SVGLineElement;
  private readonly line: SVGLineElement;

  constructor(parent: SVGSVGElement) {
    this.group = document.createElementNS(SVG_NS, 'g');
    this.edge = document.createElementNS(SVG_NS, 'line');
    this.line = document.createElementNS(SVG_NS, 'line');
    for (const line of [this.edge, this.line]) {
      line.setAttribute('fill', 'none');
      line.setAttribute('stroke-linecap', 'round');
    }
    // a translucent dark edge keeps the light band readable on the light squares
    this.edge.setAttribute('stroke', BAND_EDGE_COLOR);
    this.line.setAttribute('stroke', BAND_COLOR);
    this.group.append(this.edge, this.line);
    parent.append(this.group);
    this.hide();
  }

  /** Redraws from the model; hides without a ball model or a tiny band. */
  update(model: ReleaseModel | null, maxSpeed: number): void {
    if (!model || model.kind !== 'ball') {
      this.hide();
      return;
    }
    const length = model.bandLength();
    if (!(length >= BAND_MIN_LENGTH)) {
      this.hide();
      return;
    }
    const from = model.position;
    const to = model.bandTarget;
    const width = bandWidth(model.velocity.speed, maxSpeed);
    for (const [line, strokeWidth] of [
      [this.edge, width + 0.05],
      [this.line, width],
    ] as const) {
      line.setAttribute('x1', String(from.x));
      line.setAttribute('y1', String(from.y));
      line.setAttribute('x2', String(to.x));
      line.setAttribute('y2', String(to.y));
      line.setAttribute('stroke-width', strokeWidth.toFixed(3));
    }
    this.group.style.display = '';
  }

  /** Removes the band at once. */
  hide(): void {
    this.group.style.display = 'none';
  }
}
