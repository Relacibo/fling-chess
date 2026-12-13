//! Port of `src/chess/engine.ts`: legal move generation (castling, en passant,
//! promotion), check / mate / stalemate detection and FEN in and out.
//!
//! Squares are 0..63 with 0 = a8 (top left) and 63 = h1 (bottom right), so the
//! index is row major from the top and matches the screen coordinates.

use serde::Serialize;
use std::fmt;

pub const START_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
  White,
  Black,
}

impl Color {
  pub fn other(self) -> Color {
    match self {
      Color::White => Color::Black,
      Color::Black => Color::White,
    }
  }

  pub fn as_char(self) -> char {
    match self {
      Color::White => 'w',
      Color::Black => 'b',
    }
  }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PieceKind {
  Pawn,
  Knight,
  Bishop,
  Rook,
  Queen,
  King,
}

impl PieceKind {
  pub fn as_char(self) -> char {
    match self {
      PieceKind::Pawn => 'p',
      PieceKind::Knight => 'n',
      PieceKind::Bishop => 'b',
      PieceKind::Rook => 'r',
      PieceKind::Queen => 'q',
      PieceKind::King => 'k',
    }
  }

  pub fn from_char(c: char) -> Option<PieceKind> {
    Some(match c {
      'p' => PieceKind::Pawn,
      'n' => PieceKind::Knight,
      'b' => PieceKind::Bishop,
      'r' => PieceKind::Rook,
      'q' => PieceKind::Queen,
      'k' => PieceKind::King,
      _ => return None,
    })
  }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Piece {
  pub kind: PieceKind,
  pub color: Color,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Castle {
  King,
  Queen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Move {
  pub from: usize,
  pub to: usize,
  pub piece: PieceKind,
  pub color: Color,
  pub captured: Option<PieceKind>,
  pub castle: Option<Castle>,
  pub en_passant: bool,
  pub promotion: Option<PieceKind>,
}

impl Move {
  fn new(from: usize, to: usize, piece: Piece, captured: Option<PieceKind>) -> Move {
    Move {
      from,
      to,
      piece: piece.kind,
      color: piece.color,
      captured,
      castle: None,
      en_passant: false,
      promotion: None,
    }
  }
}

impl fmt::Display for Move {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}{}", name_of(self.from), name_of(self.to))
  }
}

#[derive(Clone, Copy, Debug)]
pub struct CastlingRights {
  pub wk: bool,
  pub wq: bool,
  pub bk: bool,
  pub bq: bool,
}

#[derive(Clone, Debug)]
struct Undo {
  mv: Move,
  captured: Option<Piece>,
  captured_square: usize,
  castling: CastlingRights,
  ep: Option<usize>,
}

pub const fn file_of(square: usize) -> usize {
  square & 7
}

pub const fn rank_of(square: usize) -> usize {
  square >> 3
}

pub const fn index_of(file: usize, rank: usize) -> usize {
  rank * 8 + file
}

pub fn name_of(square: usize) -> String {
  let file = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'][file_of(square)];
  format!("{}{}", file, 8 - rank_of(square))
}

fn inside(file: isize, rank: isize) -> bool {
  (0..8).contains(&file) && (0..8).contains(&rank)
}

const KNIGHT_DIRS: [(isize, isize); 8] = [
  (1, 2),
  (2, 1),
  (2, -1),
  (1, -2),
  (-1, -2),
  (-2, -1),
  (-2, 1),
  (-1, 2),
];

const DIAGONALS: [(isize, isize); 4] = [(1, 1), (1, -1), (-1, 1), (-1, -1)];
const ORTHOGONALS: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
const KING_DIRS: [(isize, isize); 8] = [
  (1, 1),
  (1, -1),
  (-1, 1),
  (-1, -1),
  (1, 0),
  (-1, 0),
  (0, 1),
  (0, -1),
];

const PROMOTIONS: [PieceKind; 4] = [
  PieceKind::Queen,
  PieceKind::Rook,
  PieceKind::Bishop,
  PieceKind::Knight,
];

#[derive(Clone, Debug)]
pub struct Chess {
  pub squares: [Option<Piece>; 64],
  pub turn: Color,
  pub castling: CastlingRights,
  pub ep: Option<usize>,
  history: Vec<Undo>,
}

impl Default for Chess {
  fn default() -> Self {
    Chess::from_fen(START_FEN).expect("start position")
  }
}

impl Chess {
  pub fn from_fen(fen: &str) -> Result<Chess, String> {
    let mut fields = fen.split_whitespace();
    let placement = fields.next().unwrap_or("");
    let turn = fields.next().unwrap_or("w");
    let castling = fields.next().unwrap_or("-");
    let ep = fields.next().unwrap_or("-");

    let mut squares: [Option<Piece>; 64] = [None; 64];
    let mut rank: usize = 0;
    let mut file: usize = 0;
    for ch in placement.chars() {
      if ch == '/' {
        rank += 1;
        file = 0;
      } else if ('1'..='8').contains(&ch) {
        file += ch.to_digit(10).unwrap_or(0) as usize;
      } else {
        let color = if ch.is_ascii_uppercase() {
          Color::White
        } else {
          Color::Black
        };
        let kind = PieceKind::from_char(ch.to_ascii_lowercase())
          .ok_or_else(|| format!("bad piece '{ch}' in {fen}"))?;
        if rank < 8 && file < 8 {
          squares[index_of(file, rank)] = Some(Piece { kind, color });
        }
        file += 1;
      }
    }

    let ep = if ep == "-" || ep.is_empty() {
      None
    } else {
      let bytes: Vec<char> = ep.chars().collect();
      let file = bytes
        .first()
        .and_then(|c| "abcdefgh".find(*c))
        .ok_or_else(|| format!("bad en passant field '{ep}'"))?;
      let rank = bytes
        .get(1)
        .and_then(|c| c.to_digit(10))
        .ok_or_else(|| format!("bad en passant field '{ep}'"))? as usize;
      Some(8 * (8 - rank) + file)
    };

    Ok(Chess {
      squares,
      turn: if turn == "b" { Color::Black } else { Color::White },
      castling: CastlingRights {
        wk: castling.contains('K'),
        wq: castling.contains('Q'),
        bk: castling.contains('k'),
        bq: castling.contains('q'),
      },
      ep,
      history: Vec::new(),
    })
  }

  pub fn fen(&self) -> String {
    let mut out = String::new();
    for rank in 0..8 {
      let mut empty = 0;
      for file in 0..8 {
        match self.squares[index_of(file, rank)] {
          None => empty += 1,
          Some(piece) => {
            if empty > 0 {
              out.push_str(&empty.to_string());
              empty = 0;
            }
            let ch = piece.kind.as_char();
            out.push(if piece.color == Color::White {
              ch.to_ascii_uppercase()
            } else {
              ch
            });
          }
        }
      }
      if empty > 0 {
        out.push_str(&empty.to_string());
      }
      if rank < 7 {
        out.push('/');
      }
    }

    let mut castle = String::new();
    if self.castling.wk {
      castle.push('K');
    }
    if self.castling.wq {
      castle.push('Q');
    }
    if self.castling.bk {
      castle.push('k');
    }
    if self.castling.bq {
      castle.push('q');
    }
    if castle.is_empty() {
      castle.push('-');
    }

    let ep = match self.ep {
      Some(square) => name_of(square),
      None => "-".to_string(),
    };

    format!(
      "{} {} {} {} 0 1",
      out,
      self.turn.as_char(),
      castle,
      ep
    )
  }

#[allow(dead_code)]
  pub fn legal_moves(&self) -> Vec<Move> {
    let mut moves = self.pseudo_moves();
    moves.retain(|mv| self.is_legal(mv));
    moves
  }

#[allow(dead_code)]
  pub fn legal_moves_from(&self, square: usize) -> Vec<Move> {
    self
      .legal_moves()
      .into_iter()
      .filter(|mv| mv.from == square)
      .collect()
  }

#[allow(dead_code)]
  /// Legal destination squares of the piece on `square`, deduplicated and in
  /// move-generation order (promotions collapse to one entry).
  pub fn target_squares(&self, square: usize) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for mv in self.legal_moves_from(square) {
      if !out.contains(&mv.to) {
        out.push(mv.to);
      }
    }
    out
  }

  /// Destination squares under king-capture rules: no self-check filter, so a
  /// king can be captured and a pinned piece may still move. Promotions
  /// collapse to one entry.
  pub fn capture_targets(&self, square: usize) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for mv in self.pseudo_moves() {
      if mv.from == square && !out.contains(&mv.to) {
        out.push(mv.to);
      }
    }
    out
  }

  /// Finds a king-capture move; promotions resolve to a queen.
  pub fn find_capture_move(&self, from: usize, to: usize) -> Option<Move> {
    if from >= 64 || to >= 64 || from == to {
      return None;
    }
    let candidates: Vec<Move> = self
      .pseudo_moves()
      .into_iter()
      .filter(|mv| mv.from == from && mv.to == to)
      .collect();
    candidates
      .iter()
      .find(|mv| mv.promotion == Some(PieceKind::Queen))
      .copied()
      .or_else(|| candidates.first().copied())
  }

  /// Finds the promotion move for the piece the player picked.
  pub fn find_capture_promotion(
    &self,
    from: usize,
    to: usize,
    kind: PieceKind,
  ) -> Option<Move> {
    if from >= 64 || to >= 64 || from == to {
      return None;
    }
    self
      .pseudo_moves()
      .into_iter()
      .find(|mv| mv.from == from && mv.to == to && mv.promotion == Some(kind))
  }

  /// Passes the turn without a move (a missed throw). En passant expires.
  pub fn pass_turn(&mut self) {
    self.turn = self.turn.other();
    self.ep = None;
  }

  pub fn is_legal(&self, mv: &Move) -> bool {
    let mut probe = self.clone();
    let undo = probe.apply(mv);
    let ok = !probe.is_attacked(probe.king_square(mv.color), mv.color.other());
    probe.un_apply(undo);
    ok
  }

  pub fn make_move(&mut self, mv: &Move) {
    let undo = self.apply(mv);
    self.history.push(undo);
  }

  #[allow(dead_code)]
  pub fn takeback(&mut self) -> Option<Move> {
    let undo = self.history.pop()?;
    let mv = undo.mv;
    self.un_apply(undo);
    Some(mv)
  }

  #[allow(dead_code)]
  pub fn last_move(&self) -> Option<Move> {
    self.history.last().map(|undo| undo.mv)
  }

  pub fn in_check(&self, color: Color) -> bool {
    self.is_attacked(self.king_square(color), color.other())
  }

  pub fn king_square(&self, color: Color) -> Option<usize> {
    (0..64).find(|&square| {
      matches!(
        self.squares[square],
        Some(Piece {
          kind: PieceKind::King,
          color: c
        }) if c == color
      )
    })
  }

#[allow(dead_code)]
  pub fn is_checkmate(&self) -> bool {
    self.in_check(self.turn) && self.legal_moves().is_empty()
  }

#[allow(dead_code)]
  pub fn is_stalemate(&self) -> bool {
    !self.in_check(self.turn) && self.legal_moves().is_empty()
  }

  /// Finds a legal move from `from` to `to`; promotions resolve to a queen.
  #[allow(dead_code)]
  pub fn find_move(&self, from: usize, to: usize) -> Option<Move> {
    if from >= 64 || to >= 64 || from == to {
      return None;
    }
    let candidates: Vec<Move> = self
      .legal_moves()
      .into_iter()
      .filter(|mv| mv.from == from && mv.to == to)
      .collect();
    candidates
      .iter()
      .find(|mv| mv.promotion == Some(PieceKind::Queen))
      .copied()
      .or_else(|| candidates.first().copied())
  }

  fn apply(&mut self, mv: &Move) -> Undo {
    let moving = self.squares[mv.from].expect("move from an empty square");
    let mut undo = Undo {
      mv: *mv,
      captured: self.squares[mv.to],
      captured_square: mv.to,
      castling: self.castling,
      ep: self.ep,
    };

    if mv.en_passant {
      undo.captured_square = index_of(file_of(mv.to), rank_of(mv.from));
      undo.captured = self.squares[undo.captured_square];
      self.squares[undo.captured_square] = None;
    } else {
      self.squares[mv.to] = None;
    }

    self.squares[mv.from] = None;
    self.squares[mv.to] = Some(Piece {
      kind: mv.promotion.unwrap_or(moving.kind),
      color: moving.color,
    });

    if let Some(castle) = mv.castle {
      let rank = rank_of(mv.from);
      let (rook_from, rook_to) = match castle {
        Castle::King => (index_of(7, rank), index_of(5, rank)),
        Castle::Queen => (index_of(0, rank), index_of(3, rank)),
      };
      self.squares[rook_to] = self.squares[rook_from];
      self.squares[rook_from] = None;
    }

    self.update_castling(mv.from, mv.to);

    self.ep = if moving.kind == PieceKind::Pawn
      && rank_of(mv.to).abs_diff(rank_of(mv.from)) == 2
    {
      Some(index_of(
        file_of(mv.from),
        (rank_of(mv.from) + rank_of(mv.to)) / 2,
      ))
    } else {
      None
    };

    self.turn = self.turn.other();
    undo
  }

  fn un_apply(&mut self, undo: Undo) {
    let mv = undo.mv;
    let moving = self.squares[mv.to].expect("undo of an empty square");

    self.squares[mv.to] = None;
    self.squares[mv.from] = Some(Piece {
      kind: if Some(moving.kind) == mv.promotion {
        PieceKind::Pawn
      } else {
        moving.kind
      },
      color: moving.color,
    });
    self.squares[undo.captured_square] = undo.captured;

    if let Some(castle) = mv.castle {
      let rank = rank_of(mv.from);
      let (rook_from, rook_to) = match castle {
        Castle::King => (index_of(7, rank), index_of(5, rank)),
        Castle::Queen => (index_of(0, rank), index_of(3, rank)),
      };
      self.squares[rook_from] = self.squares[rook_to];
      self.squares[rook_to] = None;
    }

    self.castling = undo.castling;
    self.ep = undo.ep;
    self.turn = self.turn.other();
  }

  fn update_castling(&mut self, from: usize, to: usize) {
    for square in [from, to] {
      match square {
        s if s == index_of(4, 7) => {
          self.castling.wk = false;
          self.castling.wq = false;
        }
        s if s == index_of(0, 7) => self.castling.wq = false,
        s if s == index_of(7, 7) => self.castling.wk = false,
        s if s == index_of(4, 0) => {
          self.castling.bk = false;
          self.castling.bq = false;
        }
        s if s == index_of(0, 0) => self.castling.bq = false,
        s if s == index_of(7, 0) => self.castling.bk = false,
        _ => {}
      }
    }
  }

  fn is_attacked(&self, square: Option<usize>, by: Color) -> bool {
    let Some(square) = square else {
      return false;
    };
    let file = file_of(square) as isize;
    let rank = rank_of(square) as isize;

    // pawns
    let pawn_rank = rank + if by == Color::White { 1 } else { -1 };
    for df in [-1isize, 1] {
      let f = file + df;
      if !inside(f, pawn_rank) {
        continue;
      }
      if let Some(piece) = self.squares[index_of(f as usize, pawn_rank as usize)] {
        if piece.kind == PieceKind::Pawn && piece.color == by {
          return true;
        }
      }
    }

    // knights
    for (df, dr) in KNIGHT_DIRS {
      let (f, r) = (file + df, rank + dr);
      if !inside(f, r) {
        continue;
      }
      if let Some(piece) = self.squares[index_of(f as usize, r as usize)] {
        if piece.kind == PieceKind::Knight && piece.color == by {
          return true;
        }
      }
    }

    // king
    for (df, dr) in KING_DIRS {
      let (f, r) = (file + df, rank + dr);
      if !inside(f, r) {
        continue;
      }
      if let Some(piece) = self.squares[index_of(f as usize, r as usize)] {
        if piece.kind == PieceKind::King && piece.color == by {
          return true;
        }
      }
    }

    // sliding pieces
    let slide = |dirs: &[(isize, isize)], kinds: &[PieceKind]| -> bool {
      for &(df, dr) in dirs {
        let mut f = file + df;
        let mut r = rank + dr;
        while inside(f, r) {
          if let Some(piece) = self.squares[index_of(f as usize, r as usize)] {
            if piece.color == by && kinds.contains(&piece.kind) {
              return true;
            }
            break;
          }
          f += df;
          r += dr;
        }
      }
      false
    };

    slide(&ORTHOGONALS, &[PieceKind::Rook, PieceKind::Queen])
      || slide(&DIAGONALS, &[PieceKind::Bishop, PieceKind::Queen])
  }

  fn pseudo_moves(&self) -> Vec<Move> {
    let mut moves = Vec::new();
    for square in 0..64 {
      let Some(piece) = self.squares[square] else {
        continue;
      };
      if piece.color != self.turn {
        continue;
      }
      match piece.kind {
        PieceKind::Pawn => self.pawn_moves(square, &piece, &mut moves),
        PieceKind::Knight => self.step_moves(square, &piece, &KNIGHT_DIRS, &mut moves),
        PieceKind::King => {
          self.step_moves(square, &piece, &KING_DIRS, &mut moves);
          self.castling_moves(square, &piece, &mut moves);
        }
        PieceKind::Bishop => self.slide_moves(square, &piece, &DIAGONALS, &mut moves),
        PieceKind::Rook => self.slide_moves(square, &piece, &ORTHOGONALS, &mut moves),
        PieceKind::Queen => {
          self.slide_moves(square, &piece, &DIAGONALS, &mut moves);
          self.slide_moves(square, &piece, &ORTHOGONALS, &mut moves);
        }
      }
    }
    moves
  }

  fn pawn_moves(&self, from: usize, piece: &Piece, out: &mut Vec<Move>) {
    let file = file_of(from);
    let rank = rank_of(from);
    let (dir, start_rank, last_rank): (isize, usize, usize) = if piece.color == Color::White {
      (-1, 6, 0)
    } else {
      (1, 1, 7)
    };
    let next_rank = rank as isize + dir;

    if inside(file as isize, next_rank) {
      let next_rank = next_rank as usize;
      let one_ahead = index_of(file, next_rank);
      if self.squares[one_ahead].is_none() {
        self.push_pawn_move(from, one_ahead, piece, next_rank == last_rank, None, out);
        let two_rank = (rank as isize + 2 * dir) as usize;
        if rank == start_rank && self.squares[index_of(file, two_rank)].is_none() {
          out.push(Move::new(from, index_of(file, two_rank), *piece, None));
        }
      }
    }

    for df in [-1isize, 1] {
      let f = file as isize + df;
      if !inside(f, next_rank) {
        continue;
      }
      let next_rank = next_rank as usize;
      let target = index_of(f as usize, next_rank);
      match self.squares[target] {
        Some(occupant) if occupant.color != piece.color => {
          self.push_pawn_move(
            from,
            target,
            piece,
            next_rank == last_rank,
            Some(occupant.kind),
            out,
          );
        }
        None if self.ep == Some(target) => {
          out.push(Move {
            from,
            to: target,
            piece: PieceKind::Pawn,
            color: piece.color,
            captured: Some(PieceKind::Pawn),
            castle: None,
            en_passant: true,
            promotion: None,
          });
        }
        _ => {}
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn push_pawn_move(
    &self,
    from: usize,
    to: usize,
    piece: &Piece,
    promotes: bool,
    captured: Option<PieceKind>,
    out: &mut Vec<Move>,
  ) {
    if !promotes {
      out.push(Move::new(from, to, *piece, captured));
      return;
    }
    for promotion in PROMOTIONS {
      let mut mv = Move::new(from, to, *piece, captured);
      mv.promotion = Some(promotion);
      out.push(mv);
    }
  }

  fn step_moves(&self, from: usize, piece: &Piece, dirs: &[(isize, isize)], out: &mut Vec<Move>) {
    let file = file_of(from) as isize;
    let rank = rank_of(from) as isize;
    for &(df, dr) in dirs {
      let (f, r) = (file + df, rank + dr);
      if !inside(f, r) {
        continue;
      }
      let to = index_of(f as usize, r as usize);
      match self.squares[to] {
        Some(occupant) if occupant.color == piece.color => continue,
        Some(occupant) => out.push(Move::new(from, to, *piece, Some(occupant.kind))),
        None => out.push(Move::new(from, to, *piece, None)),
      }
    }
  }

  fn slide_moves(&self, from: usize, piece: &Piece, dirs: &[(isize, isize)], out: &mut Vec<Move>) {
    let file = file_of(from) as isize;
    let rank = rank_of(from) as isize;
    for &(df, dr) in dirs {
      let mut f = file + df;
      let mut r = rank + dr;
      while inside(f, r) {
        let to = index_of(f as usize, r as usize);
        match self.squares[to] {
          Some(occupant) => {
            if occupant.color != piece.color {
              out.push(Move::new(from, to, *piece, Some(occupant.kind)));
            }
            break;
          }
          None => out.push(Move::new(from, to, *piece, None)),
        }
        f += df;
        r += dr;
      }
    }
  }

  fn castling_moves(&self, from: usize, piece: &Piece, out: &mut Vec<Move>) {
    let rank = if piece.color == Color::White { 7 } else { 0 };
    if from != index_of(4, rank) {
      return;
    }
    let enemy = piece.color.other();
    if self.is_attacked(Some(from), enemy) {
      return;
    }

    let (king_side, queen_side) = if piece.color == Color::White {
      (self.castling.wk, self.castling.wq)
    } else {
      (self.castling.bk, self.castling.bq)
    };

    if king_side {
      let f1 = index_of(5, rank);
      let g1 = index_of(6, rank);
      let h1 = index_of(7, rank);
      let ok = matches!(
        self.squares[h1],
        Some(Piece {
          kind: PieceKind::Rook,
          color
        }) if color == piece.color
      ) && self.squares[f1].is_none()
        && self.squares[g1].is_none()
        && !self.is_attacked(Some(f1), enemy)
        && !self.is_attacked(Some(g1), enemy);
      if ok {
        let mut mv = Move::new(from, g1, *piece, None);
        mv.castle = Some(Castle::King);
        out.push(mv);
      }
    }

    if queen_side {
      let b1 = index_of(1, rank);
      let c1 = index_of(2, rank);
      let d1 = index_of(3, rank);
      let a1 = index_of(0, rank);
      let ok = matches!(
        self.squares[a1],
        Some(Piece {
          kind: PieceKind::Rook,
          color
        }) if color == piece.color
      ) && self.squares[b1].is_none()
        && self.squares[c1].is_none()
        && self.squares[d1].is_none()
        && !self.is_attacked(Some(c1), enemy)
        && !self.is_attacked(Some(d1), enemy);
      if ok {
        let mut mv = Move::new(from, c1, *piece, None);
        mv.castle = Some(Castle::Queen);
        out.push(mv);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn perft(game: &mut Chess, depth: u32) -> u64 {
    if depth == 0 {
      return 1;
    }
    let moves = game.legal_moves();
    if depth == 1 {
      return moves.len() as u64;
    }
    let mut nodes = 0;
    for mv in moves {
      game.make_move(&mv);
      nodes += perft(game, depth - 1);
      game.takeback();
    }
    nodes
  }

  #[test]
  fn capture_rules_ignore_check() {
    // White is checked by the rook on e3; under king-capture rules the queen may
    // still move to h2, which plain chess forbids.
    let game = Chess::from_fen("4k3/8/8/8/8/4r3/8/4K2Q w - - 0 1").unwrap();
    assert!(!game.target_squares(63).contains(&55));
    assert!(game.capture_targets(63).contains(&55));
  }

  #[test]
  fn perft_start_position() {
    let mut game = Chess::from_fen(START_FEN).unwrap();
    assert_eq!(perft(&mut game, 1), 20);
    assert_eq!(perft(&mut game, 2), 400);
    assert_eq!(perft(&mut game, 3), 8902);
  }

  #[test]
  fn perft_kiwipete() {
    let mut game =
      Chess::from_fen("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1")
        .unwrap();
    assert_eq!(perft(&mut game, 1), 48);
    assert_eq!(perft(&mut game, 2), 2039);
    assert_eq!(perft(&mut game, 3), 97862);
  }

  #[test]
  fn perft_en_passant_and_castling() {
    let mut game =
      Chess::from_fen("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1").unwrap();
    assert_eq!(perft(&mut game, 1), 14);
    assert_eq!(perft(&mut game, 2), 191);
    assert_eq!(perft(&mut game, 3), 2812);
  }

  #[test]
  fn perft_promotions() {
    let mut game = Chess::from_fen("n1n5/PPPk4/8/8/8/8/4Kppp/5N1N b - - 0 1").unwrap();
    assert_eq!(perft(&mut game, 1), 24);
    assert_eq!(perft(&mut game, 2), 496);
    assert_eq!(perft(&mut game, 3), 9483);
  }

  #[test]
  fn fen_round_trip() {
    for fen in [
      START_FEN,
      "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
      "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
      "n1n5/PPPk4/8/8/8/8/4Kppp/5N1N b - - 0 1",
    ] {
      let game = Chess::from_fen(fen).unwrap();
      assert_eq!(game.fen(), fen);
    }
  }

  #[test]
  fn mate_and_stalemate() {
    let mate = Chess::from_fen("rnb1kbnr/pppp1ppp/8/4p3/6Pq/5P2/PPPPP2P/RNBQKBNR w KQkq - 1 3").unwrap();
    assert!(mate.is_checkmate());
    assert!(!mate.is_stalemate());

    let stale = Chess::from_fen("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1").unwrap();
    assert!(stale.is_stalemate());
    assert!(!stale.is_checkmate());
  }
}
