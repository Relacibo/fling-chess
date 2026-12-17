//! Per-game state: two seats, a 60 s clock per side (no increment, server
//! side), throw / drop handling and the state messages that go out to the
//! clients.

use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::json;
use tokio::sync::broadcast;

use crate::chess::{Chess, Color, PieceKind};
use crate::fling;

/// Clock per side in milliseconds (no increment).
pub const CLOCK_MS: i64 = 60_000;
/// Online friction is fixed so both clients animate the same path.
pub const FRICTION: f64 = 0.1;
/// Broadcast buffer per game.
const BROADCAST_CAPACITY: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Seat {
  W,
  B,
  Spec,
}

impl Seat {
  pub fn as_str(self) -> &'static str {
    match self {
      Seat::W => "w",
      Seat::B => "b",
      Seat::Spec => "spec",
    }
  }

  pub fn color(self) -> Option<Color> {
    match self {
      Seat::W => Some(Color::White),
      Seat::B => Some(Color::Black),
      Seat::Spec => None,
    }
  }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
  Waiting,
  Playing,
  Over,
}

#[derive(Clone, Debug, Serialize)]
pub struct Last {
  pub from: usize,
  pub to: Option<usize>,
  pub vx: f64,
  pub vy: f64,
  pub thrown: bool,
  pub ts: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Clock {
  pub w: i64,
  pub b: i64,
}

/// A barrier the defender drew: a line in board units (0..8). Axis-aligned
/// edges run corner to corner of one square; diagonals run center to center.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Barrier {
  pub x1: f64,
  pub y1: f64,
  pub x2: f64,
  pub y2: f64,
}

/// Which colour each seat plays (swapped by a rematch).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Colors {
  pub w: &'static str,
  pub b: &'static str,
}

/// Display names of the two colours (`None` for a guest). A rematch swaps the
/// seats, so the colours keep their names.
#[derive(Clone, Debug, Serialize)]
pub struct Players {
  pub w: Option<String>,
  pub b: Option<String>,
}

/// What a subject got when it asked for a seat: a seat of this game, or none
/// (spectator — both seats belong to somebody else).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Claim {
  Seat(Seat),
  Spectator,
}

impl Claim {
  /// The seat as it goes over the internal API, `None` for a spectator.
  pub fn seat(self) -> Option<Seat> {
    match self {
      Claim::Seat(seat) => Some(seat),
      Claim::Spectator => None,
    }
  }
}

/// Who already asked for a rematch after the game ended.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Rematch {
  pub w: bool,
  pub b: bool,
}

/// A pawn landed on the last rank: the move waits for the piece the player
/// picked. `fen` still shows the pawn on `from` until the choice arrives.
#[derive(Clone, Debug, Serialize)]
pub struct Pending {
  pub from: usize,
  pub to: usize,
  pub color: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct State {
  pub fen: String,
  pub turn: String,
  pub status: Status,
  pub result: Option<String>,
  pub clock: Clock,
  pub last: Option<Last>,
  pub promotion: Option<Pending>,
  pub rematch: Rematch,
  pub barrier: Option<Barrier>,
  pub colors: Colors,
  pub players: Players,
}

pub struct Inner {
  chess: Chess,
  status: Status,
  result: Option<String>,
  clocks: [i64; 2],
  turn_started: Option<Instant>,
  /// When this turn began (not reset by `settle_clock`): the time a thrower
  /// may get back for the flight.
  turn_began: Option<Instant>,
  last: Option<Last>,
  promotion: Option<Pending>,
  /// Both sides must agree before the game restarts.
  rematch: [bool; 2],
  /// The defender may draw one barrier per opposing turn.
  barrier: Option<Barrier>,
  /// Seat W plays black after a rematch.
  swapped: bool,
  /// The subject (`Session::sub`) that owns each seat, independent of the
  /// colour it plays; a rematch keeps it.
  subs: [Option<String>; 2],
  /// Login name for display per seat (`None` for guests); a rematch swaps it
  /// with the seat, so the colour keeps its player's name.
  names: [Option<String>; 2],
  /// Connection id currently holding the seat, if any.
  seats: [Option<u64>; 2],
  /// A seat counts as taken once somebody connected for it, even if that socket
  /// is gone again: the subject still owns the seat.
  joined: [bool; 2],
}

pub struct Game {
  pub id: String,
  pub tx: broadcast::Sender<String>,
  inner: Mutex<Inner>,
  /// Test/smoke escape hatch: one subject may take both seats.
  allow_self_play: bool,
}

/// `true` when `ALLOW_SELF_PLAY=1` is set (tests, smoke, not production).
pub fn self_play_from_env() -> bool {
  matches!(
    std::env::var("ALLOW_SELF_PLAY"),
    Ok(value) if !value.trim().is_empty() && value.trim() != "0"
  )
}

pub fn epoch_ms() -> i64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_millis() as i64)
    .unwrap_or(0)
}

/// Seats are 0 (W) and 1 (B), independent of the colour they play.
fn seat_index(seat: Seat) -> usize {
  if seat == Seat::W { 0 } else { 1 }
}

fn index_seat(index: usize) -> Seat {
  if index == 0 { Seat::W } else { Seat::B }
}

/// The requested seat as an index; a spectator seat means "no preference".
fn preferred_index(seat: Option<Seat>) -> Option<usize> {
  match seat {
    Some(Seat::W) => Some(0),
    Some(Seat::B) => Some(1),
    _ => None,
  }
}

fn turn_index(chess: &Chess) -> usize {
  if chess.turn == Color::White {
    0
  } else {
    1
  }
}

impl Game {
  pub fn new(id: String) -> Game {
    Game::with_self_play(id, self_play_from_env())
  }

  /// `allow_self_play` is only for tests and smoke runs: normally one subject
  /// can only ever hold one seat of a game.
  pub fn with_self_play(id: String, allow_self_play: bool) -> Game {
    let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
    Game {
      id,
      tx,
      allow_self_play,
      inner: Mutex::new(Inner {
        chess: Chess::default(),
        status: Status::Waiting,
        result: None,
        clocks: [CLOCK_MS, CLOCK_MS],
        turn_started: None,
        turn_began: None,
        last: None,
        promotion: None,
        rematch: [false, false],
        barrier: None,
        swapped: false,
        subs: [None, None],
        names: [None, None],
        seats: [None, None],
        joined: [false, false],
      }),
    }
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
    self.inner.lock().unwrap_or_else(|poison| poison.into_inner())
  }

  /// Connection id that currently holds a seat (for the ping probe).
  pub fn seat_connection(&self, seat: Seat) -> Option<u64> {
    let inner = self.lock();
    match seat {
      Seat::W => inner.seats[0],
      Seat::B => inner.seats[1],
      Seat::Spec => None,
    }
  }

  /// The seat this subject owns, if any. Seats are assigned by the matchmaker
  /// over the internal API — never by a client.
  pub fn seat_of(&self, sub: &str) -> Option<Seat> {
    self.lock().seat_of(sub).map(index_seat)
  }

  /// Assigns a seat to `sub`. `preferred` is the seat the caller wants (the
  /// matchmaker knows who joined which way); without one the first free seat is
  /// used.
  ///
  /// * a subject that already holds a seat keeps it — this is what makes a
  ///   reload or a second visit of the invite link harmless — unless
  ///   `ALLOW_SELF_PLAY` lets it take a second one (tests only; a socket still
  ///   resolves to the first seat the subject owns);
  /// * a taken seat is skipped, so the second person gets the other seat
  ///   (queue pairing, the creator of a room).
  pub fn claim_seat(&self, preferred: Option<Seat>, sub: &str) -> Claim {
    self.claim(preferred, sub, None, true)
  }

  /// Like [`Game::claim_seat`], with the display name of a logged-in player
  /// (the matchmaker passes the session login; guests pass `None`).
  pub fn claim_seat_named(
    &self,
    preferred: Option<Seat>,
    sub: &str,
    name: Option<&str>,
  ) -> Claim {
    self.claim(preferred, sub, name, true)
  }

  /// Like [`Game::claim_seat`], but a taken seat is not replaced by the other
  /// one: a seat invitation names one seat, and if somebody else holds it (or
  /// `preferred` is `None` and the subject holds nothing) the answer is
  /// "spectator". This is what makes an invite link useless for a second sub.
  pub fn claim_seat_strict(&self, preferred: Option<Seat>, sub: &str) -> Claim {
    self.claim(preferred, sub, None, false)
  }

  pub fn claim_seat_strict_named(
    &self,
    preferred: Option<Seat>,
    sub: &str,
    name: Option<&str>,
  ) -> Claim {
    self.claim(preferred, sub, name, false)
  }

  fn claim(
    &self,
    preferred: Option<Seat>,
    sub: &str,
    name: Option<&str>,
    fallback: bool,
  ) -> Claim {
    let wanted = preferred_index(preferred);
    let clean_name = name
      .map(str::trim)
      .filter(|name| !name.is_empty())
      .map(str::to_string);
    let mut inner = self.lock();
    let held = inner.seat_of(sub);
    if let Some(index) = held {
      // a login token can arrive after a guest join; keep the name current
      if let Some(name) = clean_name.as_ref() {
        inner.names[index] = Some(name.clone());
      }
      if !self.allow_self_play {
        return Claim::Seat(index_seat(index));
      }
      if wanted.is_none() || wanted == Some(index) {
        return Claim::Seat(index_seat(index));
      }
    }
    let order: Vec<usize> = match (wanted, fallback) {
      (Some(0), true) => vec![0, 1],
      (Some(_), true) => vec![1, 0],
      (None, true) => vec![0, 1],
      (Some(index), false) => vec![index],
      (None, false) => Vec::new(),
    };
    for index in order {
      if inner.subs[index].is_some() {
        continue; // somebody else holds it
      }
      inner.subs[index] = Some(sub.to_string());
      inner.names[index] = clean_name.clone();
      return Claim::Seat(index_seat(index));
    }
    // both seats are taken: the subject watches (or keeps the seat it had)
    match held {
      Some(index) => Claim::Seat(index_seat(index)),
      None => Claim::Spectator,
    }
  }

  pub fn subscribe(&self) -> broadcast::Receiver<String> {
    self.tx.subscribe()
  }

  pub fn state(&self) -> State {
    let inner = self.lock();
    inner.state()
  }

  pub fn state_json(&self) -> String {
    let state = self.state();
    let mut value = serde_json::to_value(&state).unwrap_or_else(|_| json!({}));
    value["type"] = json!("state");
    value.to_string()
  }

  pub fn welcome_json(&self, seat: Seat) -> String {
    let state = self.state();
    json!({
      "type": "welcome",
      "seat": seat,
      "game": self.id,
      "state": state,
    })
    .to_string()
  }

  /// Claims the seat of a verified subject. A reconnect with the same subject
  /// replaces the old socket; without a seat the socket is a spectator.
  ///
  /// The game starts as soon as both seats have connected at least once.
  pub fn join(&self, connection: u64, sub: Option<&str>) -> Seat {
    let seat = {
      let mut inner = self.lock();
      let index = sub.and_then(|sub| inner.seat_of(sub));
      match index {
        None => Seat::Spec,
        Some(index) => {
          inner.seats[index] = Some(connection);
          inner.joined[index] = true;
          if inner.status == Status::Waiting && inner.joined[0] && inner.joined[1] {
            inner.status = Status::Playing;
            inner.turn_started = Some(Instant::now());
            inner.turn_began = inner.turn_started;
          }
          index_seat(index)
        }
      }
    };
    self.broadcast();
    seat
  }

  /// The socket is gone. The seat stays owned by its subject, the clock keeps
  /// running — reconnect with the same identity or lose on time.
  pub fn leave(&self, connection: u64) {
    {
      let mut inner = self.lock();
      inner.settle_clock();
      for seat in inner.seats.iter_mut() {
        if *seat == Some(connection) {
          *seat = None;
        }
      }
    }
    self.broadcast();
  }

  /// Throws a piece: the landing square is recomputed from the impulse.
  pub fn throw(
    &self,
    connection: u64,
    seat: Seat,
    from: usize,
    vx: f64,
    vy: f64,
  ) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      throw_into(&mut inner, connection, seat, from, vx, vy)
    };
    self.broadcast();
    result
  }

  /// Draws the barrier for this defensive turn (replacing an earlier one).
  pub fn set_barrier(
    &self,
    connection: u64,
    seat: Seat,
    barrier: Barrier,
  ) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      inner.draw_barrier(connection, seat, barrier)
    };
    self.broadcast();
    result
  }

  /// Votes for a rematch. Both seats must vote; then the game restarts in
  /// place (same seats, same game id, colours stay).
  pub fn rematch(&self, connection: u64, seat: Seat) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      inner.vote_rematch(connection, seat)
    };
    self.broadcast();
    result
  }

  /// Picks the promotion piece after a pawn reached the last rank.
  pub fn promote(&self, connection: u64, seat: Seat, kind: PieceKind) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      promote_into(&mut inner, connection, seat, kind)
    };
    self.broadcast();
    result
  }

  /// Precise drop onto a field: validated against the legal moves.
  pub fn drop(&self, connection: u64, seat: Seat, from: usize, to: usize) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      drop_into(&mut inner, connection, seat, from, to)
    };
    self.broadcast();
    result
  }

  /// Server tick: ends the game when a clock runs out.
  pub fn tick(&self) -> bool {
    let expired = {
      let mut inner = self.lock();
      let before = inner.status;
      inner.settle_clock();
      inner.status != before
    };
    if expired {
      self.broadcast();
    }
    expired
  }

  pub fn broadcast(&self) {
    let text = self.state_json();
    let _ = self.tx.send(text);
  }
}

impl Inner {
  /// Index of the seat this subject owns, if any.
  fn seat_of(&self, sub: &str) -> Option<usize> {
    self
      .subs
      .iter()
      .position(|owner| owner.as_deref() == Some(sub))
  }

  fn state(&self) -> State {
    State {
      fen: self.chess.fen(),
      turn: self.chess.turn.as_char().to_string(),
      status: self.status,
      result: self.result.clone(),
      clock: Clock {
        w: self.clocks[0],
        b: self.clocks[1],
      },
      last: self.last.clone(),
      promotion: self.promotion.clone(),
      rematch: Rematch {
        w: self.rematch[0],
        b: self.rematch[1],
      },
      barrier: self.barrier,
      colors: Colors {
        w: if self.swapped { "b" } else { "w" },
        b: if self.swapped { "w" } else { "b" },
      },
      players: if self.swapped {
        Players {
          w: self.names[1].clone(),
          b: self.names[0].clone(),
        }
      } else {
        Players {
          w: self.names[0].clone(),
          b: self.names[1].clone(),
        }
      },
    }
  }

  /// Colour of a seat; a rematch swaps them.
  fn color_of(&self, seat: Seat) -> Option<Color> {
    match seat {
      Seat::Spec => None,
      Seat::W => Some(if self.swapped { Color::Black } else { Color::White }),
      Seat::B => Some(if self.swapped { Color::White } else { Color::Black }),
    }
  }

  fn check_turn(&self, connection: u64, seat: Seat) -> Result<(), String> {
    let Some(color) = self.color_of(seat) else {
      return Err("Zuschauer können nicht ziehen".to_string());
    };
    let index = seat_index(seat);
    if self.seats[index] != Some(connection) {
      return Err("Dieser Sitz ist woanders verbunden".to_string());
    }
    if self.status == Status::Waiting {
      return Err("Warte auf Gegner".to_string());
    }
    if self.status == Status::Over {
      return Err("Die Partie ist vorbei".to_string());
    }
    if self.promotion.is_some() {
      return Err("Beförderung ausstehend".to_string());
    }
    if self.chess.turn != color {
      return Err("Du bist nicht am Zug".to_string());
    }
    Ok(())
  }

  fn draw_barrier(
    &mut self,
    connection: u64,
    seat: Seat,
    barrier: Barrier,
  ) -> Result<(), String> {
    let Some(color) = self.color_of(seat) else {
      return Err("Zuschauer können keine Barriere ziehen".to_string());
    };
    let index = seat_index(seat);
    if self.seats[index] != Some(connection) {
      return Err("Dieser Sitz ist woanders verbunden".to_string());
    }
    if self.status != Status::Playing {
      return Err("Die Partie läuft nicht".to_string());
    }
    if self.chess.turn == color {
      return Err("Barrieren nur in der Verteidigung".to_string());
    }
    if !barrier_shape_ok(&barrier) {
      return Err("Ungültige Barriere".to_string());
    }
    self.barrier = Some(barrier);
    Ok(())
  }

  fn vote_rematch(&mut self, connection: u64, seat: Seat) -> Result<(), String> {
    if self.color_of(seat).is_none() {
      return Err("Zuschauer können keine Revanche fordern".to_string());
    }
    let index = seat_index(seat);
    if self.seats[index] != Some(connection) {
      return Err("Dieser Sitz ist woanders verbunden".to_string());
    }
    if self.status != Status::Over {
      return Err("Die Partie läuft noch".to_string());
    }
    self.rematch[index] = true;
    if self.rematch[0] && self.rematch[1] {
      // a rematch swaps the colours of the two seats
      self.swapped = !self.swapped;
      self.reset_for_rematch();
    }
    Ok(())
  }

  /// Fresh position, fresh clocks, same seats — a rematch without a link.
  fn reset_for_rematch(&mut self) {
    self.chess = Chess::default();
    self.status = Status::Playing;
    self.result = None;
    self.clocks = [CLOCK_MS, CLOCK_MS];
    self.turn_started = Some(Instant::now());
    self.turn_began = self.turn_started;
    self.last = None;
    self.promotion = None;
    self.rematch = [false, false];
    self.barrier = None;
  }

  /// Subtracts the time since the last message from the side to move.
  /// Charges the running clock to the side to move; returns the charged ms.
  fn settle_clock(&mut self) -> i64 {
    if self.status != Status::Playing {
      return 0;
    }
    let Some(started) = self.turn_started else {
      return 0;
    };
    let now = Instant::now();
    let elapsed = now.duration_since(started).as_millis() as i64;
    let index = turn_index(&self.chess);
    self.clocks[index] = (self.clocks[index] - elapsed).max(0);
    self.turn_started = Some(now);
    if self.clocks[index] == 0 {
      self.status = Status::Over;
      self.result = Some(if index == 0 { "0-1".to_string() } else { "1-0".to_string() });
    }
    elapsed
  }

  /// Bookkeeping after a successful move: clock, king capture, next turn.
  ///
  /// No check, no mate: the game is over when a king is gone. After the move
  /// the side to move is the one whose king may have been captured.
  fn finish_move(&mut self) {
    self.turn_started = Some(Instant::now());
    self.turn_began = self.turn_started;
    self.promotion = None;
    self.barrier = None;
    if self.chess.king_square(self.chess.turn).is_none() {
      self.status = Status::Over;
      self.result = Some(
        if self.chess.turn == Color::White {
          "0-1".to_string()
        } else {
          "1-0".to_string()
        },
      );
    } else {
      self.status = Status::Playing;
      self.result = None;
    }
  }
}

fn throw_into(
  inner: &mut Inner,
  connection: u64,
  seat: Seat,
  from: usize,
  vx: f64,
  vy: f64,
) -> Result<(), String> {
  if !vx.is_finite() || !vy.is_finite() {
    return Err("Ungültiger Wurf".to_string());
  }
  inner.check_turn(connection, seat)?;
  let piece = inner
    .chess
    .squares
    .get(from)
    .and_then(|square| *square)
    .ok_or_else(|| "Auf dem Startfeld steht keine Figur".to_string())?;
  if Some(piece.color) != inner.color_of(seat) {
    return Err("Das ist nicht deine Figur".to_string());
  }
  let began = inner.turn_began;
  let used = inner.settle_clock();
  if inner.status != Status::Playing {
    return Err("Die Partie läuft nicht".to_string());
  }

  let (vx, vy, speed) = fling::clamp_impulse(vx, vy);
  if !fling::is_throw(speed) {
    return Err("Zu schwach geworfen".to_string());
  }

  let barrier = inner.barrier.map(|b| [b.x1, b.y1, b.x2, b.y2]);
  let (_, to, flight_ms) = fling::resolve(&inner.chess, from, vx, vy, FRICTION, barrier);
  match to {
    Some(to) => {
      // the flight is only the animation of a move: credit its simulated time
      // back to the thrower, but never more than he spent on this turn
      let spent = began.map(|it| it.elapsed().as_millis() as i64).unwrap_or(used);
      let refund = flight_ms.min(spent.max(0) as f64).round() as i64;
      let index = seat_index(seat);
      inner.clocks[index] = inner.clocks[index] + refund;
      let promotes = inner
        .chess
        .find_capture_move(from, to)
        .and_then(|mv| mv.promotion)
        .is_some();
      if promotes {
        // the pawn touched down on the last rank: wait for the piece
        inner.promotion = Some(Pending {
          from,
          to,
          color: piece.color.as_char().to_string(),
        });
        inner.turn_started = Some(Instant::now());
      } else {
        fling::apply_throw(&mut inner.chess, from, to);
        inner.finish_move();
      }
    }
    None => {
      // a miss keeps the turn, but the throw is reset: the barrier goes away
      // and the defender may draw a new one for the next attempt
      inner.barrier = None;
      inner.turn_started = Some(Instant::now());
    }
  }
  inner.last = Some(Last {
    from,
    to,
    vx,
    vy,
    thrown: true,
    ts: epoch_ms(),
  });
  Ok(())
}

/// Axis edge (corner to corner of one square) or diagonal between two
/// diagonally adjacent centers — nothing else.
fn barrier_shape_ok(barrier: &Barrier) -> bool {
  let coords = [barrier.x1, barrier.y1, barrier.x2, barrier.y2];
  if coords
    .iter()
    .any(|value| !value.is_finite() || *value < 0.0 || *value > 8.0)
  {
    return false;
  }
  let dx = barrier.x2 - barrier.x1;
  let dy = barrier.y2 - barrier.y1;
  let is_int = |value: f64| (value - value.round()).abs() < 1e-9;
  let is_center = |value: f64| (value - value.floor() - 0.5).abs() < 1e-9;

  if is_int(barrier.x1)
    && is_int(barrier.y1)
    && is_int(barrier.x2)
    && is_int(barrier.y2)
  {
    return (dx.abs() == 1.0 && dy == 0.0) || (dy.abs() == 1.0 && dx == 0.0);
  }
  if is_center(barrier.x1)
    && is_center(barrier.y1)
    && is_center(barrier.x2)
    && is_center(barrier.y2)
  {
    return dx.abs() == 1.0 && dy.abs() == 1.0;
  }
  false
}

fn promote_into(
  inner: &mut Inner,
  connection: u64,
  seat: Seat,
  kind: PieceKind,
) -> Result<(), String> {
  let Some(pending) = inner.promotion.clone() else {
    return Err("Keine Beförderung ausstehend".to_string());
  };
  let Some(color) = inner.color_of(seat) else {
    return Err("Zuschauer können nicht ziehen".to_string());
  };
  if pending.color != color.as_char().to_string() {
    return Err("Das ist nicht deine Beförderung".to_string());
  }
  let index = seat_index(seat);
  if inner.seats[index] != Some(connection) {
    return Err("Dieser Sitz ist woanders verbunden".to_string());
  }
  inner.settle_clock();
  if inner.status != Status::Playing {
    return Err("Die Partie läuft nicht".to_string());
  }
  if !fling::apply_promotion(&mut inner.chess, pending.from, pending.to, kind) {
    return Err("Ungültige Beförderung".to_string());
  }
  inner.finish_move();
  Ok(())
}

fn drop_into(
  inner: &mut Inner,
  connection: u64,
  seat: Seat,
  from: usize,
  to: usize,
) -> Result<(), String> {
  inner.check_turn(connection, seat)?;
  let piece = inner
    .chess
    .squares
    .get(from)
    .and_then(|square| *square)
    .ok_or_else(|| "Auf dem Startfeld steht keine Figur".to_string())?;
  if Some(piece.color) != inner.color_of(seat) {
    return Err("Das ist nicht deine Figur".to_string());
  }
  inner.settle_clock();
  if inner.status != Status::Playing {
    return Err("Die Partie läuft nicht".to_string());
  }
  let mv = inner
    .chess
    .find_capture_move(from, to)
    .ok_or_else(|| "Ungültiger Zug".to_string())?;
  if mv.promotion.is_some() {
    inner.promotion = Some(Pending {
      from,
      to,
      color: piece.color.as_char().to_string(),
    });
    inner.turn_started = Some(Instant::now());
  } else {
    inner.chess.make_move(&mv);
    inner.finish_move();
  }
  inner.last = Some(Last {
    from,
    to: Some(to),
    vx: 0.0,
    vy: 0.0,
    thrown: false,
    ts: epoch_ms(),
  });
  Ok(())
}

impl std::fmt::Debug for Game {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Game").field("id", &self.id).finish()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::time::Duration;

  /// Pretends the current turn already took `ms` milliseconds.
  fn spend(inner: &mut Inner, ms: u64) {
    inner.turn_started = Some(Instant::now() - Duration::from_millis(ms));
    inner.turn_began = inner.turn_started;
  }

  /// Guests of a game; only the matchmaker hands out seats, so the tests do it
  /// the same way: one claim per seat before anybody connects.
  const W_SUB: &str = "g:white";
  const B_SUB: &str = "g:black";
  const WATCHER: &str = "g:watcher";

  fn seated(allow_self_play: bool) -> Game {
    let game = Game::with_self_play("test".to_string(), allow_self_play);
    assert_eq!(game.claim_seat(Some(Seat::W), W_SUB).seat(), Some(Seat::W));
    assert_eq!(game.claim_seat(Some(Seat::B), B_SUB).seat(), Some(Seat::B));
    game
  }

  fn game_with_two_players() -> Game {
    let game = seated(false);
    assert_eq!(game.join(1, Some(W_SUB)), Seat::W);
    assert_eq!(game.join(2, Some(B_SUB)), Seat::B);
    assert_eq!(game.join(3, Some(WATCHER)), Seat::Spec);
    game
  }

  #[test]
  fn second_player_starts_the_game() {
    let game = game_with_two_players();
    let state = game.state();
    assert_eq!(state.status, Status::Playing);
    assert_eq!(state.turn, "w");
    assert_eq!(state.clock.w, CLOCK_MS);
  }

  #[test]
  fn login_names_stay_with_their_colour_through_a_rematch() {
    let game = Game::with_self_play("test".to_string(), false);
    assert_eq!(
      game
        .claim_seat_named(Some(Seat::W), "li:alice", Some("Alice"))
        .seat(),
      Some(Seat::W)
    );
    assert_eq!(
      game
        .claim_seat_named(Some(Seat::B), "gh:7", Some("  Bob  "))
        .seat(),
      Some(Seat::B)
    );
    let state = game.state();
    assert_eq!(state.players.w.as_deref(), Some("Alice"));
    assert_eq!(state.players.b.as_deref(), Some("Bob"));

    // a guest has no login name; a later login on the same seat updates it
    let guest = Game::with_self_play("guest".to_string(), false);
    assert_eq!(guest.claim_seat(Some(Seat::W), "g:abc").seat(), Some(Seat::W));
    assert_eq!(guest.state().players.w, None);
    assert_eq!(
      guest
        .claim_seat_named(Some(Seat::W), "g:abc", Some("Alice"))
        .seat(),
      Some(Seat::W)
    );
    assert_eq!(guest.state().players.w.as_deref(), Some("Alice"));

    // a rematch swaps the seats (colours) and the names move with them
    game.lock().swapped = true;
    let state = game.state();
    assert_eq!(state.colors.w, "b");
    assert_eq!(state.players.w.as_deref(), Some("Bob"));
    assert_eq!(state.players.b.as_deref(), Some("Alice"));
  }

  #[test]
  fn a_successful_throw_credits_the_flight_time_back() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      spend(&mut inner, 1000);
    }
    game.throw(1, Seat::W, 52, 0.0, -9.88).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "b");
    // one second used, the ~405 ms flight of e2-e4 is credited back
    let used = CLOCK_MS - state.clock.w;
    assert!((500..=700).contains(&used), "charged {used} ms");
  }

  #[test]
  fn a_missed_throw_is_not_credited() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      spend(&mut inner, 1000);
    }
    // a1 straight up flies past everything and lands nowhere
    game.throw(1, Seat::W, 56, 0.0, -16.0).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "w", "the turn stays");
    assert_eq!(state.last.as_ref().unwrap().to, None);
    let used = CLOCK_MS - state.clock.w;
    assert!((900..=1150).contains(&used), "charged {used} ms");
  }

  #[test]
  fn the_credit_never_exceeds_the_time_spent() {
    let game = game_with_two_players();
    // thrown immediately: nothing to credit, the clock stays at its start
    game.throw(1, Seat::W, 52, 0.0, -9.88).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "b");
    assert!(state.clock.w <= CLOCK_MS, "clock grew to {}", state.clock.w);
    assert!(state.clock.w > CLOCK_MS - 100);
  }

  #[test]
  fn e2_is_thrown_to_e4_and_then_it_is_blacks_turn() {
    let game = game_with_two_players();
    // e2 = 52, e4 = 36, a two field throw needs ~9.88 squares/s at friction 0.1
    game.throw(1, Seat::W, 52, 0.0, -9.88).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "b");
    assert!(state.last.as_ref().unwrap().thrown);
    assert_eq!(state.last.as_ref().unwrap().to, Some(36));
    assert!(state.fen.contains("4P3"));
  }

  #[test]
  fn same_seat_may_not_throw_twice() {
    let game = game_with_two_players();
    game.throw(1, Seat::W, 52, 0.0, -9.88).expect("first throw");
    let error = game.throw(1, Seat::W, 51, 0.0, -9.88).unwrap_err();
    assert_eq!(error, "Du bist nicht am Zug");
  }

  #[test]
  fn spectator_cannot_move() {
    let game = game_with_two_players();
    assert_eq!(
      game.drop(3, Seat::Spec, 52, 36).unwrap_err(),
      "Zuschauer können nicht ziehen"
    );
    assert_eq!(
      game.throw(3, Seat::Spec, 52, 0.0, -9.88).unwrap_err(),
      "Zuschauer können nicht ziehen"
    );
  }

  #[test]
  fn drop_accepts_a_legal_move_only() {
    let game = game_with_two_players();
    assert!(game.drop(1, Seat::W, 52, 28).is_err());
    game.drop(1, Seat::W, 52, 36).expect("e2e4");
    assert_eq!(game.state().turn, "b");
  }

  #[test]
  fn a_missed_throw_keeps_the_position_and_the_turn() {
    let game = game_with_two_players();
    // a1 straight up hits nothing: the pawn slides past a2/a3 and misses
    game.throw(1, Seat::W, 56, 0.0, -16.0).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "w");
    assert_eq!(state.last.as_ref().unwrap().to, None);
    assert!(state.fen.starts_with("rnbqkbnr/pppppppp"));
  }

  #[test]
  fn a_disconnect_keeps_the_seat_for_its_subject() {
    let game = game_with_two_players();
    game.leave(2);
    assert_eq!(game.state().status, Status::Playing);
    // a socket without a seat of its own is only a spectator
    assert_eq!(game.join(4, Some("g:nobody")), Seat::Spec);
    // the subject claims the same seat again, the game just continues
    assert_eq!(game.join(5, Some(B_SUB)), Seat::B);
    assert_eq!(game.state().status, Status::Playing);
  }

  #[test]
  fn a_replaced_socket_cannot_move_anymore() {
    let game = game_with_two_players();
    assert_eq!(game.join(9, Some(W_SUB)), Seat::W);
    let error = game.drop(1, Seat::W, 52, 36).unwrap_err();
    assert_eq!(error, "Dieser Sitz ist woanders verbunden");
    game.drop(9, Seat::W, 52, 36).expect("the new socket moves");
  }

  #[test]
  fn a_socket_without_a_seat_cannot_start_the_game() {
    let game = seated(false);
    assert_eq!(game.join(1, Some("g:stranger")), Seat::Spec);
    assert_eq!(game.state().status, Status::Waiting);
    assert_eq!(game.join(2, Some(W_SUB)), Seat::W);
    assert_eq!(game.state().status, Status::Waiting);
    assert_eq!(game.join(3, Some(B_SUB)), Seat::B);
    assert_eq!(game.state().status, Status::Playing);
  }

  /* ---------------------------------------------------------------- *
   * seats: the matchmaker assigns them, never the client
   * ---------------------------------------------------------------- */

  #[test]
  fn seats_are_assigned_in_the_requested_order() {
    let game = Game::with_self_play("test".to_string(), false);
    assert_eq!(game.claim_seat(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.claim_seat(Some(Seat::B), B_SUB), Claim::Seat(Seat::B));
    assert_eq!(game.seat_of(W_SUB), Some(Seat::W));
    assert_eq!(game.seat_of(B_SUB), Some(Seat::B));
  }

  #[test]
  fn the_free_seat_goes_to_whoever_joins() {
    let game = Game::with_self_play("test".to_string(), false);
    // the creator took white; a friend joining without a preference gets black
    assert_eq!(game.claim_seat(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.claim_seat(None, B_SUB), Claim::Seat(Seat::B));
    // a request for a taken seat falls back to the other free one
    assert_eq!(game.claim_seat(Some(Seat::W), "g:third"), Claim::Spectator);
  }

  #[test]
  fn a_subject_gets_its_own_seat_back() {
    let game = Game::with_self_play("test".to_string(), false);
    assert_eq!(game.claim_seat(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    // opening the invite link in the same browser must not move it to black
    assert_eq!(game.claim_seat(Some(Seat::B), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.seat_of(B_SUB), None);
  }

  #[test]
  fn a_strict_claim_never_falls_back_to_the_other_seat() {
    let game = Game::with_self_play("test".to_string(), false);
    assert_eq!(game.claim_seat_strict(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.claim_seat_strict(Some(Seat::B), B_SUB), Claim::Seat(Seat::B));
    // a second sub with the same invitation watches — even though white is
    // free again below, an invitation is for one seat only
    assert_eq!(game.claim_seat_strict(Some(Seat::B), "g:late"), Claim::Spectator);
    assert_eq!(game.seat_of("g:late"), None);
    let free = Game::with_self_play("test".to_string(), false);
    assert_eq!(free.claim_seat_strict(Some(Seat::B), B_SUB), Claim::Seat(Seat::B));
    assert_eq!(
      free.claim_seat_strict(Some(Seat::B), "g:late"),
      Claim::Spectator,
      "white stays free, but a B invitation does not hand it out"
    );
    assert_eq!(free.seat_of(W_SUB), None);
  }

  #[test]
  fn a_strict_claim_without_a_seat_is_only_a_lookup() {
    let game = Game::with_self_play("test".to_string(), false);
    assert_eq!(game.claim_seat_strict(None, W_SUB), Claim::Spectator);
    assert_eq!(game.seat_of(W_SUB), None, "nothing gets assigned");
    assert_eq!(game.claim_seat_strict(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.claim_seat_strict(None, W_SUB), Claim::Seat(Seat::W));
  }

  #[test]
  fn a_foreign_subject_becomes_a_spectator_when_both_seats_are_taken() {
    let game = seated(false);
    assert_eq!(game.claim_seat(Some(Seat::B), WATCHER), Claim::Spectator);
    assert_eq!(game.claim_seat(None, WATCHER), Claim::Spectator);
    assert_eq!(game.seat_of(WATCHER), None);
    assert_eq!(game.join(7, Some(WATCHER)), Seat::Spec);
  }

  #[test]
  fn one_subject_cannot_take_both_seats() {
    let game = Game::with_self_play("test".to_string(), false);
    assert_eq!(game.claim_seat(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.claim_seat(Some(Seat::B), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.seat_of(B_SUB), None, "black is still free");
    // the real second player still gets it
    assert_eq!(game.claim_seat(Some(Seat::B), B_SUB), Claim::Seat(Seat::B));
  }

  #[test]
  fn with_self_play_one_subject_takes_both_seats() {
    let game = Game::with_self_play("test".to_string(), true);
    assert_eq!(game.claim_seat(Some(Seat::W), W_SUB), Claim::Seat(Seat::W));
    assert_eq!(game.claim_seat(Some(Seat::B), W_SUB), Claim::Seat(Seat::B));
    assert_eq!(game.join(1, Some(W_SUB)), Seat::W);
    assert_eq!(game.join(2, Some(W_SUB)), Seat::W, "one socket holds one seat");
  }

  #[test]
  fn a_spectator_cannot_draw_a_barrier_or_ask_for_a_rematch() {
    let game = game_with_two_players();
    let edge = Barrier {
      x1: 3.0,
      y1: 3.0,
      x2: 4.0,
      y2: 3.0,
    };
    assert_eq!(
      game.set_barrier(3, Seat::Spec, edge).unwrap_err(),
      "Zuschauer können keine Barriere ziehen"
    );
    assert_eq!(
      game.rematch(3, Seat::Spec).unwrap_err(),
      "Zuschauer können keine Revanche fordern"
    );
  }

  #[test]
  fn a_throw_to_the_last_rank_waits_for_the_promotion_piece() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/P7/8/8/8/8/8/7K w - - 0 1").unwrap();
    }
    // a7 = 8, a8 = 0: one field at friction 0.1 needs ~6.98 squares/s
    game.throw(1, Seat::W, 8, 0.0, -6.98).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "w", "the move is not finished yet");
    assert_eq!(state.last.as_ref().unwrap().to, Some(0));
    let pending = state.promotion.clone().expect("promotion pending");
    assert_eq!((pending.from, pending.to, pending.color.as_str()), (8, 0, "w"));
    assert!(state.fen.starts_with("7k/P7/8"), "pawn moved too early? {}", state.fen);

    game.promote(1, Seat::W, PieceKind::Knight).expect("knight");
    let state = game.state();
    assert_eq!(state.turn, "b");
    assert!(state.promotion.is_none());
    assert!(state.fen.starts_with("N6k/8/8/8/8/8/8/7K"), "{}", state.fen);
  }

  #[test]
  fn a_drop_to_the_last_rank_waits_for_the_promotion_piece() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/P7/8/8/8/8/8/7K w - - 0 1").unwrap();
    }
    game.drop(1, Seat::W, 8, 0).expect("promotion drop");
    assert!(game.state().promotion.is_some());
    assert!(game.throw(1, Seat::W, 8, 0.0, -6.98).is_err(), "no second move");
    game.promote(2, Seat::B, PieceKind::Queen).expect_err("not black's promotion");
    game.promote(1, Seat::W, PieceKind::Rook).expect("rook");
    assert!(game.state().fen.starts_with("R6k"), "{}", game.state().fen);
  }

  #[test]
  fn capturing_the_king_wins() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/8/8/8/8/8/8/Q6K w - - 0 1").unwrap();
    }
    game.drop(1, Seat::W, 56, 7).expect("Qa1xh8");
    let state = game.state();
    assert_eq!(state.status, Status::Over);
    assert_eq!(state.result.as_deref(), Some("1-0"));
    assert!(!state.fen.contains('k'), "{}", state.fen);
  }

  #[test]
  fn only_the_defender_may_draw_one_barrier_per_turn() {
    let game = game_with_two_players();
    let edge = Barrier {
      x1: 3.0,
      y1: 3.0,
      x2: 4.0,
      y2: 3.0,
    };
    assert_eq!(
      game.set_barrier(1, Seat::W, edge).unwrap_err(),
      "Barrieren nur in der Verteidigung"
    );
    game.set_barrier(2, Seat::B, edge).expect("black defends");

    let diagonal = Barrier {
      x1: 2.5,
      y1: 2.5,
      x2: 3.5,
      y2: 3.5,
    };
    game.set_barrier(2, Seat::B, diagonal).expect("redraw replaces");
    let drawn = game.state().barrier.expect("barrier");
    assert_eq!((drawn.x1, drawn.y1), (2.5, 2.5));

    game.drop(1, Seat::W, 52, 36).expect("e2e4");
    let state = game.state();
    assert!(state.barrier.is_none(), "the barrier goes with the turn");
    assert_eq!(state.turn, "b");
  }

  #[test]
  fn a_barrier_must_be_an_edge_or_a_center_diagonal() {
    let game = game_with_two_players();
    let bad = [
      Barrier { x1: 0.2, y1: 3.0, x2: 1.0, y2: 3.0 },
      Barrier { x1: 3.0, y1: 3.0, x2: 5.0, y2: 3.0 },
      Barrier { x1: 3.5, y1: 3.5, x2: 3.5, y2: 4.5 },
      Barrier { x1: -1.0, y1: 3.0, x2: 0.0, y2: 3.0 },
    ];
    for barrier in bad {
      assert!(game.set_barrier(2, Seat::B, barrier).is_err(), "{barrier:?}");
    }
  }

  #[test]
  fn a_missed_throw_resets_the_barrier() {
    let game = game_with_two_players();
    let edge = Barrier {
      x1: 3.0,
      y1: 3.0,
      x2: 4.0,
      y2: 3.0,
    };
    game.set_barrier(2, Seat::B, edge).expect("barrier");
    // a1 thrown straight up hits nothing: the throw is reset
    game.throw(1, Seat::W, 56, 0.0, -16.0).expect("throw");
    let state = game.state();
    assert_eq!(state.turn, "w", "the turn stays");
    assert!(state.barrier.is_none(), "the barrier is reset with the throw");

    // the defender may draw again for the next attempt
    game.set_barrier(2, Seat::B, edge).expect("new barrier");
    assert!(game.state().barrier.is_some());
  }

  #[test]
  fn a_rematch_needs_both_sides_and_restarts_the_game() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/8/8/8/8/8/8/Q6K w - - 0 1").unwrap();
    }
    game.drop(1, Seat::W, 56, 7).expect("Qxh8");
    assert_eq!(game.state().status, Status::Over);

    assert!(game.rematch(1, Seat::W).is_ok());
    let waiting = game.state();
    assert_eq!(waiting.status, Status::Over, "one vote is not enough");
    assert!(waiting.rematch.w && !waiting.rematch.b);

    assert!(game.rematch(2, Seat::B).is_ok());
    let state = game.state();
    assert_eq!(state.status, Status::Playing);
    assert_eq!(state.result, None);
    assert_eq!(state.turn, "w");
    assert_eq!(state.clock.w, CLOCK_MS);
    assert!(state.fen.starts_with("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR"));
    assert!(!state.rematch.w && !state.rematch.b);
  }

  #[test]
  fn a_rematch_swaps_the_colours() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/8/8/8/8/8/8/Q6K w - - 0 1").unwrap();
    }
    game.drop(1, Seat::W, 56, 7).expect("Qxh8");
    assert_eq!(game.state().result.as_deref(), Some("1-0"));

    game.rematch(1, Seat::W).expect("white votes");
    game.rematch(2, Seat::B).expect("black votes");
    let state = game.state();
    assert_eq!(state.colors.w, "b", "seat W plays black now");
    assert_eq!(state.colors.b, "w");
    assert_eq!(state.turn, "w");
    // the seats stay with their subjects, only the colour changes
    assert_eq!(game.seat_of(W_SUB), Some(Seat::W));
    assert_eq!(game.seat_of(B_SUB), Some(Seat::B));

    assert_eq!(
      game.drop(1, Seat::W, 52, 36).unwrap_err(),
      "Du bist nicht am Zug"
    );
    game.drop(2, Seat::B, 52, 36).expect("seat B is white and starts");
  }

  #[test]
  fn a_rematch_is_refused_while_the_game_runs() {
    let game = game_with_two_players();
    assert_eq!(
      game.rematch(1, Seat::W).unwrap_err(),
      "Die Partie läuft noch"
    );
  }

  #[test]
  fn tick_broadcasts_the_final_state_once() {
    let game = game_with_two_players();
    let mut receiver = game.subscribe();
    {
      let mut inner = game.lock();
      inner.clocks[0] = 0;
    }
    assert!(game.tick(), "the ticker reports that the game ended");
    let text = receiver.try_recv().expect("a state message was broadcast");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["type"], "state");
    assert_eq!(value["status"], "over");
    assert_eq!(value["result"], "0-1");
    assert_eq!(value["turn"], "w");
    assert_eq!(value["clock"]["w"], 0);
    assert!(value["fen"].is_string());
    assert!(!game.tick(), "a finished game is not broadcast again");
  }

  #[test]
  fn clock_counts_down_and_ends_the_game() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.clocks[0] = 0;
      inner.settle_clock();
    }
    assert_eq!(game.state().status, Status::Over);
    assert_eq!(game.state().result.as_deref(), Some("0-1"));
  }
}
