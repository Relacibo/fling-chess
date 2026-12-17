//! Matchmaker: guest sessions (`POST /api/guest`), challenge rooms
//! (`POST /api/rooms`) and the random queue (`WS /queue`).
//!
//! It hands out no seat passes any more. A browser has one signed session —
//! a guest `sub` from here, or a `gh:<id>` from the GitHub login. The game
//! server remembers which `sub` sits on which seat of a game. This process only
//! *tells* the game server who joins which seat — over the internal API with
//! `x-internal-secret`, never to the browser.
//!
//! Joining a room needs a signed **room invitation** that names the seat
//! (`r`: `W`, `B` or `spectator`). The game id alone is worth a spectator seat
//! and nothing else.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{close_code, CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path as UrlPath, State};
use axum::http::header::{HeaderValue, AUTHORIZATION};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use fling_protocol::{
  new_guest_session, now_secs, sign_invite, sign_session, verify_room_invite, verify_session,
  Invite, Keys, RoomInvite, RoomRole, Seat, Session, ROOM_INVITE_TTL_SECS,
};
use futures_util::stream::SplitStream;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::trace::TraceLayer;

/// New guests per IP per hour (in memory: a restart forgets them).
const GUESTS_PER_HOUR: usize = 30;
/// How long a socket may take to send its `auth` message.
const AUTH_TIMEOUT: Duration = Duration::from_secs(3);
/// Stop the per-IP table from growing without bound.
const GUEST_TABLE_LIMIT: usize = 10_000;

#[derive(Clone)]
struct Config {
  /// Derived from `SESSION_SECRET` (sessions, internal header) and
  /// `INVITE_SECRET` (room invitations); the game server has the same ones.
  keys: Arc<Keys>,
  game_url: String,
  public_ws: String,
  public_app: String,
  /// `X-Forwarded-For` is only believed behind our own proxy.
  trust_forwarded: bool,
  /// Test/smoke: one browser may play both seats.
  allow_self_play: bool,
}

struct Waiter {
  id: u64,
  /// The subject that waits — the seat it will get belongs to it.
  sub: String,
  /// Login of a signed-in player for the clocks; `None` for guests.
  name: Option<String>,
  tx: mpsc::UnboundedSender<String>,
}

/// Fixed-window counter of newly created guests per client IP.
#[derive(Default)]
struct GuestLimit {
  /// ip → (window start, guests in that window)
  window: HashMap<String, (u64, usize)>,
}

impl GuestLimit {
  /// Counts one new guest for `ip`; `false` when the hour is used up.
  fn allow(&mut self, ip: &str, now: u64) -> bool {
    if self.window.len() > GUEST_TABLE_LIMIT {
      self
        .window
        .retain(|_, (start, _)| now.saturating_sub(*start) < 3600);
    }
    let entry = self.window.entry(ip.to_string()).or_insert((now, 0));
    if now.saturating_sub(entry.0) >= 3600 {
      *entry = (now, 0);
    }
    if entry.1 >= GUESTS_PER_HOUR {
      return false;
    }
    entry.1 += 1;
    true
  }
}

struct App {
  config: Config,
  client: reqwest::Client,
  queue: Mutex<Vec<Waiter>>,
  guests: Mutex<GuestLimit>,
  next_id: AtomicU64,
}

impl App {
  async fn create_game(&self) -> Result<String, String> {
    let request = self
      .client
      .post(format!("{}/api/games", self.config.game_url))
      .header("x-internal-secret", self.config.keys.internal_header());
    let response = request
      .send()
      .await
      .map_err(|error| format!("Spielserver nicht erreichbar: {error}"))?;
    if !response.status().is_success() {
      return Err(format!("Spielserver antwortete {}", response.status()));
    }
    let value: Value = response
      .json()
      .await
      .map_err(|error| format!("Ungültige Antwort vom Spielserver: {error}"))?;
    value
      .get("id")
      .and_then(Value::as_str)
      .map(str::to_string)
      .ok_or_else(|| "Spielserver lieferte keine Spiel-ID".to_string())
  }

  /// Asks the game server to seat `sub`.
  ///
  /// `exact` = "only this seat, never the other one" (a seat invitation names
  /// one seat; without a seat it is "the seat this subject already holds").
  /// `Ok(None)` = both seats are taken / no seat for this subject.
  async fn claim(
    &self,
    game: &str,
    seat: Option<Seat>,
    sub: &str,
    exact: bool,
    name: Option<&str>,
  ) -> Result<Option<Seat>, String> {
    let request = self
      .client
      .post(format!("{}/api/games/{game}/seats", self.config.game_url))
      .header("x-internal-secret", self.config.keys.internal_header())
      .json(&json!({
        "seat": seat.map(Seat::as_str),
        "sub": sub,
        "name": name,
        "exact": exact,
      }));
    let response = request
      .send()
      .await
      .map_err(|error| format!("Spielserver nicht erreichbar: {error}"))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
      return Err("Spiel nicht gefunden".to_string());
    }
    if !response.status().is_success() {
      return Err(format!("Spielserver antwortete {}", response.status()));
    }
    let value: Value = response
      .json()
      .await
      .map_err(|error| format!("Ungültige Antwort vom Spielserver: {error}"))?;
    Ok(
      value
        .get("seat")
        .and_then(Value::as_str)
        .and_then(Seat::parse),
    )
  }

  fn game_ws(&self, game: &str) -> String {
    format!("{}/ws/{}", self.config.public_ws.trim_end_matches('/'), game)
  }

  /// The caller's session, if the request carries a valid token.
  fn session(&self, headers: &HeaderMap) -> Option<Session> {
    bearer_token(headers).and_then(|token| verify_session(self.config.keys.session(), token))
  }

  /// A signed room invitation for one game, valid for a day.
  fn room_invite(&self, game: &str, role: RoomRole) -> String {
    sign_invite(
      self.config.keys.invite(),
      &Invite::Room(RoomInvite {
        g: game.to_string(),
        r: role,
        e: now_secs() + ROOM_INVITE_TTL_SECS,
      }),
    )
  }

  /// The link for a friend: game id plus the invitation, nothing else.
  fn link(&self, game: &str, invite: &str) -> String {
    format!("{}?g={}&i={}", self.config.public_app, game, invite)
  }

  /// Which seat an invitation grants, `None` for "watch" (spectator invite,
  /// another game, expired, wrong kind or garbage).
  fn invite_seat(&self, game: &str, invite: &str) -> Option<Seat> {
    verify_room_invite(self.config.keys.invite(), invite, game)
      .and_then(|invite| invite.r.seat())
  }
}

fn env_or(name: &str, default: &str) -> String {
  match std::env::var(name) {
    Ok(value) if !value.trim().is_empty() => value,
    _ => default.to_string(),
  }
}

fn flag(name: &str) -> bool {
  match std::env::var(name) {
    Ok(value) => {
      let value = value.trim();
      !value.is_empty() && value != "0" && value != "false" && value != "off"
    }
    _ => false,
  }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
  headers
    .get(AUTHORIZATION)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| value.strip_prefix("Bearer "))
    .map(str::trim)
    .filter(|token| !token.is_empty())
}

/// The display name of a session for a seat: the login of a real user, none
/// for guests.
fn session_name(session: &Session) -> Option<&str> {
  if session.is_guest() {
    None
  } else {
    session.login.as_deref()
  }
}

/// Client IP for the guest limit: the first `X-Forwarded-For` entry only when
/// we are told to trust the proxy, the peer address otherwise.
fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust_forwarded: bool) -> String {
  if trust_forwarded {
    if let Some(first) = headers
      .get("x-forwarded-for")
      .and_then(|value| value.to_str().ok())
      .and_then(|value| value.split(',').next())
      .map(str::trim)
      .filter(|value| !value.is_empty())
    {
      return first.to_string();
    }
  }
  peer.ip().to_string()
}

fn cors_layer() -> CorsLayer {
  let layer = CorsLayer::new()
    .allow_methods([Method::GET, Method::POST])
    .allow_headers(Any);
  let origins: Vec<HeaderValue> = env_or("ALLOWED_ORIGINS", "")
    .split(',')
    .map(str::trim)
    .filter(|origin| !origin.is_empty())
    .filter_map(|origin| origin.parse().ok())
    .collect();
  if origins.is_empty() {
    layer.allow_origin(Any)
  } else {
    layer.allow_origin(AllowOrigin::list(origins))
  }
}

fn config(keys: Keys) -> Config {
  Config {
    keys: Arc::new(keys),
    game_url: env_or("GAME_URL", "http://127.0.0.1:8080")
      .trim_end_matches('/')
      .to_string(),
    public_ws: env_or("PUBLIC_WS_BASE", "ws://127.0.0.1:8080"),
    public_app: env_or("PUBLIC_APP_URL", "http://127.0.0.1:5173/online.html"),
    trust_forwarded: flag("TRUST_FORWARDED"),
    allow_self_play: flag("ALLOW_SELF_PLAY"),
  }
}

fn router(app: Arc<App>) -> Router {
  Router::new()
    .route("/api/health", get(health))
    .route("/api/guest", post(guest_token))
    .route("/api/rooms", post(create_room))
    .route("/api/rooms/{id}/join", post(join_room))
    .route("/queue", get(queue_handler))
    .with_state(app)
    .layer(cors_layer())
    .layer(TraceLayer::new_for_http())
}

#[tokio::main]
async fn main() {
  tracing_subscriber::fmt()
    .with_env_filter(
      tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,tower_http=warn")),
    )
    .init();

  let (keys, warnings) = match Keys::from_env(fling_protocol::local_development()) {
    Ok(result) => result,
    Err(message) => {
      eprintln!("{message}");
      eprintln!(
        "Set it in the deployment environment, or use \
         PUBLIC_BASE_URL=http://localhost:8081 for local runs."
      );
      std::process::exit(1);
    }
  };
  for warning in warnings {
    tracing::warn!("{warning}");
  }

  let config = config(keys);
  tracing::info!(
    "matchmaker: game={} ws={} app={}",
    config.game_url,
    config.public_ws,
    config.public_app
  );
  let app = Arc::new(App {
    config,
    client: reqwest::Client::builder()
      .timeout(Duration::from_secs(5))
      .build()
      .expect("http client"),
    queue: Mutex::new(Vec::new()),
    guests: Mutex::new(GuestLimit::default()),
    next_id: AtomicU64::new(1),
  });

  let port: u16 = env_or("PORT", "8081").parse().unwrap_or(8081);
  let addr = SocketAddr::from(([0, 0, 0, 0], port));
  let listener = match tokio::net::TcpListener::bind(addr).await {
    Ok(listener) => listener,
    Err(error) => {
      eprintln!("cannot bind {addr}: {error}");
      std::process::exit(1);
    }
  };
  tracing::info!("matchmaker on http://{addr}");
  // the guest limit needs the peer address
  let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
  if let Err(error) = axum::serve(listener, service).await {
    eprintln!("server error: {error}");
    std::process::exit(1);
  }
}

async fn health(State(app): State<Arc<App>>) -> Json<Value> {
  let queued = app.queue.lock().unwrap().len();
  Json(json!({ "ok": true, "queued": queued }))
}

fn api_error(status: StatusCode, message: &str) -> Response {
  (status, Json(json!({ "error": message }))).into_response()
}

/// `{"token": …, "sub": …, "exp": …}` — `exp` in unix seconds.
fn session_response(keys: &Keys, session: &Session) -> Response {
  let token = sign_session(keys.session(), session);
  Json(json!({ "token": token, "sub": session.sub, "exp": session.e })).into_response()
}

/// `POST /api/guest` — a fresh guest session, or the same `sub` renewed.
///
/// The body is ignored; the session is in the `Authorization` header when the
/// browser renews. Renewal keeps `k`, `sub` and `login` and only extends the
/// expiry (90 days for a guest, 7 for a login). It does not count against the
/// per-IP limit: a browser that keeps its `sub` is not a new guest.
async fn guest_token(
  State(app): State<Arc<App>>,
  headers: HeaderMap,
  ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Response {
  if let Some(session) = app.session(&headers) {
    return session_response(&app.config.keys, &session.renewed());
  }
  if bearer_token(&headers).is_some() {
    return api_error(
      StatusCode::UNAUTHORIZED,
      "Gast-Token ungültig oder abgelaufen",
    );
  }
  let ip = client_ip(&headers, peer, app.config.trust_forwarded);
  if !app.guests.lock().unwrap().allow(&ip, now_secs()) {
    return api_error(
      StatusCode::TOO_MANY_REQUESTS,
      "Zu viele neue Gäste von dieser Adresse – bitte später nochmal",
    );
  }
  match new_guest_session() {
    Ok(session) => session_response(&app.config.keys, &session),
    Err(error) => {
      tracing::error!("no random source for a guest sub: {error}");
      api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Gast-Token konnte nicht erzeugt werden",
      )
    }
  }
}

/// `POST /api/rooms` — a challenge room; the creator plays white.
///
/// The answer carries the link for a friend (a signed invitation for the free
/// seat) and a spectator link (invitation for watching only).
async fn create_room(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
  let Some(session) = app.session(&headers) else {
    return api_error(StatusCode::UNAUTHORIZED, "Dafür fehlt ein gültiges Gast-Token");
  };
  let game = match app.create_game().await {
    Ok(game) => game,
    Err(message) => return api_error(StatusCode::BAD_GATEWAY, &message),
  };
  match app
    .claim(
      &game,
      Some(Seat::W),
      &session.sub,
      false,
      session_name(&session),
    )
    .await
  {
    Ok(Some(Seat::W)) => {
      let seat = app.room_invite(&game, RoomRole::B);
      let spectator = app.room_invite(&game, RoomRole::Spectator);
      Json(json!({
        "game": game,
        "seat": "w",
        "ws": app.game_ws(&game),
        "link": app.link(&game, &seat),
        "spectator_link": app.link(&game, &spectator),
      }))
      .into_response()
    }
    Ok(_) => api_error(StatusCode::CONFLICT, "Der weiße Sitz ist schon belegt"),
    Err(message) => api_error(StatusCode::BAD_GATEWAY, &message),
  }
}

#[derive(Deserialize, Default)]
struct JoinRequest {
  /// The room invitation from the link (`?i=`), if the link had one.
  #[serde(default)]
  invite: Option<String>,
}

/// `POST /api/rooms/:id/join` — the seat this session may take in the game.
///
/// Idempotent: whoever already holds a seat gets it back (reload, "Fortsetzen",
/// the creator opening its own page). Without a valid invitation for this game
/// nobody gets a seat — the game id alone is worth watching.
async fn join_room(
  State(app): State<Arc<App>>,
  UrlPath(game): UrlPath<String>,
  headers: HeaderMap,
  body: Option<Json<JoinRequest>>,
) -> Response {
  let Some(session) = app.session(&headers) else {
    return api_error(StatusCode::UNAUTHORIZED, "Dafür fehlt ein gültiges Gast-Token");
  };
  let invite = body.and_then(|Json(body)| body.invite);
  let seat = invite
    .as_deref()
    .filter(|invite| !invite.is_empty())
    .and_then(|invite| app.invite_seat(&game, invite));
  // exact: an invitation names one seat; without one only the seat this
  // subject already holds counts
  match app
    .claim(&game, seat, &session.sub, true, session_name(&session))
    .await
  {
    Ok(seat) => Json(json!({
      "game": game,
      "seat": seat.map(|seat| seat.as_str()),
      "ws": app.game_ws(&game),
    }))
    .into_response(),
    Err(message) if message == "Spiel nicht gefunden" => {
      api_error(StatusCode::NOT_FOUND, &message)
    }
    Err(message) => api_error(StatusCode::BAD_GATEWAY, &message),
  }
}

async fn queue_handler(ws: WebSocketUpgrade, State(app): State<Arc<App>>) -> Response {
  ws.on_upgrade(move |socket| handle_queue(socket, app))
}

/// Reads `{"type":"auth","token":"…"}` from the first frame.
///
/// Browsers cannot set headers on a websocket, and a token in the URL would end
/// up in every access log: the session travels as the first message.
async fn read_auth(incoming: &mut SplitStream<WebSocket>, keys: &Keys) -> Option<Session> {
  let frame = tokio::time::timeout(AUTH_TIMEOUT, incoming.next()).await;
  let Ok(Some(Ok(Message::Text(text)))) = frame else {
    return None;
  };
  let value: Value = serde_json::from_str(text.as_str()).ok()?;
  if value.get("type").and_then(Value::as_str) != Some("auth") {
    return None;
  }
  value
    .get("token")
    .and_then(Value::as_str)
    .and_then(|token| verify_session(keys.session(), token))
}

async fn handle_queue(socket: WebSocket, app: Arc<App>) {
  let id = app.next_id.fetch_add(1, Ordering::Relaxed);
  let (tx, mut rx) = mpsc::unbounded_channel::<String>();
  let (mut sender, mut incoming) = socket.split();

  let Some(session) = read_auth(&mut incoming, &app.config.keys).await else {
    const REASON: &str = "Ohne gültige Anmeldung keine Suche – bitte die Seite neu laden.";
    let _ = sender
      .send(Message::Text(
        json!({ "type": "error", "message": REASON }).to_string().into(),
      ))
      .await;
    let _ = sender
      .send(Message::Close(Some(CloseFrame {
        code: close_code::POLICY,
        reason: Utf8Bytes::from_static(REASON),
      })))
      .await;
    return;
  };
  let name = session_name(&session).map(str::to_string);
  let sub = session.sub;

  // Pair with the oldest waiter, skipping ones whose socket already vanished
  // and (unless self play is allowed) the same browser.
  loop {
    let partner = { app.queue.lock().unwrap().pop() };
    let Some(partner) = partner else {
      app.queue.lock().unwrap().push(Waiter {
        id,
        sub,
        name,
        tx: tx.clone(),
      });
      break;
    };
    if partner.sub == sub && !app.config.allow_self_play {
      let mut queue = app.queue.lock().unwrap();
      queue.push(partner);
      queue.push(Waiter {
        id,
        sub,
        name,
        tx: tx.clone(),
      });
      break;
    }
    let game = match app.create_game().await {
      Ok(game) => game,
      Err(message) => {
        let error = json!({ "type": "error", "message": message }).to_string();
        let _ = partner.tx.send(error.clone());
        let _ = sender.send(Message::Text(error.into())).await;
        break;
      }
    };
    match app
      .claim(
        &game,
        Some(Seat::W),
        &partner.sub,
        false,
        partner.name.as_deref(),
      )
      .await
    {
      Ok(Some(Seat::W)) => {}
      other => {
        let message = other
          .err()
          .unwrap_or_else(|| "Der weiße Sitz ist schon belegt".to_string());
        let _ = partner
          .tx
          .send(json!({ "type": "error", "message": message }).to_string());
        continue;
      }
    }
    match app
      .claim(&game, Some(Seat::B), &sub, false, name.as_deref())
      .await
    {
      Ok(Some(Seat::B)) => {}
      other => {
        let message = other
          .err()
          .unwrap_or_else(|| "Der schwarze Sitz ist schon belegt".to_string());
        let _ = sender
          .send(Message::Text(
            json!({ "type": "error", "message": message }).to_string().into(),
          ))
          .await;
        break;
      }
    }
    let ws = app.game_ws(&game);
    let matched = |seat: Seat| {
      json!({
        "type": "matched",
        "game": game,
        "seat": seat.as_str(),
        "ws": ws,
      })
      .to_string()
    };
    if partner.tx.send(matched(Seat::W)).is_err() {
      // that waiter is gone: discard the game and look for the next one
      continue;
    }
    if sender
      .send(Message::Text(matched(Seat::B).into()))
      .await
      .is_err()
    {
      return;
    }
    tracing::info!("paired game {game}");
    break;
  }

  // Stay open until the client closes (it does that after `matched`).
  loop {
    tokio::select! {
      message = incoming.next() => match message {
        Some(Ok(Message::Text(text))) => {
          let cancels = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| value.get("type").and_then(Value::as_str).map(str::to_string))
            .as_deref()
            == Some("cancel");
          if cancels {
            app.queue.lock().unwrap().retain(|waiter| waiter.id != id);
            let _ = sender
              .send(Message::Text(json!({ "type": "cancelled" }).to_string().into()))
              .await;
          }
        }
        Some(Ok(Message::Close(_))) | None => break,
        Some(Err(_)) => break,
        Some(Ok(_)) => {}
      },
      Some(text) = rx.recv() => {
        if sender.send(Message::Text(text.into())).await.is_err() {
          break;
        }
      }
    }
  }
  app.queue.lock().unwrap().retain(|waiter| waiter.id != id);
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::body::Body;
  use axum::http::Request;
  use tower::ServiceExt;

  const SESSION_SECRET: &[u8] = b"test-session-secret";
  const INVITE_SECRET: &[u8] = b"test-invite-secret";

  fn test_app() -> Arc<App> {
    Arc::new(App {
      config: Config {
        keys: Arc::new(Keys::from_secrets(SESSION_SECRET, Some(INVITE_SECRET))),
        game_url: "http://127.0.0.1:1".to_string(),
        public_ws: "ws://127.0.0.1:1".to_string(),
        public_app: "http://app.test/online.html".to_string(),
        trust_forwarded: false,
        allow_self_play: false,
      },
      client: reqwest::Client::new(),
      queue: Mutex::new(Vec::new()),
      guests: Mutex::new(GuestLimit::default()),
      next_id: AtomicU64::new(1),
    })
  }

  fn guest_request(peer: &str, token: Option<&str>, forwarded: Option<&str>) -> Request<Body> {
    let mut request = Request::builder()
      .method(Method::POST)
      .uri("/api/guest")
      .body(Body::empty())
      .expect("request");
    request.extensions_mut().insert(ConnectInfo(
      peer.parse::<SocketAddr>().expect("peer address"),
    ));
    if let Some(token) = token {
      request.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {token}").parse().expect("header"),
      );
    }
    if let Some(forwarded) = forwarded {
      request
        .headers_mut()
        .insert("x-forwarded-for", forwarded.parse().expect("header"));
    }
    request
  }

  async fn call(app: &Arc<App>, request: Request<Body>) -> (StatusCode, Value) {
    let response = router(app.clone()).oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
  }

  fn guest() -> Session {
    Session {
      k: fling_protocol::GUEST_KIND.to_string(),
      sub: "g:guest".to_string(),
      login: None,
      e: now_secs() + 600,
    }
  }

  /* ---------------------------------------------------------------- *
   * guest sessions
   * ---------------------------------------------------------------- */

  #[tokio::test]
  async fn a_new_guest_gets_a_valid_session() {
    let app = test_app();
    let (status, body) = call(&app, guest_request("10.0.0.1:5000", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    let token = body["token"].as_str().expect("token");
    let parsed = verify_session(app.config.keys.session(), token).expect("valid session");
    assert_eq!(parsed.k, "guest");
    assert!(parsed.sub.starts_with("g:"), "{}", parsed.sub);
    assert_eq!(body["sub"], json!(parsed.sub));
    assert_eq!(body["exp"], json!(parsed.e));
    assert!(parsed.e > now_secs() + 89 * 24 * 3600, "90 days");
  }

  #[tokio::test]
  async fn renewal_keeps_the_subject() {
    let app = test_app();
    let (_, first) = call(&app, guest_request("10.0.0.1:5000", None, None)).await;
    let token = first["token"].as_str().expect("token").to_string();
    let sub = first["sub"].as_str().expect("sub").to_string();

    let (status, second) = call(&app, guest_request("10.0.0.2:5000", Some(&token), None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["sub"], json!(sub), "renewal keeps the sub");
    let renewed = second["token"].as_str().expect("token");
    // the signature is deterministic, so within the same second the token is
    // byte for byte the old one — what matters is that it stays valid
    assert_eq!(
      verify_session(app.config.keys.session(), renewed)
        .expect("valid")
        .sub,
      sub
    );

    // a token that is about to expire comes back with the full 90 days
    let short = sign_session(
      app.config.keys.session(),
      &Session {
        e: now_secs() + 3600,
        ..guest()
      },
    );
    let (status, renewed) = call(&app, guest_request("10.0.0.1:5000", Some(&short), None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renewed["sub"], json!("g:guest"));
    let exp = renewed["exp"].as_u64().expect("exp");
    assert!(exp >= now_secs() + 89 * 24 * 3600, "exp {exp}");
  }

  #[tokio::test]
  async fn an_invalid_token_is_rejected() {
    let app = test_app();
    let foreign = sign_session(
      &fling_protocol::derive_key(b"other-secret", "session"),
      &guest(),
    );
    let (status, _) = call(&app, guest_request("10.0.0.1:5000", Some(&foreign), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let expired = sign_session(
      app.config.keys.session(),
      &Session {
        e: now_secs() - 1,
        ..guest()
      },
    );
    let (status, _) = call(&app, guest_request("10.0.0.1:5000", Some(&expired), None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
  }

  #[tokio::test]
  async fn new_guests_are_limited_per_ip() {
    let app = test_app();
    for _ in 0..GUESTS_PER_HOUR {
      let (status, _) = call(&app, guest_request("10.0.0.1:5000", None, None)).await;
      assert_eq!(status, StatusCode::OK);
    }
    let (status, body) = call(&app, guest_request("10.0.0.1:5000", None, None)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(body["error"].is_string());

    // another address is not affected
    let (status, _) = call(&app, guest_request("10.0.0.2:5000", None, None)).await;
    assert_eq!(status, StatusCode::OK);

    // renewing an existing session is not a new guest
    let (status, _) = call(&app, guest_request("10.0.0.1:5000", None, None)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let token = sign_session(app.config.keys.session(), &guest());
    let (status, _) = call(&app, guest_request("10.0.0.1:5000", Some(&token), None)).await;
    assert_eq!(status, StatusCode::OK);
  }

  #[tokio::test]
  async fn the_limit_can_be_moved_forward() {
    let mut limit = GuestLimit::default();
    let now = now_secs();
    for _ in 0..GUESTS_PER_HOUR {
      assert!(limit.allow("10.0.0.1", now));
    }
    assert!(!limit.allow("10.0.0.1", now));
    assert!(limit.allow("10.0.0.1", now + 3600));
  }

  #[tokio::test]
  async fn rooms_need_a_session() {
    let app = test_app();
    let request = Request::builder()
      .method(Method::POST)
      .uri("/api/rooms")
      .body(Body::empty())
      .expect("request");
    let (status, body) = call(&app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body["error"].is_string());

    // a token with a foreign signature is just as useless
    let foreign = sign_session(
      &fling_protocol::derive_key(b"other-secret", "session"),
      &guest(),
    );
    let mut request = Request::builder()
      .method(Method::POST)
      .uri("/api/rooms")
      .body(Body::empty())
      .expect("request");
    request.headers_mut().insert(
      AUTHORIZATION,
      format!("Bearer {foreign}").parse().expect("header"),
    );
    let (status, _) = call(&app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
  }

  #[tokio::test]
  async fn joining_needs_a_session() {
    let app = test_app();
    let request = Request::builder()
      .method(Method::POST)
      .uri("/api/rooms/abcdefgh/join")
      .body(Body::empty())
      .expect("request");
    let (status, _) = call(&app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
  }

  /* ---------------------------------------------------------------- *
   * room invitations
   * ---------------------------------------------------------------- */

  fn invite(app: &App, game: &str, role: RoomRole) -> String {
    app.room_invite(game, role)
  }

  #[test]
  fn an_invitation_names_its_seat_and_game() {
    let app = test_app();
    assert_eq!(
      app.invite_seat("abcd1234", &invite(&app, "abcd1234", RoomRole::B)),
      Some(Seat::B)
    );
    assert_eq!(
      app.invite_seat("abcd1234", &invite(&app, "abcd1234", RoomRole::W)),
      Some(Seat::W)
    );
    // a spectator invitation grants no seat at all
    assert_eq!(
      app.invite_seat("abcd1234", &invite(&app, "abcd1234", RoomRole::Spectator)),
      None
    );
    // … and neither does an invitation for another game
    assert_eq!(app.invite_seat("otheroff", &invite(&app, "abcd1234", RoomRole::B)), None);
  }

  #[test]
  fn only_a_valid_room_invitation_grants_a_seat() {
    let app = test_app();
    // nothing at all, garbage, a foreign signature
    assert_eq!(app.invite_seat("abcd1234", ""), None);
    assert_eq!(app.invite_seat("abcd1234", "quatsch"), None);
    let foreign = sign_invite(
      &fling_protocol::derive_key(b"other-secret", "invite"),
      &Invite::Room(RoomInvite {
        g: "abcd1234".to_string(),
        r: RoomRole::B,
        e: now_secs() + 60,
      }),
    );
    assert_eq!(app.invite_seat("abcd1234", &foreign), None);

    // expired
    let expired = sign_invite(
      app.config.keys.invite(),
      &Invite::Room(RoomInvite {
        g: "abcd1234".to_string(),
        r: RoomRole::B,
        e: now_secs() - 1,
      }),
    );
    assert_eq!(app.invite_seat("abcd1234", &expired), None);

    // a measurement invitation is not a room invitation
    let measure = sign_invite(
      app.config.keys.invite(),
      &Invite::Measure(fling_protocol::MeasureInvite {
        i: "0a1b2c3d".to_string(),
        n: Some("Test".to_string()),
      }),
    );
    assert_eq!(app.invite_seat("abcd1234", &measure), None);

    // the session key is not the invite key
    let wrong_key = sign_invite(
      app.config.keys.session(),
      &Invite::Room(RoomInvite {
        g: "abcd1234".to_string(),
        r: RoomRole::B,
        e: now_secs() + 60,
      }),
    );
    assert_eq!(app.invite_seat("abcd1234", &wrong_key), None);
  }

  #[test]
  fn the_links_carry_the_invitation() {
    let app = test_app();
    let seat = invite(&app, "abcd1234", RoomRole::B);
    let link = app.link("abcd1234", &seat);
    assert_eq!(link, format!("http://app.test/online.html?g=abcd1234&i={seat}"));
    assert_eq!(app.invite_seat("abcd1234", link.split("i=").nth(1).unwrap()), Some(Seat::B));
    assert!(app.invite_seat("abcd1234", "kein-token").is_none());
  }

  /* ---------------------------------------------------------------- *
   * client ip
   * ---------------------------------------------------------------- */

  fn peer() -> SocketAddr {
    "192.0.2.7:5000".parse().expect("peer")
  }

  fn headers_with_forwarded(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-for", value.parse().expect("header"));
    headers
  }

  #[test]
  fn the_peer_address_is_used_without_trust() {
    let headers = headers_with_forwarded("203.0.113.9, 10.0.0.1");
    assert_eq!(client_ip(&headers, peer(), false), "192.0.2.7");
    assert_eq!(client_ip(&HeaderMap::new(), peer(), false), "192.0.2.7");
  }

  #[test]
  fn the_first_forwarded_entry_is_used_with_trust() {
    let headers = headers_with_forwarded("203.0.113.9, 10.0.0.1");
    assert_eq!(client_ip(&headers, peer(), true), "203.0.113.9");
    // junk falls back to the peer instead of becoming a free bucket
    assert_eq!(client_ip(&headers_with_forwarded(" , "), peer(), true), "192.0.2.7");
    assert_eq!(client_ip(&HeaderMap::new(), peer(), true), "192.0.2.7");
  }
}
