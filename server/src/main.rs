//! Fling Chess multiplayer server.
//!
//! * `POST /api/games`        – create a game, returns `{"id": "..."}`
//! * `POST /api/games/:id/seats` – internal: assign a seat to a session `sub`
//! * `GET  /api/games/:id`    – current state of a game
//! * `POST /api/measurements` – measurement upload with an invite token
//! * `GET  /ws/:id`           – websocket: first message `{"type":"auth",...}`
//!   decides the role, everybody else watches
//! * `/auth/...`              – GitHub login (session cookie, `next`)
//! * `/admin/...`             – admin backend on top of that session (see `admin`)
//!
//! King capture, no check and no mate: the game ends when a king is missing.
//! Throws and drops send only the impulse; the flight is recomputed here.
//! * anything else            – `dist/` (when it exists), i.e. the Vite build
//!
//! The server is authoritative for the throw physics: clients send an impulse,
//! the landing square is recomputed here. It is also authoritative for the
//! seats: a game remembers which `sub` owns which seat, and a socket only gets
//! the rights of the seat it was assigned.

mod admin;
mod api_keys;
mod auth;
mod chess;
mod db;
mod env;
mod fling;
mod game;
mod html;
mod mcp;
mod measure;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::header::{HeaderValue, AUTHORIZATION};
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
use fling_protocol::{
  now_secs, sign_invite, verify_measure_invite, verify_session, Invite, Keys, Seat as WireSeat,
};
use game::{Claim, Game, Seat};

#[derive(Deserialize)]
struct WsQuery {
  sid: Option<String>,
}

/// How long a socket may take to send its `auth` message. Without one it is a
/// spectator, it never gets a seat.
const AUTH_TIMEOUT: Duration = Duration::from_secs(3);

/// The caller's session, if the request carries a valid one.
///
/// Guests and logged-in people are both fine: the role of a `sub` is decided by
/// the game, not by the token kind.
fn bearer_session(secrets: &Keys, headers: &HeaderMap) -> Option<fling_protocol::Session> {
  headers
    .get(AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim)
    .filter(|token| !token.is_empty())
    .and_then(|token| verify_session(secrets.session(), token))
}

/// The display name of a session for a seat: the login of a real user, none
/// for guests.
fn session_player_name(session: &fling_protocol::Session) -> Option<&str> {
  if session.is_guest() {
    None
  } else {
    session.login.as_deref()
  }
}

#[derive(Clone)]
struct App {
  games: Arc<Mutex<HashMap<String, Arc<Game>>>>,
  /// Control channel per live socket, used to ping the owner of a seat.
  controls: Controls,
  /// Derived keys; `SESSION_SECRET` and `INVITE_SECRET` live here.
  secrets: Arc<Keys>,
  /// `None` = no `INVITE_SECRET`: measurement uploads answer 503.
  measure: Option<MeasureUpload>,
  /// `None` = no `DATABASE_URL`: `/admin` and the uploads answer 503.
  db: Option<db::Db>,
}

/// What measurement uploads need to be signed. The documents themselves go to
/// the database (the `db` field of [`App`]).
#[derive(Clone)]
struct MeasureUpload {
  secret: Vec<u8>,
}

impl MeasureUpload {
  /// Takes the `"invite"` key of `INVITE_SECRET`.
  ///
  /// No development fallback on purpose: without `INVITE_SECRET` there is no
  /// upload, in development too.
  fn from_env(secrets: &Keys) -> Option<MeasureUpload> {
    let Some(secret) = secrets.measurement_invite() else {
      tracing::warn!("INVITE_SECRET is unset — measurement uploads are disabled");
      return None;
    };
    tracing::info!("measurement uploads: postgres");
    Some(MeasureUpload {
      secret: secret.to_vec(),
    })
  }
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

/// `true` when the request may use the internal API (`x-internal-secret`).
///
/// Creating games and handing out seats is the matchmaker's job; the public
/// proxy does not even route here, but the header keeps a leaked container port
/// harmless. The value is the `"internal"` key derived from `SESSION_SECRET`,
/// which both services share, compared without stopping at the first byte.
fn internal_request(secrets: &Keys, headers: &HeaderMap) -> bool {
  let Some(given) = headers
    .get("x-internal-secret")
    .and_then(|value| value.to_str().ok())
  else {
    return false;
  };
  fling_protocol::constant_time_eq(given.as_bytes(), secrets.internal_header().as_bytes())
}

const NOT_INTERNAL: &str = "nur intern";

/// `POST /api/games` → `{"id": "…", "seat": "w"|null}`.
///
/// With `Authorization: Bearer <identity>` the creator owns seat W right away —
/// that is the local way to start a game without a matchmaker.
async fn create_game(State(app): State<App>, headers: HeaderMap) -> Response {
  if !internal_request(&app.secrets, &headers) {
    return api_error(StatusCode::FORBIDDEN, NOT_INTERNAL);
  }
  let creator = bearer_session(&app.secrets, &headers);
  let (id, seat) = loop {
    let candidate = new_game_id();
    let mut games = app.games.lock().unwrap();
    if !games.contains_key(&candidate) {
      let game = Arc::new(Game::new(candidate.clone()));
      let seat = creator.as_ref().and_then(|session| {
        game
          .claim_seat_named(
            Some(Seat::W),
            &session.sub,
            session_player_name(session),
          )
          .seat()
      });
      games.insert(candidate.clone(), game);
      break (candidate, seat);
    }
  };
  Json(json!({ "id": id, "seat": seat.map(|seat| seat.as_str()) })).into_response()
}

#[derive(Deserialize)]
struct SeatClaim {
  /// The seat the caller wants; without one the first free seat is used.
  seat: Option<WireSeat>,
  /// `Session::sub` of the player the matchmaker is seating.
  sub: String,
  /// Login of a signed-in player for the clocks; absent for guests.
  #[serde(default)]
  name: Option<String>,
  /// Only the named seat, never the other one: a seat invitation names a seat,
  /// and a taken seat means watching. Without `seat` this is "the seat this
  /// subject already holds, or none".
  #[serde(default)]
  exact: bool,
}

/// A `sub` is opaque, but it ends up in memory and log lines: keep it short and
/// boring. Guests are `g:` + 22 base64url chars.
fn sub_is_plausible(sub: &str) -> bool {
  (2..=64).contains(&sub.len())
    && sub
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'))
}

/// Login names are short display text: trim, drop control characters and
/// refuse anything longer than a GitHub login plus a little room.
fn clean_player_name(name: Option<&str>) -> Option<String> {
  let name = name?.trim();
  if name.is_empty()
    || name.chars().count() > 64
    || name.chars().any(|character| character.is_control())
  {
    return None;
  }
  Some(name.to_string())
}

/// `POST /api/games/:id/seats` → `{"seat": "w"|"b"|null, "player": bool}`.
///
/// Internal: the matchmaker is the only one who may seat somebody. The rule
/// "one subject, one seat" lives in [`Game::claim_seat`].
async fn claim_seat(
  State(app): State<App>,
  UrlPath(id): UrlPath<String>,
  headers: HeaderMap,
  Json(body): Json<SeatClaim>,
) -> Response {
  if !internal_request(&app.secrets, &headers) {
    return api_error(StatusCode::FORBIDDEN, NOT_INTERNAL);
  }
  if !sub_is_plausible(&body.sub) {
    return api_error(StatusCode::BAD_REQUEST, "Ungültige sub");
  }
  let game = app.games.lock().unwrap().get(&id).cloned();
  let Some(game) = game else {
    return api_error(StatusCode::NOT_FOUND, "Spiel nicht gefunden");
  };
  let preferred = body.seat.map(|seat| match seat {
    WireSeat::W => Seat::W,
    WireSeat::B => Seat::B,
  });
  let name = clean_player_name(body.name.as_deref());
  let claim = if body.exact {
    game.claim_seat_strict_named(preferred, &body.sub, name.as_deref())
  } else {
    game.claim_seat_named(preferred, &body.sub, name.as_deref())
  };
  let seat = claim.seat();
  Json(json!({
    "seat": seat.map(|seat| seat.as_str()),
    "player": matches!(claim, Claim::Seat(_)),
  }))
  .into_response()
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

/* ------------------------------------------------------------------ *
 * measurement uploads (only with an invite link)
 * ------------------------------------------------------------------ */

fn api_error(status: StatusCode, message: &str) -> Response {
  (status, Json(json!({ "error": message }))).into_response()
}

/// `POST /api/measurements` with `Authorization: Bearer <invite-token>`.
///
/// The body is the frontend's export JSON (`{version, name, created, throws}`);
/// we only add an `upload` object and store it in the `measurements` table.
/// Invite check, upload limit and insert happen in one transaction (see
/// [`db::Db::insert_measurement`]), so two parallel uploads cannot both slip
/// past the limit.
async fn upload_measurement(
  State(app): State<App>,
  headers: HeaderMap,
  body: Bytes,
) -> Response {
  let Some(config) = app.measure.clone() else {
    return api_error(
      StatusCode::SERVICE_UNAVAILABLE,
      "Messungen sind nicht eingerichtet",
    );
  };
  let Some(db) = app.db.as_ref() else {
    return api_error(StatusCode::SERVICE_UNAVAILABLE, "storage not configured");
  };
  let token = headers
    .get(AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim);
  let Some(invite) = token.and_then(|value| verify_measure_invite(&config.secret, value)) else {
    return api_error(
      StatusCode::UNAUTHORIZED,
      "Einladungslink ungültig oder abgelaufen",
    );
  };
  // the id is the primary key of the invite row: only the signed form we hand
  // out is allowed
  let invite_id = invite.i.to_ascii_lowercase();
  if invite_id.len() != 8 || !invite_id.chars().all(|c| c.is_ascii_hexdigit()) {
    return api_error(StatusCode::UNAUTHORIZED, "Einladungslink ungültig");
  }
  // a revoked link is worth no more than an invalid one. This is the cheap
  // first look, so a revoked link costs no body parsing; the transaction below
  // is the authoritative check (unknown and expired invites included).
  if matches!(db.is_revoked(&invite_id).await, Ok(true)) {
    return api_error(
      StatusCode::FORBIDDEN,
      "Dieser Einladungslink wurde zurückgezogen",
    );
  }
  if body.len() > measure::MAX_UPLOAD_BYTES {
    return api_error(
      StatusCode::PAYLOAD_TOO_LARGE,
      "Die Datei ist zu groß (höchstens 8 MB)",
    );
  }
  let Ok(mut value) = serde_json::from_slice::<Value>(&body) else {
    return api_error(StatusCode::BAD_REQUEST, "Der Body ist kein gültiges JSON");
  };
  if !value.is_object() {
    return api_error(StatusCode::BAD_REQUEST, "Der Body ist kein JSON-Objekt");
  }
  if value.get("version").and_then(Value::as_u64) != Some(1) {
    return api_error(StatusCode::BAD_REQUEST, "Erwartet wird version 1");
  }
  let throws = value.get("throws").and_then(Value::as_array);
  let count = match throws.map(Vec::len) {
    Some(count) if (1..=measure::MAX_THROWS).contains(&count) => count,
    _ => {
      return api_error(
        StatusCode::BAD_REQUEST,
        &format!(
          "throws muss ein Array mit 1 bis {} Einträgen sein",
          measure::MAX_THROWS
        ),
      )
    }
  };
  // the guided test writes its protocol per throw, not at the top
  let protocol = value
    .get("protocol")
    .and_then(Value::as_str)
    .or_else(|| {
      throws
        .and_then(|throws| throws.first())
        .and_then(|throw| throw.get("protocol"))
        .and_then(Value::as_str)
    })
    .map(str::to_string);
  // A name set by the admin in the invite wins: the page shows it read-only,
  // and a hand-made upload cannot replace it either.
  let fixed_name = invite.n.as_deref().map(str::trim).filter(|name| !name.is_empty());
  let name = match fixed_name {
    Some(fixed) => {
      if let Value::Object(map) = &mut value {
        map.insert("name".to_string(), json!(fixed));
      }
      Some(fixed.to_string())
    }
    None => value.get("name").and_then(Value::as_str).map(str::to_string),
  };

  let received = now_secs();
  if let Value::Object(map) = &mut value {
    map.insert(
      "upload".to_string(),
      json!({ "invite": invite_id, "name": invite.n, "received": received }),
    );
  }
  let size = body.len() as i64;
  let stored = db
    .insert_measurement(db::NewMeasurement {
      invite_id: invite_id.clone(),
      created_at: received,
      protocol,
      name,
      size_bytes: size,
      body: value,
    })
    .await;
  let id = match stored {
    Ok(id) => id,
    Err(db::UploadError::Forbidden) => {
      return api_error(
        StatusCode::FORBIDDEN,
        "Dieser Einladungslink gilt nicht (mehr)",
      )
    }
    Err(db::UploadError::TooMany) => {
      return api_error(
        StatusCode::TOO_MANY_REQUESTS,
        "Für diesen Link sind schon genug Ergebnisse hochgeladen",
      )
    }
    Err(db::UploadError::InvalidBody) => {
      return api_error(
        StatusCode::BAD_REQUEST,
        "Der Body lässt sich nicht speichern",
      )
    }
    Err(db::UploadError::Storage(error)) => {
      tracing::warn!("cannot store measurement: {error}");
      return api_error(StatusCode::INTERNAL_SERVER_ERROR, "Schreiben fehlgeschlagen");
    }
  };
  tracing::info!("measurement {id}: {count} throws, invite {invite_id}");
  (
    StatusCode::CREATED,
    Json(json!({ "ok": true, "id": id, "file": format!("measurement-{id}.json") })),
  )
    .into_response()
}

async fn ws_handler(
  State(app): State<App>,
  UrlPath(id): UrlPath<String>,
  Query(query): Query<WsQuery>,
  ws: WebSocketUpgrade,
) -> Response {
  // The seats were assigned by the matchmaker; this socket only has to prove
  // which subject it is. Everybody else — no valid token, no seat, no auth
  // message within `AUTH_TIMEOUT` — watches.
  let game = {
    let mut games = app.games.lock().unwrap();
    games
      .entry(id.clone())
      .or_insert_with(|| Arc::new(Game::new(id.clone())))
      .clone()
  };
  let controls = app.controls.clone();
  let secrets = app.secrets.clone();
  ws.on_upgrade(move |socket| handle_socket(socket, game, query.sid, controls, secrets))
}

/// Reads the first frame: `{"type":"auth","token":"…"}`.
///
/// The token is a [`fling_protocol::Session`] — guest or login, the role comes
/// from the `sub` alone. Returns the subject and, when the frame was something
/// else, that frame so it is not lost.
async fn read_auth(
  incoming: &mut futures_util::stream::SplitStream<WebSocket>,
  secrets: &Keys,
) -> (Option<String>, Option<Value>) {
  let frame = tokio::time::timeout(AUTH_TIMEOUT, incoming.next()).await;
  let Ok(Some(Ok(Message::Text(text)))) = frame else {
    return (None, None);
  };
  let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
    return (None, None);
  };
  if value.get("type").and_then(Value::as_str) != Some("auth") {
    return (None, Some(value));
  }
  let sub = value
    .get("token")
    .and_then(Value::as_str)
    .and_then(|token| verify_session(secrets.session(), token))
    .map(|session| session.sub);
  (sub, None)
}

async fn handle_socket(
  socket: WebSocket,
  game: Arc<Game>,
  sid: Option<String>,
  controls: Controls,
  secrets: Arc<Keys>,
) {
  let connection = CONNECTION_SEQ.fetch_add(1, Ordering::Relaxed);
  let (mut sender, mut incoming) = socket.split();

  let (sub, first) = read_auth(&mut incoming, &secrets).await;
  let claimed = sub.as_deref().and_then(|sub| game.seat_of(sub));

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

  let seat = game.join(connection, sub.as_deref());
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

  // a frame that arrived before/without auth is handled like any other
  if let Some(value) = first {
    if let Some(reply) = handle_client_message(&game, connection, seat, &value) {
      if sender.send(Message::Text(reply.into())).await.is_err() {
        controls.lock().unwrap().remove(&connection);
        game.leave(connection);
        return;
      }
    }
  }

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

/// CORS for the frontend.
///
/// With the frontend on our own host the requests are same-origin (no CORS
/// involved), so `ALLOWED_ORIGINS` is only needed for a foreign origin; the
/// production value is `https://fling-chess.rcbnet.work`. The variable is a
/// comma separated list. Unset means any origin — fine for local development,
/// since no credentials or cookies are involved: game ids are the only secret.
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

/// `mint-measure-invite [name]` — prints token and both links, then exits.
///
/// Needs `INVITE_SECRET` (the same the running server has) and `DATABASE_URL`;
/// `MEASURE_LINK_BASE` only changes the printed link and never touches the
/// signature. The invite is stored in `measure_invites` (with `created_by: 0`)
/// so the admin backend lists it and the upload route accepts it — it accepts
/// nothing that no admin and no command line ever stored. There is no expiry:
/// the invite is good until an admin revokes it.
async fn mint_measure_invite(args: &[String]) -> ! {
  let name = args.first().map(|name| name.trim()).filter(|name| !name.is_empty());
  if name.is_some_and(|name| name.chars().count() > measure::MAX_INVITE_NAME) {
    eprintln!(
      "Der Name darf höchstens {} Zeichen lang sein",
      measure::MAX_INVITE_NAME
    );
    std::process::exit(1);
  }
  let Some(secret) = env::non_empty("INVITE_SECRET") else {
    eprintln!("INVITE_SECRET ist nicht gesetzt — damit kann kein Link signiert werden");
    std::process::exit(1);
  };
  let Some(url) = env::non_empty("DATABASE_URL") else {
    eprintln!(
      "DATABASE_URL ist nicht gesetzt — die Einladung würde nirgends gespeichert \
       und der Server würde sie ablehnen"
    );
    std::process::exit(1);
  };
  let db = match db::Db::connect(&url).await {
    Ok(db) => db,
    Err(error) => {
      eprintln!("Datenbank nicht nutzbar: {error}");
      std::process::exit(1);
    }
  };
  let base = measure::link_base();
  let invite = measure::new_invite(name);
  let token = sign_invite(
    &fling_protocol::derive_key(secret.as_bytes(), "invite"),
    &Invite::Measure(invite.clone()),
  );

  let record = db::InviteRecord {
    id: invite.i.clone(),
    name: invite.n.clone(),
    created_by: 0,
    created_at: now_secs(),
    expires_at: None,
    revoked: false,
  };
  if let Err(error) = db.add_invite(record).await {
    eprintln!("Die Einladung konnte nicht gespeichert werden: {error}");
    std::process::exit(1);
  }
  println!("Einladung: #{}", invite.i);
  if let Some(name) = invite.n.as_deref() {
    println!("Name: {name}");
  }
  println!("Token: {token}");
  // the same token opens both tests; the parameter picks the variant
  println!("Link: {}", measure::link_for(&base, &token, false));
  println!("Blind: {}", measure::link_for(&base, &token, true));
  std::process::exit(0);
}

#[tokio::main]
async fn main() {
  // `mint-measure-invite [name]` prints a link and exits; no server.
  let args: Vec<String> = std::env::args().skip(1).collect();
  if args.first().map(String::as_str) == Some("mint-measure-invite") {
    mint_measure_invite(&args[1..]).await;
  }

  tracing_subscriber::fmt()
    .with_env_filter(
      tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,tower_http=warn")),
    )
    .init();

  // `SESSION_SECRET` and `INVITE_SECRET`: abort here when one is missing
  // outside local development.
  let (keys, warnings) = match Keys::from_env(fling_protocol::local_development()) {
    Ok(result) => result,
    Err(message) => {
      eprintln!("{message}");
      eprintln!(
        "Set it in the deployment environment, or use \
         PUBLIC_BASE_URL=http://localhost:8080 for local runs."
      );
      std::process::exit(1);
    }
  };
  for warning in warnings {
    tracing::warn!("{warning}");
  }
  let secrets = Arc::new(keys);
  // The database is optional: the game, the smoke tests and local development
  // do not need it. A configured but broken database is fatal — starting
  // without storage would only hide the problem.
  let db = match env::non_empty("DATABASE_URL") {
    Some(url) => match db::Db::connect(&url).await {
      Ok(db) => {
        tracing::info!("storage: postgres");
        Some(db)
      }
      Err(error) => {
        eprintln!("Datenbank nicht nutzbar: {error}");
        eprintln!(
          "Ohne Datenbank läuft nur das Spiel (dann DATABASE_URL entfernen); \
           /admin und die Mess-Uploads brauchen sie."
        );
        std::process::exit(1);
      }
    },
    None => {
      tracing::warn!(
        "DATABASE_URL ist nicht gesetzt — /admin und Mess-Uploads antworten 503"
      );
      None
    }
  };
  let accounts: Arc<dyn auth::Accounts> = match db.as_ref() {
    Some(db) => Arc::new(db.clone()),
    None => Arc::new(auth::NoAccounts),
  };
  let auth = auth::Auth::from_env(accounts, &secrets);
  let admin = admin::Admin::from_env(auth.clone(), db.clone(), &secrets);
  let app = App {
    games: Arc::default(),
    controls: Arc::default(),
    measure: MeasureUpload::from_env(&secrets),
    secrets,
    db,
  };
  tokio::spawn(clock_ticker(app.clone()));

  // The CORS layer belongs on the API part and not on the whole router:
  // `/auth` and `/admin` must never answer with CORS headers. The deployed
  // frontend is same-origin anyway, so CORS only matters for foreign hosts.
  let api = Router::new()
    .route("/api/health", get(health))
    .route("/api/games", post(create_game))
    .route("/api/games/{id}", get(get_game))
    .route("/api/games/{id}/seats", post(claim_seat))
    // the only route that takes a (bounded) request body
    .route(
      "/api/measurements",
      post(upload_measurement).layer(DefaultBodyLimit::max(measure::MAX_UPLOAD_BYTES)),
    )
    .route("/ws/{id}", get(ws_handler))
    .with_state(app)
    .layer(cors_layer());

  // `cargo run` is usually started inside server/, so look one level up too
  let dist = ["dist", "../dist"]
    .iter()
    .map(Path::new)
    .find(|candidate| candidate.is_dir());
  // `/mcp` authenticates with an admin API key, not with the session cookie,
  // so it sits next to the admin router instead of inside it.
  let mcp = mcp::router(admin.clone());
  let router = api
    .merge(auth::router(auth))
    .merge(admin::router(admin))
    .merge(mcp);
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
  tracing::info!("Fling Chess server on http://{addr}");
  if let Err(error) = axum::serve(listener, router).await {
    eprintln!("server error: {error}");
    std::process::exit(1);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use sqlx::PgPool;

  /* ---------------------------------------------------------------- *
   * measurement uploads
   * ---------------------------------------------------------------- */

  const TEST_SECRET: &[u8] = b"test-secret";

  /// An `App` with keys from literals, no games, no uploads, no database.
  fn test_app() -> App {
    App {
      games: Arc::default(),
      controls: Arc::default(),
      secrets: Arc::new(Keys::from_secrets(b"dev-session-secret", None)),
      measure: None,
      db: None,
    }
  }

  /// The `"invite"` key, like the server derives it from `INVITE_SECRET`.
  fn invite_key() -> Vec<u8> {
    fling_protocol::derive_key(TEST_SECRET, "invite")
  }

  /// An `App` that accepts uploads; `db` is the test database (or `None` for
  /// the not-configured case).
  fn measure_app(db: Option<db::Db>) -> App {
    App {
      measure: Some(MeasureUpload {
        secret: invite_key(),
      }),
      db,
      ..test_app()
    }
  }

  /// The invite row the upload route insists on: a token alone is not enough.
  async fn store_invite(db: &db::Db, token: &str) {
    db.add_invite(db::InviteRecord {
      id: invite_id(token),
      name: Some("Wurf-Test".to_string()),
      created_by: 1,
      created_at: now_secs(),
      expires_at: None,
      revoked: false,
    })
    .await
    .expect("invite");
  }

  /// A legacy invite that still has an expiry in the past.
  async fn store_expired_invite(db: &db::Db, token: &str) {
    db.add_invite(db::InviteRecord {
      id: invite_id(token),
      name: None,
      created_by: 1,
      created_at: now_secs(),
      expires_at: Some(now_secs() - 1),
      revoked: false,
    })
    .await
    .expect("invite");
  }

  fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
      AUTHORIZATION,
      format!("Bearer {token}").parse().expect("header"),
    );
    headers
  }

  fn invite_token() -> String {
    sign_invite(
      &invite_key(),
      &Invite::Measure(measure::new_invite(Some("Wurf-Test"))),
    )
  }

  fn invite_id(token: &str) -> String {
    verify_measure_invite(&invite_key(), token)
      .expect("valid invite")
      .i
  }

  /// The export the measure page produces, with `count` throw records.
  fn export_body(count: usize) -> Bytes {
    let throws: Vec<Value> = (0..count)
      .map(|index| json!({ "id": format!("t{index}"), "task": "target", "from": 52 }))
      .collect();
    let body = json!({
      "version": 1,
      "name": "Testperson",
      "created": "2026-01-01T10:00:00.000Z",
      "throws": throws,
    });
    Bytes::from(serde_json::to_vec(&body).unwrap())
  }

  async fn json_body(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    serde_json::from_slice(&bytes).expect("json")
  }

  /* ---------------------------------------------------------------- *
   * identities and seats
   * ---------------------------------------------------------------- */

  /// A signed guest session for `sub`, accepted by `bearer_sub`.
  fn identity_header(app: &App, sub: &str) -> HeaderMap {
    let session = fling_protocol::Session {
      k: fling_protocol::GUEST_KIND.to_string(),
      sub: sub.to_string(),
      login: None,
      e: now_secs() + 600,
    };
    bearer(&fling_protocol::sign_session(app.secrets.session(), &session))
  }

  /// The header the matchmaker sends with its internal calls.
  fn internal(sub: &App) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
      "x-internal-secret",
      sub.secrets.internal_header().parse().expect("header"),
    );
    headers
  }

  fn seats_body(seat: Option<WireSeat>, sub: &str) -> Json<SeatClaim> {
    Json(SeatClaim {
      seat,
      sub: sub.to_string(),
      name: None,
      exact: false,
    })
  }

  #[tokio::test]
  async fn the_creator_identity_gets_the_white_seat() {
    let app = test_app();
    let mut headers = internal(&app);
    headers.extend(identity_header(&app, "g:creator"));
    let response = create_game(State(app.clone()), headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["seat"], json!("w"), "the creator plays white: {body}");
    let id = body["id"].as_str().expect("game id").to_string();
    let game = app.games.lock().unwrap().get(&id).cloned().expect("game");
    assert_eq!(game.seat_of("g:creator"), Some(Seat::W));
  }

  #[tokio::test]
  async fn a_user_session_plays_on_its_sub() {
    // the role hangs off `sub`; a logged-in person is a player like a guest
    let app = test_app();
    let mut headers = internal(&app);
    headers.extend(bearer(&fling_protocol::sign_session(
      app.secrets.session(),
      &fling_protocol::user_session(4711, "chef"),
    )));
    let response = create_game(State(app.clone()), headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["seat"], json!("w"));
    let id = body["id"].as_str().expect("game id").to_string();
    let game = app.games.lock().unwrap().get(&id).cloned().expect("game");
    assert_eq!(game.seat_of("gh:4711"), Some(Seat::W));
  }

  #[tokio::test]
  async fn the_seat_endpoint_carries_the_login_name_to_the_state() {
    let app = test_app();
    let created = json_body(create_game(State(app.clone()), internal(&app)).await).await;
    let id = created["id"].as_str().expect("game id").to_string();
    let response = claim_seat(
      State(app.clone()),
      UrlPath(id.clone()),
      internal(&app),
      Json(SeatClaim {
        seat: Some(WireSeat::W),
        sub: "li:alice".to_string(),
        name: Some("Alice".to_string()),
        exact: false,
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let game = app.games.lock().unwrap().get(&id).cloned().expect("game");
    let state = game.state();
    assert_eq!(state.players.w.as_deref(), Some("Alice"));
    assert_eq!(state.players.b, None);
    // control characters and overly long names are ignored
    let response = claim_seat(
      State(app.clone()),
      UrlPath(id.clone()),
      internal(&app),
      Json(SeatClaim {
        seat: Some(WireSeat::B),
        sub: "gh:7".to_string(),
        name: Some("bad\nname".to_string()),
        exact: false,
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let game = app.games.lock().unwrap().get(&id).cloned().expect("game");
    assert_eq!(game.state().players.b, None);
  }

  #[tokio::test]
  async fn the_internal_header_is_required() {
    let app = test_app();
    // no header at all
    let response = create_game(State(app.clone()), HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // the plain secret is not the derived value
    let mut wrong = HeaderMap::new();
    wrong.insert("x-internal-secret", "dev-session-secret".parse().unwrap());
    let response = create_game(State(app.clone()), wrong).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let created = json_body(create_game(State(app.clone()), internal(&app)).await).await;
    let id = created["id"].as_str().expect("game id").to_string();
    let response = claim_seat(
      State(app.clone()),
      UrlPath(id),
      HeaderMap::new(),
      seats_body(Some(WireSeat::B), "g:friend"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN, "seats are internal too");
  }

  #[tokio::test]
  async fn a_game_without_identity_has_no_seats() {
    let app = test_app();
    let response = create_game(State(app.clone()), internal(&app)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["seat"], Value::Null);
    let id = body["id"].as_str().expect("game id").to_string();
    let game = app.games.lock().unwrap().get(&id).cloned().expect("game");
    assert_eq!(game.seat_of("g:creator"), None);
  }

  #[tokio::test]
  async fn the_seat_endpoint_seats_a_guest_and_then_watches() {
    let app = test_app();
    let mut headers = internal(&app);
    headers.extend(identity_header(&app, "g:creator"));
    let created = json_body(create_game(State(app.clone()), headers).await).await;
    let id = created["id"].as_str().expect("game id").to_string();

    let response = claim_seat(
      State(app.clone()),
      UrlPath(id.clone()),
      internal(&app),
      seats_body(Some(WireSeat::B), "g:friend"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["seat"], json!("b"), "the friend gets the free seat");
    assert_eq!(body["player"], json!(true));

    // the creator asks again (reload, own invite link): its own seat
    let response = claim_seat(
      State(app.clone()),
      UrlPath(id.clone()),
      internal(&app),
      seats_body(Some(WireSeat::B), "g:creator"),
    )
    .await;
    let body = json_body(response).await;
    assert_eq!(body["seat"], json!("w"), "the same sub keeps its seat");

    // a third guest watches
    let response = claim_seat(
      State(app.clone()),
      UrlPath(id.clone()),
      internal(&app),
      seats_body(Some(WireSeat::B), "g:third"),
    )
    .await;
    let body = json_body(response).await;
    assert_eq!(body["seat"], Value::Null);
    assert_eq!(body["player"], json!(false));
  }

  #[tokio::test]
  async fn a_strict_claim_only_gives_the_named_seat() {
    // a seat invitation names a seat; a taken seat means watching, never the
    // other side of the board
    let app = test_app();
    let created = json_body(create_game(State(app.clone()), internal(&app)).await).await;
    let id = created["id"].as_str().expect("game id").to_string();
    let claim = |seat: Option<WireSeat>, sub: &str, exact: bool| {
      let app = app.clone();
      let id = id.clone();
      let sub = sub.to_string();
      async move {
        json_body(
          claim_seat(
            State(app),
            UrlPath(id),
            internal(&test_app()),
            Json(SeatClaim {
              seat,
              sub,
              name: None,
              exact,
            }),
          )
          .await,
        )
        .await
      }
    };
    assert_eq!(claim(Some(WireSeat::W), "g:creator", true).await["seat"], json!("w"));
    // without an exact seat: "own seat or nothing"
    assert_eq!(claim(None, "g:stranger", true).await["seat"], Value::Null);
    assert_eq!(claim(None, "g:creator", true).await["seat"], json!("w"));
    // black with a B invitation works, a second sub with it does not — and it
    // must not fall back to white either (white is taken here, but the rule is
    // the same for a free one)
    assert_eq!(claim(Some(WireSeat::B), "g:friend", true).await["seat"], json!("b"));
    assert_eq!(claim(Some(WireSeat::B), "g:late", true).await["seat"], Value::Null);
  }

  #[tokio::test]
  async fn the_seat_endpoint_rejects_an_unknown_game() {
    let app = test_app();
    let response = claim_seat(
      State(app.clone()),
      UrlPath("nosuchgame".to_string()),
      internal(&app),
      seats_body(Some(WireSeat::W), "g:friend"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
  }

  #[tokio::test]
  async fn an_implausible_sub_is_rejected() {
    let app = test_app();
    let mut headers = internal(&app);
    headers.extend(identity_header(&app, "g:creator"));
    let created = json_body(create_game(State(app.clone()), headers).await).await;
    let id = created["id"].as_str().expect("game id").to_string();
    for sub in ["", "x", "g:mit leerzeichen", &"g:".repeat(40)] {
      let response = claim_seat(
        State(app.clone()),
        UrlPath(id.clone()),
        internal(&app),
        seats_body(Some(WireSeat::B), sub),
      )
      .await;
      assert_eq!(response.status(), StatusCode::BAD_REQUEST, "sub {sub:?}");
    }
  }

  #[tokio::test]
  async fn an_expired_session_creates_a_game_without_a_seat() {
    let app = test_app();
    let token = fling_protocol::sign_session(
      app.secrets.session(),
      &fling_protocol::Session {
        k: fling_protocol::GUEST_KIND.to_string(),
        sub: "g:creator".to_string(),
        login: None,
        e: now_secs() - 1,
      },
    );
    let mut headers = internal(&app);
    headers.extend(bearer(&token));
    let response = create_game(State(app.clone()), headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json_body(response).await["seat"], Value::Null);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn without_a_name_in_the_invite_the_upload_keeps_its_own(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let app = measure_app(Some(db.clone()));
    let token = sign_invite(&invite_key(), &Invite::Measure(measure::new_invite(None)));
    store_invite(&db, &token).await;
    let response = upload_measurement(State(app), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let rows = db.measurements(None).await.expect("list");
    assert_eq!(rows[0].name.as_deref(), Some("Testperson"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn upload_stores_the_document_with_upload_block(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let app = measure_app(Some(db.clone()));
    let token = invite_token();
    let id = invite_id(&token);
    store_invite(&db, &token).await;
    let response = upload_measurement(State(app), bearer(&token), export_body(2)).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let answer = json_body(response).await;
    assert_eq!(answer["ok"], json!(true));
    let number = answer["id"].as_i64().expect("numeric id");
    assert_eq!(answer["file"], json!(format!("measurement-{number}.json")));

    let stored: Value = serde_json::from_str(
      &db
        .measurement_body(number)
        .await
        .expect("read")
        .expect("stored"),
    )
    .expect("json");
    assert_eq!(stored["version"], json!(1));
    // the invite names the person: that name wins over the one in the body
    assert_eq!(stored["name"], json!("Wurf-Test"));
    assert_eq!(stored["throws"].as_array().unwrap().len(), 2);
    assert_eq!(stored["upload"]["invite"], json!(id));
    assert_eq!(stored["upload"]["name"], json!("Wurf-Test"));
    assert!(stored["upload"]["received"].as_u64().unwrap() > 0);

    let rows = db.measurements(None).await.expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, number);
    assert_eq!(rows[0].invite_id, id);
    assert_eq!(rows[0].name.as_deref(), Some("Wurf-Test"));
    // the size is what was uploaded, not the re-formatted jsonb text
    assert_eq!(rows[0].size_bytes, export_body(2).len() as i64);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn upload_without_token_is_rejected(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let response =
      upload_measurement(State(measure_app(Some(db.clone()))), HeaderMap::new(), export_body(1))
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(db.measurements(None).await.expect("list").is_empty());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn upload_with_foreign_token_is_rejected(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let foreign = sign_invite(
      &fling_protocol::derive_key(b"other-secret", "invite"),
      &Invite::Measure(measure::new_invite(Some("Test"))),
    );
    let response = upload_measurement(
      State(measure_app(Some(db.clone()))),
      bearer(&foreign),
      export_body(1),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(db.measurements(None).await.expect("list").is_empty());
  }

  /// The token no longer carries an expiry, but a legacy row that still has a
  /// past one stays closed.
  #[sqlx::test(migrations = "./migrations")]
  async fn upload_with_legacy_expired_invite_is_forbidden(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let token = invite_token();
    store_expired_invite(&db, &token).await;
    let response = upload_measurement(
      State(measure_app(Some(db.clone()))),
      bearer(&token),
      export_body(1),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(db.measurements(None).await.expect("list").is_empty());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn upload_with_broken_body_is_rejected(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let app = measure_app(Some(db.clone()));
    let token = invite_token();
    store_invite(&db, &token).await;
    let cases = [
      Bytes::from_static(b"kein json"),
      Bytes::from_static(b"[]"),
      serde_json::to_vec(&json!({ "version": 2, "throws": [{ "id": "t" }] }))
        .map(Bytes::from)
        .unwrap(),
      serde_json::to_vec(&json!({ "version": 1 }))
        .map(Bytes::from)
        .unwrap(),
      serde_json::to_vec(&json!({ "version": 1, "throws": [] }))
        .map(Bytes::from)
        .unwrap(),
      serde_json::to_vec(&json!({ "version": 1, "throws": "nein" }))
        .map(Bytes::from)
        .unwrap(),
    ];
    for body in cases {
      let response = upload_measurement(State(app.clone()), bearer(&token), body).await;
      assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    assert!(db.measurements(None).await.expect("list").is_empty());
  }

  /// `jsonb` cannot store a NUL character: that is a bad body, not a server
  /// error, and the answer says nothing about the database.
  #[sqlx::test(migrations = "./migrations")]
  async fn a_body_jsonb_rejects_is_400_without_details(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let token = invite_token();
    store_invite(&db, &token).await;
    let body = Bytes::from_static(
      br#"{"version":1,"name":"x","throws":[{"id":"t\u00001"}]}"#,
    );
    let response = upload_measurement(State(measure_app(Some(db.clone()))), bearer(&token), body).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let answer = json_body(response).await;
    let text = answer.to_string();
    assert!(!text.contains("jsonb"), "{text}");
    assert!(!text.contains("ERROR"), "{text}");
    assert!(db.measurements(None).await.expect("list").is_empty());
  }

  #[tokio::test]
  async fn upload_without_measure_secret_is_not_configured() {
    // neither INVITE_SECRET nor a database: the secret is checked first
    let token = invite_token();
    let response = upload_measurement(State(test_app()), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
  }

  /// Without `DATABASE_URL` uploads answer 503 «storage not configured» — even
  /// a valid link cannot be taken.
  #[tokio::test]
  async fn upload_without_a_database_is_not_configured() {
    let token = invite_token();
    let response = upload_measurement(State(measure_app(None)), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let answer = json_body(response).await;
    assert_eq!(answer["error"], json!("storage not configured"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_twenty_first_upload_is_rejected(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let app = measure_app(Some(db.clone()));
    let token = invite_token();
    store_invite(&db, &token).await;
    for _ in 0..measure::MAX_UPLOADS {
      let response =
        upload_measurement(State(app.clone()), bearer(&token), export_body(1)).await;
      assert_eq!(response.status(), StatusCode::CREATED);
    }
    assert_eq!(db.measurements(None).await.expect("list").len(), measure::MAX_UPLOADS);
    let response = upload_measurement(State(app), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(db.measurements(None).await.expect("list").len(), measure::MAX_UPLOADS);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn upload_with_a_revoked_invite_is_rejected(pool: PgPool) {
    let db = db::Db::from_pool(pool);
    let app = measure_app(Some(db.clone()));
    let token = invite_token();
    let id = invite_id(&token);
    store_invite(&db, &token).await;
    // stored but not revoked: accepted
    let response = upload_measurement(State(app.clone()), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    db.revoke_invite(&id).await.expect("revoke");
    let response = upload_measurement(State(app.clone()), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(db.measurements(None).await.expect("list").len(), 1);

    // an invite that no admin and no command line ever stored is not accepted
    let unknown = invite_token();
    let response = upload_measurement(State(app), bearer(&unknown), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(db.measurements(None).await.expect("list").len(), 1);
  }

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
