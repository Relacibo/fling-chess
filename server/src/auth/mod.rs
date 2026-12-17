//! Login for everybody: `/auth/github/...`, `/auth/lichess/...`, `/auth/me`,
//! the account area (`/auth/account...`, `/auth/<provider>/link`) and
//! `/auth/logout`.
//!
//! A login produces the same [`Session`] type the matchmaker hands out to
//! guests — `k: "user"`, `sub: "u:<account id>"`, the login for display, seven
//! days. With storage configured (`DATABASE_URL`) the account id is stable
//! across GitHub and Lichess connections; linking/unlinking keeps the same
//! `sub`, so seats and the game see one person. Without a database (local
//! development, tests) a login falls back to the old provider subject
//! (`gh:`/`li:`) and the account area stays off.
//!
//! What somebody may do is decided by whoever asks: the admin backend maps the
//! GitHub connection behind the account to its rights list, the game server
//! maps `sub` to a seat. Guests and Lichess connections can therefore never
//! reach the admin pages.
//!
//! Verified e-mail addresses are read once during the GitHub callback and
//! handed to [`Accounts`], which binds an admin-list e-mail entry to the id.
//! They are not part of the cookie.

mod github;
mod lichess;

use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::header::{COOKIE, ORIGIN, REFERER, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use fling_protocol::{account_session, lichess_session, now_secs, user_session, Keys, Provider};
use serde::{Deserialize, Serialize};

use crate::env;
use crate::html::bare_page;
use crate::measure;

// `GitHubEmail` is only named by the tests, the rest by the admin backend.
#[allow(unused_imports)]
pub use self::github::{verified_emails, Answer, GitHub, GitHubEmail, GitHubUser};
#[cfg(test)]
pub use self::github::FakeGitHub;
#[allow(unused_imports)]
pub use self::lichess::{Lichess, LichessUser};
#[cfg(test)]
pub use self::lichess::FakeLichess;

/// The session cookie: a [`fling_protocol::Session`] signed with the
/// `"session"` key. The same token shape is used for the game (header or first
/// websocket message) — only the transport differs.
pub const SESSION_COOKIE: &str = "fc_session";
/// OAuth state, kept in a second cookie for the round trip.
pub const STATE_COOKIE: &str = "fc_login_state";
/// Seven days, like [`fling_protocol::USER_TTL_SECS`].
pub const SESSION_TTL: u64 = fling_protocol::USER_TTL_SECS;
/// Ten minutes to come back from the provider.
pub const STATE_TTL: u64 = 10 * 60;

const AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";
const LICHESS_CLIENT_ID_ENV: &str = "LICHESS_CLIENT_ID";

/// The session type is shared with the matchmaker and the game server.
pub use fling_protocol::Session;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct OauthState {
  /// Random value, so two logins cannot share a state.
  r: String,
  /// Where to go after the login; already checked by [`safe_next`].
  n: String,
  /// Expiry, unix seconds.
  e: u64,
  /// PKCE `code_verifier` for the Lichess round trip; stays in the signed
  /// state and never reaches the URL.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  v: Option<String>,
  /// Set when this round trip links a provider to an existing account
  /// (`/auth/<provider>/link`) instead of logging in.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  a: Option<u64>,
}

/* ------------------------------------------------------------------ *
 * what the login hands to the rights side
 * ------------------------------------------------------------------ */

/// One OAuth connection of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionView {
  pub id: i64,
  pub provider: Provider,
  pub provider_id: String,
  pub login: String,
  pub created_at: u64,
}

/// A player account with all its remaining OAuth connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountView {
  pub id: u64,
  pub login: String,
  pub created_at: u64,
  pub connections: Vec<ConnectionView>,
}

/// What a login resolves to: the account id and its display login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginAccount {
  pub id: u64,
  pub login: String,
}

/// Result of linking a provider identity to an existing account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkOutcome {
  Linked,
  /// That exact provider identity was already on this account.
  AlreadyLinkedHere,
  /// The account already has a connection for this provider (another account
  /// of the same provider).
  ProviderInUse,
  /// The provider identity belongs to another account.
  LinkedToOtherAccount,
  /// The account was deleted while the OAuth round trip was running.
  AccountNotFound,
}

/// Result of removing a connection from an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnlinkOutcome {
  Done(AccountView),
  LastConnection,
  NotFound,
}

/// Result of deleting an account (soft delete + remove connections).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
  Deleted,
  NotFound,
}

/// The verified addresses of a login plus the persistent player accounts.
/// Implemented by [`crate::db::Db`]: an e-mail entry in the admins table gets
/// the GitHub id bound to it, so the entry works without the address ever being
/// stored in the session. Account methods have defaults so stateless setups
/// (local development without a database) keep working with legacy sessions.
pub trait Accounts: Send + Sync {
  fn bind_emails(&self, id: u64, login: String, emails: Vec<String>) -> Answer<bool>;

  /// `true` when accounts live in storage (`DATABASE_URL`).
  fn accounts_enabled(&self) -> bool {
    false
  }

  fn login_account(
    &self,
    _provider: Provider,
    _provider_id: String,
    _login: String,
  ) -> Answer<LoginAccount> {
    Box::pin(async { Err("accounts not configured".to_string()) })
  }

  fn link_connection(
    &self,
    _account_id: u64,
    _provider: Provider,
    _provider_id: String,
    _login: String,
  ) -> Answer<LinkOutcome> {
    Box::pin(async { Err("accounts not configured".to_string()) })
  }

  fn account(&self, _account_id: u64) -> Answer<Option<AccountView>> {
    Box::pin(async { Err("accounts not configured".to_string()) })
  }

  fn unlink_connection(
    &self,
    _account_id: u64,
    _connection_id: i64,
  ) -> Answer<UnlinkOutcome> {
    Box::pin(async { Err("accounts not configured".to_string()) })
  }

  fn delete_account(&self, _account_id: u64) -> Answer<DeleteOutcome> {
    Box::pin(async { Err("accounts not configured".to_string()) })
  }
}

/* ------------------------------------------------------------------ *
 * configuration
 * ------------------------------------------------------------------ */

/// One configured GitHub OAuth app.
pub struct GitHubClient {
  pub client_id: String,
  pub oauth: Arc<dyn GitHub>,
}

/// Configured Lichess public client (PKCE, no secret).
pub struct LichessClient {
  pub client_id: String,
  pub oauth: Arc<dyn Lichess>,
}

/// `PUBLIC_BASE_URL`, the configured OAuth providers and the derived keys.
pub struct Config {
  /// Derived from `SESSION_SECRET` with `"session"`: signs the session cookie.
  pub session_key: Vec<u8>,
  /// Derived from `SESSION_SECRET` with `"oauth-state"`.
  pub oauth_state_key: Vec<u8>,
  /// `PUBLIC_BASE_URL` without a trailing slash; callbacks and CSRF come from it.
  pub base_url: String,
  /// `None` = GitHub login is off; the route answers 503.
  pub github: Option<GitHubClient>,
  /// `None` = Lichess login is off; the route answers 503.
  pub lichess: Option<LichessClient>,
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

  /// The redirect URI of the Lichess OAuth request (public client, PKCE).
  pub fn lichess_callback_url(&self) -> String {
    format!("{}/auth/lichess/callback", self.base_url)
  }

  pub fn github_enabled(&self) -> bool {
    self.github.is_some()
  }

  pub fn lichess_enabled(&self) -> bool {
    self.lichess.is_some()
  }

  fn from_env(accounts: Arc<dyn Accounts>, secrets: &Keys) -> Option<Config> {
    let base_url = env::non_empty("PUBLIC_BASE_URL")
      .unwrap_or_else(|| format!("http://localhost:{}", port_from_env()))
      .trim_end_matches('/')
      .to_string();
    let github = match (
      env::non_empty("GITHUB_CLIENT_ID"),
      env::non_empty("GITHUB_CLIENT_SECRET"),
    ) {
      (Some(client_id), Some(client_secret)) => Some(GitHubClient {
        oauth: Arc::new(github::HttpGitHub::new(&client_id, &client_secret)),
        client_id,
      }),
      (None, None) => None,
      _ => {
        tracing::warn!(
          "GitHub login disabled — set both GITHUB_CLIENT_ID and GITHUB_CLIENT_SECRET"
        );
        None
      }
    };
    let lichess = env::non_empty(LICHESS_CLIENT_ID_ENV).map(|client_id| {
      let callback = format!("{base_url}/auth/lichess/callback");
      LichessClient {
        oauth: Arc::new(lichess::HttpLichess::new(&client_id, &callback, &base_url)),
        client_id,
      }
    });
    if github.is_none() && lichess.is_none() {
      return None;
    }
    Some(Config {
      github,
      lichess,
      session_key: secrets.session().to_vec(),
      oauth_state_key: secrets.oauth_state().to_vec(),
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

/// The login itself. Built once at start; unconfigured when neither GitHub
/// (`GITHUB_CLIENT_ID` + `GITHUB_CLIENT_SECRET`) nor Lichess
/// (`LICHESS_CLIENT_ID`) is set — then every login route answers 503 and
/// nothing can log in. `SESSION_SECRET` is guaranteed by [`crate::secrets`].
#[derive(Clone)]
pub struct Auth {
  config: Option<Arc<Config>>,
}

impl Auth {
  pub fn from_env(accounts: Arc<dyn Accounts>, secrets: &Keys) -> Auth {
    let Some(config) = Config::from_env(accounts, secrets) else {
      tracing::warn!(
        "login disabled — set GITHUB_CLIENT_ID + GITHUB_CLIENT_SECRET and/or \
         LICHESS_CLIENT_ID; /auth and /admin answer 503"
      );
      return Auth { config: None };
    };
    if let Some(github) = config.github.as_ref() {
      tracing::info!(
        "login github: {}/auth/github/login → callback {}",
        config.base_url,
        config.callback_url()
      );
      let _ = &github.client_id;
    }
    if let Some(lichess) = config.lichess.as_ref() {
      tracing::info!(
        "login lichess: {}/auth/lichess/login → callback {} (client_id {})",
        config.base_url,
        config.lichess_callback_url(),
        lichess.client_id
      );
    }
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
    fling_protocol::verify_session(&config.session_key, &value)
  }

  /// The signed cookie value for a session; the callback signs inline, the
  /// admin tests need the value to build a request.
  #[cfg(test)]
  pub fn signed_session(&self, session: &Session) -> Option<String> {
    self
      .config
      .as_ref()
      .map(|config| fling_protocol::sign_session(&config.session_key, session))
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
    Auth::for_tests_providers(
      base_url,
      Some(github.unwrap_or_else(|| Arc::new(FakeGitHub::default()))),
      None,
      accounts,
    )
  }

  #[cfg(test)]
  pub fn for_tests_lichess(
    base_url: &str,
    lichess: Arc<dyn Lichess>,
    accounts: Option<Arc<dyn Accounts>>,
  ) -> Auth {
    Auth::for_tests_providers(base_url, None, Some(lichess), accounts)
  }

  #[cfg(test)]
  fn for_tests_providers(
    base_url: &str,
    github: Option<Arc<dyn GitHub>>,
    lichess: Option<Arc<dyn Lichess>>,
    accounts: Option<Arc<dyn Accounts>>,
  ) -> Auth {
    let secrets = Keys::from_secrets(b"session-secret", None);
    Auth {
      config: Some(Arc::new(Config {
        session_key: secrets.session().to_vec(),
        oauth_state_key: secrets.oauth_state().to_vec(),
        base_url: base_url.to_string(),
        github: github.map(|oauth| GitHubClient {
          client_id: "client".to_string(),
          oauth,
        }),
        lichess: lichess.map(|oauth| LichessClient {
          client_id: "lichess-client".to_string(),
          oauth,
        }),
        accounts: accounts.unwrap_or_else(|| Arc::new(NoAccounts)),
      })),
    }
  }
}

/* ------------------------------------------------------------------ *
 * state
 * ------------------------------------------------------------------ */

fn new_state(secret: &[u8], next: &str, now: u64) -> String {
  new_state_full(secret, next, None, None, now)
}

fn new_state_with_verifier(
  secret: &[u8],
  next: &str,
  verifier: Option<String>,
  now: u64,
) -> String {
  new_state_full(secret, next, verifier, None, now)
}

fn new_state_full(
  secret: &[u8],
  next: &str,
  verifier: Option<String>,
  account: Option<u64>,
  now: u64,
) -> String {
  fling_protocol::sign_typed(
    secret,
    &OauthState {
      r: measure::random_hex(16),
      n: next.to_string(),
      e: now + STATE_TTL,
      v: verifier,
      a: account,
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
  let state: OauthState = fling_protocol::verify_typed(secret, query)?;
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
///
/// `/auth/me` sits outside the guard: a browser without a login (or an
/// installation without a configured provider) simply learns that it is not
/// logged in and keeps playing as a guest.
pub fn router(state: Auth) -> Router {
  let me_route = Router::new()
    .route("/auth/me", get(me))
    .with_state(state.clone());
  let login_routes = Router::new()
    .route("/auth/github/login", get(login))
    .route("/auth/github/callback", get(callback))
    .route("/auth/github/link", get(github_link))
    .route("/auth/lichess/login", get(lichess_login))
    .route("/auth/lichess/callback", get(lichess_callback))
    .route("/auth/lichess/link", get(lichess_link))
    .route("/auth/account", get(account_info))
    .route("/auth/account/unlink", post(account_unlink))
    .route("/auth/account/delete", post(account_delete))
    .route("/auth/logout", post(logout))
    .layer(middleware::from_fn_with_state(state.clone(), guard))
    .with_state(state);
  me_route.merge(login_routes)
}

#[derive(Deserialize)]
struct LoginQuery {
  next: Option<String>,
}

fn configured_providers(config: Option<&Config>) -> Vec<&'static str> {
  let mut providers = Vec::new();
  if let Some(config) = config {
    if config.github_enabled() {
      providers.push(Provider::GitHub.as_str());
    }
    if config.lichess_enabled() {
      providers.push(Provider::Lichess.as_str());
    }
  }
  providers
}

fn logged_out_response(
  config: Option<&Config>,
  providers: Vec<&'static str>,
  accounts: bool,
  clear_cookie: bool,
) -> Response {
  let mut response = axum::Json(serde_json::json!({
    "loggedIn": false,
    "providers": providers,
    "accounts": accounts,
  }))
  .into_response();
  if clear_cookie {
    if let Some(config) = config {
      response
        .headers_mut()
        .append(SET_COOKIE, delete_cookie(SESSION_COOKIE, config.secure_cookies()));
    }
  }
  response
}

/// `GET /auth/me`: what the browser knows about its own login. The game
/// frontend calls this first and uses the signed token for the matchmaker and
/// the websocket; without a session cookie it plays as a guest. Also names the
/// providers that are configured, so the lobby only shows working buttons.
async fn me(State(auth): State<Auth>, headers: HeaderMap) -> Response {
  let config = auth.config();
  let providers = configured_providers(config);
  let accounts = config.is_some_and(|config| config.accounts.accounts_enabled());
  if let Some(session) = auth.session(&headers) {
    if let Some(token) = cookie(&headers, SESSION_COOKIE) {
      if let Some(account_id) = session.account_id() {
        if let Some(config) = config {
          if config.accounts.accounts_enabled() {
            match config.accounts.account(account_id).await {
              Ok(Some(account)) => {
                return axum::Json(serde_json::json!({
                  "loggedIn": true,
                  "provider": serde_json::Value::Null,
                  "login": account.login,
                  "sub": session.sub,
                  "exp": session.e,
                  "token": token,
                  "providers": providers,
                  "accounts": accounts,
                }))
                .into_response();
              }
              Ok(None) => {
                // the account was deleted (or never existed): the cookie is dead
                return logged_out_response(Some(config), providers, accounts, true);
              }
              Err(error) => {
                tracing::warn!("login: cannot read account {account_id}: {error}");
              }
            }
          }
        }
      }
      return axum::Json(serde_json::json!({
        "loggedIn": true,
        "provider": session.provider().map(Provider::as_str),
        "login": session.display_name(),
        "sub": session.sub,
        "exp": session.e,
        "token": token,
        "providers": providers,
        "accounts": accounts,
      }))
      .into_response();
    }
  }
  logged_out_response(config, providers, accounts, false)
}

fn github_authorize_url(config: &Config, github: &GitHubClient, state: &str) -> String {
  format!(
    "{AUTHORIZE_URL}?client_id={}&redirect_uri={}&scope={}&state={}",
    url_encode(&github.client_id),
    url_encode(&config.callback_url()),
    url_encode("read:user user:email"),
    url_encode(state),
  )
}

fn lichess_authorize_url(
  config: &Config,
  lichess: &LichessClient,
  challenge: &str,
  state: &str,
) -> String {
  format!(
    "{}?response_type=code&client_id={}&redirect_uri={}&code_challenge_method=S256&code_challenge={}&state={}",
    lichess::AUTHORIZE_URL,
    url_encode(&lichess.client_id),
    url_encode(&config.lichess_callback_url()),
    url_encode(challenge),
    url_encode(state),
  )
}

fn state_cookie_response(config: &Config, url: &str, state: &str) -> Response {
  let mut response = Redirect::to(url).into_response();
  response.headers_mut().insert(
    SET_COOKIE,
    set_cookie(STATE_COOKIE, state, STATE_TTL, config.secure_cookies()),
  );
  response
}

/// `GET /auth/github/login?next=<path>`: state cookie plus redirect to GitHub.
async fn login(State(auth): State<Auth>, Query(query): Query<LoginQuery>) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let Some(github) = config.github.as_ref() else {
    return provider_not_configured(
      "GitHub",
      "GITHUB_CLIENT_ID und GITHUB_CLIENT_SECRET",
    );
  };
  let next = safe_next(query.next.as_deref());
  let state = new_state(&config.oauth_state_key, &next, now_secs());
  let url = github_authorize_url(config, github, &state);
  state_cookie_response(config, &url, &state)
}

/// `GET /auth/lichess/login?next=<path>`: state cookie (with the PKCE
/// verifier) plus redirect to Lichess.
async fn lichess_login(State(auth): State<Auth>, Query(query): Query<LoginQuery>) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let Some(lichess) = config.lichess.as_ref() else {
    return provider_not_configured("Lichess", LICHESS_CLIENT_ID_ENV);
  };
  let next = safe_next(query.next.as_deref());
  let verifier = match lichess::new_code_verifier() {
    Ok(verifier) => verifier,
    Err(error) => {
      tracing::error!("login: cannot create a code verifier: {error}");
      return internal_error();
    }
  };
  let challenge = lichess::code_challenge(&verifier);
  let state = new_state_with_verifier(
    &config.oauth_state_key,
    &next,
    Some(verifier),
    now_secs(),
  );
  let url = lichess_authorize_url(config, lichess, &challenge, &state);
  state_cookie_response(config, &url, &state)
}

/// The state cookie plus redirect that starts linking `provider` to the
/// already logged-in account.
async fn link_target(
  auth: &Auth,
  headers: &HeaderMap,
  query: &LoginQuery,
  provider: &str,
  login_path: &str,
) -> Result<(u64, String), Response> {
  let next = safe_next(Some(query.next.as_deref().unwrap_or("/account.html")));
  let Some(account_id) = auth.session(headers).and_then(|session| session.account_id()) else {
    return Err(
      Redirect::to(&format!("{login_path}?next={}", url_encode(&next))).into_response(),
    );
  };
  let Some(config) = auth.config() else {
    return Err(not_configured());
  };
  if !config.accounts.accounts_enabled() {
    return Err(storage_not_configured());
  }
  match config.accounts.account(account_id).await {
    Ok(Some(_)) => Ok((account_id, next)),
    Ok(None) => Err(
      Redirect::to(&format!("{login_path}?next={}", url_encode(&next))).into_response(),
    ),
    Err(error) => {
      tracing::warn!("login: cannot check account {account_id} for {provider} link: {error}");
      Err(internal_error())
    }
  }
}

/// `GET /auth/github/link?next=<path>`: link another GitHub login to the
/// current account.
async fn github_link(
  State(auth): State<Auth>,
  Query(query): Query<LoginQuery>,
  headers: HeaderMap,
) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let Some(github) = config.github.as_ref() else {
    return provider_not_configured(
      "GitHub",
      "GITHUB_CLIENT_ID und GITHUB_CLIENT_SECRET",
    );
  };
  let (account_id, next) =
    match link_target(&auth, &headers, &query, "GitHub", "/auth/github/login").await {
      Ok(target) => target,
      Err(response) => return response,
    };
  let state = new_state_full(
    &config.oauth_state_key,
    &next,
    None,
    Some(account_id),
    now_secs(),
  );
  let url = github_authorize_url(config, github, &state);
  state_cookie_response(config, &url, &state)
}

/// `GET /auth/lichess/link?next=<path>`: link a Lichess login to the current
/// account.
async fn lichess_link(
  State(auth): State<Auth>,
  Query(query): Query<LoginQuery>,
  headers: HeaderMap,
) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let Some(lichess) = config.lichess.as_ref() else {
    return provider_not_configured("Lichess", LICHESS_CLIENT_ID_ENV);
  };
  let (account_id, next) =
    match link_target(&auth, &headers, &query, "Lichess", "/auth/lichess/login").await {
      Ok(target) => target,
      Err(response) => return response,
    };
  let verifier = match lichess::new_code_verifier() {
    Ok(verifier) => verifier,
    Err(error) => {
      tracing::error!("login: cannot create a code verifier: {error}");
      return internal_error();
    }
  };
  let challenge = lichess::code_challenge(&verifier);
  let state = new_state_full(
    &config.oauth_state_key,
    &next,
    Some(verifier),
    Some(account_id),
    now_secs(),
  );
  let url = lichess_authorize_url(config, lichess, &challenge, &state);
  state_cookie_response(config, &url, &state)
}

#[derive(Deserialize)]
struct CallbackQuery {
  code: Option<String>,
  state: Option<String>,
  error: Option<String>,
}

/// Checks the OAuth round trip: the state from the query must be the one in
/// this browser's cookie, signed by us and fresh.
fn checked_state(
  config: &Config,
  query: &CallbackQuery,
  headers: &HeaderMap,
  provider: &str,
  login_path: &str,
) -> Result<OauthState, Response> {
  let now = now_secs();
  let Some(query_state) = query.state.as_deref().filter(|value| !value.is_empty()) else {
    return Err(bad_request_for(
      login_path,
      &format!("Es fehlt der Anmelde-Status von {provider}."),
    ));
  };
  let cookie = cookie(headers, STATE_COOKIE);
  let Some(state) = verify_state(&config.oauth_state_key, cookie.as_deref(), query_state, now) else {
    return Err(bad_request_for(
      login_path,
      "Der Anmeldeversuch ist abgelaufen oder gehört zu einem anderen Browser.",
    ));
  };
  if let Some(error) = query.error.as_deref() {
    return Err(bad_request_for(
      login_path,
      &format!("{provider} hat die Anmeldung abgebrochen ({error})."),
    ));
  }
  if query.code.as_deref().filter(|code| !code.is_empty()).is_none() {
    return Err(bad_request_for(
      login_path,
      &format!("Es fehlt der Code von {provider}."),
    ));
  }
  Ok(state)
}

/// The response after any login: session cookie, drop the state cookie, back
/// to `next`.
fn finish_login(config: &Config, session: &Session, next: &str) -> Response {
  let signed = fling_protocol::sign_session(&config.session_key, session);
  let secure = config.secure_cookies();
  let mut response = Redirect::to(&safe_next(Some(next))).into_response();
  response
    .headers_mut()
    .append(SET_COOKIE, set_cookie(SESSION_COOKIE, &signed, SESSION_TTL, secure));
  response
    .headers_mut()
    .append(SET_COOKIE, delete_cookie(STATE_COOKIE, secure));
  response
}

/// A login resolved to a session: an account (`u:<id>`) when storage is
/// configured, otherwise the stateless legacy provider subject.
async fn finish_provider_login(
  config: &Config,
  provider: Provider,
  provider_id: String,
  provider_login: String,
  next: &str,
) -> Response {
  if config.accounts.accounts_enabled() {
    match config
      .accounts
      .login_account(provider, provider_id, provider_login)
      .await
    {
      Ok(account) => {
        return finish_login(
          config,
          &account_session(account.id, &account.login),
          next,
        );
      }
      Err(error) => {
        tracing::warn!("login: cannot store/find the account: {error}");
        return internal_error();
      }
    }
  }
  let session = match provider {
    Provider::GitHub => {
      let id = provider_id.parse::<u64>().unwrap_or(0);
      user_session(id, &provider_login)
    }
    Provider::Lichess => lichess_session(&provider_id, &provider_login),
  };
  finish_login(config, &session, next)
}

/// The linking callback has to belong to the account that started it.
fn linking_account_matches(auth: &Auth, headers: &HeaderMap, state: &OauthState) -> bool {
  match state.a {
    None => true,
    Some(account_id) => {
      auth.session(headers).and_then(|session| session.account_id()) == Some(account_id)
    }
  }
}

/// Redirect back to the account page (or `next`) after a link attempt, with a
/// short `notice`/`error` query parameter the page renders.
fn redirect_after_link(
  config: &Config,
  next: &str,
  notice: Option<&str>,
  error: Option<&str>,
) -> Response {
  let mut target = safe_next(Some(next));
  let parameter = match (notice, error) {
    (_, Some(error)) => Some(format!("error={}", url_encode(error))),
    (Some(notice), None) => Some(format!("notice={}", url_encode(notice))),
    _ => None,
  };
  if let Some(parameter) = parameter {
    target.push(if target.contains('?') { '&' } else { '?' });
    target.push_str(&parameter);
  }
  let mut response = Redirect::to(&target).into_response();
  response
    .headers_mut()
    .append(SET_COOKIE, delete_cookie(STATE_COOKIE, config.secure_cookies()));
  response
}

async fn link_provider_result(
  config: &Config,
  account_id: u64,
  provider: Provider,
  provider_id: String,
  provider_login: String,
  next: &str,
) -> Response {
  match config
    .accounts
    .link_connection(account_id, provider, provider_id, provider_login)
    .await
  {
    Ok(LinkOutcome::Linked | LinkOutcome::AlreadyLinkedHere) => {
      redirect_after_link(config, next, Some("linked"), None)
    }
    Ok(LinkOutcome::ProviderInUse) => {
      redirect_after_link(config, next, None, Some("provider_in_use"))
    }
    Ok(LinkOutcome::LinkedToOtherAccount) => {
      redirect_after_link(config, next, None, Some("linked_elsewhere"))
    }
    Ok(LinkOutcome::AccountNotFound) => {
      redirect_after_link(config, next, None, Some("account_missing"))
    }
    Err(error) => {
      tracing::warn!("login: cannot link provider: {error}");
      internal_error()
    }
  }
}

/// `GET /auth/github/callback`: code -> token -> user + verified e-mails ->
/// session (or link to the logged-in account). Everybody who can log in with
/// GitHub gets a session; what they may open is up to the pages.
async fn callback(
  State(auth): State<Auth>,
  Query(query): Query<CallbackQuery>,
  headers: HeaderMap,
) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let Some(github) = config.github.as_ref() else {
    return provider_not_configured(
      "GitHub",
      "GITHUB_CLIENT_ID und GITHUB_CLIENT_SECRET",
    );
  };
  let state = match checked_state(
    config,
    &query,
    &headers,
    "GitHub",
    "/auth/github/login",
  ) {
    Ok(state) => state,
    Err(response) => return response,
  };
  if !linking_account_matches(&auth, &headers, &state) {
    return bad_request_for(
      "/auth/github/login",
      "Bitte zuerst mit dem richtigen Konto anmelden.",
    );
  }
  let code = query.code.as_deref().unwrap_or_default();

  let token = match github.oauth.exchange_code(code.to_string()).await {
    Ok(token) => token,
    Err(error) => {
      tracing::warn!("login: GitHub token exchange failed: {error}");
      return upstream_error("GitHub", "/auth/github/login");
    }
  };
  // the token is only used for these two requests and then dropped
  let user = match github.oauth.user(token.clone()).await {
    Ok(user) => user,
    Err(error) => {
      tracing::warn!("login: cannot read the GitHub user: {error}");
      return upstream_error("GitHub", "/auth/github/login");
    }
  };
  let emails = match github.oauth.emails(token.clone()).await {
    Ok(emails) => emails,
    Err(error) => {
      tracing::warn!("login: cannot read the GitHub e-mails: {error}");
      return upstream_error("GitHub", "/auth/github/login");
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
  tracing::info!("login: {} (github {})", user.login, user.id);

  if let Some(account_id) = state.a {
    if !config.accounts.accounts_enabled() {
      return storage_not_configured();
    }
    return link_provider_result(
      config,
      account_id,
      Provider::GitHub,
      user.id.to_string(),
      user.login.clone(),
      &state.n,
    )
    .await;
  }
  finish_provider_login(
    config,
    Provider::GitHub,
    user.id.to_string(),
    user.login.clone(),
    &state.n,
  )
  .await
}

/// `GET /auth/lichess/callback`: state + PKCE verifier -> token -> account ->
/// session (or link to the logged-in account). Lichess logins are players
/// only; they have no GitHub id, so the admin backend never accepts them.
async fn lichess_callback(
  State(auth): State<Auth>,
  Query(query): Query<CallbackQuery>,
  headers: HeaderMap,
) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  let Some(lichess) = config.lichess.as_ref() else {
    return provider_not_configured("Lichess", LICHESS_CLIENT_ID_ENV);
  };
  let state = match checked_state(
    config,
    &query,
    &headers,
    "Lichess",
    "/auth/lichess/login",
  ) {
    Ok(state) => state,
    Err(response) => return response,
  };
  if !linking_account_matches(&auth, &headers, &state) {
    return bad_request_for(
      "/auth/lichess/login",
      "Bitte zuerst mit dem richtigen Konto anmelden.",
    );
  }
  let Some(verifier) = state.v.as_deref().filter(|verifier| !verifier.is_empty()) else {
    return bad_request_for(
      "/auth/lichess/login",
      "Der Anmeldeversuch gehört nicht zu einem Lichess-Login.",
    );
  };
  let code = query.code.as_deref().unwrap_or_default();

  let token = match lichess.oauth.exchange_code(code.to_string(), verifier.to_string()).await {
    Ok(token) => token,
    Err(error) => {
      tracing::warn!("login: Lichess token exchange failed: {error}");
      return upstream_error("Lichess", "/auth/lichess/login");
    }
  };
  let user = match lichess.oauth.user(token.clone()).await {
    Ok(user) => user,
    Err(error) => {
      tracing::warn!("login: cannot read the Lichess user: {error}");
      return upstream_error("Lichess", "/auth/lichess/login");
    }
  };
  drop(token);
  tracing::info!("login: {} (lichess {})", user.username, user.id);

  if let Some(account_id) = state.a {
    if !config.accounts.accounts_enabled() {
      return storage_not_configured();
    }
    return link_provider_result(
      config,
      account_id,
      Provider::Lichess,
      user.id.clone(),
      user.username.clone(),
      &state.n,
    )
    .await;
  }
  finish_provider_login(
    config,
    Provider::Lichess,
    user.id.clone(),
    user.username.clone(),
    &state.n,
  )
  .await
}

/* ------------------------------------------------------------------ *
 * account area (JSON for /account.html)
 * ------------------------------------------------------------------ */

fn account_json(config: &Config, account: &AccountView) -> serde_json::Value {
  let connections: Vec<serde_json::Value> = account
    .connections
    .iter()
    .map(|connection| {
      serde_json::json!({
        "id": connection.id,
        "provider": connection.provider.as_str(),
        "providerId": connection.provider_id,
        "login": connection.login,
        "createdAt": connection.created_at,
      })
    })
    .collect();
  let mut providers: Vec<&str> = Vec::new();
  if config.github_enabled() {
    providers.push(Provider::GitHub.as_str());
  }
  if config.lichess_enabled() {
    providers.push(Provider::Lichess.as_str());
  }
  serde_json::json!({
    "id": account.id,
    "login": account.login,
    "createdAt": account.created_at,
    "connections": connections,
    "providers": providers,
  })
}

fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
  (
    status,
    axum::Json(serde_json::json!({ "error": code, "message": message })),
  )
    .into_response()
}

fn storage_not_configured_json() -> Response {
  json_error(
    StatusCode::SERVICE_UNAVAILABLE,
    "storage_not_configured",
    "Account storage is not configured (DATABASE_URL missing).",
  )
}

async fn account_info(State(auth): State<Auth>, headers: HeaderMap) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  if !config.accounts.accounts_enabled() {
    return storage_not_configured_json();
  }
  let Some(session) = auth.session(&headers) else {
    return json_error(StatusCode::UNAUTHORIZED, "not_logged_in", "Please sign in first.");
  };
  let Some(account_id) = session.account_id() else {
    return json_error(
      StatusCode::UNAUTHORIZED,
      "relogin_required",
      "Please sign in again to manage your account.",
    );
  };
  match config.accounts.account(account_id).await {
    Ok(Some(account)) => axum::Json(account_json(config, &account)).into_response(),
    Ok(None) => {
      let mut response = json_error(
        StatusCode::UNAUTHORIZED,
        "not_logged_in",
        "This account no longer exists.",
      );
      response
        .headers_mut()
        .append(SET_COOKIE, delete_cookie(SESSION_COOKIE, config.secure_cookies()));
      response
    }
    Err(error) => {
      tracing::warn!("account: cannot load account {account_id}: {error}");
      json_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "Could not load the account.",
      )
    }
  }
}

#[derive(Deserialize)]
struct UnlinkRequest {
  connection_id: i64,
}

async fn account_unlink(
  State(auth): State<Auth>,
  headers: HeaderMap,
  axum::Json(request): axum::Json<UnlinkRequest>,
) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  if !config.accounts.accounts_enabled() {
    return storage_not_configured_json();
  }
  let Some(session) = auth.session(&headers) else {
    return json_error(StatusCode::UNAUTHORIZED, "not_logged_in", "Please sign in first.");
  };
  let Some(account_id) = session.account_id() else {
    return json_error(
      StatusCode::UNAUTHORIZED,
      "relogin_required",
      "Please sign in again to manage your account.",
    );
  };
  match config
    .accounts
    .unlink_connection(account_id, request.connection_id)
    .await
  {
    Ok(UnlinkOutcome::Done(account)) => {
      // the display login may have moved to another connection; refresh the
      // session token so the game/matchmaker see the same name, too
      let session = account_session(account.id, &account.login);
      let signed = fling_protocol::sign_session(&config.session_key, &session);
      let mut response = axum::Json(account_json(config, &account)).into_response();
      response.headers_mut().append(
        SET_COOKIE,
        set_cookie(
          SESSION_COOKIE,
          &signed,
          SESSION_TTL,
          config.secure_cookies(),
        ),
      );
      response
    }
    Ok(UnlinkOutcome::LastConnection) => json_error(
      StatusCode::CONFLICT,
      "last_connection",
      "At least one connection must remain.",
    ),
    Ok(UnlinkOutcome::NotFound) => json_error(
      StatusCode::NOT_FOUND,
      "connection_not_found",
      "That connection does not exist on this account.",
    ),
    Err(error) => {
      tracing::warn!("account: cannot unlink connection of {account_id}: {error}");
      json_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "Could not remove the connection.",
      )
    }
  }
}

async fn account_delete(State(auth): State<Auth>, headers: HeaderMap) -> Response {
  let Some(config) = auth.config() else {
    return not_configured();
  };
  if !config.accounts.accounts_enabled() {
    return storage_not_configured_json();
  }
  let Some(session) = auth.session(&headers) else {
    return json_error(StatusCode::UNAUTHORIZED, "not_logged_in", "Please sign in first.");
  };
  let Some(account_id) = session.account_id() else {
    return json_error(
      StatusCode::UNAUTHORIZED,
      "relogin_required",
      "Please sign in again to manage your account.",
    );
  };
  match config.accounts.delete_account(account_id).await {
    Ok(DeleteOutcome::Deleted) => {
      let mut response = axum::Json(serde_json::json!({ "ok": true })).into_response();
      response
        .headers_mut()
        .append(SET_COOKIE, delete_cookie(SESSION_COOKIE, config.secure_cookies()));
      response
    }
    Ok(DeleteOutcome::NotFound) => {
      let mut response = json_error(
        StatusCode::NOT_FOUND,
        "not_found",
        "This account no longer exists.",
      );
      response
        .headers_mut()
        .append(SET_COOKIE, delete_cookie(SESSION_COOKIE, config.secure_cookies()));
      response
    }
    Err(error) => {
      tracing::warn!("account: cannot delete account {account_id}: {error}");
      json_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "Could not delete the account.",
      )
    }
  }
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
       (GITHUB_CLIENT_ID/GITHUB_CLIENT_SECRET und LICHESS_CLIENT_ID fehlen).</p>",
    )),
  )
    .into_response()
}

fn provider_not_configured(provider: &str, names: &str) -> Response {
  (
    StatusCode::SERVICE_UNAVAILABLE,
    Html(bare_page(
      "Anmeldung nicht eingerichtet",
      &format!(
        "<p>Für diese Installation ist der {provider}-Login nicht konfiguriert \
         ({names} fehlen).</p>"
      ),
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

fn bad_request_for(login_path: &str, message: &str) -> Response {
  (
    StatusCode::BAD_REQUEST,
    Html(bare_page(
      "Anmeldung fehlgeschlagen",
      &format!(
        "<p>{}</p><p><a href=\"{login_path}\">Nochmal anmelden</a></p>",
        crate::html::escape(message)
      ),
    )),
  )
    .into_response()
}

fn upstream_error(provider: &str, login_path: &str) -> Response {
  (
    StatusCode::BAD_GATEWAY,
    Html(bare_page(
      &format!("{provider} antwortet nicht"),
      &format!(
        "<p>Die Anmeldung konnte nicht abgeschlossen werden. Bitte später noch einmal versuchen.</p>\
         <p><a href=\"{login_path}\">Nochmal anmelden</a></p>"
      ),
    )),
  )
    .into_response()
}

fn internal_error() -> Response {
  (
    StatusCode::INTERNAL_SERVER_ERROR,
    Html(bare_page(
      "Anmeldung fehlgeschlagen",
      "<p>Die Anmeldung konnte nicht vorbereitet werden.</p>\
       <p><a href=\"/\">Zurück</a></p>",
    )),
  )
    .into_response()
}

fn storage_not_configured() -> Response {
  (
    StatusCode::SERVICE_UNAVAILABLE,
    Html(bare_page(
      "Kontobereich nicht eingerichtet",
      "<p>Für Konten und Verknüpfungen fehlt <code>DATABASE_URL</code>.</p>\
       <p><a href=\"/\">Zurück</a></p>",
    )),
  )
    .into_response()
}

/* ------------------------------------------------------------------ *
 * tests
 * ------------------------------------------------------------------ */

/// No rights list at all: the server runs without `DATABASE_URL`, so a verified
/// address binds nothing.
#[derive(Default)]
pub struct NoAccounts;

impl Accounts for NoAccounts {
  fn bind_emails(&self, _id: u64, _login: String, _emails: Vec<String>) -> Answer<bool> {
    Box::pin(async { Ok(false) })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use base64::engine::general_purpose::URL_SAFE_NO_PAD;
  use base64::Engine as _;

  /// The same keys `Auth::for_tests` uses.
  fn secrets() -> Keys {
    Keys::from_secrets(b"session-secret", None)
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
  fn a_signed_user_session_is_read_from_the_cookie() {
    let auth = Auth::for_tests("https://admin.test", None, None);
    let value = auth
      .signed_session(&user_session(4711, "chef"))
      .expect("signed");
    let request = headers(&[(COOKIE, &format!("{SESSION_COOKIE}={value}"))]);
    let session = auth.session(&request).expect("session");
    assert_eq!(session.github_id(), Some(4711));
    assert_eq!(session.display_name(), "chef");
    // another browser has no cookie, and a broken one is nothing at all
    assert!(auth.session(&HeaderMap::new()).is_none());
    let broken = headers(&[(COOKIE, &format!("{SESSION_COOKIE}=quatsch"))]);
    assert!(auth.session(&broken).is_none());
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
    let key = secrets().oauth_state().to_vec();
    let now = now_secs();
    let state = new_state(&key, "/admin", now);
    let parsed = verify_state(&key, Some(&state), &state, now).expect("valid state");
    assert_eq!(parsed.n, "/admin");
    // other cookie, other query, no cookie at all
    let other = new_state(&key, "/", now);
    assert!(verify_state(&key, Some(&state), &other, now).is_none());
    assert!(verify_state(&key, None, &state, now).is_none());
    assert!(verify_state(&key, Some(&state), "", now).is_none());
    // foreign signature
    assert!(verify_state(b"other", Some(&state), &state, now).is_none());
    // expired
    assert!(verify_state(&key, Some(&state), &state, now + STATE_TTL + 1).is_none());
    // a state signed with another purpose's key is nothing
    assert!(verify_state(&secrets().session(), Some(&state), &state, now).is_none());
  }

  #[test]
  fn state_cannot_be_resigned_without_the_secret() {
    let key = secrets().oauth_state().to_vec();
    let now = now_secs();
    let state = new_state(&key, "/", now);
    let (_, signature) = state.split_once('.').unwrap();
    let forged = OauthState {
      r: measure::random_hex(16),
      n: "//evil.com".to_string(),
      e: now + STATE_TTL,
      v: None,
      a: None,
    };
    let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
    let forged = format!("{forged_payload}.{signature}");
    assert!(verify_state(&key, Some(&forged), &forged, now).is_none());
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
    let session =
      fling_protocol::verify_session(secrets().session(), value).expect("signed session");
    assert_eq!(session.github_id(), Some(7));
    assert_eq!(session.login.as_deref(), Some("chef"));
    assert_eq!(session.k, fling_protocol::USER_KIND);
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
      state_headers(&new_state(&secrets().oauth_state().to_vec(), "/", now_secs())),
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

  /* ---------------------------------------------------------------- *
   * lichess + /auth/me
   * ---------------------------------------------------------------- */

  fn fake_lichess(id: &str, username: &str) -> Arc<FakeLichess> {
    Arc::new(FakeLichess {
      token: Some("li-token".to_string()),
      me: Some(LichessUser {
        id: id.to_string(),
        username: username.to_string(),
      }),
      ..FakeLichess::default()
    })
  }

  async fn start_lichess_login(auth: &Auth, next: &str) -> (String, String) {
    let response = lichess_login(
      State(auth.clone()),
      Query(LoginQuery {
        next: Some(next.to_string()),
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"]
      .to_str()
      .expect("location")
      .to_string();
    let state = state_from(&response);
    (state, location)
  }

  #[tokio::test]
  async fn lichess_login_redirects_with_pkce_and_keeps_the_verifier_signed() {
    let auth = Auth::for_tests_lichess(
      "https://fling-chess.rcbnet.work",
      fake_lichess("player_1", "Player_1"),
      None,
    );
    let (state, location) = start_lichess_login(&auth, "/online?x=1").await;
    assert!(location.starts_with("https://lichess.org/oauth?"));
    assert!(location.contains("response_type=code"));
    assert!(location.contains("client_id=lichess-client"));
    assert!(location.contains(
      "redirect_uri=https%3A%2F%2Ffling-chess.rcbnet.work%2Fauth%2Flichess%2Fcallback"
    ));
    assert!(location.contains("code_challenge_method=S256"));
    assert!(location.contains("code_challenge="));

    let parsed = verify_state(
      &secrets().oauth_state().to_vec(),
      Some(&state),
      &state,
      now_secs(),
    )
    .expect("state");
    assert_eq!(parsed.n, "/online?x=1");
    let verifier = parsed.v.expect("PKCE verifier");
    assert!(location.contains(&format!("code_challenge={}", lichess::code_challenge(&verifier))));
    // the verifier stays out of the browser URL; only the challenge is there
    assert!(!location.contains(&verifier));
  }

  #[tokio::test]
  async fn the_lichess_callback_exchanges_the_verifier_and_creates_a_session() {
    let fake = fake_lichess("player_1", "Player_1");
    let auth = Auth::for_tests_lichess("https://admin.test", fake.clone(), None);
    let (state, _) = start_lichess_login(&auth, "/").await;
    let verifier = verify_state(
      &secrets().oauth_state().to_vec(),
      Some(&state),
      &state,
      now_secs(),
    )
    .unwrap()
    .v
    .expect("verifier");
    let response = lichess_callback(
      State(auth),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(state.clone()),
        error: None,
      }),
      state_headers(&state),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/");
    assert_eq!(
      fake.seen.lock().unwrap().clone(),
      Some(("code".to_string(), verifier))
    );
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
    let value = session_cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    let session =
      fling_protocol::verify_session(secrets().session(), value).expect("signed session");
    assert_eq!(session.sub, "li:player_1");
    assert_eq!(session.login.as_deref(), Some("Player_1"));
    assert_eq!(session.github_id(), None);
    assert_eq!(session.provider(), Some(Provider::Lichess));
    assert!(cookies
      .iter()
      .any(|cookie| cookie.starts_with(STATE_COOKIE) && cookie.contains("Max-Age=0")));
  }

  #[tokio::test]
  async fn a_github_state_cannot_finish_a_lichess_login() {
    let fake = fake_lichess("player_1", "Player_1");
    let auth = Auth::for_tests_lichess("https://admin.test", fake.clone(), None);
    // signed state without a PKCE verifier
    let state = new_state(&secrets().oauth_state().to_vec(), "/", now_secs());
    let response = lichess_callback(
      State(auth),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(state.clone()),
        error: None,
      }),
      state_headers(&state),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(fake.seen.lock().unwrap().is_none());
  }

  #[tokio::test]
  async fn me_tells_the_browser_who_it_is_and_which_providers_work() {
    let auth = Auth::for_tests_lichess(
      "https://admin.test",
      fake_lichess("player_1", "Player_1"),
      None,
    );
    let response = me(State(auth.clone()), HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
      &axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(body["loggedIn"], false);
    assert_eq!(body["providers"], serde_json::json!(["lichess"]));

    let session = fling_protocol::lichess_session("player_1", "Player_1");
    let token = auth.signed_session(&session).expect("signed");
    let headers = headers(&[(COOKIE, &format!("{SESSION_COOKIE}={token}"))]);
    let response = me(State(auth), headers).await;
    let body: serde_json::Value = serde_json::from_slice(
      &axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(body["loggedIn"], true);
    assert_eq!(body["provider"], "lichess");
    assert_eq!(body["login"], "Player_1");
    assert_eq!(body["sub"], "li:player_1");
    assert_eq!(body["token"], token.as_str());
  }

  #[tokio::test]
  async fn me_without_a_configured_login_is_simply_a_guest() {
    let response = me(State(Auth::unconfigured()), HeaderMap::new()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
      &axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(body["loggedIn"], false);
    assert_eq!(body["providers"], serde_json::json!([]));
  }

  /* ---------------------------------------------------------------- *
   * persistent accounts (in-memory stand-in for the database)
   * ---------------------------------------------------------------- */

  struct FakeAccount {
    view: AccountView,
    deleted: bool,
  }

  #[derive(Default)]
  struct FakeState {
    next_account: u64,
    next_connection: i64,
    accounts: Vec<FakeAccount>,
  }

  #[derive(Clone, Default)]
  struct FakeAccounts {
    state: Arc<std::sync::Mutex<FakeState>>,
  }

  impl Accounts for FakeAccounts {
    fn bind_emails(&self, _id: u64, _login: String, _emails: Vec<String>) -> Answer<bool> {
      Box::pin(async { Ok(false) })
    }

    fn accounts_enabled(&self) -> bool {
      true
    }

    fn login_account(
      &self,
      provider: Provider,
      provider_id: String,
      login: String,
    ) -> Answer<LoginAccount> {
      let state = self.state.clone();
      Box::pin(async move {
        let mut state = state.lock().unwrap();
        for account in state.accounts.iter_mut() {
          if account.deleted {
            continue;
          }
          if let Some(connection) = account
            .view
            .connections
            .iter_mut()
            .find(|c| c.provider == provider && c.provider_id == provider_id)
          {
            connection.login = login.clone();
            account.view.login = login.clone();
            return Ok(LoginAccount {
              id: account.view.id,
              login,
            });
          }
        }
        state.next_account += 1;
        state.next_connection += 1;
        let id = state.next_account;
        let connection_id = state.next_connection;
        let created = now_secs();
        state.accounts.push(FakeAccount {
          view: AccountView {
            id,
            login: login.clone(),
            created_at: created,
            connections: vec![ConnectionView {
              id: connection_id,
              provider,
              provider_id,
              login: login.clone(),
              created_at: created,
            }],
          },
          deleted: false,
        });
        Ok(LoginAccount { id, login })
      })
    }

    fn link_connection(
      &self,
      account_id: u64,
      provider: Provider,
      provider_id: String,
      login: String,
    ) -> Answer<LinkOutcome> {
      let state = self.state.clone();
      Box::pin(async move {
        let mut state = state.lock().unwrap();
        let Some(index) = state
          .accounts
          .iter()
          .position(|account| account.view.id == account_id && !account.deleted)
        else {
          return Ok(LinkOutcome::AccountNotFound);
        };
        if state.accounts.iter().any(|other| {
          !other.deleted
            && other.view.id != account_id
            && other
              .view
              .connections
              .iter()
              .any(|c| c.provider == provider && c.provider_id == provider_id)
        }) {
          return Ok(LinkOutcome::LinkedToOtherAccount);
        }
        if state.accounts[index]
          .view
          .connections
          .iter()
          .any(|c| c.provider == provider && c.provider_id == provider_id)
        {
          return Ok(LinkOutcome::AlreadyLinkedHere);
        }
        if state.accounts[index]
          .view
          .connections
          .iter()
          .any(|c| c.provider == provider)
        {
          return Ok(LinkOutcome::ProviderInUse);
        }
        state.next_connection += 1;
        let connection_id = state.next_connection;
        state.accounts[index].view.connections.push(ConnectionView {
          id: connection_id,
          provider,
          provider_id,
          login,
          created_at: now_secs(),
        });
        Ok(LinkOutcome::Linked)
      })
    }

    fn account(&self, account_id: u64) -> Answer<Option<AccountView>> {
      let state = self.state.clone();
      Box::pin(async move {
        let state = state.lock().unwrap();
        Ok(
          state
            .accounts
            .iter()
            .find(|account| account.view.id == account_id && !account.deleted)
            .map(|account| account.view.clone()),
        )
      })
    }

    fn unlink_connection(
      &self,
      account_id: u64,
      connection_id: i64,
    ) -> Answer<UnlinkOutcome> {
      let state = self.state.clone();
      Box::pin(async move {
        let mut state = state.lock().unwrap();
        let Some(account) = state
          .accounts
          .iter_mut()
          .find(|account| account.view.id == account_id && !account.deleted)
        else {
          return Ok(UnlinkOutcome::NotFound);
        };
        let Some(index) = account
          .view
          .connections
          .iter()
          .position(|connection| connection.id == connection_id)
        else {
          return Ok(UnlinkOutcome::NotFound);
        };
        if account.view.connections.len() <= 1 {
          return Ok(UnlinkOutcome::LastConnection);
        }
        let removed_login = account.view.connections[index].login.clone();
        account.view.connections.remove(index);
        if account.view.login == removed_login
          || !account
            .view
            .connections
            .iter()
            .any(|connection| connection.login == account.view.login)
        {
          account.view.login = account.view.connections[0].login.clone();
        }
        Ok(UnlinkOutcome::Done(account.view.clone()))
      })
    }

    fn delete_account(&self, account_id: u64) -> Answer<DeleteOutcome> {
      let state = self.state.clone();
      Box::pin(async move {
        let mut state = state.lock().unwrap();
        let Some(account) = state
          .accounts
          .iter_mut()
          .find(|account| account.view.id == account_id && !account.deleted)
        else {
          return Ok(DeleteOutcome::NotFound);
        };
        account.deleted = true;
        account.view.connections.clear();
        Ok(DeleteOutcome::Deleted)
      })
    }
  }

  fn session_cookie_of(response: &Response) -> String {
    response
      .headers()
      .get_all(SET_COOKIE)
      .iter()
      .filter_map(|value| value.to_str().ok())
      .find(|value| value.starts_with(SESSION_COOKIE))
      .expect("session cookie")
      .split(';')
      .next()
      .unwrap()
      .split_once('=')
      .unwrap()
      .1
      .to_string()
  }

  fn session_headers(token: &str) -> HeaderMap {
    headers(&[(COOKIE, &format!("{SESSION_COOKIE}={token}"))])
  }

  async fn json_body(response: Response) -> serde_json::Value {
    serde_json::from_slice(
      &axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap(),
    )
    .unwrap()
  }

  fn account_auth(
    accounts: &FakeAccounts,
    github: u64,
    github_login: &str,
    lichess_id: &str,
    lichess_login: &str,
  ) -> Auth {
    Auth::for_tests_providers(
      "https://admin.test",
      Some(fake_github(github, github_login, &[])),
      Some(fake_lichess(lichess_id, lichess_login)),
      Some(Arc::new(accounts.clone())),
    )
  }

  #[tokio::test]
  async fn logins_go_to_a_persistent_account_and_keep_its_id() {
    let accounts = FakeAccounts::default();
    let auth = account_auth(&accounts, 7, "chef", "li1", "LiChef");

    let state = start_login(&auth, "/").await;
    let response = finish_login(&auth, &state).await;
    let token = session_cookie_of(&response);
    let session =
      fling_protocol::verify_session(secrets().session(), &token).expect("session");
    assert_eq!(session.sub, "u:1");
    assert_eq!(session.account_id(), Some(1));
    assert_eq!(session.login.as_deref(), Some("chef"));

    // logging in again with the same GitHub identity reuses the account
    let state = start_login(&auth, "/").await;
    let response = finish_login(&auth, &state).await;
    let again = session_cookie_of(&response);
    let session =
      fling_protocol::verify_session(secrets().session(), &again).expect("session");
    assert_eq!(session.account_id(), Some(1));
    assert_eq!(accounts.state.lock().unwrap().accounts.len(), 1);

    let response = me(State(auth.clone()), session_headers(&token)).await;
    let body = json_body(response).await;
    assert_eq!(body["loggedIn"], true);
    assert_eq!(body["login"], "chef");
    assert_eq!(body["accounts"], true);
    assert_eq!(body["providers"], serde_json::json!(["github", "lichess"]));

    let response = account_info(State(auth), session_headers(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["id"], 1);
    assert_eq!(body["login"], "chef");
    assert_eq!(body["connections"].as_array().unwrap().len(), 1);
    assert_eq!(body["connections"][0]["provider"], "github");
    assert_eq!(body["connections"][0]["login"], "chef");
  }

  #[tokio::test]
  async fn an_account_can_link_and_unlink_another_provider() {
    let accounts = FakeAccounts::default();
    let auth = account_auth(&accounts, 7, "chef", "li1", "LiChef");
    let state = start_login(&auth, "/").await;
    let response = finish_login(&auth, &state).await;
    let token = session_cookie_of(&response);

    let response = lichess_link(
      State(auth.clone()),
      Query(LoginQuery {
        next: Some("/account.html".to_string()),
      }),
      session_headers(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"].to_str().unwrap().to_string();
    assert!(location.starts_with("https://lichess.org/oauth?"));
    let oauth_state = state_from(&response);
    let cookie = format!("{SESSION_COOKIE}={token}; {STATE_COOKIE}={oauth_state}");
    let response = lichess_callback(
      State(auth.clone()),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(oauth_state.clone()),
        error: None,
      }),
      headers(&[(COOKIE, &cookie)]),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/account.html?notice=linked");

    let body = json_body(account_info(State(auth.clone()), session_headers(&token)).await).await;
    let connections = body["connections"].as_array().unwrap();
    assert_eq!(connections.len(), 2);
    let github_id = connections
      .iter()
      .find(|connection| connection["provider"] == "github")
      .unwrap()["id"]
      .as_i64()
      .unwrap();
    let lichess_id = connections
      .iter()
      .find(|connection| connection["provider"] == "lichess")
      .unwrap()["id"]
      .as_i64()
      .unwrap();

    // removing one of two works and leaves the Lichess login as display name
    let response = account_unlink(
      State(auth.clone()),
      session_headers(&token),
      axum::Json(UnlinkRequest {
        connection_id: github_id,
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["connections"].as_array().unwrap().len(), 1);
    assert_eq!(body["connections"][0]["provider"], "lichess");
    assert_eq!(body["login"], "LiChef");

    // the last connection cannot be removed
    let response = account_unlink(
      State(auth.clone()),
      session_headers(&token),
      axum::Json(UnlinkRequest {
        connection_id: lichess_id,
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = json_body(response).await;
    assert_eq!(body["error"], "last_connection");
    let body = json_body(account_info(State(auth), session_headers(&token)).await).await;
    assert_eq!(body["connections"].as_array().unwrap().len(), 1);
  }

  #[tokio::test]
  async fn linking_a_login_of_another_account_is_refused() {
    let accounts = FakeAccounts::default();
    let other = accounts
      .login_account(Provider::Lichess, "li1".to_string(), "Other".to_string())
      .await
      .expect("other account");
    let auth = account_auth(&accounts, 7, "chef", "li1", "LiChef");
    let state = start_login(&auth, "/").await;
    let response = finish_login(&auth, &state).await;
    let token = session_cookie_of(&response);
    assert_ne!(
      fling_protocol::verify_session(secrets().session(), &token)
        .unwrap()
        .account_id(),
      Some(other.id)
    );

    let response = lichess_link(
      State(auth.clone()),
      Query(LoginQuery {
        next: Some("/account.html".to_string()),
      }),
      session_headers(&token),
    )
    .await;
    let oauth_state = state_from(&response);
    let cookie = format!("{SESSION_COOKIE}={token}; {STATE_COOKIE}={oauth_state}");
    let response = lichess_callback(
      State(auth),
      Query(CallbackQuery {
        code: Some("code".to_string()),
        state: Some(oauth_state.clone()),
        error: None,
      }),
      headers(&[(COOKIE, &cookie)]),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
      response.headers()["location"],
      "/account.html?error=linked_elsewhere"
    );
  }

  #[tokio::test]
  async fn deleting_an_account_removes_connections_and_logs_it_out() {
    let accounts = FakeAccounts::default();
    let auth = account_auth(&accounts, 7, "chef", "li1", "LiChef");
    let state = start_login(&auth, "/").await;
    let response = finish_login(&auth, &state).await;
    let token = session_cookie_of(&response);

    let response = account_delete(State(auth.clone()), session_headers(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response
      .headers()
      .get_all(SET_COOKIE)
      .iter()
      .any(|value| value.to_str().unwrap().contains("Max-Age=0")));
    assert_eq!(json_body(response).await["ok"], true);
    let state = accounts.state.lock().unwrap();
    assert!(state.accounts[0].deleted);
    assert!(state.accounts[0].view.connections.is_empty());
    drop(state);

    // the old cookie no longer means a login
    let response = me(State(auth.clone()), session_headers(&token)).await;
    let body = json_body(response).await;
    assert_eq!(body["loggedIn"], false);

    // logging in again with the same GitHub identity starts a new account
    let state = start_login(&auth, "/").await;
    let response = finish_login(&auth, &state).await;
    let fresh = session_cookie_of(&response);
    let session =
      fling_protocol::verify_session(secrets().session(), &fresh).expect("session");
    assert_eq!(session.account_id(), Some(2));
  }

  #[tokio::test]
  async fn the_account_area_needs_an_account_session() {
    let accounts = FakeAccounts::default();
    let auth = account_auth(&accounts, 7, "chef", "li1", "LiChef");
    let legacy = auth
      .signed_session(&user_session(7, "chef"))
      .expect("signed");
    let response = account_info(State(auth), session_headers(&legacy)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(json_body(response).await["error"], "relogin_required");
  }
}
