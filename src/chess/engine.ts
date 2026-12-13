export type Color = 'w' | 'b';
export type PieceType = 'p' | 'n' | 'b' | 'r' | 'q' | 'k';

export interface Piece {
  type: PieceType;
  color: Color;
}

export interface Move {
  from: number;
  to: number;
  piece: PieceType;
  color: Color;
  captured?: PieceType;
  castle?: 'k' | 'q';
  enPassant?: boolean;
  promotion?: PieceType;
}

export interface CastlingRights {
  wk: boolean;
  wq: boolean;
  bk: boolean;
  bq: boolean;
}

export const START_FEN = 'rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1';

export const fileOf = (sq: number): number => sq & 7;
export const rankOf = (sq: number): number => sq >> 3;
export const indexOf = (file: number, rank: number): number => rank * 8 + file;
export const nameOf = (sq: number): string => 'abcdefgh'[fileOf(sq)] + (8 - rankOf(sq));

const inside = (file: number, rank: number): boolean =>
  file >= 0 && file < 8 && rank >= 0 && rank < 8;

const other = (color: Color): Color => (color === 'w' ? 'b' : 'w');

const KNIGHT_DIRS = [
  [1, 2],
  [2, 1],
  [2, -1],
  [1, -2],
  [-1, -2],
  [-2, -1],
  [-2, 1],
  [-1, 2],
] as const;

const DIAGONALS = [
  [1, 1],
  [1, -1],
  [-1, 1],
  [-1, -1],
] as const;

const ORTHOGONALS = [
  [1, 0],
  [-1, 0],
  [0, 1],
  [0, -1],
] as const;

const PROMOTIONS: PieceType[] = ['q', 'r', 'b', 'n'];

interface Undo {
  move: Move;
  captured: Piece | null;
  capturedSquare: number;
  castling: CastlingRights;
  ep: number | null;
}

/**
 * Minimal but complete chess rules implementation: legal move generation
 * (incl. castling, en passant, promotion), make/undo, check and mate detection.
 *
 * Squares are 0..63 with 0 = a8 (top left) and 63 = h1 (bottom right), so the
 * index is already "row major from the top", which matches screen coordinates.
 */
export class Chess {
  squares: (Piece | null)[] = new Array(64).fill(null);
  turn: Color = 'w';
  castling: CastlingRights = { wk: true, wq: true, bk: true, bq: true };
  ep: number | null = null;

  private history: Undo[] = [];

  constructor(fen: string = START_FEN) {
    this.loadFen(fen);
  }

  loadFen(fen: string = START_FEN): void {
    const [placement = '', turn = 'w', castling = '-', ep = '-'] = fen.trim().split(/\s+/);
    this.squares = new Array(64).fill(null);
    let rank = 0;
    let file = 0;
    for (const ch of placement) {
      if (ch === '/') {
        rank += 1;
        file = 0;
      } else if (ch >= '1' && ch <= '8') {
        file += Number(ch);
      } else {
        const color: Color = ch === ch.toUpperCase() ? 'w' : 'b';
        const type = ch.toLowerCase() as PieceType;
        if (inside(file, rank)) this.squares[indexOf(file, rank)] = { type, color };
        file += 1;
      }
    }
    this.turn = turn === 'b' ? 'b' : 'w';
    this.castling = {
      wk: castling.includes('K'),
      wq: castling.includes('Q'),
      bk: castling.includes('k'),
      bq: castling.includes('q'),
    };
    this.ep = ep && ep !== '-' ? 8 * (8 - Number(ep[1])) + 'abcdefgh'.indexOf(ep[0]) : null;
    this.history = [];
  }

  fen(): string {
    let out = '';
    for (let rank = 0; rank < 8; rank++) {
      let empty = 0;
      for (let file = 0; file < 8; file++) {
        const piece = this.squares[indexOf(file, rank)];
        if (!piece) {
          empty += 1;
          continue;
        }
        if (empty) {
          out += String(empty);
          empty = 0;
        }
        const ch = piece.type;
        out += piece.color === 'w' ? ch.toUpperCase() : ch;
      }
      if (empty) out += String(empty);
      if (rank < 7) out += '/';
    }
    const castling =
      `${this.castling.wk ? 'K' : ''}${this.castling.wq ? 'Q' : ''}` +
        `${this.castling.bk ? 'k' : ''}${this.castling.bq ? 'q' : ''}` || '-';
    const ep = this.ep === null ? '-' : nameOf(this.ep);
    return `${out} ${this.turn} ${castling} ${ep} 0 1`;
  }

  legalMoves(): Move[] {
    return this.pseudoMoves().filter((move) => this.isLegal(move));
  }

  legalMovesFrom(square: number): Move[] {
    return this.legalMoves().filter((move) => move.from === square);
  }

  /**
   * King-capture rules (the online game): every pseudo-legal move, including
   * moves that leave the own king attacked. A king may be captured — there is
   * no check and no mate.
   */
  captureMoves(): Move[] {
    return this.pseudoMoves();
  }

  captureMovesFrom(square: number): Move[] {
    return this.captureMoves().filter((move) => move.from === square);
  }

  isLegal(move: Move): boolean {
    // No king left: nothing to defend, so any pseudo-legal move is fine.
    if (this.kingSquare(move.color) < 0) return true;
    const undo = this.apply(move);
    const ok = !this.isAttacked(this.kingSquare(move.color), other(move.color));
    this.undo(undo);
    return ok;
  }

  makeMove(move: Move): void {
    this.history.push(this.apply(move));
  }

  takeback(): Move | null {
    const undo = this.history.pop();
    if (!undo) return null;
    this.undo(undo);
    return undo.move;
  }

  lastMove(): Move | null {
    return this.history.at(-1)?.move ?? null;
  }

  inCheck(color: Color = this.turn): boolean {
    return this.isAttacked(this.kingSquare(color), other(color));
  }

  /** Squares of the king of the given color (empty if it is gone). */
  kingSquare(color: Color): number {
    return this.squares.findIndex((piece) => piece?.type === 'k' && piece.color === color);
  }

  squareAt(file: number, rank: number): Piece | null {
    return this.squares[indexOf(file, rank)];
  }

  get isCheckmate(): boolean {
    return this.inCheck() && this.legalMoves().length === 0;
  }

  get isStalemate(): boolean {
    return !this.inCheck() && this.legalMoves().length === 0;
  }

  private apply(move: Move): Undo {
    const moving = this.squares[move.from];
    if (!moving) throw new Error(`No piece on ${nameOf(move.from)}`);

    const undo: Undo = {
      move,
      captured: this.squares[move.to],
      capturedSquare: move.to,
      castling: { ...this.castling },
      ep: this.ep,
    };

    // En passant: the captured pawn sits next to the moving pawn, not on the target.
    if (move.enPassant) {
      undo.capturedSquare = indexOf(fileOf(move.to), rankOf(move.from));
      undo.captured = this.squares[undo.capturedSquare];
      this.squares[undo.capturedSquare] = null;
    } else {
      this.squares[move.to] = null;
    }

    this.squares[move.from] = null;
    this.squares[move.to] = {
      type: move.promotion ?? moving.type,
      color: moving.color,
    };

    // Castling moves the rook as well.
    if (move.castle) {
      const rank = rankOf(move.from);
      const rookFrom = move.castle === 'k' ? indexOf(7, rank) : indexOf(0, rank);
      const rookTo = move.castle === 'k' ? indexOf(5, rank) : indexOf(3, rank);
      this.squares[rookTo] = this.squares[rookFrom];
      this.squares[rookFrom] = null;
    }

    this.updateCastling(move.from, move.to);

    this.ep =
      moving.type === 'p' && Math.abs(rankOf(move.to) - rankOf(move.from)) === 2
        ? indexOf(fileOf(move.from), (rankOf(move.from) + rankOf(move.to)) / 2)
        : null;

    this.turn = other(this.turn);
    return undo;
  }

  private undo(undo: Undo): void {
    const { move } = undo;
    const moving = this.squares[move.to];
    if (!moving) throw new Error(`Cannot undo ${nameOf(move.from)}${nameOf(move.to)}`);

    this.squares[move.to] = null;
    this.squares[move.from] = { type: moving.type === move.promotion ? 'p' : moving.type, color: moving.color };
    this.squares[undo.capturedSquare] = undo.captured;

    if (move.castle) {
      const rank = rankOf(move.from);
      const rookFrom = move.castle === 'k' ? indexOf(7, rank) : indexOf(0, rank);
      const rookTo = move.castle === 'k' ? indexOf(5, rank) : indexOf(3, rank);
      this.squares[rookFrom] = this.squares[rookTo];
      this.squares[rookTo] = null;
    }

    this.castling = undo.castling;
    this.ep = undo.ep;
    this.turn = other(this.turn);
  }

  private updateCastling(from: number, to: number): void {
    const touch = (square: number): void => {
      switch (square) {
        case indexOf(4, 7):
          this.castling.wk = false;
          this.castling.wq = false;
          break;
        case indexOf(0, 7):
          this.castling.wq = false;
          break;
        case indexOf(7, 7):
          this.castling.wk = false;
          break;
        case indexOf(4, 0):
          this.castling.bk = false;
          this.castling.bq = false;
          break;
        case indexOf(0, 0):
          this.castling.bq = false;
          break;
        case indexOf(7, 0):
          this.castling.bk = false;
          break;
        default:
          break;
      }
    };
    touch(from);
    touch(to);
  }

  private isAttacked(square: number, by: Color): boolean {
    if (square < 0) return false;
    const file = fileOf(square);
    const rank = rankOf(square);

    // Pawns
    const pawnRank = rank + (by === 'w' ? 1 : -1);
    const pawn: Piece = { type: 'p', color: by };
    for (const df of [-1, 1]) {
      const f = file + df;
      if (!inside(f, pawnRank)) continue;
      const piece = this.squares[indexOf(f, pawnRank)];
      if (piece && piece.type === pawn.type && piece.color === pawn.color) return true;
    }

    // Knights
    for (const [df, dr] of KNIGHT_DIRS) {
      const f = file + df;
      const r = rank + dr;
      if (!inside(f, r)) continue;
      const piece = this.squares[indexOf(f, r)];
      if (piece && piece.type === 'n' && piece.color === by) return true;
    }

    // King
    for (const [df, dr] of [...DIAGONALS, ...ORTHOGONALS] as const) {
      const f = file + df;
      const r = rank + dr;
      if (!inside(f, r)) continue;
      const piece = this.squares[indexOf(f, r)];
      if (piece && piece.type === 'k' && piece.color === by) return true;
    }

    // Sliding pieces
    const slide = (dirs: readonly (readonly [number, number])[], types: PieceType[]): boolean => {
      for (const [df, dr] of dirs) {
        let f = file + df;
        let r = rank + dr;
        while (inside(f, r)) {
          const piece = this.squares[indexOf(f, r)];
          if (piece) {
            if (piece.color === by && types.includes(piece.type)) return true;
            break;
          }
          f += df;
          r += dr;
        }
      }
      return false;
    };

    return slide(ORTHOGONALS, ['r', 'q']) || slide(DIAGONALS, ['b', 'q']);
  }

  private pseudoMoves(): Move[] {
    const moves: Move[] = [];
    for (let square = 0; square < 64; square++) {
      const piece = this.squares[square];
      if (!piece || piece.color !== this.turn) continue;
      switch (piece.type) {
        case 'p':
          this.pawnMoves(square, piece.color, moves);
          break;
        case 'n':
          this.stepMoves(square, piece, KNIGHT_DIRS, moves);
          break;
        case 'k':
          this.stepMoves(square, piece, [...DIAGONALS, ...ORTHOGONALS] as const, moves);
          this.castlingMoves(square, piece.color, moves);
          break;
        case 'b':
          this.slideMoves(square, piece, DIAGONALS, moves);
          break;
        case 'r':
          this.slideMoves(square, piece, ORTHOGONALS, moves);
          break;
        case 'q':
          this.slideMoves(square, piece, [...DIAGONALS, ...ORTHOGONALS] as const, moves);
          break;
        default:
          break;
      }
    }
    return moves;
  }

  private pawnMoves(from: number, color: Color, out: Move[]): void {
    const file = fileOf(from);
    const rank = rankOf(from);
    const dir = color === 'w' ? -1 : 1;
    const startRank = color === 'w' ? 6 : 1;
    const lastRank = color === 'w' ? 0 : 7;
    const nextRank = rank + dir;

    if (inside(file, nextRank)) {
      const oneAhead = indexOf(file, nextRank);
      if (!this.squares[oneAhead]) {
        this.pushPawnMove(from, oneAhead, color, nextRank === lastRank, undefined, out);
        const twoAhead = indexOf(file, rank + 2 * dir);
        if (rank === startRank && !this.squares[twoAhead]) {
          out.push({ from, to: twoAhead, piece: 'p', color });
        }
      }
    }

    for (const df of [-1, 1]) {
      const f = file + df;
      if (!inside(f, nextRank)) continue;
      const target = indexOf(f, nextRank);
      const occupant = this.squares[target];
      if (occupant && occupant.color !== color) {
        this.pushPawnMove(from, target, color, nextRank === lastRank, occupant.type, out);
      } else if (!occupant && this.ep === target) {
        out.push({
          from,
          to: target,
          piece: 'p',
          color,
          captured: 'p',
          enPassant: true,
        });
      }
    }
  }

  private pushPawnMove(
    from: number,
    to: number,
    color: Color,
    promotes: boolean,
    captured: PieceType | undefined,
    out: Move[],
  ): void {
    if (!promotes) {
      out.push({ from, to, piece: 'p', color, captured });
      return;
    }
    for (const promotion of PROMOTIONS) {
      out.push({ from, to, piece: 'p', color, captured, promotion });
    }
  }

  private stepMoves(
    from: number,
    piece: Piece,
    dirs: readonly (readonly [number, number])[],
    out: Move[],
  ): void {
    const file = fileOf(from);
    const rank = rankOf(from);
    for (const [df, dr] of dirs) {
      const f = file + df;
      const r = rank + dr;
      if (!inside(f, r)) continue;
      const to = indexOf(f, r);
      const occupant = this.squares[to];
      if (occupant?.color === piece.color) continue;
      out.push({ from, to, piece: piece.type, color: piece.color, captured: occupant?.type });
    }
  }

  private slideMoves(
    from: number,
    piece: Piece,
    dirs: readonly (readonly [number, number])[],
    out: Move[],
  ): void {
    const file = fileOf(from);
    const rank = rankOf(from);
    for (const [df, dr] of dirs) {
      let f = file + df;
      let r = rank + dr;
      while (inside(f, r)) {
        const to = indexOf(f, r);
        const occupant = this.squares[to];
        if (occupant) {
          if (occupant.color !== piece.color) {
            out.push({ from, to, piece: piece.type, color: piece.color, captured: occupant.type });
          }
          break;
        }
        out.push({ from, to, piece: piece.type, color: piece.color });
        f += df;
        r += dr;
      }
    }
  }

  private castlingMoves(from: number, color: Color, out: Move[]): void {
    const rank = color === 'w' ? 7 : 0;
    if (from !== indexOf(4, rank)) return;
    const enemy = other(color);
    if (this.isAttacked(from, enemy)) return;

    const both = color === 'w' ? [this.castling.wk, this.castling.wq] : [this.castling.bk, this.castling.bq];
    const [kingSide, queenSide] = both;

    if (kingSide) {
      const f1 = indexOf(5, rank);
      const g1 = indexOf(6, rank);
      const h1 = indexOf(7, rank);
      const rook = this.squares[h1];
      if (
        rook?.type === 'r' &&
        rook.color === color &&
        !this.squares[f1] &&
        !this.squares[g1] &&
        !this.isAttacked(f1, enemy) &&
        !this.isAttacked(g1, enemy)
      ) {
        out.push({ from, to: g1, piece: 'k', color, castle: 'k' });
      }
    }

    if (queenSide) {
      const b1 = indexOf(1, rank);
      const c1 = indexOf(2, rank);
      const d1 = indexOf(3, rank);
      const a1 = indexOf(0, rank);
      const rook = this.squares[a1];
      if (
        rook?.type === 'r' &&
        rook.color === color &&
        !this.squares[b1] &&
        !this.squares[c1] &&
        !this.squares[d1] &&
        !this.isAttacked(c1, enemy) &&
        !this.isAttacked(d1, enemy)
      ) {
        out.push({ from, to: c1, piece: 'k', color, castle: 'q' });
      }
    }
  }
}
