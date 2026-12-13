//! Arrow Chess multiplayer server.
//!
//! * `POST /api/games`        – create a game, returns `{"id": "..."}`
//! * `GET  /api/games/:id`    – current state of a game
//! * `GET  /ws/:id`           – websocket: first socket white, second black, rest spectators
//!
//! King capture, no check and no mate: the game ends when a king is missing.
//! Throws and drops send only the impulse; the flight is recomputed here.
//! * anything else            – `dist/` (when it exists), i.e. the Vite build
//!
//! The server is authoritative for the throw physics: clients send an impulse,
//! the landing square is recomputed here.

mod chess;
mod fling;
mod game;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::header::HeaderValue;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use axum::routing::{get, post};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant as TokioInstant;
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::ServeDir;

use chess::PieceKind;
use fling_protocol::{Seat as TicketSeat, verify};
use game::{Game, Seat};

#[derive(Deserialize)]
struct WsQuery {
  ticket: Option<String>,
  sid: Option<String>,
}

/// Shared with the matchmaker. Dev default keeps `cargo run` simple.
fn ticket_secret() -> Vec<u8> {
  match std::env::var("TICKET_SECRET") {
    Ok(value) if !value.is_empty() => value.into_bytes(),
    _ => {
      tracing::warn!("TICKET_SECRET is unset — using the development secret");
      b"dev-secret".to_vec()
    }
  }
}

#[derive(Clone, Default)]
struct App {
  games: Arc<Mutex<HashMap<String, Arc<Game>>>>,
  /// Control channel per live socket, used to ping the owner of a seat.
  controls: Controls,
}

type Controls = Arc<Mutex<HashMap<u64, SocketControl>>>;

struct SocketControl {
  tx: mpsc::UnboundedSender<Control>,
  /// Per-tab id from the client: a reload of the same tab may always take over.
  sid: Option<String>,
}

enum Control {
  /// Ping the socket; `true` = it answered (alive), `false` = zombie.
  PingProbe(oneshot::Sender<bool>),
}

/// How long a seat holder has to answer a ping before it counts as dead.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

static CONNECTION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Short, URL friendly game id (base 36, 8 chars).
fn new_game_id() -> String {
  let nanos = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_nanos() as u64)
    .unwrap_or(0);
  let mut state = nanos ^ (CONNECTION_SEQ.fetch_add(1, Ordering::Relaxed) << 32);
  const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
  let mut id = String::with_capacity(8);
  for _ in 0..8 {
    // xorshift64
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    id.push(ALPHABET[(state % 36) as usize] as char);
  }
  id
}

async fn create_game(State(app): State<App>, headers: HeaderMap) -> Response {
  // Creating games is the matchmaker's job; the public proxy does not even
  // route here, but the header keeps a leaked container port harmless.
  if let Ok(secret) = std::env::var("INTERNAL_SECRET") {
    if !secret.is_empty() {
      let given = headers
        .get("x-internal-secret")
        .and_then(|value| value.to_str().ok());
      if given != Some(secret.as_str()) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "nur intern" }))).into_response();
      }
    }
  }
  let id = loop {
    let candidate = new_game_id();
    let mut games = app.games.lock().unwrap();
    if !games.contains_key(&candidate) {
      games.insert(candidate.clone(), Arc::new(Game::new(candidate.clone())));
      break candidate;
    }
  };
  Json(json!({ "id": id })).into_response()
}

async fn health(State(app): State<App>) -> Json<Value> {
  let games = app.games.lock().unwrap().len();
  Json(json!({ "ok": true, "games": games }))
}

async fn get_game(State(app): State<App>, UrlPath(id): UrlPath<String>) -> Response {
  let game = app.games.lock().unwrap().get(&id).cloned();
  match game {
    None => (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": "Spiel nicht gefunden" })),
    )
      .into_response(),
    Some(game) => Json(json!({ "id": game.id, "state": game.state() })).into_response(),
  }
}

async fn ws_handler(
  State(app): State<App>,
  UrlPath(id): UrlPath<String>,
  Query(query): Query<WsQuery>,
  ws: WebSocketUpgrade,
) -> Response {
  // A valid ticket claims its seat; anything else (and every extra socket) is a
  // spectator. Reloading with the same ticket reconnects the same seat.
  let claimed = query
    .ticket
    .as_deref()
    .and_then(|value| verify(&ticket_secret(), value))
    .filter(|ticket| ticket.g == id)
    .map(|ticket| match ticket.s {
      TicketSeat::W => Seat::W,
      TicketSeat::B => Seat::B,
    });
  let game = {
    let mut games = app.games.lock().unwrap();
    games
      .entry(id.clone())
      .or_insert_with(|| Arc::new(Game::new(id.clone())))
      .clone()
  };
  let controls = app.controls.clone();
  ws.on_upgrade(move |socket| handle_socket(socket, game, claimed, query.sid, controls))
}

async fn handle_socket(
  socket: WebSocket,
  game: Arc<Game>,
  claimed: Option<Seat>,
  sid: Option<String>,
  controls: Controls,
) {
  let connection = CONNECTION_SEQ.fetch_add(1, Ordering::Relaxed);
  let (mut sender, mut incoming) = socket.split();

  // A second socket for a seat that is still held: take over only when the
  // holder does not answer a ping (a zombie from a dropped connection).
  if let Some(seat) = claimed {
    if let Some(owner) = game.seat_connection(seat) {
      // A reload/navigation of the same tab carries the same sid: replace at once.
      let same_tab = {
        let controls = controls.lock().unwrap();
        let owner_sid = controls.get(&owner).and_then(|entry| entry.sid.clone());
        matches!((owner_sid, sid.clone()), (Some(a), Some(b)) if a == b)
      };
      if !same_tab && probe_connection(&controls, owner).await {
        let text = json!({
          "type": "error",
          "fatal": true,
          "message": "Dieser Sitz ist schon in einem anderen Fenster verbunden – dort weiterspielen oder das Fenster schließen.",
        })
        .to_string();
        let _ = sender.send(Message::Text(text.into())).await;
        let _ = sender.send(Message::Close(None)).await;
        return;
      }
      tracing::info!("seat {seat:?} taken over: connection {owner} did not answer");
    }
  }

  let seat = game.join(connection, claimed);
  let (control_tx, mut control_rx) = mpsc::unbounded_channel::<Control>();
  controls
    .lock()
    .unwrap()
    .insert(connection, SocketControl { tx: control_tx, sid });

  if sender
    .send(Message::Text(game.welcome_json(seat).into()))
    .await
    .is_err()
  {
    controls.lock().unwrap().remove(&connection);
    game.leave(connection);
    return;
  }

  // subscribe after the welcome: the state in the welcome is already current
  let mut receiver = game.subscribe();
  let mut probe: Option<(oneshot::Sender<bool>, TokioInstant)> = None;

  loop {
    tokio::select! {
      message = incoming.next() => {
        match message {
          Some(Ok(Message::Text(text))) => {
            match serde_json::from_str::<Value>(text.as_str()) {
              Ok(value) => {
                if let Some(reply) = handle_client_message(&game, connection, seat, &value) {
                  if sender.send(Message::Text(reply.into())).await.is_err() {
                    break;
                  }
                }
              }
              Err(_) => {
                let error = json!({ "type": "error", "message": "Ungültiges JSON" }).to_string();
                if sender.send(Message::Text(error.into())).await.is_err() {
                  break;
                }
              }
            }
          }
          Some(Ok(Message::Pong(_))) => {
            if let Some((reply, _)) = probe.take() {
              let _ = reply.send(true);
            }
          }
          Some(Ok(Message::Ping(payload))) => {
            if sender.send(Message::Pong(payload)).await.is_err() {
              break;
            }
          }
          Some(Ok(Message::Close(_))) | None => break,
          Some(Ok(_)) => {}
          Some(Err(_)) => break,
        }
      }
      broadcast = receiver.recv() => {
        match broadcast {
          Ok(text) => {
            if sender.send(Message::Text(text.into())).await.is_err() {
              break;
            }
          }
          Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
            // too slow: resync with the full state
            if sender.send(Message::Text(game.state_json().into())).await.is_err() {
              break;
            }
          }
          Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
      }
      Some(control) = control_rx.recv() => {
        match control {
          Control::PingProbe(reply) => {
            if probe.is_some() {
              // a probe is already waiting for its pong: the socket is alive
              let _ = reply.send(true);
            } else if sender.send(Message::Ping(Vec::new().into())).await.is_err() {
              let _ = reply.send(false);
            } else {
              probe = Some((reply, TokioInstant::now() + PROBE_TIMEOUT));
            }
          }
        }
      }
      _ = sleep_until_deadline(probe.as_ref().map(|(_, at)| *at)) => {
        if let Some((reply, _)) = probe.take() {
          let _ = reply.send(false);
        }
      }
    }
  }

  if let Some((reply, _)) = probe.take() {
    let _ = reply.send(false);
  }
  controls.lock().unwrap().remove(&connection);
  game.leave(connection);
}

/// Sleeps until `deadline`, or forever when nothing is pending.
async fn sleep_until_deadline(deadline: Option<TokioInstant>) {
  match deadline {
    Some(at) => tokio::time::sleep_until(at).await,
    None => std::future::pending::<()>().await,
  }
}

/// Asks the owning socket for a pong. `false` = gone, unreachable or silent.
async fn probe_connection(controls: &Controls, owner: u64) -> bool {
  let sender = controls.lock().unwrap().get(&owner).map(|entry| entry.tx.clone());
  let Some(sender) = sender else {
    return false;
  };
  let (reply, answer) = oneshot::channel();
  if sender.send(Control::PingProbe(reply)).is_err() {
    return false;
  }
  matches!(
    tokio::time::timeout(PROBE_TIMEOUT + Duration::from_millis(300), answer).await,
    Ok(Ok(true))
  )
}

/// Returns an optional direct reply (errors, pong); state changes go through
/// the broadcast channel so every client sees them.
fn handle_client_message(game: &Game, connection: u64, seat: Seat, value: &Value) -> Option<String> {
  let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
  match kind {
    "ping" => Some(json!({ "type": "pong" }).to_string()),
    "throw" => {
      let from = value.get("from").and_then(Value::as_u64).map(|v| v as usize);
      let vx = value.get("vx").and_then(Value::as_f64);
      let vy = value.get("vy").and_then(Value::as_f64);
      let (Some(from), Some(vx), Some(vy)) = (from, vx, vy) else {
        return Some(error_json("Wurf braucht from, vx und vy"));
      };
      if from > 63 {
        return Some(error_json("Startfeld außerhalb des Bretts"));
      }
      game.throw(connection, seat, from, vx, vy).err().map(|message| error_json(&message))
    }
    "promote" => {
      let kind = value
        .get("piece")
        .and_then(Value::as_str)
        .and_then(|text| text.chars().next())
        .and_then(PieceKind::from_char);
      let Some(kind) = kind else {
        return Some(error_json("Beförderung braucht piece (q, r, b, n)"));
      };
      if !matches!(
        kind,
        PieceKind::Queen | PieceKind::Rook | PieceKind::Bishop | PieceKind::Knight
      ) {
        return Some(error_json("Beförderung braucht piece (q, r, b, n)"));
      }
      game.promote(connection, seat, kind).err().map(|message| error_json(&message))
    }
    "barrier" => {
      let number = |key: &str| value.get(key).and_then(Value::as_f64);
      let (Some(x1), Some(y1), Some(x2), Some(y2)) =
        (number("x1"), number("y1"), number("x2"), number("y2"))
      else {
        return Some(error_json("Barriere braucht x1, y1, x2, y2"));
      };
      game
        .set_barrier(
          connection,
          seat,
          game::Barrier {
            x1,
            y1,
            x2,
            y2,
          },
        )
        .err()
        .map(|message| error_json(&message))
    }
    "rematch" => game
      .rematch(connection, seat)
      .err()
      .map(|message| error_json(&message)),
    "drop" => {
      let from = value.get("from").and_then(Value::as_u64).map(|v| v as usize);
      let to = value.get("to").and_then(Value::as_u64).map(|v| v as usize);
      let (Some(from), Some(to)) = (from, to) else {
        return Some(error_json("Drop braucht from und to"));
      };
      if from > 63 || to > 63 {
        return Some(error_json("Feld außerhalb des Bretts"));
      }
      game.drop(connection, seat, from, to).err().map(|message| error_json(&message))
    }
    other => Some(error_json(&format!("Unbekannter Nachrichtentyp '{other}'"))),
  }
}

fn error_json(message: &str) -> String {
  json!({ "type": "error", "message": message }).to_string()
}

async fn clock_ticker(app: App) {
  let mut tick = tokio::time::interval(Duration::from_millis(200));
  loop {
    tick.tick().await;
    let games: Vec<Arc<Game>> = app.games.lock().unwrap().values().cloned().collect();
    for game in games {
      game.tick();
    }
  }
}

/// CORS for the static frontend on GitHub Pages.
///
/// `ALLOWED_ORIGINS` is a comma separated list (`https://relacibo.github.io`).
/// Unset means any origin — fine for local development, since no credentials or
/// cookies are involved: game ids are the only secret.
fn cors_layer() -> CorsLayer {
  let layer = CorsLayer::new()
    .allow_methods([Method::GET, Method::POST])
    .allow_headers(Any);
  let origins: Vec<HeaderValue> = std::env::var("ALLOWED_ORIGINS")
    .unwrap_or_default()
    .split(',')
    .map(str::trim)
    .filter(|origin| !origin.is_empty())
    .filter_map(|origin| origin.parse().ok())
    .collect();
  if origins.is_empty() {
    tracing::info!("CORS: any origin");
    layer.allow_origin(Any)
  } else {
    tracing::info!("CORS: {} origin(s)", origins.len());
    layer.allow_origin(AllowOrigin::list(origins))
  }
}

#[tokio::main]
async fn main() {
  tracing_subscriber::fmt()
    .with_env_filter(
      tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,tower_http=warn")),
    )
    .init();

  let app = App::default();
  tokio::spawn(clock_ticker(app.clone()));

  let router = Router::new()
    .route("/api/health", get(health))
    .route("/api/games", post(create_game))
    .route("/api/games/{id}", get(get_game))
    .route("/ws/{id}", get(ws_handler))
    .with_state(app)
    .layer(cors_layer());

  // `cargo run` is usually started inside server/, so look one level up too
  let dist = ["dist", "../dist"]
    .iter()
    .map(Path::new)
    .find(|candidate| candidate.is_dir());
  let router = match dist {
    Some(dist) => {
      tracing::info!("serving {}", dist.display());
      router.fallback_service(ServeDir::new(dist))
    }
    None => {
      tracing::warn!("no dist/ directory — serving the API only");
      router
    }
  };

  let port: u16 = std::env::var("PORT")
    .ok()
    .and_then(|value| value.parse().ok())
    .unwrap_or(8080);
  let addr = SocketAddr::from(([0, 0, 0, 0], port));
  let listener = match tokio::net::TcpListener::bind(addr).await {
    Ok(listener) => listener,
    Err(error) => {
      eprintln!("cannot bind {addr}: {error}");
      std::process::exit(1);
    }
  };
  tracing::info!("Arrow Chess server on http://{addr}");
  if let Err(error) = axum::serve(listener, router).await {
    eprintln!("server error: {error}");
    std::process::exit(1);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn probe_reports_a_live_socket() {
    let controls: Controls = Default::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    controls
      .lock()
      .unwrap()
      .insert(8, SocketControl { tx, sid: None });
    tokio::spawn(async move {
      if let Some(Control::PingProbe(reply)) = rx.recv().await {
        let _ = reply.send(true);
      }
    });
    assert!(probe_connection(&controls, 8).await);
  }

  #[tokio::test]
  async fn probe_reports_a_silent_socket_as_dead() {
    let controls: Controls = Default::default();
    let (tx, _rx) = mpsc::unbounded_channel();
    controls
      .lock()
      .unwrap()
      .insert(7, SocketControl { tx, sid: None });
    let started = TokioInstant::now();
    assert!(!probe_connection(&controls, 7).await);
    assert!(started.elapsed() >= Duration::from_millis(1500));
  }

  #[tokio::test]
  async fn probe_reports_a_missing_socket_as_dead() {
    let controls: Controls = Default::default();
    assert!(!probe_connection(&controls, 9).await);
  }
}
