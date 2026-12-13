//! Per-game state: two seats, a 60 s clock per side (no increment, server
//! side), throw / drop handling and the state messages that go out to the
//! clients.

use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::json;
use tokio::sync::broadcast;

use crate::chess::{Chess, Color};
use crate::fling;

/// Clock per side in milliseconds (no increment).
pub const CLOCK_MS: i64 = 60_000;
/// Online friction is fixed so both clients animate the same path.
pub const FRICTION: f64 = 0.5;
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

#[derive(Clone, Debug, Serialize)]
pub struct State {
  pub fen: String,
  pub turn: String,
  pub status: Status,
  pub result: Option<String>,
  pub clock: Clock,
  pub last: Option<Last>,
}

pub struct Inner {
  chess: Chess,
  status: Status,
  result: Option<String>,
  clocks: [i64; 2],
  turn_started: Option<Instant>,
  last: Option<Last>,
  seats: [Option<u64>; 2],
}

pub struct Game {
  pub id: String,
  pub tx: broadcast::Sender<String>,
  inner: Mutex<Inner>,
}

pub fn epoch_ms() -> i64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_millis() as i64)
    .unwrap_or(0)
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
    let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
    Game {
      id,
      tx,
      inner: Mutex::new(Inner {
        chess: Chess::default(),
        status: Status::Waiting,
        result: None,
        clocks: [CLOCK_MS, CLOCK_MS],
        turn_started: None,
        last: None,
        seats: [None, None],
      }),
    }
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
    self.inner.lock().unwrap_or_else(|poison| poison.into_inner())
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

  /// First socket = white, second = black, every further one is a spectator.
  /// A freed seat is handed out again, so reloading the page reconnects.
  pub fn join(&self, connection: u64) -> Seat {
    let seat = {
      let mut inner = self.lock();
      let seat = if inner.seats[0].is_none() {
        Some(0)
      } else if inner.seats[1].is_none() {
        Some(1)
      } else {
        None
      };
      match seat {
        None => Seat::Spec,
        Some(index) => {
          inner.seats[index] = Some(connection);
          if inner.status == Status::Waiting && inner.seats[0].is_some() && inner.seats[1].is_some() {
            inner.status = Status::Playing;
            inner.turn_started = Some(Instant::now());
          }
          if index == 0 {
            Seat::W
          } else {
            Seat::B
          }
        }
      }
    };
    self.broadcast();
    seat
  }

  pub fn leave(&self, connection: u64) {
    {
      let mut inner = self.lock();
      inner.settle_clock();
      let mut freed = false;
      for seat in inner.seats.iter_mut() {
        if *seat == Some(connection) {
          *seat = None;
          freed = true;
        }
      }
      if freed && inner.status == Status::Playing {
        inner.status = Status::Waiting;
      }
    }
    self.broadcast();
  }

  /// Throws a piece: the landing square is recomputed from the impulse.
  pub fn throw(&self, seat: Seat, from: usize, vx: f64, vy: f64) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      throw_into(&mut inner, seat, from, vx, vy)
    };
    self.broadcast();
    result
  }

  /// Precise drop onto a field: validated against the legal moves.
  pub fn drop(&self, seat: Seat, from: usize, to: usize) -> Result<(), String> {
    let result = {
      let mut inner = self.lock();
      drop_into(&mut inner, seat, from, to)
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
    }
  }

  fn check_turn(&self, seat: Seat) -> Result<(), String> {
    let Some(color) = seat.color() else {
      return Err("Zuschauer können nicht ziehen".to_string());
    };
    if self.status == Status::Waiting {
      return Err("Warte auf Gegner".to_string());
    }
    if self.status == Status::Over {
      return Err("Die Partie ist vorbei".to_string());
    }
    if self.chess.turn != color {
      return Err("Du bist nicht am Zug".to_string());
    }
    Ok(())
  }

  /// Subtracts the time since the last message from the side to move.
  fn settle_clock(&mut self) {
    if self.status != Status::Playing {
      return;
    }
    let Some(started) = self.turn_started else {
      return;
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
  }

  /// Bookkeeping after a successful move: clock, mate / stalemate, next turn.
  fn finish_move(&mut self) {
    self.turn_started = Some(Instant::now());
    if self.chess.is_checkmate() {
      self.status = Status::Over;
      self.result = Some(
        if self.chess.turn == Color::White {
          "0-1".to_string()
        } else {
          "1-0".to_string()
        },
      );
    } else if self.chess.is_stalemate() {
      self.status = Status::Over;
      self.result = Some("1/2-1/2".to_string());
    } else {
      self.status = Status::Playing;
      self.result = None;
    }
  }
}

fn throw_into(
  inner: &mut Inner,
  seat: Seat,
  from: usize,
  vx: f64,
  vy: f64,
) -> Result<(), String> {
  if !vx.is_finite() || !vy.is_finite() {
    return Err("Ungültiger Wurf".to_string());
  }
  inner.check_turn(seat)?;
  let piece = inner
    .chess
    .squares
    .get(from)
    .and_then(|square| *square)
    .ok_or_else(|| "Auf dem Startfeld steht keine Figur".to_string())?;
  if Some(piece.color) != seat.color() {
    return Err("Das ist nicht deine Figur".to_string());
  }
  inner.settle_clock();
  if inner.status != Status::Playing {
    return Err("Die Partie läuft nicht".to_string());
  }

  let (vx, vy, speed) = fling::clamp_impulse(vx, vy);
  if !fling::is_throw(speed) {
    return Err("Zu schwach geworfen".to_string());
  }

  let (_, to) = fling::resolve(&inner.chess, from, vx, vy, FRICTION);
  match to {
    Some(to) => {
      fling::apply_throw(&mut inner.chess, from, to);
      inner.finish_move();
    }
    None => {
      // a failed throw does not pass the turn, but it does restart the clock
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

fn drop_into(inner: &mut Inner, seat: Seat, from: usize, to: usize) -> Result<(), String> {
  inner.check_turn(seat)?;
  let piece = inner
    .chess
    .squares
    .get(from)
    .and_then(|square| *square)
    .ok_or_else(|| "Auf dem Startfeld steht keine Figur".to_string())?;
  if Some(piece.color) != seat.color() {
    return Err("Das ist nicht deine Figur".to_string());
  }
  inner.settle_clock();
  if inner.status != Status::Playing {
    return Err("Die Partie läuft nicht".to_string());
  }
  let mv = inner
    .chess
    .find_move(from, to)
    .ok_or_else(|| "Ungültiger Zug".to_string())?;
  inner.chess.make_move(&mv);
  inner.finish_move();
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

  fn game_with_two_players() -> Game {
    let game = Game::new("test".to_string());
    assert_eq!(game.join(1), Seat::W);
    assert_eq!(game.join(2), Seat::B);
    assert_eq!(game.join(3), Seat::Spec);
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
  fn e2_is_thrown_to_e4_and_then_it_is_blacks_turn() {
    let game = game_with_two_players();
    // e2 = 52, e4 = 36, a two field throw needs ~14.14 squares/s
    game.throw(Seat::W, 52, 0.0, -14.14).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "b");
    assert!(state.last.as_ref().unwrap().thrown);
    assert_eq!(state.last.as_ref().unwrap().to, Some(36));
    assert!(state.fen.contains("4P3"));
  }

  #[test]
  fn same_seat_may_not_throw_twice() {
    let game = game_with_two_players();
    game.throw(Seat::W, 52, 0.0, -14.14).expect("first throw");
    let error = game.throw(Seat::W, 51, 0.0, -14.14).unwrap_err();
    assert_eq!(error, "Du bist nicht am Zug");
  }

  #[test]
  fn spectator_cannot_move() {
    let game = game_with_two_players();
    assert_eq!(
      game.drop(Seat::Spec, 52, 36).unwrap_err(),
      "Zuschauer können nicht ziehen"
    );
  }

  #[test]
  fn drop_accepts_a_legal_move_only() {
    let game = game_with_two_players();
    assert!(game.drop(Seat::W, 52, 28).is_err());
    game.drop(Seat::W, 52, 36).expect("e2e4");
    assert_eq!(game.state().turn, "b");
  }

  #[test]
  fn a_missed_throw_keeps_the_position_and_the_turn() {
    let game = game_with_two_players();
    game.throw(Seat::W, 57, 0.0, -16.0).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "w");
    assert_eq!(state.last.as_ref().unwrap().to, None);
    assert!(state.fen.starts_with("rnbqkbnr/pppppppp"));
  }

  #[test]
  fn a_freed_seat_is_handed_out_again() {
    let game = game_with_two_players();
    game.leave(2);
    assert_eq!(game.state().status, Status::Waiting);
    assert_eq!(game.join(4), Seat::B);
    assert_eq!(game.state().status, Status::Playing);
  }

  #[test]
  fn a_throw_to_the_last_rank_promotes_to_a_queen() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/P7/8/8/8/8/8/7K w - - 0 1").unwrap();
    }
    game.throw(Seat::W, 8, 0.0, -14.0).expect("throw accepted");
    let state = game.state();
    assert_eq!(state.turn, "b");
    assert!(state.fen.starts_with("Q6k/8/8/8/8/8/8/7K"), "{}", state.fen);
    assert_eq!(state.last.as_ref().unwrap().to, Some(0));
  }

  #[test]
  fn a_drop_to_the_last_rank_promotes_to_a_queen() {
    let game = game_with_two_players();
    {
      let mut inner = game.lock();
      inner.chess = Chess::from_fen("7k/P7/8/8/8/8/8/7K w - - 0 1").unwrap();
    }
    game.drop(Seat::W, 8, 0).expect("promotion drop");
    assert!(game.state().fen.starts_with("Q6k"), "{}", game.state().fen);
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
