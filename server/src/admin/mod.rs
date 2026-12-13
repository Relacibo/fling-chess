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

mod admins;
mod invites;
mod measurements;
mod store;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;

use crate::auth::{self, Auth, Session};
use crate::env;
use crate::html;

// Re-exported for the rest of the crate (upload route, `mint-measure-invite`)
// and for the tests; a few of them are only used there.
#[allow(unused_imports)]
pub use self::store::{dir_from_env, fmt_time, AdminEntry, InviteRecord, Store};

/* ------------------------------------------------------------------ *
 * configuration
 * ------------------------------------------------------------------ */

/// What the admin pages themselves need. The login has its own config in
/// [`crate::auth`]; nothing here can switch the backend off, only the login can.
pub struct Config {
  /// `ADMIN_GITHUB_IDS`: removable neither here nor in the UI.
  pub bootstrap: Vec<u64>,
  /// `MEASURE_SECRET`, only needed for minting invites.
  pub measure_secret: Option<Vec<u8>>,
  pub measure_dir: PathBuf,
  pub link_base: String,
}

impl Config {
  fn from_env() -> Config {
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
      measure_secret: env::non_empty("MEASURE_SECRET").map(String::into_bytes),
      measure_dir: crate::measure::dir_from_env(),
      link_base: crate::measure::link_base(),
    }
  }
}

/// The admin area: the login (for sessions), the rights list and the settings
/// of the pages. The [`Store`] exists even when the login is switched off, so
/// the upload route can still honour revoked invites.
#[derive(Clone)]
pub struct Admin {
  pub(crate) auth: Auth,
  pub(crate) store: Store,
  pub(crate) config: Arc<Config>,
}

impl Admin {
  pub fn from_env(auth: Auth, store: Store) -> Admin {
    let base_url = auth.base_url().unwrap_or_default().to_string();
    let configured = auth.config().is_some();
    let admin = Admin::new(auth, store, Config::from_env());
    if configured {
      tracing::info!(
        "admin backend: {base_url}/admin (data: {}, {} bootstrap admin(s))",
        admin.store.dir().display(),
        admin.config.bootstrap.len()
      );
    }
    admin
  }

  pub fn new(auth: Auth, store: Store, config: Config) -> Admin {
    Admin {
      auth,
      store,
      config: Arc::new(config),
    }
  }

  pub fn config(&self) -> &Config {
    &self.config
  }

  pub fn store(&self) -> &Store {
    &self.store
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
    self
      .store
      .admins()
      .await
      .iter()
      .any(|entry| entry.github_id == Some(id))
  }

  /// `true` when an admin revoked this invite. Invites that are unknown here
  /// (minted by an older binary, or without an admin data directory) stay valid.
  pub async fn revoked(&self, invite_id: &str) -> bool {
    self.store.is_revoked(invite_id).await
  }

  /// An admin for tests: real store, fake GitHub, a fixed base URL.
  #[cfg(test)]
  pub fn for_tests(
    store: Store,
    base_url: &str,
    bootstrap: Vec<u64>,
    github: Option<Arc<dyn auth::GitHub>>,
  ) -> Admin {
    let auth = Auth::for_tests(base_url, github, Some(Arc::new(store.clone())));
    let mut config = test_config(bootstrap);
    config.measure_dir = store.dir().join("measurements");
    Admin::new(auth, store, config)
  }

  /// Admin pages without a configured login: everything answers 503.
  #[cfg(test)]
  pub fn unconfigured(store: Store) -> Admin {
    Admin {
      auth: Auth::unconfigured(),
      store,
      config: Arc::new(test_config(Vec::new())),
    }
  }
}

#[cfg(test)]
fn test_config(bootstrap: Vec<u64>) -> Config {
  Config {
    bootstrap,
    measure_secret: Some(b"measure-secret".to_vec()),
    // the measurements tests write into their own store directory
    measure_dir: PathBuf::new(),
    link_base: "https://example.test/fling-chess".to_string(),
  }
}

/* ------------------------------------------------------------------ *
 * routers
 * ------------------------------------------------------------------ */

/// Every `/admin` route, ready to be merged into the main router.
pub fn router(state: Admin) -> Router {
  Router::new()
    .route("/admin", get(index))
    .merge(invites::router())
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

/// 503 while the login is not set up, 403 for a POST whose `Origin`/`Referer`
/// is not `PUBLIC_BASE_URL`. The check itself lives in [`crate::auth`], because
/// `/auth/logout` needs the same one.
async fn guard(State(admin): State<Admin>, request: Request, next: Next) -> Response {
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
  let Some(session) = admin.auth.session(request.headers()) else {
    let target = auth::login_url(request.uri().path());
    return Redirect::to(&target).into_response();
  };
  if !admin.is_admin(session.id).await {
    return forbidden(&session);
  }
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
        html::escape(&session.login)
      ),
    )),
  )
    .into_response()
}

/* ------------------------------------------------------------------ *
 * layout
 * ------------------------------------------------------------------ */

const NAV: [html::NavItem; 3] = [
  ("invites", "/admin/invites", "Einladungen"),
  ("measurements", "/admin/measurements", "Messungen"),
  ("admins", "/admin/admins", "Admins"),
];

/// A page with navigation — the one layout every area uses.
pub fn render(session: &Session, active: &str, title: &str, body: &str) -> Html<String> {
  Html(html::page(&NAV, active, &session.login, title, body))
}

/* ------------------------------------------------------------------ *
 * tests
 * ------------------------------------------------------------------ */

#[cfg(test)]
mod tests {
  use super::*;
  use crate::auth::{self, Accounts, GitHubEmail};
  use axum::body::Body;
  use axum::http::header::COOKIE;
  use axum::http::{HeaderName, Request as HttpRequest, StatusCode};
  use fling_protocol::now_secs;
  use tower::ServiceExt;

  fn temp_store(name: &str) -> Store {
    let dir = std::env::temp_dir().join(format!("fc-admin-{name}-{}", crate::measure::random_hex(10)));
    Store::new(dir)
  }

  fn admin_with(store: &Store, bootstrap: Vec<u64>) -> Admin {
    Admin::for_tests(store.clone(), "https://admin.test", bootstrap, None)
  }

  fn cookie_for(admin: &Admin, id: u64) -> String {
    let session = Session {
      id,
      login: format!("user{id}"),
      exp: now_secs() + 600,
    };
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

  #[tokio::test]
  async fn without_a_session_admin_redirects_to_the_login_with_next() {
    let store = temp_store("nosession");
    let response = status(
      router(admin_with(&store, vec![7])),
      HttpRequest::builder().uri("/admin").body(Body::empty()).unwrap(),
    )
    .await
    .1;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/auth/github/login?next=%2Fadmin");
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn a_logged_in_non_admin_gets_403() {
    let store = temp_store("nonadmin");
    let admin = admin_with(&store, vec![7]);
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
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn an_admin_sees_the_page() {
    let store = temp_store("admin-ok");
    let admin = admin_with(&store, vec![7]);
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
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn without_configuration_every_admin_route_answers_503() {
    let app = router(Admin::unconfigured(temp_store("unconfigured")));
    for uri in ["/admin", "/admin/invites", "/admin/measurements", "/admin/admins"] {
      let (code, _) = status(
        app.clone(),
        HttpRequest::builder().uri(uri).body(Body::empty()).unwrap(),
      )
      .await;
      assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
    }
  }

  /* ---------------------------------------------------------------- *
   * CSRF
   * ---------------------------------------------------------------- */

  #[tokio::test]
  async fn post_with_a_foreign_origin_is_forbidden() {
    let store = temp_store("origin");
    let admin = admin_with(&store, vec![7]);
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
    std::fs::remove_dir_all(store.dir()).ok();
  }

  /* ---------------------------------------------------------------- *
   * rights
   * ---------------------------------------------------------------- */

  #[tokio::test]
  async fn a_listed_id_is_admin() {
    let store = temp_store("by-id");
    let admin = admin_with(&store, vec![]);
    store.add_admin(entry(4711)).await.expect("entry");
    assert!(admin.is_admin(4711).await);
    assert!(!admin.is_admin(1).await);
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn a_bootstrap_id_is_admin_without_an_entry() {
    let store = temp_store("bootstrap");
    let admin = admin_with(&store, vec![7, 8]);
    assert!(admin.is_admin(8).await);
    assert!(!admin.is_admin(9).await);
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn a_verified_email_binds_the_github_id_at_login() {
    let store = temp_store("by-email");
    let admin = admin_with(&store, vec![]);
    store
      .add_admin(AdminEntry {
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
    let bound = store
      .bind_emails(99, "chef".to_string(), auth::verified_emails(&emails))
      .await
      .expect("bound");
    assert!(bound);
    assert!(admin.is_admin(99).await);
    let stored = store.admins().await.into_iter().next().expect("entry");
    assert_eq!(stored.github_id, Some(99));
    // a second account with the same address does not get in any more
    let bound = store
      .bind_emails(100, "fremd".to_string(), vec!["chef@example.org".to_string()])
      .await
      .expect("no bind");
    assert!(!bound);
    assert!(!admin.is_admin(100).await);
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn an_unverified_email_binds_nothing() {
    let store = temp_store("unverified");
    let admin = admin_with(&store, vec![]);
    store
      .add_admin(AdminEntry {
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
    let bound = store
      .bind_emails(99, "chef".to_string(), auth::verified_emails(&emails))
      .await
      .expect("no bind");
    assert!(!bound);
    assert!(!admin.is_admin(99).await);
    assert!(store.admins().await[0].github_id.is_none());
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn a_removed_admin_is_rejected_at_once() {
    let store = temp_store("removed");
    let admin = admin_with(&store, vec![]);
    store.add_admin(entry(4711)).await.expect("entry");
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

    assert!(store.remove_admin("github:4711").await.expect("remove"));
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
    std::fs::remove_dir_all(store.dir()).ok();
  }

  #[tokio::test]
  async fn a_revoked_invite_is_known_to_the_upload() {
    let store = temp_store("revoked");
    let admin = admin_with(&store, vec![]);
    let record = InviteRecord {
      id: "0a1b2c3d".to_string(),
      label: "Test".to_string(),
      created_by: 0,
      created_at: 1,
      expires_at: now_secs() + 60,
      revoked: false,
    };
    store.add_invite(record).await.expect("invite");
    assert!(!admin.revoked("0a1b2c3d").await);
    // unknown ids stay valid
    assert!(!admin.revoked("ffffffff").await);
    assert!(store.revoke_invite("0a1b2c3d").await.expect("revoke"));
    assert!(admin.revoked("0a1b2c3d").await);
    std::fs::remove_dir_all(store.dir()).ok();
  }
}
