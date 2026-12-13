//! Matchmaker: challenge rooms (`POST /api/rooms`) and the random queue
//! (`WS /queue`).
//!
//! It owns the seats: every player gets a signed ticket for one seat of one
//! game. The game server only verifies the ticket, so the matchmaker is needed
//! when a room is created — not when somebody joins it.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::header::HeaderValue;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use fling_protocol::{now_secs, sign, Seat, Ticket};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::trace::TraceLayer;

#[derive(Clone)]
struct Config {
  secret: Vec<u8>,
  internal_secret: String,
  game_url: String,
  public_ws: String,
  public_app: String,
  ttl_secs: u64,
}

struct Waiter {
  id: u64,
  tx: mpsc::UnboundedSender<String>,
}

struct App {
  config: Config,
  client: reqwest::Client,
  queue: Mutex<Vec<Waiter>>,
  next_id: AtomicU64,
}

impl App {
  async fn create_game(&self) -> Result<String, String> {
    let mut request = self.client.post(format!("{}/api/games", self.config.game_url));
    if !self.config.internal_secret.is_empty() {
      request = request.header("x-internal-secret", &self.config.internal_secret);
    }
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

  fn ticket_for(&self, game: &str, seat: Seat) -> String {
    sign(
      &self.config.secret,
      &Ticket {
        g: game.to_string(),
        s: seat,
        e: now_secs() + self.config.ttl_secs,
      },
    )
  }

  fn game_url(&self, game: &str, seat: Seat) -> String {
    format!(
      "{}/ws/{}?ticket={}",
      self.config.public_ws.trim_end_matches('/'),
      game,
      self.ticket_for(game, seat)
    )
  }
}

fn env_or(name: &str, default: &str) -> String {
  match std::env::var(name) {
    Ok(value) if !value.trim().is_empty() => value,
    _ => default.to_string(),
  }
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

fn config() -> Config {
  let secret = match std::env::var("TICKET_SECRET") {
    Ok(value) if !value.is_empty() => value.into_bytes(),
    _ => {
      tracing::warn!("TICKET_SECRET is unset — using the development secret");
      b"dev-secret".to_vec()
    }
  };
  Config {
    secret,
    internal_secret: env_or("INTERNAL_SECRET", ""),
    game_url: env_or("GAME_URL", "http://127.0.0.1:8080").trim_end_matches('/').to_string(),
    public_ws: env_or("PUBLIC_WS_BASE", "ws://127.0.0.1:8080"),
    public_app: env_or(
      "PUBLIC_APP_URL",
      "http://127.0.0.1:5173/online.html",
    ),
    ttl_secs: env_or("TICKET_TTL_SECS", "10800")
      .parse()
      .unwrap_or(10_800),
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

  let config = config();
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
    next_id: AtomicU64::new(1),
  });

  let router = Router::new()
    .route("/api/health", get(health))
    .route("/api/rooms", post(create_room))
    .route("/queue", get(queue_handler))
    .with_state(app)
    .layer(cors_layer())
    .layer(TraceLayer::new_for_http());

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
  if let Err(error) = axum::serve(listener, router).await {
    eprintln!("server error: {error}");
    std::process::exit(1);
  }
}

async fn health(State(app): State<Arc<App>>) -> Json<Value> {
  let queued = app.queue.lock().unwrap().len();
  Json(json!({ "ok": true, "queued": queued }))
}

async fn create_room(State(app): State<Arc<App>>) -> Response {
  match app.create_game().await {
    Ok(game) => Json(json!({
      "game": game,
      "seat": "w",
      "ws": app.game_url(&game, Seat::W),
      "link": format!(
        "{}?g={}&t={}",
        app.config.public_app,
        game,
        app.ticket_for(&game, Seat::B)
      ),
    }))
    .into_response(),
    Err(message) => (
      StatusCode::BAD_GATEWAY,
      Json(json!({ "error": message })),
    )
      .into_response(),
  }
}

async fn queue_handler(ws: WebSocketUpgrade, State(app): State<Arc<App>>) -> Response {
  ws.on_upgrade(move |socket| handle_queue(socket, app))
}

async fn handle_queue(socket: WebSocket, app: Arc<App>) {
  let id = app.next_id.fetch_add(1, Ordering::Relaxed);
  let (tx, mut rx) = mpsc::unbounded_channel::<String>();
  let (mut sender, mut incoming) = socket.split();

  // Pair with the oldest waiter, skipping ones whose socket already vanished.
  loop {
    let partner = { app.queue.lock().unwrap().pop() };
    let Some(partner) = partner else {
      app.queue.lock().unwrap().push(Waiter { id, tx: tx.clone() });
      break;
    };
    let game = match app.create_game().await {
      Ok(game) => game,
      Err(message) => {
        let error = json!({ "type": "error", "message": message }).to_string();
        let _ = partner.tx.send(error.clone());
        let _ = sender.send(Message::Text(error.into())).await;
        break;
      }
    };
    let matched = |seat: Seat| {
      json!({
        "type": "matched",
        "game": game,
        "seat": seat.as_str(),
        "ws": app.game_url(&game, seat),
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
