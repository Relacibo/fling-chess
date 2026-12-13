/**
 * Asserts `fixtures/flights.json` against the TS physics in `src/fling.ts`.
 * The Rust port runs the same table in `server/src/fling.rs`.
 *
 *   npm run flights
 */

import { readFileSync } from 'node:fs';
import { Chess, type Color } from '../src/chess/engine';
import { simulate, type FlightOutcome } from '../src/fling';

interface Fixture {
  name: string;
  fen: string;
  from: number;
  vx: number;
  vy: number;
  friction: number;
  expect: FlightOutcome;
}

const fixtures: Fixture[] = JSON.parse(readFileSync('fixtures/flights.json', 'utf8'));

let failures = 0;
for (const fixture of fixtures) {
  const game = new Chess(fixture.fen);
  const targets: number[] = [];
  for (const move of game.legalMoves()) {
    if (move.from === fixture.from && !targets.includes(move.to)) targets.push(move.to);
  }
  const occupants: (Color | null)[] = game.squares.map((piece) => (piece ? piece.color : null));
  const got = simulate({
    from: fixture.from,
    vx: fixture.vx,
    vy: fixture.vy,
    friction: fixture.friction,
    targets,
    occupants,
    moverColor: game.turn,
  });
  const want = fixture.expect;
  const same = got.kind === want.kind && (got.kind !== 'move' || want.kind !== 'move' || got.to === want.to);
  if (!same) {
    failures += 1;
    console.error(`✗ ${fixture.name}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
  }
}

if (failures > 0) {
  console.error(`${failures} of ${fixtures.length} fling fixture(s) failed`);
  process.exit(1);
}
console.log(`flights ok (${fixtures.length} cases)`);
