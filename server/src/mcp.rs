//! The MCP endpoint `/mcp`: the admin backend for agents.
//!
//! An admin creates a key under `/admin/keys` and uses it as a bearer token;
//! every call then acts with that admin's rights — the key is only the *who*,
//! the rights are checked again on every request ([`Admin::is_admin`]), so a
//! revoked admin loses their keys without anybody touching them.
//!
//! Transport: JSON-RPC 2.0 over HTTP, one message per POST, no sessions, no SSE
//! stream — that is the stateless half of MCP's "Streamable HTTP" transport, and
//! the half every client speaks. `GET`/`DELETE` answer 405 (nothing is pushed
//! from here), notifications answer 202 without a body.
//!
//! Tools (storage is the database; only `create_invite` needs `INVITE_SECRET`,
//! like the admin page does, because a link is a signed token):
//!
//! * `list_invites` — measurement invites with upload count and signed link
//! * `create_invite` — a new invite (optional name), returns the link
//! * `revoke_invite`
//! * `list_measurements` — metadata of the uploads, optional invite filter
//! * `get_measurement` — one upload, body included
//! * `export_measurements` — several uploads as one JSON array
//!
//! The endpoint is also mounted when `DATABASE_URL` is unset; it then answers
//! 503 like the admin pages, so a client sees the same state everywhere.

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::{ALLOW, CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::admin::{self, Admin};
use crate::api_keys;
use crate::db::{Db, InviteRecord, KeyRow, MeasurementRow};
use crate::measure::{self, MAX_INVITE_NAME};
use fling_protocol::now_secs;

/// Protocol revisions this endpoint understands. The first one is what it
/// answers with when the client asks for something unknown.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const PROTOCOL_LATEST: &str = "2025-06-18";
/// Name under `serverInfo`; a client shows it in its tool list.
const SERVER_NAME: &str = "fling-chess-admin";
/// Request body limit: `export_measurements` can return a few megabytes.
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Default and cap of `list_measurements` / `export_measurements`.
const LIST_LIMIT_DEFAULT: usize = 50;
const LIST_LIMIT_MAX: usize = 500;
const EXPORT_LIMIT_DEFAULT: usize = 10;
const EXPORT_LIMIT_MAX: usize = 50;

/* ------------------------------------------------------------------ *
 * router
 * ------------------------------------------------------------------ */

/// `/mcp`, ready to be merged next to the API. The state is the admin backend's
/// (storage and the rights check), not a session.
pub fn router(admin: Admin) -> Router {
  Router::new()
    .route(
      "/mcp",
      post(handle)
        .get(not_here)
        .delete(not_here)
        .put(not_here),
    )
    .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
    .with_state(admin)
}

/// Everything but `POST`: this server has no stream to hand out.
async fn not_here() -> Response {
  (
    StatusCode::METHOD_NOT_ALLOWED,
    [(ALLOW, HeaderValue::from_static("POST"))],
    "this MCP endpoint only accepts POST\n",
  )
    .into_response()
}

/* ------------------------------------------------------------------ *
 * auth
 * ------------------------------------------------------------------ */

fn unauthorized(reason: &str) -> Response {
  (
    StatusCode::UNAUTHORIZED,
    [
      (CONTENT_TYPE, HeaderValue::from_static("application/json")),
      (
        WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"fling-chess-admin\""),
      ),
    ],
    json!({ "error": "unauthorized", "message": reason }).to_string(),
  )
    .into_response()
}

/// The key behind a request, or the 401/503 to answer with.
async fn caller(admin: &Admin, headers: &HeaderMap) -> Result<(Db, KeyRow), Response> {
  let Some(db) = admin.storage() else {
    return Err((
      StatusCode::SERVICE_UNAVAILABLE,
      [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
      json!({ "error": "not configured", "message": "storage not configured" }).to_string(),
    )
      .into_response());
  };
  let Some(token) = api_keys::from_headers(headers) else {
    return Err(unauthorized("missing bearer token"));
  };
  let key = match db.key_by_hash(&api_keys::hash(&token)).await {
    Ok(Some(key)) => key,
    Ok(None) => return Err(unauthorized("unknown or revoked key")),
    Err(error) => {
      tracing::warn!("cannot read the API key: {error}");
      return Err(unauthorized("cannot check the key"));
    }
  };
  if !admin.is_admin(key.github_id).await {
    // The key is fine, the rights are gone: same answer as an unknown key, so a
    // removed admin cannot probe the list.
    return Err(unauthorized("the owner of this key is not an admin"));
  }
  db.touch_key(key.id).await;
  Ok((db.clone(), key))
}

/* ------------------------------------------------------------------ *
 * JSON-RPC
 * ------------------------------------------------------------------ */

#[derive(Deserialize)]
struct Request {
  #[serde(default)]
  jsonrpc: Option<String>,
  /// `/mcp` never calls `id: null` a request: without an id it is a
  /// notification and gets no body back.
  #[serde(default)]
  id: Option<Value>,
  method: String,
  #[serde(default)]
  params: Value,
}

fn reply(id: &Value, result: Value) -> Response {
  (
    StatusCode::OK,
    [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
  )
    .into_response()
}

/// A JSON-RPC error, always with HTTP 200: the transport worked, the message is
/// what failed.
fn rpc_error(id: &Value, code: i64, message: &str) -> Response {
  (
    StatusCode::OK,
    [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string(),
  )
    .into_response()
}

async fn handle(State(admin): State<Admin>, headers: HeaderMap, body: Bytes) -> Response {
  let (db, key) = match caller(&admin, &headers).await {
    Ok(pair) => pair,
    Err(response) => return response,
  };

  let request: Request = match serde_json::from_slice(&body) {
    Ok(request) => request,
    Err(error) => return rpc_error(&Value::Null, -32700, &format!("parse error: {error}")),
  };
  if request.jsonrpc.as_deref() != Some("2.0") {
    return rpc_error(&Value::Null, -32600, "not a JSON-RPC 2.0 message");
  }

  // A notification (no id) needs no answer — `notifications/initialized` is the
  // one a client sends in practice.
  let Some(id) = request.id.clone() else {
    return StatusCode::ACCEPTED.into_response();
  };

  match request.method.as_str() {
    "initialize" => reply(&id, initialize(&request.params)),
    "ping" => reply(&id, json!({})),
    "tools/list" => reply(&id, json!({ "tools": tools() })),
    "tools/call" => {
      let name = request.params.get("name").and_then(Value::as_str).unwrap_or_default();
      let args = request.params.get("arguments").cloned().unwrap_or(json!({}));
      reply(&id, call(&admin, &db, &key, name, &args).await)
    }
    other => rpc_error(&id, -32601, &format!("method not found: {other}")),
  }
}

fn initialize(params: &Value) -> Value {
  let requested = params
    .get("protocolVersion")
    .and_then(Value::as_str)
    .unwrap_or(PROTOCOL_LATEST);
  let version = if PROTOCOL_VERSIONS.contains(&requested) {
    requested
  } else {
    PROTOCOL_LATEST
  };
  json!({
    "protocolVersion": version,
    "capabilities": { "tools": { "listChanged": false } },
    "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
    "instructions": "Fling Chess admin backend: measurement invites (links for the throw test) and the uploaded measurements. Every call acts with the rights of the admin who owns the bearer key. Times are UTC, ids of measurements are numbers, ids of invites are 8 hex characters.",
  })
}

/* ------------------------------------------------------------------ *
 * tools
 * ------------------------------------------------------------------ */

fn object(properties: Value, required: &[&str]) -> Value {
  json!({
    "type": "object",
    "properties": properties,
    "required": required,
    "additionalProperties": false,
  })
}

fn tools() -> Value {
  json!([
    {
      "name": "list_invites",
      "description": "All measurement invites, newest first: id, optional name, signed link, who created it, when, whether it was revoked, whether it is a blind test and how many uploads it has.",
      "inputSchema": object(json!({}), &[]),
    },
    {
      "name": "create_invite",
      "description": "Creates a measurement invite and returns its id and link. The link opens the throw test (/measure/) and is good until it is revoked; one invite takes at most 20 uploads. With blind = true the link opens the blind test: no flight, no feedback, the gestures stay unbiased (protocol blind-v1).",
      "inputSchema": object(
        json!({
          "name": {
            "type": "string",
            "description": "Optional name of the invited person (max 40 characters). It pre-fills the name field of the throw test.",
            "maxLength": MAX_INVITE_NAME,
          },
          "blind": {
            "type": "boolean",
            "description": "Open the blind test (&test=blind) instead of the guided test. Default false."
          }
        }),
        &[],
      ),
    },
    {
      "name": "revoke_invite",
      "description": "Revokes a measurement invite: its link stops working and no further upload is accepted. Already uploaded measurements stay.",
      "inputSchema": object(
        json!({
          "invite_id": { "type": "string", "description": "Id of the invite, 8 hex characters." }
        }),
        &["invite_id"],
      ),
    },
    {
      "name": "list_measurements",
      "description": "Metadata of the uploaded measurements, newest first: id, invite, protocol, name of the tester, size, time. Bodies are not included — use get_measurement or export_measurements.",
      "inputSchema": object(
        json!({
          "invite_id": { "type": "string", "description": "Only measurements of this invite (8 hex characters)." },
          "limit": { "type": "integer", "minimum": 1, "maximum": LIST_LIMIT_MAX, "description": "How many rows at most (default 50)." }
        }),
        &[],
      ),
    },
    {
      "name": "get_measurement",
      "description": "One uploaded measurement with its full JSON body (the recorded throws), as stored.",
      "inputSchema": object(
        json!({
          "id": { "type": "integer", "description": "Numeric id from list_measurements." }
        }),
        &["id"],
      ),
    },
    {
      "name": "export_measurements",
      "description": "Several uploaded measurements with their bodies in one JSON array — for analysis in one go. Mind the size: each body is up to 8 MB.",
      "inputSchema": object(
        json!({
          "invite_id": { "type": "string", "description": "Only measurements of this invite (8 hex characters)." },
          "limit": { "type": "integer", "minimum": 1, "maximum": EXPORT_LIMIT_MAX, "description": "How many measurements at most (default 10)." }
        }),
        &[],
      ),
    },
  ])
}

/// A tool result carrying JSON as text — the shape every client renders.
fn tool_json(value: &Value) -> Value {
  let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
  json!({
    "content": [{ "type": "text", "text": text }],
    "isError": false,
  })
}

/// A tool that could not do its job (bad argument, unknown id): the caller sees
/// it as a failed tool call, not as a transport error.
fn tool_error(message: &str) -> Value {
  json!({
    "content": [{ "type": "text", "text": message }],
    "isError": true,
  })
}

/* ------------------------------------------------------------------ *
 * tool implementations
 * ------------------------------------------------------------------ */

async fn call(admin: &Admin, db: &Db, key: &KeyRow, name: &str, args: &Value) -> Value {
  match name {
    "list_invites" => list_invites(admin, db).await,
    "create_invite" => create_invite(admin, db, key, args).await,
    "revoke_invite" => revoke_invite(db, args).await,
    "list_measurements" => list_measurements(db, args).await,
    "get_measurement" => get_measurement(db, args).await,
    "export_measurements" => export_measurements(db, args).await,
    other => tool_error(&format!("unknown tool: {other}")),
  }
}

/// `2026-12-13T18:04:27Z` — UTC, so every client reads the same instant.
fn iso_time(unix: u64) -> String {
  let seconds = unix % 60;
  format!("{}:{seconds:02}Z", admin::fmt_time(unix)).replace(' ', "T")
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
  args.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty())
}

/// `^[0-9a-fA-F]{8}$`, like the admin list filter; anything else is a bad
/// argument instead of an empty result.
fn invite_filter(args: &Value) -> Result<Option<String>, String> {
  match arg_str(args, "invite_id") {
    None => Ok(None),
    Some(value) if value.len() == 8 && value.chars().all(|c| c.is_ascii_hexdigit()) => {
      Ok(Some(value.to_ascii_lowercase()))
    }
    Some(value) => Err(format!("invite_id must be 8 hex characters, got '{value}'")),
  }
}

fn limit_of(args: &Value, default: usize, max: usize) -> Result<usize, String> {
  match args.get("limit") {
    None | Some(&Value::Null) => Ok(default),
    Some(value) => match value.as_u64() {
      Some(number) if (1..=max as u64).contains(&number) => Ok(number as usize),
      Some(number) => Err(format!("limit must be between 1 and {max}, got {number}")),
      None => Err("limit must be a whole number".to_string()),
    },
  }
}

/// The signed link of a stored invite, or `None` without `INVITE_SECRET` (then
/// no invite can be created either).
fn link_of(admin: &Admin, invite: &InviteRecord) -> Option<String> {
  let config = admin.config();
  measure::invite_link(
    config.invite_key.as_deref(),
    &config.link_base,
    &fling_protocol::MeasureInvite {
      i: invite.id.clone(),
      n: invite.name.clone(),
    },
    invite.blind,
  )
}

fn invite_json(
  admin: &Admin,
  invite: &InviteRecord,
  uploads: i64,
  logins: &std::collections::HashMap<u64, String>,
) -> Value {
  json!({
    "id": invite.id,
    "name": invite.name,
    "link": link_of(admin, invite).filter(|_| !invite.revoked),
    "created_at": iso_time(invite.created_at),
    "created_by": logins.get(&invite.created_by).cloned()
      .or_else(|| (invite.created_by != 0).then(|| format!("#{}", invite.created_by))),
    "revoked": invite.revoked,
    "blind": invite.blind,
    "uploads": uploads,
  })
}

async fn list_invites(admin: &Admin, db: &Db) -> Value {
  let invites = match db.invites().await {
    Ok(invites) => invites,
    Err(error) => return tool_error(&format!("cannot read the invites: {error}")),
  };
  let uploads = db.upload_counts().await.unwrap_or_default();
  let logins = admin.login_map().await;
  let rows: Vec<Value> = invites
    .iter()
    .map(|invite| invite_json(admin, invite, uploads.get(&invite.id).copied().unwrap_or(0), &logins))
    .collect();
  tool_json(&json!({ "invites": rows }))
}

async fn create_invite(admin: &Admin, db: &Db, key: &KeyRow, args: &Value) -> Value {
  if admin.config().invite_key.is_none() {
    return tool_error("INVITE_SECRET is not configured, so no link can be signed");
  }
  let name = arg_str(args, "name");
  if let Some(name) = name {
    if name.chars().count() > MAX_INVITE_NAME {
      return tool_error(&format!("the name must be at most {MAX_INVITE_NAME} characters"));
    }
  }
  let blind = match args.get("blind") {
    None | Some(&Value::Null) => false,
    Some(Value::Bool(blind)) => *blind,
    Some(_) => return tool_error("blind must be true or false"),
  };
  let invite = measure::new_invite(name);
  let record = InviteRecord {
    id: invite.i,
    name: invite.n,
    created_by: key.github_id,
    created_at: now_secs(),
    expires_at: None,
    revoked: false,
    blind,
  };
  if let Err(error) = db.add_invite(record.clone()).await {
    return tool_error(&format!("cannot store the invite: {error}"));
  }
  tracing::info!("MCP: invite {} created by admin {}", record.id, key.github_id);
  let mut logins = std::collections::HashMap::new();
  if let Some(login) = key.login.as_deref() {
    logins.insert(key.github_id, login.to_string());
  }
  tool_json(&json!({ "invite": invite_json(admin, &record, 0, &logins) }))
}

async fn revoke_invite(db: &Db, args: &Value) -> Value {
  let invite_id = match invite_filter(args) {
    Ok(Some(id)) => id,
    Ok(None) => return tool_error("invite_id is required"),
    Err(message) => return tool_error(&message),
  };
  match db.revoke_invite(&invite_id).await {
    Ok(true) => {
      tracing::info!("MCP: invite {invite_id} revoked");
      tool_json(&json!({ "revoked": true, "invite_id": invite_id }))
    }
    Ok(false) => tool_error(&format!("unknown invite: {invite_id}")),
    Err(error) => tool_error(&format!("cannot revoke the invite: {error}")),
  }
}

fn measurement_json(row: &MeasurementRow) -> Value {
  json!({
    "id": row.id,
    "invite_id": row.invite_id,
    "invite_name": row.invite_name,
    "created_at": iso_time(row.created_at),
    "protocol": row.protocol,
    "name": row.name,
    "size_bytes": row.size_bytes,
  })
}

async fn list_measurements(db: &Db, args: &Value) -> Value {
  let filter = match invite_filter(args) {
    Ok(filter) => filter,
    Err(message) => return tool_error(&message),
  };
  let limit = match limit_of(args, LIST_LIMIT_DEFAULT, LIST_LIMIT_MAX) {
    Ok(limit) => limit,
    Err(message) => return tool_error(&message),
  };
  let rows = match db.measurements(filter.as_deref()).await {
    Ok(rows) => rows,
    Err(error) => return tool_error(&format!("cannot read the measurements: {error}")),
  };
  let total = rows.len();
  let shown: Vec<Value> = rows.iter().take(limit).map(measurement_json).collect();
  tool_json(&json!({
    "total": total,
    "shown": shown.len(),
    "measurements": shown,
  }))
}

async fn get_measurement(db: &Db, args: &Value) -> Value {
  let Some(id) = args.get("id").and_then(Value::as_i64) else {
    return tool_error("id is required and must be a whole number");
  };
  let body = match db.measurement_body(id).await {
    Ok(Some(body)) => body,
    Ok(None) => return tool_error(&format!("unknown measurement: {id}")),
    Err(error) => return tool_error(&format!("cannot read the measurement: {error}")),
  };
  // `jsonb::text` is valid JSON; parsed back so the client gets an object and
  // not a string containing JSON.
  let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
  tool_json(&json!({ "id": id, "body": body }))
}

async fn export_measurements(db: &Db, args: &Value) -> Value {
  let filter = match invite_filter(args) {
    Ok(filter) => filter,
    Err(message) => return tool_error(&message),
  };
  let limit = match limit_of(args, EXPORT_LIMIT_DEFAULT, EXPORT_LIMIT_MAX) {
    Ok(limit) => limit,
    Err(message) => return tool_error(&message),
  };
  let rows = match db.measurements(filter.as_deref()).await {
    Ok(rows) => rows,
    Err(error) => return tool_error(&format!("cannot read the measurements: {error}")),
  };
  let total = rows.len();
  let mut out = Vec::new();
  for row in rows.iter().take(limit) {
    let body = match db.measurement_body(row.id).await {
      Ok(Some(body)) => serde_json::from_str::<Value>(&body).unwrap_or(Value::String(body)),
      Ok(None) => continue,
      Err(error) => return tool_error(&format!("cannot read measurement {}: {error}", row.id)),
    };
    let mut entry = measurement_json(row);
    entry["body"] = body;
    out.push(entry);
  }
  tool_json(&json!({
    "total": total,
    "exported": out.len(),
    "measurements": out,
  }))
}

#[cfg(test)]
mod tests {
  use super::*;

  use axum::body::{to_bytes, Body};
  use axum::http::Request as HttpRequest;
  use crate::db::{AdminEntry, NewMeasurement};
  use fling_protocol::now_secs;
  use sqlx::PgPool;
  use tower::ServiceExt;

  fn admin(db: &Db) -> Admin {
    Admin::for_tests(db.clone(), "https://admin.test", vec![7], None)
  }

  /// A live key for a GitHub id, as the admin page would mint it.
  async fn token_for(db: &Db, github_id: u64) -> String {
    let token = api_keys::new_token().expect("token");
    db.add_key(
      github_id,
      Some("tester"),
      "test",
      &api_keys::hash(&token),
      &api_keys::prefix_of(&token),
      now_secs(),
    )
    .await
    .expect("key");
    token
  }

  async fn post(admin: Admin, token: Option<&str>, body: &str) -> (StatusCode, String) {
    let mut request = HttpRequest::builder().method("POST").uri("/mcp");
    if let Some(token) = token {
      request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = router(admin)
      .oneshot(request.body(Body::from(body.to_string())).expect("request"))
      .await
      .expect("response");
    let code = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.expect("body");
    (code, String::from_utf8(bytes.to_vec()).expect("utf-8"))
  }

  /// One JSON-RPC call, as the result object (no error check: see `rpc_text`).
  async fn rpc(admin: Admin, token: &str, id: u8, method: &str, params: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    let (code, text) = post(admin, Some(token), &body.to_string()).await;
    assert_eq!(code, StatusCode::OK, "{text}");
    serde_json::from_str(&text).expect("json")
  }

  /// A `tools/call` result's text, parsed back to JSON.
  async fn tool(admin: Admin, token: &str, name: &str, args: Value) -> Value {
    let answer = rpc(
      admin,
      token,
      1,
      "tools/call",
      json!({ "name": name, "arguments": args }),
    )
    .await;
    let result = &answer["result"];
    let text = match result["content"][0]["text"].as_str() {
      Some(text) => text,
      None => panic!("no content: {answer}"),
    };
    if result["isError"] == json!(true) {
      return json!({ "error": text });
    }
    serde_json::from_str(text).expect("tool json")
  }

  /// A stored measurement under a fresh invite.
  async fn stored(db: &Db) -> i64 {
    db.add_invite(InviteRecord {
      id: "0a1b2c3d".to_string(),
      name: Some("Anna".to_string()),
      created_by: 7,
      created_at: now_secs(),
      expires_at: None,
      revoked: false,
      blind: false,
    })
    .await
    .expect("invite");
    db.insert_measurement(NewMeasurement {
      invite_id: "0a1b2c3d".to_string(),
      created_at: now_secs(),
      protocol: Some("guided-v2".to_string()),
      name: Some("Tester".to_string()),
      size_bytes: 512,
      body: json!({ "version": 2, "throws": [{ "hit": true }] }),
    })
    .await
    .expect("upload")
  }

  /* ---------------------------------------------------------------- *
   * auth
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn without_a_known_key_everything_is_401(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();

    let (code, text) = post(admin.clone(), None, &body).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "{text}");
    assert!(text.contains("missing bearer token"));

    let (code, _) = post(admin.clone(), Some("flc_unknown"), &body).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    // a wrong scheme never gets that far
    let response = router(admin)
      .oneshot(
        HttpRequest::builder()
          .method("POST")
          .uri("/mcp")
          .header("authorization", "Basic flc_abc")
          .body(Body::from(body))
          .expect("request"),
      )
      .await
      .expect("response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_revoked_key_stops_working(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    assert_eq!(post(admin(&db), Some(&token), &body).await.0, StatusCode::OK);

    let keys = db.keys().await.expect("keys");
    assert!(db.revoke_key(keys[0].id).await.expect("revoke"));
    assert_eq!(
      post(admin(&db), Some(&token), &body).await.0,
      StatusCode::UNAUTHORIZED
    );
  }

  /// The key of an admin who lost the rights is dead without touching the key.
  #[sqlx::test(migrations = "./migrations")]
  async fn a_key_of_a_removed_admin_is_401(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_admin(AdminEntry {
      github_id: Some(4711),
      login: Some("chef".to_string()),
      email: None,
      added_by: 1,
      added_at: now_secs(),
    })
    .await
    .expect("admin");
    let admin = Admin::for_tests(db.clone(), "https://admin.test", vec![], None);
    let token = token_for(&db, 4711).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    assert_eq!(post(admin.clone(), Some(&token), &body).await.0, StatusCode::OK);

    db.remove_admin("github:4711").await.expect("remove");
    assert_eq!(post(admin, Some(&token), &body).await.0, StatusCode::UNAUTHORIZED);
  }

  #[tokio::test]
  async fn without_storage_the_endpoint_is_503() {
    let response = router(Admin::without_storage(vec![7]))
      .oneshot(
        HttpRequest::builder()
          .method("POST")
          .uri("/mcp")
          .header("authorization", "Bearer flc_abc")
          .body(Body::empty())
          .expect("request"),
      )
      .await
      .expect("response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
  }

  /// No stream to hand out: GET/DELETE answer 405 and say what works.
  #[sqlx::test(migrations = "./migrations")]
  async fn only_post_is_allowed(pool: PgPool) {
    let db = Db::from_pool(pool);
    for method in ["GET", "DELETE", "PUT"] {
      let response = router(admin(&db))
        .oneshot(
          HttpRequest::builder()
            .method(method)
            .uri("/mcp")
            .body(Body::empty())
            .expect("request"),
        )
        .await
        .expect("response");
      assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{method}");
      assert_eq!(response.headers()["allow"], "POST");
    }
  }

  /* ---------------------------------------------------------------- *
   * protocol
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn initialize_answers_with_a_known_protocol_version(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let admin = admin(&db);

    let answer = rpc(
      admin.clone(),
      &token,
      1,
      "initialize",
      json!({ "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test" } }),
    )
    .await;
    let result = &answer["result"];
    assert_eq!(result["protocolVersion"], json!("2025-03-26"));
    assert_eq!(result["serverInfo"]["name"], json!(SERVER_NAME));
    assert_eq!(result["capabilities"]["tools"]["listChanged"], json!(false));
    assert!(result["instructions"].as_str().expect("instructions").contains("measurement"));

    // an unknown version gets the newest one this endpoint speaks
    let answer = rpc(
      admin,
      &token,
      2,
      "initialize",
      json!({ "protocolVersion": "1999-01-01" }),
    )
    .await;
    assert_eq!(answer["result"]["protocolVersion"], json!(PROTOCOL_LATEST));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_notification_is_accepted_without_a_body(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let body = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string();
    let (code, text) = post(admin(&db), Some(&token), &body).await;
    assert_eq!(code, StatusCode::ACCEPTED);
    assert!(text.is_empty());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn protocol_errors_are_json_rpc_errors(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let admin = admin(&db);

    let (code, text) = post(admin.clone(), Some(&token), "{not json").await;
    assert_eq!(code, StatusCode::OK);
    let answer: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(answer["error"]["code"], json!(-32700));

    let answer = rpc(admin.clone(), &token, 1, "resources/list", json!({})).await;
    assert_eq!(answer["error"]["code"], json!(-32601));

    let body = json!({ "jsonrpc": "1.0", "id": 1, "method": "ping" }).to_string();
    let (_, text) = post(admin, Some(&token), &body).await;
    let answer: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(answer["error"]["code"], json!(-32600));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_tools_are_listed_with_schemas(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let answer = rpc(admin(&db), &token, 1, "tools/list", json!({})).await;
    let tools = answer["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
    for expected in [
      "list_invites",
      "create_invite",
      "revoke_invite",
      "list_measurements",
      "get_measurement",
      "export_measurements",
    ] {
      assert!(names.contains(&expected), "{expected} missing in {names:?}");
    }
    for tool in tools {
      assert_eq!(tool["inputSchema"]["type"], json!("object"), "{tool}");
      assert!(tool["description"].as_str().is_some_and(|text| text.len() > 20));
    }
  }

  /* ---------------------------------------------------------------- *
   * invites
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn invites_can_be_created_listed_and_revoked(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let admin = admin(&db);

    let created = tool(admin.clone(), &token, "create_invite", json!({ "name": "Anna" })).await;
    let invite = &created["invite"];
    let id = invite["id"].as_str().expect("id").to_string();
    assert_eq!(id.len(), 8);
    assert_eq!(invite["name"], json!("Anna"));
    assert_eq!(invite["uploads"], json!(0));
    assert_eq!(invite["revoked"], json!(false));
    let link = invite["link"].as_str().expect("link");
    assert!(
      link.starts_with("https://example.test/fling-chess/measure/?invite="),
      "{link}"
    );

    // it is in the list, with its upload count
    let listed = tool(admin.clone(), &token, "list_invites", json!({})).await;
    let invites = listed["invites"].as_array().expect("invites");
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0]["id"], json!(id));
    assert_eq!(invites[0]["link"], json!(link));
    assert!(invites[0]["created_at"].as_str().expect("time").ends_with('Z'));

    // and the link really parses as a signed invite
    let revoked = tool(admin.clone(), &token, "revoke_invite", json!({ "invite_id": id })).await;
    assert_eq!(revoked["revoked"], json!(true));
    let listed = tool(admin.clone(), &token, "list_invites", json!({})).await;
    assert_eq!(listed["invites"][0]["revoked"], json!(true));
    assert_eq!(listed["invites"][0]["link"], Value::Null);

    // unknown and malformed ids are tool errors
    assert!(tool(admin.clone(), &token, "revoke_invite", json!({ "invite_id": "ffffffff" }))
      .await["error"]
      .is_string());
    assert!(tool(admin, &token, "revoke_invite", json!({ "invite_id": "zzzz" }))
      .await["error"]
      .is_string());
  }

  /// `blind: true` gives the link of the blind test, and the list says which
  /// kind an invite is.
  #[sqlx::test(migrations = "./migrations")]
  async fn a_blind_invite_gets_the_blind_link(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let admin = admin(&db);

    let created = tool(admin.clone(), &token, "create_invite", json!({ "blind": true })).await;
    let invite = &created["invite"];
    assert_eq!(invite["blind"], json!(true));
    let link = invite["link"].as_str().expect("link");
    assert!(link.ends_with("&test=blind"), "{link}");
    assert!(link.contains("/measure/?invite="), "{link}");

    let created = tool(admin.clone(), &token, "create_invite", json!({})).await;
    assert_eq!(created["invite"]["blind"], json!(false));
    assert!(!created["invite"]["link"].as_str().expect("link").contains("test=blind"));

    let listed = tool(admin.clone(), &token, "list_invites", json!({})).await;
    let flags: Vec<bool> = listed["invites"]
      .as_array()
      .expect("invites")
      .iter()
      .map(|invite| invite["blind"].as_bool().expect("blind"))
      .collect();
    assert_eq!(flags.iter().filter(|blind| **blind).count(), 1);
    assert_eq!(flags.len(), 2);

    let refused = tool(admin, &token, "create_invite", json!({ "blind": "ja" })).await;
    assert!(refused["error"].as_str().expect("error").contains("true or false"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_too_long_invite_name_is_refused(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let too_long = "x".repeat(MAX_INVITE_NAME + 1);
    let answer = tool(admin(&db), &token, "create_invite", json!({ "name": too_long })).await;
    assert!(answer["error"].as_str().expect("error").contains("40"));
    assert!(db.invites().await.expect("invites").is_empty());
  }

  /* ---------------------------------------------------------------- *
   * measurements
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn measurements_are_listed_read_and_exported(pool: PgPool) {
    let db = Db::from_pool(pool);
    let id = stored(&db).await;
    let token = token_for(&db, 7).await;
    let admin = admin(&db);

    let listed = tool(admin.clone(), &token, "list_measurements", json!({})).await;
    assert_eq!(listed["total"], json!(1));
    let row = &listed["measurements"][0];
    assert_eq!(row["id"], json!(id));
    assert_eq!(row["invite_id"], json!("0a1b2c3d"));
    assert_eq!(row["invite_name"], json!("Anna"));
    assert_eq!(row["protocol"], json!("guided-v2"));
    assert_eq!(row["name"], json!("Tester"));
    assert_eq!(row["size_bytes"], json!(512));
    assert!(row["created_at"].as_str().expect("time").contains('T'));

    // the filter works and counts what it finds
    let listed = tool(
      admin.clone(),
      &token,
      "list_measurements",
      json!({ "invite_id": "0A1B2C3D" }),
    )
    .await;
    assert_eq!(listed["total"], json!(1));
    let listed = tool(
      admin.clone(),
      &token,
      "list_measurements",
      json!({ "invite_id": "ffffffff" }),
    )
    .await;
    assert_eq!(listed["total"], json!(0));

    let one = tool(admin.clone(), &token, "get_measurement", json!({ "id": id })).await;
    assert_eq!(one["id"], json!(id));
    assert_eq!(one["body"]["version"], json!(2));
    assert_eq!(one["body"]["throws"][0]["hit"], json!(true));

    let exported = tool(admin.clone(), &token, "export_measurements", json!({})).await;
    assert_eq!(exported["exported"], json!(1));
    assert_eq!(exported["measurements"][0]["body"]["version"], json!(2));

    // unknown measurement, bad arguments
    assert!(tool(admin.clone(), &token, "get_measurement", json!({ "id": 999 }))
      .await["error"]
      .is_string());
    assert!(tool(admin.clone(), &token, "get_measurement", json!({}))
      .await["error"]
      .is_string());
    assert!(tool(admin.clone(), &token, "list_measurements", json!({ "invite_id": "abc" }))
      .await["error"]
      .is_string());
    assert!(tool(admin, &token, "list_measurements", json!({ "limit": 10_000 }))
      .await["error"]
      .is_string());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn an_unknown_tool_is_a_tool_error(pool: PgPool) {
    let db = Db::from_pool(pool);
    let token = token_for(&db, 7).await;
    let answer = tool(admin(&db), &token, "drop_database", json!({})).await;
    assert!(answer["error"].as_str().expect("error").contains("unknown tool"));
  }
}
