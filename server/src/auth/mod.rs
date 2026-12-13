//! GitHub login for everybody: `/auth/github/login`, `/auth/github/callback`
//! and `/auth/logout`.
//!
//! The session cookie only says **who** somebody is (GitHub id, login, expiry).
//! What that person may do is decided by whoever asks — today the admin
//! backend's `RequireAdmin`; a future player login can reuse the same session.
//!
//! Verified e-mail addresses are read once during the callback and handed to
//! [`Accounts`], which binds an admin-list e-mail entry to the id. They are not
//! part of the cookie.

mod github;

use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::header::{COOKIE, ORIGIN, REFERER, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use fling_protocol::now_secs;
use hmac::{Hmac, Mac};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::env;
use crate::html::bare_page;
use crate::measure;

// `GitHubEmail` is only named by the tests, the rest by the admin backend.
#[allow(unused_imports)]
pub use self::github::{verified_emails, Answer, GitHub, GitHubEmail, GitHubUser};
#[cfg(test)]
pub use self::github::FakeGitHub;

/// The session cookie: `id`, `login`, expiry — signed with `SESSION_SECRET`.
pub const SESSION_COOKIE: &str = "fc_session";
/// OAuth state, kept in a second cookie for the round trip.
pub const STATE_COOKIE: &str = "fc_login_state";
/// Seven days.
pub const SESSION_TTL: u64 = 7 * 24 * 60 * 60;
/// Ten minutes to come back from GitHub.
pub const STATE_TTL: u64 = 10 * 60;

const AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
  /// GitHub id.
  pub id: u64,
  /// GitHub login, only for display.
  pub login: String,
  /// Expiry, unix seconds.
  pub exp: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct OauthState {
  /// Random value, so two logins cannot share a state.
  r: String,
  /// Where to go after the login; already checked by [`safe_next`].
  n: String,
  /// Expiry, unix seconds.
  e: u64,
}

/* ------------------------------------------------------------------ *
 * what the login hands to the rights side
 * ------------------------------------------------------------------ */

/// The verified addresses of a login. Implemented by the admin store: an
/// e-mail entry in `admins.json` gets the GitHub id bound to it, so the entry
/// works without the address ever being stored in the session.
pub trait Accounts: Send + Sync {
  fn bind_emails(&self, id: u64, login: String, emails: Vec<String>) -> Answer<bool>;
}

/* ------------------------------------------------------------------ *
 * configuration
 * ------------------------------------------------------------------ */

/// `PUBLIC_BASE_URL`, the OAuth app and the session secret.
pub struct Config {
  pub client_id: String,
  /// `SESSION_SECRET` as bytes: signs the session cookie and the OAuth state.
  pub secret: Vec<u8>,
  /// `PUBLIC_BASE_URL` without a trailing slash; callback and CSRF come from it.
  pub base_url: String,
  pub github: Arc<dyn GitHub>,
  pub accounts: Arc<dyn Accounts>,
}

impl Config {
  /// `Secure` unless this is a local plain-HTTP setup; browsers drop a `Secure`
  /// cookie on `http://localhost`.
  pub fn secure_cookies(&self) -> bool {
    !self.base_url.starts_with("http://localhost")
  }

  /// What has to be registered in the GitHub OAuth app.
  pub fn callback_url(&self) -> String {
    format!("{}/auth/github/callback", self.base_url)
  }

  fn from_env(accounts: Arc<dyn Accounts>) -> Option<Config> {
    let client_id = env::non_empty("GITHUB_CLIENT_ID")?;
    let client_secret = env::non_empty("GITHUB_CLIENT_SECRET")?;
    let secret = env::non_empty("SESSION_SECRET")?;
    let base_url = env::non_empty("PUBLIC_BASE_URL")
      .unwrap_or_else(|| format!("http://localhost:{}", port_from_env()))
      .trim_end_matches('/')
      .to_string();
    Some(Config {
      github: Arc::new(github::HttpGitHub::new(&client_id, &client_secret)),
      client_id,
      secret: secret.into_bytes(),
      base_url,
      accounts,
    })
  }
}

fn port_from_env() -> u16 {
  env::non_empty("PORT")
    .and_then(|value| value.parse().ok())
    .unwrap_or(8080)
}

/// The login itself. Built once at start; unconfigured when one of
/// `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`, `SESSION_SECRET` is missing —
/// then every login route answers 503 and nothing can log in.
#[derive(Clone)]
pub struct Auth {
  config: Option<Arc<Config>>,
}

impl Auth {
  pub fn from_env(accounts: Arc<dyn Accounts>) -> Auth {
    let missing: Vec<&str> = ["GITHUB_CLIENT_ID", "GITHUB_CLIENT_SECRET", "SESSION_SECRET"]
      .into_iter()
      .filter(|name| env::non_empty(name).is_none())
      .collect();
    if !missing.is_empty() {
      tracing::warn!(
        "login disabled — set {}; /auth and /admin answer 503",
        missing.join(", ")
      );
      return Auth { config: None };
    }
    let config = Config::from_env(accounts).expect("all required values are present");
    tracing::info!(
      "login: {}/auth/github/login → callback {}",
      config.base_url,
      config.callback_url()
    );
    Auth {
      config: Some(Arc::new(config)),
    }
  }

  pub fn config(&self) -> Option<&Config> {
    self.config.as_deref()
  }

  pub fn base_url(&self) -> Option<&str> {
    self.config.as_ref().map(|config| config.base_url.as_str())
  }

  /// The session of this request; `None` without a valid cookie.
  pub fn session(&self, headers: &HeaderMap) -> Option<Session> {
    let config = self.config.as_ref()?;
    let value = cookie(headers, SESSION_COOKIE)?;
    verify_session(&config.secret, &value, now_secs())
  }

  /// The signed cookie value for a session; the callback signs inline, the
  /// admin tests need the value to build a request.
  #[cfg(test)]
  pub fn signed_session(&self, session: &Session) -> Option<String> {
    self
      .config
      .as_ref()
      .map(|config| sign_session(&config.secret, session))
  }

  #[cfg(test)]
  pub fn unconfigured() -> Auth {
    Auth { config: None }
  }

  #[cfg(test)]
  pub fn for_tests(
    base_url: &str,
    github: Option<Arc<dyn GitHub>>,
    accounts: Option<Arc<dyn Accounts>>,
  ) -> Auth {
    Auth {
      config: Some(Arc::new(Config {
        client_id: "client".to_string(),
        secret: b"session-secret".to_vec(),
        base_url: base_url.to_string(),
        github: github.unwrap_or_else(|| Arc::new(FakeGitHub::default())),
        accounts: accounts.unwrap_or_else(|| Arc::new(NoAccounts)),
      })),
    }
  }
}

/* ------------------------------------------------------------------ *
 * signing
 * ------------------------------------------------------------------ */

fn mac(secret: &[u8], payload: &[u8]) -> Hmac<Sha256> {
  let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac accepts any key length");
  mac.update(payload);
  mac
}

/// `base64url(payload).base64url(hmac)` — the same envelope as the tickets in
/// `fling-protocol`, but a separate secret and separate payload types.
fn sign_payload<T: Serialize>(secret: &[u8], value: &T) -> String {
  let json = serde_json::to_vec(value).expect("login payload serialises");
  let payload = URL_SAFE_NO_PAD.encode(json);
  let signature = mac(secret, payload.as_bytes()).finalize().into_bytes();
  format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature))
}

fn verify_payload<T: DeserializeOwned>(secret: &[u8], value: &str) -> Option<T> {
  let (payload, signature) = value.split_once('.')?;
  let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
  mac(secret, payload.as_bytes())
    .verify_slice(&signature)
    .ok()?;
  serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

/// Signs a session cookie. `exp` is part of the payload, so the browser cannot
/// extend its own session by keeping the cookie.
pub fn sign_session(secret: &[u8], session: &Session) -> String {
  sign_payload(secret, session)
}

/// Verifies signature and expiry. `None` for anything malformed.
pub fn verify_session(secret: &[u8], value: &str, now: u64) -> Option<Session> {
  let session: Session = verify_payload(secret, value)?;
  if session.exp <= now || session.login.is_empty() {
    return None;
  }
  Some(session)
}

fn new_state(secret: &[u8], next: &str, now: u64) -> String {
  sign_payload(
    secret,
    &OauthState {
      r: measure::random_hex(16),
      n: next.to_string(),
      e: now + STATE_TTL,
    },
  )
}

/// The state from the query must be exactly the one this browser got, and it
/// must be signed by us and fresh.
fn verify_state(
  secret: &[u8],
  cookie: Option<&str>,
  query: &str,
  now: u64,
) -> Option<OauthState> {
  let cookie = cookie?;
  if cookie != query {
    return None;
  }
  let state: OauthState = verify_payload(secret, query)?;
  if state.e <= now || state.r.is_empty() {
    return None;
  }
  Some(state)
}

/* ------------------------------------------------------------------ *
 * the redirect target
 * ------------------------------------------------------------------ */

/// Only a path on this host is allowed: exactly one leading `/`, no `//`, no
/// backslash, no scheme, no whitespace or control character. Anything else
/// becomes `/`, so `next` can never send somebody to another site.
pub fn safe_next(next: Option<&str>) -> String {
  match next {
    Some(value) if is_safe_next(value) => value.to_string(),
    _ => "/".to_string(),
  }
}

fn is_safe_next(value: &str) -> bool {
  value.starts_with('/')
    && !value.starts_with("//")
    && !value.contains('\\')
    && !value.contains("://")
    && !value
      .chars()
      .any(|character| character.is_control() || character.is_whitespace())
}

/// The login URL for a page that needs a session.
pub fn login_url(next: &str) -> String {
  format!("/auth/github/login?next={}", url_encode(&safe_next(Some(next))))
}

/// Percent-encodes everything outside the unreserved set — the state, the
/// redirect URI and `next` all contain characters a query string dislikes.
fn url_encode(value: &str) -> String {
  let mut out = String::with_capacity(value.len());
  for byte in value.bytes() {
    match byte {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
      _ => out.push_str(&format!("%{byte:02X}")),
    }
  }
  out
}

/* ------------------------------------------------------------------ *
 * cookies
 * ------------------------------------------------------------------ */

/// Reads one cookie by name out of an arbitrary `Cookie` header list.
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
  headers
    .get_all(COOKIE)
    .iter()
    .filter_map(|header| header.to_str().ok())
    .flat_map(|text| text.split(';'))
    .filter_map(|part| part.trim().split_once('='))
    .find(|(key, _)| key.trim() == name)
    .map(|(_, value)| value.trim().to_string())
    .filter(|value| !value.is_empty())
}

/// One `Set-Cookie` value. `SameSite=Lax` on purpose: the redirect back from
/// GitHub is a cross-site navigation, and a `Strict` state cookie would not be
/// sent with it. Without JavaScript on the pages that is all it needs to be.
fn cookie_header(name: &str, value: &str, max_age: u64, secure: bool) -> String {
  let mut out = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}");
  if secure {
    out.push_str("; Secure");
  }
  out
}

fn set_cookie(name: &str, value: &str, max_age: u64, secure: bool) -> HeaderValue {
  HeaderValue::from_str(&cookie_header(name, value, max_age, secure))
    .expect("cookie value is header safe")
}

fn delete_cookie(name: &str, secure: bool) -> HeaderValue {
  set_cookie(name, "", 0, secure)
}

/* ------------------------------------------------------------------ *
 * routes
 * ------------------------------------------------------------------ */

/// The login routes, ready to be merged into the main router.
pub fn router(state: Auth) -> Router {
  Router::new()
    .route("/auth/github/login", get(login))
    .route("/auth/github/callback", get(callback))
    .route("/auth/logout", post(logout))
    .layer(middleware::from_fn_with_state(state.clone(), guard))
    .with_state(state)
}

#[derive(Deserialize)]
struct LoginQuery {
  next: Option<String>,
}

/// `GET /auth/github/login?next=<path>`: state cookie plus redirect to GitHub.
async fn login(State(auth): State<Auth>, Query(query): Query<LoginQuery>) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let next = safe_next(query.next.as_deref());
  let state = new_state(&config.secret, &next, now_secs());
  let url = format!(
    "{AUTHORIZE_URL}?client_id={}&redirect_uri={}&scope={}&state={}",
    url_encode(&config.client_id),
    url_encode(&config.callback_url()),
    url_encode("read:user user:email"),
    url_encode(&state),
  );
  let mut response = Redirect::to(&url).into_response();
  response.headers_mut().insert(
    SET_COOKIE,
    set_cookie(STATE_COOKIE, &state, STATE_TTL, config.secure_cookies()),
  );
  response
}

#[derive(Deserialize)]
struct CallbackQuery {
  code: Option<String>,
  state: Option<String>,
  error: Option<String>,
}

/// `GET /auth/github/callback`: code -> token -> user + verified e-mails ->
/// session. Everybody who can log in with GitHub gets a session; what they may
/// open is up to the pages.
async fn callback(
  State(auth): State<Auth>,
  Query(query): Query<CallbackQuery>,
  headers: HeaderMap,
) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let now = now_secs();
  let Some(query_state) = query.state.as_deref().filter(|value| !value.is_empty()) else {
    return bad_request("Es fehlt der Anmelde-Status von GitHub.");
  };
  let cookie = cookie(&headers, STATE_COOKIE);
  let Some(state) = verify_state(&config.secret, cookie.as_deref(), query_state, now) else {
    return bad_request("Der Anmeldeversuch ist abgelaufen oder gehört zu einem anderen Browser.");
  };
  if let Some(error) = query.error.as_deref() {
    return bad_request(&format!("GitHub hat die Anmeldung abgebrochen ({error})."));
  }
  let Some(code) = query.code.as_deref().filter(|code| !code.is_empty()) else {
    return bad_request("Es fehlt der Code von GitHub.");
  };

  let token = match config.github.exchange_code(code.to_string()).await {
    Ok(token) => token,
    Err(error) => {
      tracing::warn!("login: token exchange failed: {error}");
      return upstream_error();
    }
  };
  // the token is only used for these two requests and then dropped
  let user = match config.github.user(token.clone()).await {
    Ok(user) => user,
    Err(error) => {
      tracing::warn!("login: cannot read the GitHub user: {error}");
      return upstream_error();
    }
  };
  let emails = match config.github.emails(token.clone()).await {
    Ok(emails) => emails,
    Err(error) => {
      tracing::warn!("login: cannot read the GitHub e-mails: {error}");
      return upstream_error();
    }
  };
  drop(token);

  // the only thing the addresses are used for: binding an admin-list entry
  let verified = verified_emails(&emails);
  if let Err(error) = config
    .accounts
    .bind_emails(user.id, user.login.clone(), verified)
    .await
  {
    tracing::warn!("login: cannot bind the e-mails of {}: {error}", user.id);
  }
  tracing::info!("login: {} ({})", user.login, user.id);

  let session = Session {
    id: user.id,
    login: user.login,
    exp: now + SESSION_TTL,
  };
  let signed = sign_session(&config.secret, &session);
  let secure = config.secure_cookies();
  let mut response = Redirect::to(&safe_next(Some(&state.n))).into_response();
  response
    .headers_mut()
    .append(SET_COOKIE, set_cookie(SESSION_COOKIE, &signed, SESSION_TTL, secure));
  response
    .headers_mut()
    .append(SET_COOKIE, delete_cookie(STATE_COOKIE, secure));
  response
}

/// `POST /auth/logout`: drop the cookie. Nothing to revoke on the server —
/// the session lives entirely in the signed cookie.
async fn logout(State(auth): State<Auth>) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let mut response = Redirect::to("/").into_response();
  response
    .headers_mut()
    .insert(SET_COOKIE, delete_cookie(SESSION_COOKIE, config.secure_cookies()));
  response
}

/* ------------------------------------------------------------------ *
 * guard: configured? and a POST must come from our own pages
 * ------------------------------------------------------------------ */

/// Middleware of the login routes: 503 while the login is not set up, 403 for a
/// POST whose `Origin`/`Referer` is not `PUBLIC_BASE_URL`.
pub async fn guard(State(auth): State<Auth>, request: Request, next: Next) -> Response {
  match check(&auth, &request) {
    Ok(()) => next.run(request).await,
    Err(response) => response,
  }
}

/// The same check for the admin backend, whose state carries the login.
pub fn check(auth: &Auth, request: &Request) -> Result<(), Response> {
  let Some(config) = auth.config() else {
    return Err(not_configured());
  };
  if request.method() == Method::POST && !same_origin(request.headers(), &config.base_url) {
    tracing::warn!("POST with a foreign origin rejected: {}", request.uri().path());
    return Err(denied());
  }
  Ok(())
}

/// `true` when `Origin` (preferred) or `Referer` names `base_url`. No header at
/// all counts as foreign: every browser sends one of them for a form POST, and
/// the session cookie is `SameSite=Lax`, so this check is what keeps foreign
/// pages from posting with it.
pub fn same_origin(headers: &HeaderMap, base_url: &str) -> bool {
  let base = base_url.trim_end_matches('/').to_ascii_lowercase();
  let origin = headers
    .get(ORIGIN)
    .and_then(|value| value.to_str().ok())
    .map(|value| value.trim().trim_end_matches('/').to_ascii_lowercase());
  if let Some(origin) = origin {
    return origin == base;
  }
  match headers.get(REFERER).and_then(|value| value.to_str().ok()) {
    Some(referer) => {
      let referer = referer.trim().to_ascii_lowercase();
      referer == base || referer.starts_with(&format!("{base}/"))
    }
    None => false,
  }
}

/* ------------------------------------------------------------------ *
 * error pages
 * ------------------------------------------------------------------ */

pub fn not_configured() -> Response {
  (
    StatusCode::SERVICE_UNAVAILABLE,
    Html(bare_page(
      "Anmeldung nicht eingerichtet",
      "<p>Für diese Installation ist kein Login konfiguriert \
       (GITHUB_CLIENT_ID, GITHUB_CLIENT_SECRET und SESSION_SECRET fehlen).</p>",
    )),
  )
    .into_response()
}

pub fn denied() -> Response {
  (
    StatusCode::FORBIDDEN,
    Html(bare_page(
      "Anfrage abgelehnt",
      "<p>Die Anfrage kam nicht von dieser Seite. Bitte die Seite neu laden \
       und noch einmal versuchen.</p>",
    )),
  )
    .into_response()
}

fn bad_request(message: &str) -> Response {
  (
    StatusCode::BAD_REQUEST,
    Html(bare_page(
      "Anmeldung fehlgeschlagen",
      &format!(
        "<p>{}</p><p><a href=\"/auth/github/login\">Nochmal anmelden</a></p>",
        crate::html::escape(message)
      ),
    )),
  )
    .into_response()
}

fn upstream_error() -> Response {
  (
    StatusCode::BAD_GATEWAY,
    Html(bare_page(
      "GitHub antwortet nicht",
      "<p>Die Anmeldung konnte nicht abgeschlossen werden. Bitte später noch einmal versuchen.</p>\
       <p><a href=\"/auth/github/login\">Nochmal anmelden</a></p>",
    )),
  )
    .into_response()
}

/* ------------------------------------------------------------------ *
 * tests
 * ------------------------------------------------------------------ */

#[cfg(test)]
#[derive(Default)]
pub struct NoAccounts;

#[cfg(test)]
impl Accounts for NoAccounts {
  fn bind_emails(&self, _id: u64, _login: String, _emails: Vec<String>) -> Answer<bool> {
    Box::pin(async { Ok(false) })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const SECRET: &[u8] = b"session-secret";

  fn session() -> Session {
    Session {
      id: 42,
      login: "octocat".to_string(),
      exp: now_secs() + 60,
    }
  }

  fn headers(pairs: &[(axum::http::HeaderName, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
      map.insert(name.clone(), value.parse().expect("header value"));
    }
    map
  }

  /// Records what the login hands to the rights side.
  #[derive(Default)]
  struct Recorder {
    calls: std::sync::Mutex<Vec<(u64, String, Vec<String>)>>,
  }

  impl Accounts for Recorder {
    fn bind_emails(&self, id: u64, login: String, emails: Vec<String>) -> Answer<bool> {
      self.calls.lock().unwrap().push((id, login, emails));
      Box::pin(async { Ok(false) })
    }
  }

  fn fake_github(id: u64, login: &str, verified: &[(&str, bool)]) -> Arc<FakeGitHub> {
    Arc::new(FakeGitHub {
      token: Some("token".to_string()),
      me: Some(GitHubUser {
        id,
        login: login.to_string(),
      }),
      emails: verified
        .iter()
        .map(|(email, verified)| GitHubEmail {
          email: email.to_string(),
          verified: *verified,
        })
        .collect(),
      ..FakeGitHub::default()
    })
  }

  fn state_from(response: &Response) -> String {
    let header = response
      .headers()
      .get(SET_COOKIE)
      .expect("state cookie")
      .to_str()
      .expect("ascii");
    assert!(header.contains("SameSite=Lax"), "state cookie is Lax: {header}");
    header
      .split(';')
      .next()
      .expect("name=value")
      .split_once('=')
      .expect("name=value")
      .1
      .to_string()
  }

  fn state_headers(state: &str) -> HeaderMap {
    headers(&[(COOKIE, &format!("{STATE_COOKIE}={state}"))])
  }

  /* ---------------------------------------------------------------- *
   * session cookie
   * ---------------------------------------------------------------- */

  #[test]
  fn session_roundtrip() {
    let value = sign_session(SECRET, &session());
    let parsed = verify_session(SECRET, &value, now_secs()).expect("valid session");
    assert_eq!(parsed.id, 42);
    assert_eq!(parsed.login, "octocat");
  }

  #[test]
  fn session_with_another_secret_is_rejected() {
    let value = sign_session(b"other", &session());
    assert!(verify_session(SECRET, &value, now_secs()).is_none());
  }

  #[test]
  fn expired_session_is_rejected() {
    let value = sign_session(
      SECRET,
      &Session {
        exp: now_secs() - 1,
        ..session()
      },
    );
    assert!(verify_session(SECRET, &value, now_secs()).is_none());
  }

  #[test]
  fn tampered_session_is_rejected() {
    let value = sign_session(SECRET, &session());
    let (payload, signature) = value.split_once('.').expect("envelope");
    // another id, same signature
    let forged = Session {
      id: 1,
      ..session()
    };
    let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
    assert!(verify_session(SECRET, &format!("{forged_payload}.{signature}"), now_secs()).is_none());
    // broken signature, no envelope, garbage
    assert!(verify_session(SECRET, &format!("{payload}.x{signature}"), now_secs()).is_none());
    assert!(verify_session(SECRET, payload, now_secs()).is_none());
    assert!(verify_session(SECRET, "quatsch", now_secs()).is_none());
  }

  #[test]
  fn the_session_cookie_is_lax_and_wide() {
    let cookie = cookie_header(SESSION_COOKIE, "x", SESSION_TTL, true);
    assert!(cookie.starts_with("fc_session=x"));
    assert!(cookie.contains("Path=/"));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Lax"));
    assert!(cookie.contains("Secure"));
    assert!(!cookie_header(SESSION_COOKIE, "x", SESSION_TTL, false).contains("Secure"));
    assert!(cookie_header(SESSION_COOKIE, "", 0, false).contains("Max-Age=0"));
    // the state cookie has to be Lax for the same reason
    let state = cookie_header(STATE_COOKIE, "x", STATE_TTL, true);
    assert!(state.contains("SameSite=Lax"));
    assert!(state.contains("Path=/"));
  }

  #[test]
  fn cookies_are_read_by_name() {
    let headers = headers(&[(COOKIE, "other=1; fc_session=abc.def; fc_login_state=zzz")]);
    assert_eq!(cookie(&headers, SESSION_COOKIE).as_deref(), Some("abc.def"));
    assert_eq!(cookie(&headers, STATE_COOKIE).as_deref(), Some("zzz"));
    assert_eq!(cookie(&headers, "missing"), None);
    assert_eq!(cookie(&HeaderMap::new(), SESSION_COOKIE), None);
  }

  /* ---------------------------------------------------------------- *
   * state
   * ---------------------------------------------------------------- */

  #[test]
  fn state_must_match_the_cookie_and_be_fresh() {
    let now = now_secs();
    let state = new_state(SECRET, "/admin", now);
    let parsed = verify_state(SECRET, Some(&state), &state, now).expect("valid state");
    assert_eq!(parsed.n, "/admin");
    // other cookie, other query, no cookie at all
    let other = new_state(SECRET, "/", now);
    assert!(verify_state(SECRET, Some(&state), &other, now).is_none());
    assert!(verify_state(SECRET, None, &state, now).is_none());
    assert!(verify_state(SECRET, Some(&state), "", now).is_none());
    // foreign signature
    assert!(verify_state(b"other", Some(&state), &state, now).is_none());
    // expired
    assert!(verify_state(SECRET, Some(&state), &state, now + STATE_TTL + 1).is_none());
  }

  #[test]
  fn state_cannot_be_resigned_without_the_secret() {
    let now = now_secs();
    let state = new_state(SECRET, "/", now);
    let (_, signature) = state.split_once('.').unwrap();
    let forged = OauthState {
      r: measure::random_hex(16),
      n: "//evil.com".to_string(),
      e: now + STATE_TTL,
    };
    let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
    let forged = format!("{forged_payload}.{signature}");
    assert!(verify_state(SECRET, Some(&forged), &forged, now).is_none());
  }

  /* ---------------------------------------------------------------- *
   * next: open redirects
   * ---------------------------------------------------------------- */

  #[test]
  fn next_only_allows_paths_on_this_host() {
    for (input, expected) in [
      ("/admin", "/admin"),
      ("/admin/invites", "/admin/invites"),
      ("/admin/invites?created=abc", "/admin/invites?created=abc"),
      ("/", "/"),
      // protocol-relative, backslash trick, absolute URL, scheme-relative
      ("//evil.com", "/"),
      ("/\\evil.com", "/"),
      ("https://evil.com", "/"),
      ("http://evil.com/x", "/"),
      ("evil.com", "/"),
      ("javascript:alert(1)", "/"),
      ("/admin\nSet-Cookie: x", "/"),
      ("/admin\t/x", "/"),
      ("/a dmin", "/"),
      ("", "/"),
    ] {
      assert_eq!(safe_next(Some(input)), expected, "for {input:?}");
    }
    assert_eq!(safe_next(None), "/");
  }

  #[test]
  fn the_login_url_encodes_next() {
    assert_eq!(login_url("/admin"), "/auth/github/login?next=%2Fadmin");
    assert_eq!(
      login_url("/admin/invites?created=ab"),
      "/auth/github/login?next=%2Fadmin%2Finvites%3Fcreated%3Dab"
    );
    // a hostile value never reaches the query string
    assert_eq!(login_url("//evil.com"), "/auth/github/login?next=%2F");
    assert_eq!(login_url("/\\evil.com"), "/auth/github/login?next=%2F");
  }

  /* ---------------------------------------------------------------- *
   * login -> callback
   * ---------------------------------------------------------------- */

  async fn start_login(auth: &Auth, next: &str) -> String {
    let response = login(
      State(auth.clone()),
      Query(LoginQuery {
        next: Some(next.to_string()),
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    state_from(&response)
  }

  async fn finish_login(auth: &Auth, state: &str) -> Response {
    callback(
      State(auth.clone()),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(state.to_string()),
        error: None,
      }),
      state_headers(state),
    )
    .await
  }

  #[test]
  fn the_callback_url_follows_the_public_base_url() {
    let auth = Auth::for_tests("https://fling-chess.rcbnet.work", None, None);
    assert_eq!(
      auth.config().expect("configured").callback_url(),
      "https://fling-chess.rcbnet.work/auth/github/callback"
    );
  }

  #[tokio::test]
  async fn login_redirects_to_github_with_the_state() {
    let auth = Auth::for_tests("https://admin.test", None, None);
    let response = login(
      State(auth),
      Query(LoginQuery {
        next: Some("/admin/admins".to_string()),
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"].to_str().unwrap();
    assert!(location.starts_with("https://github.com/login/oauth/authorize?"));
    assert!(location.contains("redirect_uri=https%3A%2F%2Fadmin.test%2Fauth%2Fgithub%2Fcallback"));
    assert!(location.contains("scope=read%3Auser%20user%3Aemail"));
    assert!(location.contains("state="));
    let _ = state_from(&response); // asserts the Lax state cookie
  }

  #[tokio::test]
  async fn the_callback_creates_a_session_and_returns_to_next() {
    let recorder = Arc::new(Recorder::default());
    let auth = Auth::for_tests(
      "https://admin.test",
      Some(fake_github(
        7,
        "chef",
        &[("chef@example.org", true), ("alt@example.org", false)],
      )),
      Some(recorder.clone()),
    );
    let state = start_login(&auth, "/admin/admins").await;
    let response = finish_login(&auth, &state).await;

    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/admin/admins");

    // the session cookie exists, carries the id but no address
    let cookies: Vec<String> = response
      .headers()
      .get_all(SET_COOKIE)
      .iter()
      .map(|value| value.to_str().unwrap().to_string())
      .collect();
    let session_cookie = cookies
      .iter()
      .find(|cookie| cookie.starts_with(SESSION_COOKIE))
      .expect("session cookie");
    assert!(session_cookie.contains("SameSite=Lax"));
    assert!(!session_cookie.contains("chef@example.org"));
    let value = session_cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    let session = verify_session(SECRET, value, now_secs()).expect("signed session");
    assert_eq!(session.id, 7);
    assert_eq!(session.login, "chef");
    // and the state cookie is gone
    assert!(
      cookies
        .iter()
        .any(|cookie| cookie.starts_with(STATE_COOKIE) && cookie.contains("Max-Age=0"))
    );

    // only the verified address reaches the rights side
    let calls = recorder.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, 7);
    assert_eq!(calls[0].2, vec!["chef@example.org"]);
  }

  #[tokio::test]
  async fn a_hostile_next_in_the_query_never_leaves_the_host() {
    let auth = Auth::for_tests("https://admin.test", Some(fake_github(7, "chef", &[])), None);
    // the hostile value is cleaned before it goes into the state
    let state = start_login(&auth, "//evil.com").await;
    let response = finish_login(&auth, &state).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/");
  }

  #[tokio::test]
  async fn a_forged_state_is_bad_request() {
    let auth = Auth::for_tests("https://admin.test", Some(fake_github(7, "chef", &[])), None);
    let state = start_login(&auth, "/admin").await;
    // a different cookie than the query
    let response = callback(
      State(auth.clone()),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(state.clone()),
        error: None,
      }),
      state_headers(&new_state(SECRET, "/", now_secs())),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // no cookie at all
    let response = callback(
      State(auth),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(state),
        error: None,
      }),
      HeaderMap::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
  }

  #[tokio::test]
  async fn the_callback_without_configuration_is_503() {
    let response = callback(
      State(Auth::unconfigured()),
      Query(CallbackQuery {
        code: None,
        state: None,
        error: None,
      }),
      HeaderMap::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
  }

  #[tokio::test]
  async fn logout_drops_the_session_cookie() {
    let auth = Auth::for_tests("https://admin.test", None, None);
    let response = logout(State(auth)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("fc_session="));
    assert!(cookie.contains("Max-Age=0"));
  }

  /* ---------------------------------------------------------------- *
   * CSRF
   * ---------------------------------------------------------------- */

  #[test]
  fn the_origin_must_match_the_public_base_url() {
    let base = "https://fling-chess.rcbnet.work";
    assert!(same_origin(
      &headers(&[(ORIGIN, "https://fling-chess.rcbnet.work")]),
      base
    ));
    assert!(same_origin(&headers(&[(ORIGIN, "https://FLING-CHESS.rcbnet.work")]), base));
    assert!(!same_origin(&headers(&[(ORIGIN, "https://evil.example")]), base));
    assert!(!same_origin(&headers(&[(ORIGIN, "http://fling-chess.rcbnet.work")]), base));
    // no origin at all: rejected
    assert!(!same_origin(&HeaderMap::new(), base));
    // referer as the fallback, also for a sub page
    assert!(same_origin(
      &headers(&[(REFERER, "https://fling-chess.rcbnet.work/admin/invites")]),
      base
    ));
    assert!(!same_origin(
      &headers(&[(REFERER, "https://evil.example/admin")]),
      base
    ));
    // http://localhost needs no Secure cookie, but the origin check stays
    assert!(same_origin(
      &headers(&[(ORIGIN, "http://localhost:8080")]),
      "http://localhost:8080"
    ));
  }

  #[tokio::test]
  async fn a_post_with_a_foreign_origin_is_rejected_by_the_guard() {
    let auth = Auth::for_tests("https://admin.test", None, None);
    let app = router(auth);
    for (origin, expected) in [
      (Some("https://evil.example"), StatusCode::FORBIDDEN),
      (None, StatusCode::FORBIDDEN),
      (Some("https://admin.test"), StatusCode::SEE_OTHER),
    ] {
      let mut request = Request::builder().method("POST").uri("/auth/logout");
      if let Some(origin) = origin {
        request = request.header(ORIGIN, origin);
      }
      let response = tower::ServiceExt::oneshot(app.clone(), request.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
      assert_eq!(response.status(), expected, "origin {origin:?}");
    }
  }
}
