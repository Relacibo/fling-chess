//! Arrow Chess multiplayer server.
//!
//! * `POST /api/games`        – create a game, returns `{"id": "..."}`
//! * `GET  /api/games/:id`    – current state of a game
//! * `POST /api/measurements` – measurement upload with an invite token
//! * `GET  /ws/:id`           – websocket: first socket white, second black, rest spectators
//! * `/auth/...`              – GitHub login (session cookie, `next`)
//! * `/admin/...`             – admin backend on top of that session (see `admin`)
//!
//! King capture, no check and no mate: the game ends when a king is missing.
//! Throws and drops send only the impulse; the flight is recomputed here.
//! * anything else            – `dist/` (when it exists), i.e. the Vite build
//!
//! The server is authoritative for the throw physics: clients send an impulse,
//! the landing square is recomputed here.

mod admin;
mod auth;
mod chess;
mod env;
mod fling;
mod game;
mod html;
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
use fling_protocol::{now_secs, sign_invite, verify, verify_invite, Seat as TicketSeat};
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
  /// `None` = no `MEASURE_SECRET`: measurement uploads answer 503.
  measure: Option<MeasureUpload>,
  /// Admin backend; only its store matters here (revoked invites).
  admin: Option<admin::Admin>,
}

/// Where measurement uploads go and how they are signed.
#[derive(Clone)]
struct MeasureUpload {
  secret: Vec<u8>,
  dir: std::path::PathBuf,
}

impl MeasureUpload {
  /// Reads `MEASURE_SECRET` / `MEASURE_DIR` and makes sure the directory exists.
  ///
  /// No development fallback on purpose: without a secret there is no upload.
  fn from_env() -> Option<MeasureUpload> {
    let secret = env::non_empty("MEASURE_SECRET");
    let Some(secret) = secret else {
      tracing::warn!("MEASURE_SECRET is unset — measurement uploads are disabled");
      return None;
    };
    let dir = measure::dir_from_env();
    match std::fs::create_dir_all(&dir) {
      Ok(()) => tracing::info!("measurement uploads: {}", dir.display()),
      Err(error) => tracing::warn!("cannot create {}: {error}", dir.display()),
    }
    Some(MeasureUpload {
      secret: secret.into_bytes(),
      dir,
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

/* ------------------------------------------------------------------ *
 * measurement uploads (only with an invite link)
 * ------------------------------------------------------------------ */

fn api_error(status: StatusCode, message: &str) -> Response {
  (status, Json(json!({ "error": message }))).into_response()
}

/// `POST /api/measurements` with `Authorization: Bearer <invite-token>`.
///
/// The body is the frontend's export JSON (`{version, name, created, throws}`);
/// we only add an `upload` object and write it to `MEASURE_DIR`. Paths never
/// take anything from the body: the file name is time + invite id + random.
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
  let token = headers
    .get(AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim);
  let Some(invite) = token.and_then(|value| verify_invite(&config.secret, value)) else {
    return api_error(
      StatusCode::UNAUTHORIZED,
      "Einladungslink ungültig oder abgelaufen",
    );
  };
  // the id ends up in a file name: only the signed form we hand out is allowed
  let invite_id = invite.i.to_ascii_lowercase();
  if invite_id.len() != 8 || !invite_id.chars().all(|c| c.is_ascii_hexdigit()) {
    return api_error(StatusCode::UNAUTHORIZED, "Einladungslink ungültig");
  }
  // an invite the admin backend knows and revoked is worth no more than an
  // invalid one; unknown ids (minted by an older binary) stay valid
  if let Some(admin) = app.admin.as_ref() {
    if admin.revoked(&invite_id).await {
      return api_error(
        StatusCode::UNAUTHORIZED,
        "Dieser Einladungslink wurde zurückgezogen",
      );
    }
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
  let count = match value.get("throws").and_then(Value::as_array).map(Vec::len) {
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
  if measure::uploads_for(&config.dir, &invite_id) >= measure::MAX_UPLOADS {
    return api_error(
      StatusCode::TOO_MANY_REQUESTS,
      "Für diesen Link sind schon genug Ergebnisse hochgeladen",
    );
  }

  let received = now_secs();
  if let Value::Object(map) = &mut value {
    map.insert(
      "upload".to_string(),
      json!({ "invite": invite_id, "label": invite.n, "received": received }),
    );
  }
  let bytes = match serde_json::to_vec_pretty(&value) {
    Ok(bytes) => bytes,
    Err(error) => {
      tracing::warn!("measurement serialisation failed: {error}");
      return api_error(StatusCode::INTERNAL_SERVER_ERROR, "Schreiben fehlgeschlagen");
    }
  };
  let file = format!("{received}-{invite_id}-{}.json", measure::random_hex(8));
  if let Err(error) = measure::write_atomically(&config.dir, &file, &bytes) {
    tracing::warn!("cannot write {}: {error}", config.dir.join(&file).display());
    return api_error(StatusCode::INTERNAL_SERVER_ERROR, "Schreiben fehlgeschlagen");
  }
  tracing::info!("measurement {file}: {count} throws, invite {invite_id}");
  (StatusCode::CREATED, Json(json!({ "ok": true, "file": file }))).into_response()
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

/// `mint-measure-invite <label> [days=30]` — prints token and link, then exits.
///
/// Needs `MEASURE_SECRET` (the same the running server has); `MEASURE_LINK_BASE`
/// only changes the printed link and never touches the signature. The invite is
/// also written to `invites.json` (with `created_by: 0`) so the admin backend
/// lists it and can revoke it later.
async fn mint_measure_invite(args: &[String]) -> ! {
  let label = args.first().map(|label| label.trim()).filter(|label| !label.is_empty());
  let Some(label) = label else {
    eprintln!("Aufruf: arrow-chess-server mint-measure-invite <bezeichnung> [tage=30]");
    std::process::exit(1);
  };
  let days: u64 = match args.get(1) {
    None => 30,
    Some(text) => match text.parse::<u64>() {
      Ok(days) if days > 0 && days <= 365 => days,
      _ => {
        eprintln!("Tage müssen eine Zahl zwischen 1 und 365 sein, nicht '{text}'");
        std::process::exit(1);
      }
    },
  };
  let Some(secret) = env::non_empty("MEASURE_SECRET") else {
    eprintln!("MEASURE_SECRET ist nicht gesetzt — damit kann kein Link signiert werden");
    std::process::exit(1);
  };
  let base = measure::link_base();
  let invite = measure::new_invite(label, days);
  let token = sign_invite(secret.as_bytes(), &invite);

  let store = admin::Store::new(admin::dir_from_env());
  let record = admin::InviteRecord {
    id: invite.i.clone(),
    label: invite.n.clone(),
    created_by: 0,
    created_at: now_secs(),
    expires_at: invite.e,
    revoked: false,
  };
  if let Err(error) = store.add_invite(record).await {
    eprintln!(
      "Warnung: die Einladung steht nicht in {}/invites.json: {error}",
      store.dir().display()
    );
  }
  println!("Bezeichnung: {}", invite.n);
  println!("Läuft ab: {} (Unix-Sekunden)", invite.e);
  println!("Token: {token}");
  println!("Link: {}", measure::link(&base, &token));
  std::process::exit(0);
}

#[tokio::main]
async fn main() {
  // `mint-measure-invite <label> [days]` prints a link and exits; no server.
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

  let store = admin::Store::new(admin::dir_from_env());
  let auth = auth::Auth::from_env(Arc::new(store.clone()));
  let admin = admin::Admin::from_env(auth.clone(), store);
  let app = App {
    measure: MeasureUpload::from_env(),
    admin: Some(admin.clone()),
    ..App::default()
  };
  tokio::spawn(clock_ticker(app.clone()));

  // Only the API is used from the GitHub Pages frontend, so the CORS layer
  // belongs on that part and not on the whole router: `/auth` and `/admin`
  // must never answer with CORS headers.
  let api = Router::new()
    .route("/api/health", get(health))
    .route("/api/games", post(create_game))
    .route("/api/games/{id}", get(get_game))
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
  let router = api.merge(auth::router(auth)).merge(admin::router(admin));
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
  use fling_protocol::MeasureInvite;
  use std::path::PathBuf;

  /* ---------------------------------------------------------------- *
   * measurement uploads
   * ---------------------------------------------------------------- */

  const TEST_SECRET: &[u8] = b"test-secret";

  /// An `App` that writes into its own temporary directory.
  fn measure_app() -> (App, PathBuf) {
    let dir = std::env::temp_dir().join(format!("arrow-chess-measure-{}", measure::random_hex(12)));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let app = App {
      measure: Some(MeasureUpload {
        secret: TEST_SECRET.to_vec(),
        dir: dir.clone(),
      }),
      ..App::default()
    };
    (app, dir)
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
    sign_invite(TEST_SECRET, &measure::new_invite("Wurf-Test", 30))
  }

  fn invite_id(token: &str) -> String {
    verify_invite(TEST_SECRET, token).expect("valid invite").i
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

  #[tokio::test]
  async fn upload_writes_one_file_with_upload_block() {
    let (app, dir) = measure_app();
    let token = invite_token();
    let id = invite_id(&token);
    let response =
      upload_measurement(State(app), bearer(&token), export_body(2)).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let answer = json_body(response).await;
    assert_eq!(answer["ok"], json!(true));
    let file = answer["file"].as_str().expect("file name").to_string();
    assert!(
      file.contains(&format!("-{id}-")),
      "file name carries the invite id: {file}"
    );
    assert!(file.ends_with(".json"));

    let written: Value =
      serde_json::from_slice(&std::fs::read(dir.join(&file)).expect("file written"))
        .expect("json on disk");
    assert_eq!(written["version"], json!(1));
    assert_eq!(written["name"], json!("Testperson"));
    assert_eq!(written["throws"].as_array().unwrap().len(), 2);
    assert_eq!(written["upload"]["invite"], json!(id));
    assert_eq!(written["upload"]["label"], json!("Wurf-Test"));
    assert!(written["upload"]["received"].as_u64().unwrap() > 0);
    // exactly one file, no temporary leftovers
    let names: Vec<String> = std::fs::read_dir(&dir)
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    assert_eq!(names, vec![file]);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn upload_without_token_is_rejected() {
    let (app, dir) = measure_app();
    let response = upload_measurement(State(app), HeaderMap::new(), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn upload_with_foreign_token_is_rejected() {
    let (app, dir) = measure_app();
    let foreign = sign_invite(b"other-secret", &measure::new_invite("Test", 30));
    let response = upload_measurement(State(app), bearer(&foreign), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn upload_with_expired_invite_is_rejected() {
    let (app, dir) = measure_app();
    let expired = sign_invite(
      TEST_SECRET,
      &MeasureInvite {
        e: now_secs() - 1,
        ..measure::new_invite("Test", 30)
      },
    );
    let response = upload_measurement(State(app), bearer(&expired), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn upload_with_broken_body_is_rejected() {
    let (app, dir) = measure_app();
    let token = invite_token();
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
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn upload_without_measure_secret_is_not_configured() {
    let (_, dir) = measure_app();
    let app = App::default();
    let token = invite_token();
    let response = upload_measurement(State(app), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn the_twenty_first_upload_is_rejected() {
    let (app, dir) = measure_app();
    let token = invite_token();
    for _ in 0..measure::MAX_UPLOADS {
      let response =
        upload_measurement(State(app.clone()), bearer(&token), export_body(1)).await;
      assert_eq!(response.status(), StatusCode::CREATED);
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), measure::MAX_UPLOADS);
    let response = upload_measurement(State(app), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), measure::MAX_UPLOADS);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn upload_with_a_revoked_invite_is_rejected() {
    let (mut app, dir) = measure_app();
    let admin_dir = std::env::temp_dir().join(format!("arrow-chess-admin-{}", measure::random_hex(10)));
    let store = admin::Store::new(admin_dir.clone());
    app.admin = Some(admin::Admin::for_tests(
      store.clone(),
      "http://localhost:8080",
      vec![],
      None,
    ));

    let token = invite_token();
    let id = invite_id(&token);
    store
      .add_invite(admin::InviteRecord {
        id: id.clone(),
        label: "Wurf-Test".to_string(),
        created_by: 1,
        created_at: now_secs(),
        expires_at: now_secs() + 3600,
        revoked: false,
      })
      .await
      .expect("invite");
    // listed but not revoked: still accepted
    let response =
      upload_measurement(State(app.clone()), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    store.revoke_invite(&id).await.expect("revoke");
    let response = upload_measurement(State(app.clone()), bearer(&token), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    // an invite that is not in invites.json at all stays valid (CLI, old files)
    let unknown = invite_token();
    let response = upload_measurement(State(app), bearer(&unknown), export_body(1)).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&admin_dir).ok();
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
