//! "Admins": who may log in.
//!
//! Two sources: `ADMIN_GITHUB_IDS` from the environment (bootstrap, cannot be
//! removed here) and the `admins` table. Adding somebody by username asks
//! GitHub for the numeric id, because that is what a session carries; adding by
//! e-mail stores the address and binds the id on the first login.

use axum::extract::{Extension, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use fling_protocol::now_secs;
use serde::Deserialize;

use super::{fmt_time, not_configured, render, storage_error, Admin};
use crate::auth::Session;
use crate::db::AdminEntry;
use crate::html::escape;

pub fn router() -> Router<Admin> {
  Router::new()
    .route("/admin/admins", get(list).post(add))
    .route("/admin/admins/remove", post(remove))
}

#[derive(Deserialize)]
struct ListQuery {
  notice: Option<String>,
  error: Option<String>,
}

#[derive(Deserialize)]
struct AddForm {
  #[serde(default)]
  login: String,
  #[serde(default)]
  email: String,
}

#[derive(Deserialize)]
struct RemoveForm {
  key: String,
}

/// The GitHub id behind the session (the rights list stores ids).
fn session_id(session: &Session) -> u64 {
  session.github_id().unwrap_or(0)
}

/// `^[A-Za-z0-9-]{1,39}$` — GitHub's own rule for account names.
pub fn valid_login(login: &str) -> bool {
  !login.is_empty()
    && login.len() <= 39
    && login
      .bytes()
      .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Deliberately simple: one `@`, something on both sides, a dot in the domain.
pub fn valid_email(email: &str) -> bool {
  if email.is_empty() || email.len() > 254 || email.contains(char::is_whitespace) {
    return false;
  }
  let mut parts = email.split('@');
  let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
    return false;
  };
  !local.is_empty()
    && domain.len() >= 3
    && domain.contains('.')
    && !domain.starts_with('.')
    && !domain.ends_with('.')
}

async fn list(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Query(query): Query<ListQuery>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  let entries = match db.admins().await {
    Ok(entries) => entries,
    Err(error) => return storage_error(&error),
  };
  let logins = admin.login_map().await;

  let mut html = String::new();
  if let Some(message) = query.error.as_deref().and_then(error_message) {
    html.push_str(&format!("<div class=\"notice bad\">{}</div>", escape(message)));
  }
  if let Some(message) = query.notice.as_deref().and_then(notice_message) {
    html.push_str(&format!("<div class=\"notice good\">{}</div>", escape(message)));
  }

  html.push_str("<h2>Zugelassen</h2>");
  html.push_str(
    "<table><thead><tr><th>Konto</th><th>GitHub-ID</th><th>Hinzugefügt</th>\
     <th></th></tr></thead><tbody>",
  );
  for id in admin.bootstrap() {
    html.push_str(&format!(
      "<tr><td><span class=\"mono\">{login}</span> \
       <span class=\"badge\">Bootstrap</span></td>\
       <td class=\"mono\">{id}</td><td class=\"muted\">ADMIN_GITHUB_IDS</td>\
       <td class=\"muted small\">nicht entfernbar</td></tr>",
      login = logins
        .get(id)
        .map(|login| escape(login))
        .unwrap_or_else(|| format!("#{id}")),
      id = id,
    ));
  }
  if entries.is_empty() {
    html.push_str(
      "<tr><td colspan=\"4\" class=\"empty\">Keine weiteren Admins eingetragen.</td></tr>",
    );
  }
  for entry in &entries {
    let who = match (entry.login.as_deref(), entry.email.as_deref()) {
      (Some(login), _) => escape(login),
      (None, Some(email)) => format!("{} <span class=\"muted small\">(E-Mail)</span>", escape(email)),
      (None, None) => "<span class=\"muted\">ohne Konto</span>".to_string(),
    };
    let github_id = entry
      .github_id
      .map(|id| id.to_string())
      .unwrap_or_else(|| "<span class=\"muted small\">noch nicht gebunden</span>".to_string());
    let added_by = match entry.added_by {
      0 => "<span class=\"muted\">Kommandozeile</span>".to_string(),
      id => match logins.get(&id) {
        Some(login) => escape(login),
        None => format!("#{id}"),
      },
    };
    let remove = if entry.github_id == Some(session_id(&session)) {
      "<span class=\"muted small\">das bist du</span>".to_string()
    } else {
      format!(
        "<form method=\"post\" action=\"/admin/admins/remove\" \
         onsubmit=\"return confirm('Diesen Admin wirklich entfernen?');\">\
         <input type=\"hidden\" name=\"key\" value=\"{key}\">\
         <button class=\"danger\" type=\"submit\">Entfernen</button></form>",
        key = escape(&entry.key()),
      )
    };
    html.push_str(&format!(
      "<tr><td>{who}</td><td class=\"mono\">{github_id}</td>\
       <td class=\"nowrap\">{added_by}<div class=\"muted small\">{added}</div></td>\
       <td>{remove}</td></tr>",
      added = escape(&fmt_time(entry.added_at)),
    ));
  }
  html.push_str("</tbody></table>");

  html.push_str(
    "<h2>Admin hinzufügen</h2>\
     <form class=\"inline\" method=\"post\" action=\"/admin/admins\">\
     <label>GitHub-Benutzername<input type=\"text\" name=\"login\" maxlength=\"39\" \
     pattern=\"[A-Za-z0-9-]{1,39}\" placeholder=\"octocat\"></label>\
     <span class=\"muted\">oder</span>\
     <label>E-Mail<input type=\"email\" name=\"email\" maxlength=\"254\" \
     placeholder=\"name@example.org\"></label>\
     <button class=\"primary\" type=\"submit\">Hinzufügen</button></form>\
     <p class=\"muted small\">Der Benutzername wird bei GitHub nachgeschlagen und als \
     numerische ID gespeichert. Eine E-Mail-Adresse zählt erst, wenn GitHub sie beim \
     Login als bestätigt meldet; die ID wird dann an den Eintrag gebunden. Die eigene \
     ID steht unter <code>https://api.github.com/users/&lt;login&gt;</code>.</p>",
  );

  render(&session, "admins", "Admins", &html).into_response()
}

async fn add(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Form(form): Form<AddForm>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  let login = form.login.trim().trim_start_matches('@').to_string();
  let email = form.email.trim().to_string();

  let entry = if !login.is_empty() {
    if !valid_login(&login) {
      return Redirect::to("/admin/admins?error=login").into_response();
    }
    let Some(auth) = admin.auth.config() else {
      return crate::auth::not_configured();
    };
    let Some(github) = auth.github.as_ref() else {
      return crate::auth::not_configured();
    };
    let user = match github.oauth.user_by_login(login.clone()).await {
      Ok(user) => user,
      Err(error) => {
        tracing::warn!("cannot resolve GitHub user {login}: {error}");
        return Redirect::to("/admin/admins?error=unknown").into_response();
      }
    };
    if admin.is_admin(user.id).await {
      return Redirect::to("/admin/admins?notice=exists").into_response();
    }
    AdminEntry {
      github_id: Some(user.id),
      login: Some(user.login),
      email: None,
      added_by: session_id(&session),
      added_at: now_secs(),
    }
  } else if !email.is_empty() {
    if !valid_email(&email) {
      return Redirect::to("/admin/admins?error=email").into_response();
    }
    AdminEntry {
      email: Some(email.to_ascii_lowercase()),
      github_id: None,
      login: None,
      added_by: session_id(&session),
      added_at: now_secs(),
    }
  } else {
    return Redirect::to("/admin/admins?error=empty").into_response();
  };

  match db.add_admin(entry).await {
    Ok(true) => Redirect::to("/admin/admins?notice=added").into_response(),
    Ok(false) => Redirect::to("/admin/admins?notice=exists").into_response(),
    Err(error) => {
      tracing::warn!("cannot store admin: {error}");
      Redirect::to("/admin/admins?error=write").into_response()
    }
  }
}

async fn remove(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Form(form): Form<RemoveForm>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  // nobody may lock themselves out
  if form.key == format!("github:{}", session_id(&session)) {
    return Redirect::to("/admin/admins?error=self").into_response();
  }
  match db.remove_admin(form.key.trim()).await {
    Ok(true) => Redirect::to("/admin/admins?notice=removed").into_response(),
    Ok(false) => Redirect::to("/admin/admins?error=unknown").into_response(),
    Err(error) => {
      tracing::warn!("cannot remove admin: {error}");
      Redirect::to("/admin/admins?error=write").into_response()
    }
  }
}

fn error_message(code: &str) -> Option<&'static str> {
  match code {
    "login" => Some("Der GitHub-Benutzername darf nur Buchstaben, Ziffern und - haben (1–39 Zeichen)."),
    "email" => Some("Das sieht nicht nach einer E-Mail-Adresse aus."),
    "empty" => Some("Bitte einen GitHub-Benutzernamen oder eine E-Mail-Adresse angeben."),
    "unknown" => Some("Diesen GitHub-Benutzer gibt es nicht (oder GitHub antwortet gerade nicht)."),
    "self" => Some("Du kannst dich nicht selbst entfernen."),
    "write" => Some("Die Änderung konnte nicht gespeichert werden."),
    "missing" => Some("Diesen Eintrag gibt es nicht (mehr)."),
    _ => None,
  }
}

fn notice_message(code: &str) -> Option<&'static str> {
  match code {
    "added" => Some("Admin hinzugefügt."),
    "exists" => Some("Dieses Konto ist schon Admin."),
    "removed" => Some("Admin entfernt."),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::auth::{FakeGitHub, GitHubUser};
  use crate::db::Db;
  use sqlx::PgPool;
  use std::collections::HashMap;
  use std::sync::Arc;

  #[test]
  fn logins_follow_the_github_rule() {
    assert!(valid_login("octocat"));
    assert!(valid_login("a"));
    assert!(valid_login("some-user-1"));
    assert!(!valid_login(""));
    assert!(!valid_login("a b"));
    assert!(!valid_login("a_b"));
    assert!(!valid_login("a.b"));
    assert!(!valid_login(&"x".repeat(40)));
  }

  #[test]
  fn emails_are_checked_loosely() {
    assert!(valid_email("chef@example.org"));
    assert!(valid_email("a@b.co"));
    assert!(!valid_email(""));
    assert!(!valid_email("chef"));
    assert!(!valid_email("chef@example"));
    assert!(!valid_email("chef@@example.org"));
    assert!(!valid_email("chef@exa mple.org"));
    assert!(!valid_email("@example.org"));
  }

  fn fake(users: &[(&str, u64)]) -> Arc<FakeGitHub> {
    let mut known = HashMap::new();
    for (login, id) in users {
      known.insert(
        login.to_string(),
        GitHubUser {
          id: *id,
          login: login.to_string(),
        },
      );
    }
    Arc::new(FakeGitHub {
      users: std::sync::Mutex::new(known),
      ..FakeGitHub::default()
    })
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn adding_by_username_stores_the_numeric_id(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = Admin::for_tests(
      db.clone(),
      "https://admin.test",
      vec![7],
      Some(fake(&[("octocat", 583_231)])),
    );
    let session = fling_protocol::user_session(7, "boot");
    let response = add(
      State(admin.clone()),
      Extension(session.clone()),
      Form(AddForm {
        login: "octocat".to_string(),
        email: String::new(),
      }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    let entries = db.admins().await.expect("list");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].github_id, Some(583_231));
    assert_eq!(entries[0].login.as_deref(), Some("octocat"));
    assert_eq!(entries[0].added_by, 7);
    assert!(admin.is_admin(583_231).await);

    // a second time: duplicate, no second entry
    add(
      State(admin),
      Extension(session),
      Form(AddForm {
        login: "octocat".to_string(),
        email: String::new(),
      }),
    )
    .await;
    assert_eq!(db.admins().await.expect("list").len(), 1);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn adding_a_unknown_username_reports_an_error(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = Admin::for_tests(db.clone(), "https://admin.test", vec![], Some(fake(&[])));
    let response = add(
      State(admin),
      Extension(fling_protocol::user_session(7, "boot")),
      Form(AddForm {
        login: "niemand".to_string(),
        email: String::new(),
      }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    assert!(db.admins().await.expect("list").is_empty());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn nobody_can_remove_themselves(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = Admin::for_tests(db.clone(), "https://admin.test", vec![], None);
    db.add_admin(AdminEntry {
      github_id: Some(7),
      login: Some("ich".to_string()),
      added_by: 9,
      added_at: 1,
      ..AdminEntry::default()
    })
    .await
    .expect("entry");
    db.add_admin(AdminEntry {
      github_id: Some(9),
      login: Some("du".to_string()),
      added_by: 7,
      added_at: 1,
      ..AdminEntry::default()
    })
    .await
    .expect("entry");
    let response = remove(
      State(admin.clone()),
      Extension(fling_protocol::user_session(7, "ich")),
      Form(RemoveForm {
        key: "github:7".to_string(),
      }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    assert_eq!(db.admins().await.expect("list").len(), 2);
    // somebody else may be removed
    remove(
      State(admin),
      Extension(fling_protocol::user_session(7, "ich")),
      Form(RemoveForm {
        key: "github:9".to_string(),
      }),
    )
    .await;
    assert_eq!(db.admins().await.expect("list").len(), 1);
  }
}
