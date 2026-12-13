import { Chess } from '../src/chess/engine';

const POSITIONS: Array<{ fen: string; expected: number[] }> = [
  // Start position: 20 / 400 / 8902
  { fen: 'rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1', expected: [20, 400, 8902] },
  // Kiwipete: 48 / 2039 / 97862
  {
    fen: 'r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1',
    expected: [48, 2039, 97862],
  },
  // En passant / castling edge cases
  { fen: '8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1', expected: [14, 191, 2812] },
  // Promotion heavy
  { fen: 'n1n5/PPPk4/8/8/8/8/4Kppp/5N1N b - - 0 1', expected: [24, 496, 9483] },
];

function perft(game: Chess, depth: number): number {
  if (depth === 0) return 1;
  const moves = game.legalMoves();
  if (depth === 1) return moves.length;
  let nodes = 0;
  for (const move of moves) {
    game.makeMove(move);
    nodes += perft(game, depth - 1);
    game.takeback();
  }
  return nodes;
}

let failures = 0;
for (const { fen, expected } of POSITIONS) {
  const game = new Chess(fen);
  const results: number[] = [];
  expected.forEach((want, index) => {
    const got = perft(game, index + 1);
    results.push(got);
    if (got !== want) {
      failures += 1;
      console.error(`✗ ${fen} depth ${index + 1}: got ${got}, want ${want}`);
    }
  });
  console.log(`${results.join(' / ')}  ${fen}`);
}

if (failures > 0) {
  console.error(`${failures} perft mismatch(es)`);
  process.exit(1);
}
console.log('perft ok');
