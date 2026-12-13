//! Port of `src/fling.ts`: the throw physics. This module is the authority for
//! every move in a multiplayer game — the client only sends the impulse.
//!
//! All arithmetic is `+ - * /` and `sqrt` on f64, i.e. correctly rounded, so the
//! path and the outcome are bit-identical to the TypeScript implementation.

use crate::chess::{Chess, Color, PieceKind};

pub const FLING_MAX_SPEED: f64 = 16.0;
pub const FLING_MIN_KICK: f64 = 4.0;
pub const FLING_STOP_SPEED: f64 = 0.4;
pub const FLING_MAX_DURATION: f64 = 1400.0;
pub const FLING_CATCH_RADIUS: f64 = 0.8;
pub const FLING_SUBSTEP: f64 = 0.004;
pub const FLING_MAX_FRAME: f64 = 0.05;
pub const FLING_DECEL_BASE: f64 = 18.0;
pub const FLING_FRICTION_GAIN: f64 = 64.0;
pub const FLING_MIN_CENTER: f64 = 0.5;
pub const FLING_MAX_CENTER: f64 = 7.5;
pub const SIMULATION_FRAME: f64 = 1.0 / 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightOutcome {
  Move { to: usize },
  Blocked,
  Miss,
}

pub struct FlightOptions<'a> {
  pub from: usize,
  pub vx: f64,
  pub vy: f64,
  pub friction: f64,
  pub targets: &'a [usize],
  pub occupants: &'a [Option<Color>],
  pub mover_color: Color,
  /// Barrier segments as `[x1, y1, x2, y2]` in board units.
  pub barriers: &'a [[f64; 4]],
}

pub fn speed_of(vx: f64, vy: f64) -> f64 {
  (vx * vx + vy * vy).sqrt()
}

pub fn deceleration_of(friction: f64) -> f64 {
  FLING_DECEL_BASE + FLING_FRICTION_GAIN * friction
}

/// Caps an impulse at FLING_MAX_SPEED.
pub fn clamp_impulse(vx: f64, vy: f64) -> (f64, f64, f64) {
  let mut speed = speed_of(vx, vy);
  let (mut vx, mut vy) = (vx, vy);
  if speed > FLING_MAX_SPEED {
    vx = (vx / speed) * FLING_MAX_SPEED;
    vy = (vy / speed) * FLING_MAX_SPEED;
    speed = FLING_MAX_SPEED;
  }
  (vx, vy, speed)
}

pub fn is_throw(speed: f64) -> bool {
  speed >= FLING_MIN_KICK
}

pub fn center_of(square: usize) -> (f64, f64) {
  (
    (square & 7) as f64 + 0.5,
    (square >> 3) as f64 + 0.5,
  )
}

/// Nearest legal target whose center is within FLING_CATCH_RADIUS.
/// Exact ties go to the smaller square index so both ports agree.
pub fn rest_target(x: f64, y: f64, targets: &[usize]) -> Option<usize> {
  let mut best: Option<usize> = None;
  let mut best_distance = FLING_CATCH_RADIUS;
  for &to in targets {
    let (cx, cy) = center_of(to);
    let distance = ((cx - x) * (cx - x) + (cy - y) * (cy - y)).sqrt();
    if distance > FLING_CATCH_RADIUS {
      continue;
    }
    let better = match best {
      None => true,
      Some(current) => distance < best_distance || (distance == best_distance && to < current),
    };
    if better {
      best = Some(to);
      best_distance = distance;
    }
  }
  best
}

/// Piece color per square, taken from a position.
pub fn occupants_of(game: &Chess) -> Vec<Option<Color>> {
  game.squares.iter().map(|square| square.map(|piece| piece.color)).collect()
}

/// An attempt to throw; `from` must hold a piece of `mover_color`.
pub fn finish_outcome_into_move(game: &Chess, from: usize, outcome: FlightOutcome) -> Option<usize> {
  match outcome {
    FlightOutcome::Move { to } => {
      if game.capture_targets(from).contains(&to) {
        Some(to)
      } else {
        None
      }
    }
    _ => None,
  }
}

pub struct Flight<'a> {
  pub from: usize,
  pub friction: f64,
  pub targets: &'a [usize],
  pub occupants: &'a [Option<Color>],
  pub mover_color: Color,
  pub barriers: &'a [[f64; 4]],
  pub x: f64,
  pub y: f64,
  pub vx: f64,
  pub vy: f64,
  pub elapsed: f64,
  pub outcome: Option<FlightOutcome>,
}

impl<'a> Flight<'a> {
  pub fn new(options: FlightOptions<'a>) -> Flight<'a> {
    let (x, y) = center_of(options.from);
    Flight {
      from: options.from,
      friction: options.friction,
      targets: options.targets,
      occupants: options.occupants,
      mover_color: options.mover_color,
      barriers: options.barriers,
      x,
      y,
      vx: options.vx,
      vy: options.vy,
      elapsed: 0.0,
      outcome: None,
    }
  }

  pub fn speed(&self) -> f64 {
    speed_of(self.vx, self.vy)
  }

  /// Advances by `dt` seconds; returns the outcome as soon as the throw ended.
  pub fn step(&mut self, dt: f64) -> Option<FlightOutcome> {
    if let Some(outcome) = self.outcome {
      return Some(outcome);
    }

    let frame = FLING_MAX_FRAME.min(0.0f64.max(dt));
    self.elapsed += frame * 1000.0;
    let deceleration = deceleration_of(self.friction);

    let mut remaining = frame;
    while remaining > 0.0 {
      let substep = FLING_SUBSTEP.min(remaining);
      remaining -= substep;
      self.integrate(substep, deceleration);
      if self.outcome.is_some() {
        return self.outcome;
      }
    }

    if self.speed() < FLING_STOP_SPEED || self.elapsed > FLING_MAX_DURATION {
      self.outcome = Some(match rest_target(self.x, self.y, self.targets) {
        Some(to) => FlightOutcome::Move { to },
        None => FlightOutcome::Miss,
      });
    }
    self.outcome
  }

  fn integrate(&mut self, substep: f64, deceleration: f64) {
    let speed = self.speed();
    if speed > 0.0 {
      let next = 0.0f64.max(speed - deceleration * substep);
      self.vx = (self.vx / speed) * next;
      self.vy = (self.vy / speed) * next;
    }

    let previous_x = self.x;
    let previous_y = self.y;
    self.x += self.vx * substep;
    self.y += self.vy * substep;

    // A barrier bounces the piece straight back: the velocity is negated and
    // the speed stays the same.
    for barrier in self.barriers {
      if segments_cross(
        previous_x,
        previous_y,
        self.x,
        self.y,
        barrier[0],
        barrier[1],
        barrier[2],
        barrier[3],
      ) {
        self.x = previous_x;
        self.y = previous_y;
        self.vx = -self.vx;
        self.vy = -self.vy;
        self.x += self.vx * 0.000001;
        self.y += self.vy * 0.000001;
        break;
      }
    }

    if self.x < FLING_MIN_CENTER {
      self.x = FLING_MIN_CENTER;
      self.vx = 0.0f64.max(self.vx);
    } else if self.x > FLING_MAX_CENTER {
      self.x = FLING_MAX_CENTER;
      self.vx = 0.0f64.min(self.vx);
    }
    if self.y < FLING_MIN_CENTER {
      self.y = FLING_MIN_CENTER;
      self.vy = 0.0f64.max(self.vy);
    } else if self.y > FLING_MAX_CENTER {
      self.y = FLING_MAX_CENTER;
      self.vy = 0.0f64.min(self.vy);
    }

    let file = self.x.floor();
    let rank = self.y.floor();
    if !(0.0..8.0).contains(&file) || !(0.0..8.0).contains(&rank) {
      return;
    }
    let square = rank as usize * 8 + file as usize;
    if square == self.from {
      return;
    }
    match self.occupants.get(square).copied().flatten() {
      None => {}
      Some(color) if color == self.mover_color => {}
      Some(_) => {
        self.outcome = Some(if self.targets.contains(&square) {
          FlightOutcome::Move { to: square }
        } else {
          FlightOutcome::Blocked
        });
      }
    }
  }
}

/// Do two line segments cross? Endpoints touching count as "no".
pub fn segments_cross(
  ax: f64,
  ay: f64,
  bx: f64,
  by: f64,
  cx: f64,
  cy: f64,
  dx: f64,
  dy: f64,
) -> bool {
  fn orient(ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64) -> f64 {
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
  }
  let d1 = orient(ax, ay, bx, by, cx, cy);
  let d2 = orient(ax, ay, bx, by, dx, dy);
  let d3 = orient(cx, cy, dx, dy, ax, ay);
  let d4 = orient(cx, cy, dx, dy, bx, by);
  ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
    && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

/// Runs a throw to its end with the fixed 1/60 s timestep (server + tests).
pub fn simulate(options: FlightOptions<'_>) -> FlightOutcome {
  simulate_timed(options).0
}

/// Like `simulate`, but also returns the simulated flight time in milliseconds.
pub fn simulate_timed(options: FlightOptions<'_>) -> (FlightOutcome, f64) {
  let mut flight = Flight::new(options);
  for _ in 0..1000 {
    if let Some(outcome) = flight.step(SIMULATION_FRAME) {
      return (outcome, flight.elapsed);
    }
  }
  (FlightOutcome::Miss, flight.elapsed)
}

/// Resolves a throw for a position: the returned square is a legal destination.
pub fn resolve(
  game: &Chess,
  from: usize,
  vx: f64,
  vy: f64,
  friction: f64,
  barrier: Option<[f64; 4]>,
) -> (FlightOutcome, Option<usize>, f64) {
  let barriers: Vec<[f64; 4]> = barrier.into_iter().collect();
  let targets = game.capture_targets(from);
  let occupants = occupants_of(game);
  let mover = match game.squares.get(from).and_then(|square| *square) {
    Some(piece) if piece.color == game.turn => piece.color,
    _ => return (FlightOutcome::Miss, None, 0.0),
  };
  let (outcome, flight_ms) = simulate_timed(FlightOptions {
    from,
    vx,
    vy,
    friction,
    targets: &targets,
    occupants: &occupants,
    mover_color: mover,
    barriers: &barriers,
  });
  let to = finish_outcome_into_move(game, from, outcome);
  // A "move" outcome must always be a legal move; if it is not, treat it as a miss.
  if matches!(outcome, FlightOutcome::Move { .. }) && to.is_none() {
    return (FlightOutcome::Miss, None, flight_ms);
  }
  (outcome, to, flight_ms)
}

/// Applies a resolved throw (promotion resolves to a queen).
pub fn apply_throw(game: &mut Chess, from: usize, to: usize) -> Option<PieceKind> {
  let mv = game.find_capture_move(from, to)?;
  let promotion = mv.promotion;
  game.make_move(&mv);
  promotion
}

/// Applies the promotion the player picked. Returns false when the move is not
/// a promotion of that shape.
pub fn apply_promotion(
  game: &mut Chess,
  from: usize,
  to: usize,
  kind: PieceKind,
) -> bool {
  match game.find_capture_promotion(from, to, kind) {
    Some(mv) => {
      game.make_move(&mv);
      true
    }
    None => false,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde::Deserialize;

  #[derive(Deserialize)]
  struct Expect {
    kind: String,
    #[serde(default)]
    to: Option<usize>,
  }

  #[derive(Deserialize)]
  struct Fixture {
    name: String,
    fen: String,
    from: usize,
    vx: f64,
    vy: f64,
    friction: f64,
    #[serde(default)]
    barriers: Vec<[f64; 4]>,
    expect: Expect,
  }

  #[test]
  fn fixtures_match_ts_implementation() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../fixtures/flights.json");
    let raw = std::fs::read_to_string(path).expect("fixtures/flights.json is missing");
    let fixtures: Vec<Fixture> = serde_json::from_str(&raw).expect("fixtures parse");
    assert!(!fixtures.is_empty(), "no fixtures");

    let mut failures: Vec<String> = Vec::new();
    for fixture in &fixtures {
      let game = Chess::from_fen(&fixture.fen).expect("fixture fen");
      let targets = game.capture_targets(fixture.from);
      let occupants = occupants_of(&game);
      let outcome = simulate(FlightOptions {
        from: fixture.from,
        vx: fixture.vx,
        vy: fixture.vy,
        friction: fixture.friction,
        targets: &targets,
        occupants: &occupants,
        mover_color: game.turn,
        barriers: &fixture
          .barriers
          .iter()
          .map(|b| [b[0], b[1], b[2], b[3]])
          .collect::<Vec<_>>(),
      });
      let ok = match (outcome, fixture.expect.kind.as_str()) {
        (FlightOutcome::Move { to }, "move") => Some(to) == fixture.expect.to,
        (FlightOutcome::Blocked, "blocked") => true,
        (FlightOutcome::Miss, "miss") => true,
        _ => false,
      };
      if !ok {
        failures.push(format!(
          "{}: got {:?}, want {} {:?}",
          fixture.name, outcome, fixture.expect.kind, fixture.expect.to
        ));
      }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("{} fling fixtures ok", fixtures.len());
  }

  #[test]
  fn a_barrier_negates_the_velocity_without_losing_speed() {
    let targets = [48usize];
    let occupants = vec![None; 64];
    let barriers = [[0.0, 6.5, 1.0, 6.5]];
    let mut flight = Flight::new(FlightOptions {
      from: 56,
      vx: 0.0,
      vy: -8.0,
      friction: 0.0,
      targets: &targets,
      occupants: &occupants,
      mover_color: Color::White,
      barriers: &barriers,
    });
    let mut bounced = false;
    let mut before = flight.speed();
    for _ in 0..50 {
      before = flight.speed();
      flight.step(FLING_SUBSTEP);
      if flight.vy > 0.0 {
        bounced = true;
        break;
      }
    }
    assert!(bounced, "the piece did not bounce off the barrier");
    let after = flight.speed();
    assert!(
      (after - before).abs() < 0.2,
      "the bounce changed the speed: {before} -> {after}"
    );
  }

  #[test]
  fn impulse_is_capped() {
    let (vx, vy, speed) = clamp_impulse(100.0, 0.0);
    assert!((speed - FLING_MAX_SPEED).abs() < 1e-9);
    assert!((vx - FLING_MAX_SPEED).abs() < 1e-9 && vy == 0.0);
  }

  #[test]
  fn weak_release_is_not_a_throw() {
    assert!(!is_throw(3.99));
    assert!(is_throw(4.0));
  }
}
