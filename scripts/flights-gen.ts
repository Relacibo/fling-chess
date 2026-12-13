/**
 * Generates `fixtures/flights.json` from `src/fling.ts`.
 *
 * Each case is a throw on a FEN: impulse in squares per second plus friction.
 * The expected outcome is computed by the shared TS physics; the Rust port
 * (`server/src/fling.rs`) has to reproduce the very same table.
 *
 *   npm run flights:gen
 */

import { writeFileSync, mkdirSync } from 'node:fs';
import { Chess, type Color } from '../src/chess/engine';
import { simulate, type FlightOutcome } from '../src/fling';

const START = 'rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1';
/** lone white rook a1 + kings, a-file and first rank are empty */
const ROOK = '7k/8/8/8/8/8/8/R6K w - - 0 1';

interface Case {
  name: string;
  intent: FlightOutcome['kind'];
  fen: string;
  from: number;
  vx: number;
  vy: number;
  friction: number;
}

const CASES: Case[] = [
  // --- 1 and 2 field throws ---------------------------------------------
  { name: 'pawn one field up', intent: 'move', fen: START, from: 52, vx: 0, vy: -10, friction: 0.5 },
  { name: 'pawn two fields up', intent: 'move', fen: START, from: 52, vx: 0, vy: -14.14, friction: 0.5 },
  { name: 'bishop one field diagonal', intent: 'move', fen: '7k/8/8/8/8/8/8/B6K w - - 0 1', from: 56, vx: 7.071, vy: -7.071, friction: 0.5 },
  { name: 'knight jump two fields', intent: 'move', fen: START, from: 57, vx: 6.687, vy: -13.374, friction: 0.5 },
  { name: 'rook one field up', intent: 'move', fen: ROOK, from: 56, vx: 0, vy: -11, friction: 0.5 },

  // --- overshoot / miss -------------------------------------------------
  { name: 'knight thrown straight up misses', intent: 'miss', fen: START, from: 57, vx: 0, vy: -16, friction: 0.5 },
  { name: 'pawn thrown sideways misses', intent: 'miss', fen: START, from: 52, vx: 14, vy: 0, friction: 0.5 },
  { name: 'too weak a throw does not reach a field', intent: 'miss', fen: ROOK, from: 56, vx: 4, vy: 0, friction: 0.5 },
  { name: 'queen thrown left rests in the corner', intent: 'miss', fen: START, from: 59, vx: -16, vy: 0, friction: 0 },

  // --- capture on collision --------------------------------------------
  { name: 'rook captures the neighbour pawn', intent: 'move', fen: '7k/8/8/8/8/8/8/Rp5K w - - 0 1', from: 56, vx: 10, vy: 0, friction: 0.5 },
  { name: 'rook captures two fields away', intent: 'move', fen: '7k/8/8/8/8/p7/8/R6K w - - 0 1', from: 56, vx: 0, vy: -14, friction: 0.5 },
  { name: 'rook captures far away on ice', intent: 'move', fen: '7k/8/p7/8/8/8/8/R6K w - - 0 1', from: 56, vx: 0, vy: -16, friction: 0 },

  // --- blocked by an enemy that cannot be taken -------------------------
  { name: 'pawn blocked by the enemy pawn wall', intent: 'blocked', fen: START, from: 52, vx: 0, vy: -16, friction: 0.1 },
  { name: 'knight stopped by a pawn it cannot take', intent: 'blocked', fen: '4k3/8/8/8/3Np3/8/8/4K3 w - - 0 1', from: 35, vx: 13.37, vy: -6.686, friction: 0.5 },

  // --- own pieces are flown over ---------------------------------------
  { name: 'knight flies over the own pawn and lands', intent: 'move', fen: '4k3/8/8/8/3NP3/8/8/4K3 w - - 0 1', from: 35, vx: 13.37, vy: -6.686, friction: 0.5 },
  { name: 'pawn flies over two own pawns and misses', intent: 'miss', fen: START, from: 52, vx: 12, vy: 0, friction: 0.5 },

  // --- walls ------------------------------------------------------------
  { name: 'throw into the corner is clamped', intent: 'move', fen: ROOK, from: 56, vx: -8, vy: -8, friction: 0.5 },
  { name: 'ice throw up the file hits the wall and lands', intent: 'move', fen: ROOK, from: 56, vx: 0, vy: -16, friction: 0 },
  { name: 'throw into the right wall misses', intent: 'miss', fen: '7k/8/8/8/8/8/8/B6K w - - 0 1', from: 56, vx: 16, vy: 0, friction: 0.5 },

  // --- friction extremes ------------------------------------------------
  { name: 'concrete, one and a half fields', intent: 'move', fen: ROOK, from: 56, vx: 0, vy: -16, friction: 1 },
  { name: 'ice, long throw over the whole file', intent: 'move', fen: 'r6k/8/8/8/8/8/8/7K b - - 0 1', from: 0, vx: 0, vy: 16, friction: 0 },
];

const round = (value: number): number => Math.round(value * 1e6) / 1e6;

interface FixtureEntry {
  name: string;
  fen: string;
  from: number;
  vx: number;
  vy: number;
  friction: number;
  expect: FlightOutcome;
}

const entries: FixtureEntry[] = [];
let problems = 0;

for (const item of CASES) {
  const vx = round(item.vx);
  const vy = round(item.vy);
  const game = new Chess(item.fen);
  const targets: number[] = [];
  for (const move of game.legalMoves()) {
    if (move.from === item.from && !targets.includes(move.to)) targets.push(move.to);
  }
  const occupants: (Color | null)[] = game.squares.map((piece) => (piece ? piece.color : null));
  const expect = simulate({
    from: item.from,
    vx,
    vy,
    friction: item.friction,
    targets,
    occupants,
    moverColor: game.turn,
  });

  if (expect.kind !== item.intent) {
    problems += 1;
    console.error(`✗ ${item.name}: expected a ${item.intent}, physics says ${JSON.stringify(expect)}`);
  } else {
    console.log(`✓ ${item.name} → ${JSON.stringify(expect)}`);
  }

  entries.push({
    name: item.name,
    fen: item.fen,
    from: item.from,
    vx,
    vy,
    friction: item.friction,
    expect,
  });
}

if (problems > 0) {
  console.error(`${problems} case(s) do not do what the table claims`);
  process.exit(1);
}

mkdirSync('fixtures', { recursive: true });
writeFileSync('fixtures/flights.json', `${JSON.stringify(entries, null, 2)}\n`);
console.log(`${entries.length} cases written to fixtures/flights.json`);
