//! Admin backend served by this server itself, under `/admin`.
//!
//! It does not log anybody in — that is [`crate::auth`], which everybody uses.
//! Here only the rights are checked: [`require_admin`] turns a session into a
//! 302 to the login or a 403 and hands the verified session to the pages.
//!
//! Every area is a module with its own `router()`, stitched together in
//! [`router`]: [`invites`], [`measurements`], [`admins`]. A new area is
//! `server/src/admin/<area>.rs` with a `pub fn router() -> Router<Admin>`, one
//! `mod <area>;` above and one `.merge(<area>::router())` — login, session,
//! 503/CSRF guard and layout come from here and from `crate::html`.
//!
//! The data lives in PostgreSQL ([`crate::db`]); without `DATABASE_URL` there
//! is nothing to administer and every page answers 503.

mod admins;
mod invites;
mod keys;
mod measurements;

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;

use crate::auth::{self, Auth, Session};
use crate::db::Db;
use crate::env;
use crate::html;
use fling_protocol::Keys;

/* ------------------------------------------------------------------ *
 * configuration
 * ------------------------------------------------------------------ */

/// What the admin pages themselves need. The login has its own config in
/// [`crate::auth`]; nothing here can switch the backend off, only the login can.
pub struct Config {
  /// `ADMIN_GITHUB_IDS`: removable neither here nor in the UI.
  pub bootstrap: Vec<u64>,
  /// The `"invite"` key of `INVITE_SECRET`, only needed for minting invites.
  pub invite_key: Option<Vec<u8>>,
  pub link_base: String,
}

impl Config {
  fn from_env(secrets: &Keys) -> Config {
    let bootstrap = env::non_empty("ADMIN_GITHUB_IDS")
      .map(|ids| {
        ids
          .split(',')
          .filter_map(|id| match id.trim().parse::<u64>() {
            Ok(id) => Some(id),
            Err(_) => {
              tracing::warn!("ADMIN_GITHUB_IDS: '{id}' ist keine numerische GitHub-ID");
              None
            }
          })
          .collect()
      })
      .unwrap_or_default();
    Config {
      bootstrap,
      invite_key: secrets.measurement_invite().map(<[u8]>::to_vec),
      link_base: crate::measure::link_base(),
    }
  }
}

/// The admin area: the login (for sessions), the storage and the settings of
/// the pages. The database is `None` without `DATABASE_URL` — then every admin
/// route answers 503, but the game goes on.
#[derive(Clone)]
pub struct Admin {
  pub(crate) auth: Auth,
  pub(crate) db: Option<Db>,
  pub(crate) config: Arc<Config>,
}

impl Admin {
  pub fn from_env(auth: Auth, db: Option<Db>, secrets: &Keys) -> Admin {
    let base_url = auth.base_url().unwrap_or_default().to_string();
    let configured = auth.config().is_some();
    let admin = Admin::new(auth, db, Config::from_env(secrets));
    if !configured {
      // the login is missing: `auth::check` answers 503 on every route
    } else if admin.db.is_some() {
      tracing::info!(
        "admin backend: {base_url}/admin (postgres, {} bootstrap admin(s))",
        admin.config.bootstrap.len()
      );
    } else {
      tracing::warn!(
        "admin backend: DATABASE_URL is unset — /admin answers 503 ({} bootstrap admin(s))",
        admin.config.bootstrap.len()
      );
    }
    admin
  }

  pub fn new(auth: Auth, db: Option<Db>, config: Config) -> Admin {
    Admin {
      auth,
      db,
      config: Arc::new(config),
    }
  }

  pub fn config(&self) -> &Config {
    &self.config
  }

  /// `None` without `DATABASE_URL`: callers answer 503 with
  /// [`not_configured`].
  pub fn storage(&self) -> Option<&Db> {
    self.db.as_ref()
  }

  pub fn bootstrap(&self) -> &[u64] {
    &self.config.bootstrap
  }

  fn is_bootstrap(&self, id: u64) -> bool {
    self.bootstrap().contains(&id)
  }

  /// The rights check, done on **every** request: removing an admin takes
  /// effect immediately, not when the session expires.
  pub async fn is_admin(&self, id: u64) -> bool {
    if self.is_bootstrap(id) {
      return true;
    }
    let Some(db) = self.db.as_ref() else {
      return false;
    };
    match db.is_admin(id).await {
      Ok(found) => found,
      Err(error) => {
        tracing::warn!("cannot read the admin list: {error}");
        false
      }
    }
  }

  /// The GitHub id linked to an account, for the admin rights check. `None`
  /// without a database or when the account has no GitHub connection.
  async fn github_id_for_account(&self, account_id: u64) -> Option<u64> {
    let Some(db) = self.db.as_ref() else {
      return None;
    };
    match db.github_id_of_account(account_id).await {
      Ok(id) => id,
      Err(error) => {
        tracing::warn!("cannot read the GitHub connection of account {account_id}: {error}");
        None
      }
    }
  }

  /// GitHub id -> login of the stored entries, for the "wer war das" columns.
  pub async fn login_map(&self) -> HashMap<u64, String> {
    let Some(db) = self.db.as_ref() else {
      return HashMap::new();
    };
    match db.admins().await {
      Ok(entries) => entries
        .into_iter()
        .filter_map(|entry| Some((entry.github_id?, entry.login?)))
        .collect(),
      Err(error) => {
        tracing::warn!("cannot read the admin list: {error}");
        HashMap::new()
      }
    }
  }

  /// An admin for tests: a real pool, fake GitHub, a fixed base URL.
  #[cfg(test)]
  pub fn for_tests(
    db: Db,
    base_url: &str,
    bootstrap: Vec<u64>,
    github: Option<Arc<dyn auth::GitHub>>,
  ) -> Admin {
    let auth = Auth::for_tests(base_url, github, Some(Arc::new(db.clone())));
    Admin::new(auth, Some(db), test_config(bootstrap))
  }

  /// Admin pages without a configured login: everything answers 503.
  #[cfg(test)]
  pub fn unconfigured(db: Db) -> Admin {
    Admin {
      auth: Auth::unconfigured(),
      db: Some(db),
      config: Arc::new(test_config(Vec::new())),
    }
  }

  /// Admin backend without storage (`DATABASE_URL` unset).
  #[cfg(test)]
  pub fn without_storage(bootstrap: Vec<u64>) -> Admin {
    Admin {
      auth: Auth::unconfigured(),
      db: None,
      config: Arc::new(test_config(bootstrap)),
    }
  }
}

#[cfg(test)]
fn test_config(bootstrap: Vec<u64>) -> Config {
  Config {
    bootstrap,
    invite_key: Some(fling_protocol::derive_key(b"invite-secret", "invite")),
    link_base: "https://example.test/fling-chess".to_string(),
  }
}

/* ------------------------------------------------------------------ *
 * storage unavailable
 * ------------------------------------------------------------------ */

/// No `DATABASE_URL`: no admin pages and no measurement uploads. Playing and
/// `/auth` keep working, so this is a configuration state, not a crash.
pub fn not_configured() -> Response {
  (
    StatusCode::SERVICE_UNAVAILABLE,
    Html(html::bare_page(
      "Nicht eingerichtet",
      "<p>storage not configured</p>\
       <p>Ohne <code>DATABASE_URL</code> gibt es keine Verwaltung und keine \
        Mess-Uploads. Spielen geht weiter.</p>\
       <p><a href=\"/\">Zur Startseite</a></p>",
    )),
  )
    .into_response()
}

/// The database answered with an error mid-request: 503, and the reason only
/// in the log — a page never shows database internals.
pub fn storage_error(error: &str) -> Response {
  tracing::warn!("storage: {error}");
  (
    StatusCode::SERVICE_UNAVAILABLE,
    Html(html::bare_page(
      "Speicher nicht erreichbar",
      "<p>Die Datenbank hat nicht geantwortet. Bitte später erneut versuchen.</p>\
       <p><a href=\"/admin\">Zur Verwaltung</a></p>",
    )),
  )
    .into_response()
}

/* ------------------------------------------------------------------ *
 * routers
 * ------------------------------------------------------------------ */

/// Every `/admin` route, ready to be merged into the main router.
pub fn router(state: Admin) -> Router {
  Router::new()
    .route("/admin", get(index))
    .merge(invites::router())
    .merge(keys::router())
    .merge(measurements::router())
    .merge(admins::router())
    .route_layer(middleware::from_fn_with_state(state.clone(), require_admin))
    .layer(middleware::from_fn_with_state(state.clone(), guard))
    .with_state(state)
}

/// The landing page is the invite list; the nav links point straight there.
async fn index() -> Redirect {
  Redirect::to("/admin/invites")
}

/// 503 while the storage (or the login) is not set up, 403 for a POST whose
/// `Origin`/`Referer` is not `PUBLIC_BASE_URL`. The check itself lives in
/// [`crate::auth`], because `/auth/logout` needs the same one.
async fn guard(State(admin): State<Admin>, request: Request, next: Next) -> Response {
  if admin.storage().is_none() {
    return not_configured();
  }
  match auth::check(&admin.auth, &request) {
    Ok(()) => next.run(request).await,
    Err(response) => response,
  }
}

/* ------------------------------------------------------------------ *
 * RequireAdmin
 * ------------------------------------------------------------------ */

/// No session: to the login, which comes back to this page. Session without
/// admin rights: 403. The session is put into the request extensions, so the
/// handlers can show who is logged in.
pub async fn require_admin(State(admin): State<Admin>, mut request: Request, next: Next) -> Response {
  let Some(mut session) = admin.auth.session(request.headers()) else {
    let target = auth::login_url(request.uri().path());
    return Redirect::to(&target).into_response();
  };
  // Rights hang off the GitHub id behind the session: legacy sessions carry
  // it directly (`gh:<id>`), account sessions (`u:<id>`) resolve their linked
  // GitHub connection on every request, so unlinking it revokes admin access
  // immediately. Guests and Lichess-only accounts have no GitHub id.
  let github_id = if let Some(id) = session.github_id() {
    Some(id)
  } else if let Some(account_id) = session.account_id() {
    admin.github_id_for_account(account_id).await
  } else {
    None
  };
  let Some(github_id) = github_id else {
    return forbidden(&session);
  };
  if !admin.is_admin(github_id).await {
    return forbidden(&session);
  }
  // Handlers record `created_by` and own API keys by `session.github_id()`.
  session.sub = format!("gh:{github_id}");
  request.extensions_mut().insert(session);
  next.run(request).await
}

/// 403 without anything about why: the login is fine, the rights are not.
fn forbidden(session: &Session) -> Response {
  (
    axum::http::StatusCode::FORBIDDEN,
    Html(html::bare_page(
      "Kein Zugang",
      &format!(
        "<p>Das Konto <strong>{}</strong> ist für die Verwaltung nicht freigeschaltet.</p>\
         <p><a href=\"/\">Zur Startseite</a></p>",
        html::escape(session.display_name())
      ),
    )),
  )
    .into_response()
}

/* ------------------------------------------------------------------ *
 * layout
 * ------------------------------------------------------------------ */

const NAV: [html::NavItem; 3] = [
  ("measurements", "/admin/invites", "Messungen"),
  ("admins", "/admin/admins", "Admins"),
  ("keys", "/admin/keys", "Schlüssel"),
];

/// The two pages of the "Messungen" area, as a tab row below the header.
const MEASURE_TABS: [html::NavItem; 2] = [
  ("invites", "/admin/invites", "Einladungen"),
  ("measurements", "/admin/measurements", "Ergebnisse"),
];

/// A read-only value with a "Kopieren" button — invite links and API keys.
/// The button needs [`COPY_SCRIPT`] on the same page.
pub fn copy_row(value: &str) -> String {
  format!(
    "<div class=\"copyrow\"><input type=\"text\" readonly value=\"{value}\" \
     onclick=\"this.select()\"><button type=\"button\" data-copy=\"{value}\">Kopieren</button></div>",
    value = html::escape(value),
  )
}

/// The one piece of JavaScript the admin pages use: copy the value of the
/// neighbouring field and flash the label.
pub const COPY_SCRIPT: &str = "<script>\
document.querySelectorAll('[data-copy]').forEach(function (button) {\
button.addEventListener('click', function () {\
var text = button.getAttribute('data-copy');\
navigator.clipboard.writeText(text).then(function () {\
var label = button.textContent;\
button.textContent = 'Kopiert';\
setTimeout(function () { button.textContent = label; }, 1500);\
});});});\
document.querySelectorAll('[data-blind-all]').forEach(function (box) {\
box.addEventListener('change', function () {\
document.querySelectorAll('.copyrow[data-guided]').forEach(function (row) {\
var value = row.getAttribute(box.checked ? 'data-blind' : 'data-guided');\
row.querySelector('input[type=text]').value = value;\
row.querySelector('[data-copy]').setAttribute('data-copy', value);\
});});});\
</script>";

/// A page with navigation — the one layout every area uses.
pub fn render(session: &Session, active: &str, title: &str, body: &str) -> Html<String> {
  Html(html::page(
    &NAV,
    active,
    None,
    session.display_name(),
    title,
    body,
  ))
}

/// A page inside "Messungen": the same layout plus the tabs, with `tab` marked.
pub fn render_measure(session: &Session, tab: &str, title: &str, body: &str) -> Html<String> {
  let sub = html::SubNav {
    items: &MEASURE_TABS,
    active: tab,
  };
  Html(html::page(
    &NAV,
    "measurements",
    Some(sub),
    session.display_name(),
    title,
    body,
  ))
}

/* ------------------------------------------------------------------ *
 * formatting
 * ------------------------------------------------------------------ */

/// Unix seconds -> `2026-12-13 14:05` (UTC). No chrono: one division and the
/// days-from-civil algorithm are all a small admin page needs.
pub fn fmt_time(unix: u64) -> String {
  let days = (unix / 86_400) as i64;
  let secs = unix % 86_400;
  let (year, month, day) = civil_from_days(days);
  format!(
    "{year:04}-{month:02}-{day:02} {:02}:{:02}",
    secs / 3600,
    (secs % 3600) / 60
  )
}

/// Howard Hinnant's `civil_from_days`, shifted to the 1970 epoch.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
  let z = days + 719_468;
  let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
  let doe = (z - era * 146_097) as u64; // [0, 146096]
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
  let mp = (5 * doy + 2) / 153; // [0, 11]
  let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
  let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
  let year = yoe as i64 + era * 400 + i64::from(month <= 2);
  (year, month, day)
}

/* ------------------------------------------------------------------ *
 * tests
 * ------------------------------------------------------------------ */

#[cfg(test)]
mod tests {
  use super::*;
  use crate::auth::{self, GitHubEmail};
  use crate::db::AdminEntry;
  use axum::body::Body;
  use axum::http::header::COOKIE;
  use axum::http::{HeaderName, Request as HttpRequest, StatusCode};
  use fling_protocol::now_secs;
  use sqlx::PgPool;
  use tower::ServiceExt;

  fn admin_with(db: &Db, bootstrap: Vec<u64>) -> Admin {
    Admin::for_tests(db.clone(), "https://admin.test", bootstrap, None)
  }

  fn cookie_for(admin: &Admin, id: u64) -> String {
    let session = fling_protocol::user_session(id, &format!("user{id}"));
    let value = admin.auth.signed_session(&session).expect("signed");
    format!("{}={value}", auth::SESSION_COOKIE)
  }

  /// A guest session: valid, but without any rights.
  fn guest_cookie(admin: &Admin) -> String {
    let session = fling_protocol::new_guest_session().expect("guest");
    let value = admin.auth.signed_session(&session).expect("signed");
    format!("{}={value}", auth::SESSION_COOKIE)
  }

  fn entry(id: u64) -> AdminEntry {
    AdminEntry {
      github_id: Some(id),
      login: Some(format!("user{id}")),
      added_by: 1,
      added_at: now_secs(),
      ..AdminEntry::default()
    }
  }

  async fn status(app: Router, request: HttpRequest<Body>) -> (StatusCode, Response) {
    let response = app.oneshot(request).await.unwrap();
    (response.status(), response)
  }

  /* ---------------------------------------------------------------- *
   * RequireAdmin
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn without_a_session_admin_redirects_to_the_login_with_next(pool: PgPool) {
    let db = Db::from_pool(pool);
    let response = status(
      router(admin_with(&db, vec![7])),
      HttpRequest::builder().uri("/admin").body(Body::empty()).unwrap(),
    )
    .await
    .1;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/auth/github/login?next=%2Fadmin");
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_logged_in_non_admin_gets_403(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![7]);
    let cookie = cookie_for(&admin, 8);
    let (code, body) = status(
      router(admin),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let bytes = axum::body::to_bytes(body.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("Kein Zugang"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_guest_session_never_reaches_the_admin_pages(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![7]);
    let cookie = guest_cookie(&admin);
    let (code, body) = status(
      router(admin),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN, "a guest is not an admin");
    let bytes = axum::body::to_bytes(body.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("Kein Zugang"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn an_admin_sees_the_page(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![7]);
    let cookie = cookie_for(&admin, 7);
    let (code, _) = status(
      router(admin),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn an_account_session_resolves_its_linked_github_id(pool: PgPool) {
    let db = Db::from_pool(pool);
    let account = db
      .find_or_create_account(fling_protocol::Provider::GitHub, "7", "chef")
      .await
      .expect("account");
    let admin = admin_with(&db, vec![]);
    db.add_admin(entry(7)).await.expect("admin entry");
    let session = fling_protocol::account_session(account.id, &account.login);
    let value = admin.auth.signed_session(&session).expect("signed");
    let cookie = format!("{}={value}", auth::SESSION_COOKIE);
    let (code, _) = status(
      router(admin.clone()),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie.clone())
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK);

    // unlinking the GitHub connection revokes admin access immediately
    db.link_account_connection(
      account.id,
      fling_protocol::Provider::Lichess,
      "li1",
      "LiChef",
    )
    .await
    .expect("link");
    let connections = db
      .load_account(account.id)
      .await
      .expect("load")
      .expect("active")
      .connections;
    let github = connections
      .iter()
      .find(|connection| connection.provider == fling_protocol::Provider::GitHub)
      .expect("github connection")
      .id;
    db.remove_account_connection(account.id, github)
      .await
      .expect("unlink");
    let (code, _) = status(
      router(admin),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn without_configuration_every_admin_route_answers_503(pool: PgPool) {
    let app = router(Admin::unconfigured(Db::from_pool(pool)));
    for uri in ["/admin", "/admin/invites", "/admin/measurements", "/admin/admins"] {
      let (code, _) = status(
        app.clone(),
        HttpRequest::builder().uri(uri).body(Body::empty()).unwrap(),
      )
      .await;
      assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
    }
  }

  /// Without `DATABASE_URL` there is no storage: every page answers 503, and it
  /// says why.
  #[tokio::test]
  async fn without_storage_every_admin_route_answers_503() {
    let app = router(Admin::without_storage(vec![7]));
    for uri in ["/admin", "/admin/invites", "/admin/measurements", "/admin/admins"] {
      let (code, response) = status(
        app.clone(),
        HttpRequest::builder().uri(uri).body(Body::empty()).unwrap(),
      )
      .await;
      assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
      let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
      let text = String::from_utf8(bytes.to_vec()).unwrap();
      assert!(text.contains("storage not configured"), "{uri}");
    }
  }

  /* ---------------------------------------------------------------- *
   * CSRF
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn post_with_a_foreign_origin_is_forbidden(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![7]);
    let cookie = cookie_for(&admin, 7);
    let app = router(admin);

    let request = |origin: Option<(&'static str, &'static str)>| {
      let mut request = HttpRequest::builder()
        .method("POST")
        .uri("/admin/invites/abc/revoke")
        .header(COOKIE, cookie.clone());
      if let Some((name, value)) = origin {
        request = request.header(HeaderName::from_static(name), value);
      }
      request.body(Body::empty()).unwrap()
    };

    let (code, _) = status(app.clone(), request(Some(("origin", "https://evil.example")))).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let (code, _) = status(app.clone(), request(None)).await;
    assert_eq!(code, StatusCode::FORBIDDEN);

    // our own page gets through (404: no such invite)
    let (code, _) = status(app, request(Some(("origin", "https://admin.test")))).await;
    assert_ne!(code, StatusCode::FORBIDDEN);
  }

  /* ---------------------------------------------------------------- *
   * rights
   * ---------------------------------------------------------------- */

  #[sqlx::test(migrations = "./migrations")]
  async fn a_listed_id_is_admin(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![]);
    db.add_admin(entry(4711)).await.expect("entry");
    assert!(admin.is_admin(4711).await);
    assert!(!admin.is_admin(1).await);
  }

  #[tokio::test]
  async fn a_bootstrap_id_is_admin_without_an_entry() {
    // no database needed: the environment list is checked first
    let admin = Admin::without_storage(vec![7, 8]);
    assert!(admin.is_admin(8).await);
    assert!(!admin.is_admin(9).await);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_verified_email_binds_the_github_id_at_login(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![]);
    db.add_admin(AdminEntry {
      email: Some("Chef@Example.org".to_string()),
      added_by: 1,
      added_at: 1,
      ..AdminEntry::default()
    })
    .await
    .expect("entry");
    // what the login hands over is the verified list from GitHub
    let emails = vec![GitHubEmail {
      email: "chef@example.org".to_string(),
      verified: true,
    }];
    let bound = db
      .bind_email(&auth::verified_emails(&emails), 99, "chef")
      .await
      .expect("bound");
    assert!(bound);
    assert!(admin.is_admin(99).await);
    let stored = db.admins().await.expect("list").into_iter().next().expect("entry");
    assert_eq!(stored.github_id, Some(99));
    // a second account with the same address does not get in any more
    let bound = db
      .bind_email(&["chef@example.org".to_string()], 100, "fremd")
      .await
      .expect("no bind");
    assert!(!bound);
    assert!(!admin.is_admin(100).await);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn an_unverified_email_binds_nothing(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![]);
    db.add_admin(AdminEntry {
      email: Some("chef@example.org".to_string()),
      added_by: 1,
      added_at: 1,
      ..AdminEntry::default()
    })
    .await
    .expect("entry");
    // unverified entries never leave `verified_emails`, so nothing is bound
    let emails = vec![GitHubEmail {
      email: "chef@example.org".to_string(),
      verified: false,
    }];
    let bound = db
      .bind_email(&auth::verified_emails(&emails), 99, "chef")
      .await
      .expect("no bind");
    assert!(!bound);
    assert!(!admin.is_admin(99).await);
    assert!(db.admins().await.expect("list")[0].github_id.is_none());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_removed_admin_is_rejected_at_once(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin_with(&db, vec![]);
    db.add_admin(entry(4711)).await.expect("entry");
    let cookie = cookie_for(&admin, 4711);
    let (code, _) = status(
      router(admin.clone()),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie.clone())
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK);

    assert!(db.remove_admin("github:4711").await.expect("remove"));
    assert!(!admin.is_admin(4711).await);
    // the same cookie now gets nothing: the rights are checked per request
    let (code, _) = status(
      router(admin),
      HttpRequest::builder()
        .uri("/admin/invites")
        .header(COOKIE, cookie)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
  }

  /* ---------------------------------------------------------------- *
   * formatting
   * ---------------------------------------------------------------- */

  #[test]
  fn dates_are_formatted_in_utc() {
    assert_eq!(fmt_time(0), "1970-01-01 00:00");
    assert_eq!(fmt_time(1_767_225_600), "2026-01-01 00:00");
    assert_eq!(fmt_time(1_767_225_600 + 3661), "2026-01-01 01:01");
    // leap day
    assert_eq!(fmt_time(1_709_164_800), "2024-02-29 00:00");
  }
}
