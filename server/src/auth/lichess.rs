//! The Lichess requests a login needs, behind a trait.
//!
//! Lichess only supports the authorization code flow with PKCE (`S256`) and
//! public clients: there is no client secret, the `client_id` is just a unique
//! name for this installation. Two calls: exchange the code (with the
//! `code_verifier` that was kept in the signed state cookie) for a token, read
//! `/api/account`. The token is dropped right after the read and never stored.

use std::future::Future;
use std::pin::Pin;

use axum::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const AUTHORIZE_URL: &str = "https://lichess.org/oauth";
const TOKEN_URL: &str = "https://lichess.org/api/token";
const ACCOUNT_URL: &str = "https://lichess.org/api/account";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LichessUser {
  /// Stable Lichess user id (lowercase name).
  pub id: String,
  /// Display username (may differ in case).
  pub username: String,
}

pub type Answer<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'static>>;

/// The Lichess calls of a login. A fake implementation keeps the OAuth flow
/// testable without a network.
pub trait Lichess: Send + Sync {
  fn exchange_code(&self, code: String, code_verifier: String) -> Answer<String>;
  fn user(&self, token: String) -> Answer<LichessUser>;
}

pub struct HttpLichess {
  client: reqwest::Client,
  client_id: String,
  redirect_uri: String,
  user_agent: String,
}

impl HttpLichess {
  pub fn new(client_id: &str, redirect_uri: &str, base_url: &str) -> HttpLichess {
    let client = reqwest::Client::builder()
      .user_agent(format!("fling-chess ({base_url})"))
      .connect_timeout(std::time::Duration::from_secs(5))
      .timeout(std::time::Duration::from_secs(15))
      .build()
      .unwrap_or_default();
    HttpLichess {
      client,
      client_id: client_id.to_string(),
      redirect_uri: redirect_uri.to_string(),
      // Lichess asks for a User-Agent with the app name or website URL.
      user_agent: format!("fling-chess ({base_url})"),
    }
  }
}

/// Percent-encodes everything outside the unreserved set for the token form.
fn form_encode(value: &str) -> String {
  let mut out = String::with_capacity(value.len());
  for byte in value.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
      _ => out.push_str(&format!("%{byte:02X}")),
    }
  }
  out
}

/// Random `code_verifier`: 32 bytes from the OS as base64url (43 chars, the
/// allowed range is 43..=128).
pub fn new_code_verifier() -> Result<String, String> {
  let mut bytes = [0u8; 32];
  getrandom::getrandom(&mut bytes).map_err(|error| format!("no OS randomness: {error}"))?;
  Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// `BASE64URL(SHA256(code_verifier))`, the only challenge method Lichess
/// accepts (`S256`).
pub fn code_challenge(verifier: &str) -> String {
  let digest = Sha256::digest(verifier.as_bytes());
  URL_SAFE_NO_PAD.encode(digest)
}

impl Lichess for HttpLichess {
  fn exchange_code(&self, code: String, code_verifier: String) -> Answer<String> {
    let client = self.client.clone();
    let client_id = self.client_id.clone();
    let redirect_uri = self.redirect_uri.clone();
    let user_agent = self.user_agent.clone();
    Box::pin(async move {
      let body = [
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
      ]
      .iter()
      .map(|(key, value)| format!("{}={}", form_encode(key), form_encode(value)))
      .collect::<Vec<_>>()
      .join("&");
      let response = client
        .post(TOKEN_URL)
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, user_agent)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|error| error.to_string())?;
      let status = response.status();
      let body: Value = response.json().await.map_err(|error| error.to_string())?;
      if !status.is_success() {
        return Err(format!("Lichess-Token: HTTP {status}"));
      }
      match body.get("access_token").and_then(Value::as_str) {
        Some(token) if !token.is_empty() => Ok(token.to_string()),
        _ => Err(format!(
          "Lichess-Token: {}",
          body
            .get("error_description")
            .or_else(|| body.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("kein access_token")
        )),
      }
    })
  }

  fn user(&self, token: String) -> Answer<LichessUser> {
    let client = self.client.clone();
    let user_agent = self.user_agent.clone();
    Box::pin(async move {
      let response = client
        .get(ACCOUNT_URL)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, user_agent)
        .send()
        .await
        .map_err(|error| error.to_string())?;
      let status = response.status();
      if !status.is_success() {
        return Err(format!("Lichess-Benutzer: HTTP {status}"));
      }
      let body: Value = response.json().await.map_err(|error| error.to_string())?;
      parse_user(&body)
    })
  }
}

fn parse_user(body: &Value) -> Result<LichessUser, String> {
  let id = body
    .get("id")
    .and_then(Value::as_str)
    .filter(|id| fling_protocol::valid_lichess_id(id))
    .ok_or_else(|| "Lichess-Benutzer ohne gültige id".to_string())?;
  let username = body
    .get("username")
    .and_then(Value::as_str)
    .filter(|username| !username.is_empty())
    .ok_or_else(|| "Lichess-Benutzer ohne Benutzername".to_string())?;
  Ok(LichessUser {
    id: id.to_string(),
    username: username.to_string(),
  })
}

/// Stand-in for GitHub/Lichess in tests; set `token` and `me`.
#[cfg(test)]
#[derive(Default)]
pub struct FakeLichess {
  pub token: Option<String>,
  pub me: Option<LichessUser>,
  /// What the exchange got; lets a test check the PKCE verifier round trip.
  pub seen: std::sync::Mutex<Option<(String, String)>>,
}

#[cfg(test)]
impl Lichess for FakeLichess {
  fn exchange_code(&self, code: String, code_verifier: String) -> Answer<String> {
    *self.seen.lock().unwrap() = Some((code, code_verifier));
    let token = self.token.clone();
    Box::pin(async move { token.ok_or_else(|| "kein Token".to_string()) })
  }

  fn user(&self, _token: String) -> Answer<LichessUser> {
    let me = self.me.clone();
    Box::pin(async move { me.ok_or_else(|| "kein Benutzer".to_string()) })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_challenge_is_the_sha256_of_the_verifier_in_base64url() {
    // RFC 7636 appendix B
    assert_eq!(
      code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
      "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
  }

  #[test]
  fn a_verifier_is_random_url_safe_and_long_enough() {
    let first = new_code_verifier().expect("random");
    let second = new_code_verifier().expect("random");
    assert_ne!(first, second);
    assert!((43..=128).contains(&first.len()));
    assert!(
      first
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')),
      "{first}"
    );
  }

  #[test]
  fn an_account_answer_needs_a_valid_id_and_name() {
    let user = parse_user(&serde_json::json!({
      "id": "player_1", "username": "Player_1"
    }))
    .expect("user");
    assert_eq!(user.id, "player_1");
    assert_eq!(user.username, "Player_1");
    assert!(parse_user(&serde_json::json!({ "id": "", "username": "x" })).is_err());
    assert!(parse_user(&serde_json::json!({ "id": "mit leerzeichen", "username": "x" })).is_err());
    assert!(parse_user(&serde_json::json!({ "id": "ok" })).is_err());
  }
}
