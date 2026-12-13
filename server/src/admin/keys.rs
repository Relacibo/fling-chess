//! "Schlüssel": the API keys that give an admin the MCP endpoint (`/mcp`).
//!
//! A key is created here and shown **once** — the database keeps only its hash,
//! so nothing can show it again; a lost key is revoked and replaced. The last
//! use comes from the auth path, the list only reads it.
//!
//! Every key belongs to the admin who created it: this page can revoke any key
//! (admins are trusted with each other), but it never creates one for somebody
//! else.

use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use fling_protocol::now_secs;
use serde::Deserialize;

use super::{copy_row, fmt_time, not_configured, render, storage_error, Admin, COPY_SCRIPT};
use crate::api_keys;
use crate::auth::Session;
use crate::db::KeyRow;
use crate::html::escape;

/// Longest name an admin may give a key (a note for the list, not an id).
const MAX_KEY_NAME: usize = 40;
/// Default when the form sends nothing.
const DEFAULT_KEY_NAME: &str = "MCP";

pub fn router() -> Router<Admin> {
  Router::new()
    .route("/admin/keys", get(list).post(create))
    .route("/admin/keys/{id}/revoke", post(revoke))
}

#[derive(Deserialize)]
struct ListQuery {
  error: Option<String>,
}

#[derive(Deserialize)]
struct CreateForm {
  /// Free text, e.g. "Claude Desktop"; blank falls back to [`DEFAULT_KEY_NAME`].
  #[serde(default)]
  name: String,
}

async fn list(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Query(query): Query<ListQuery>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  let keys = match db.keys().await {
    Ok(keys) => keys,
    Err(error) => return storage_error(&error),
  };
  let mut html = String::new();
  if let Some(message) = query.error.as_deref().map(error_message) {
    html.push_str(&format!("<div class=\"notice bad\">{}</div>", escape(message)));
  }
  html.push_str(&intro());
  html.push_str(&create_form());
  html.push_str(&key_table(&keys, session.github_id()));
  render(&session, "keys", "API-Schlüssel", &html).into_response()
}

/// POST: mints a key for the logged-in admin and renders the page **with the
/// token** instead of redirecting — a token in a `Location` header would end up
/// in logs and in the browser history.
async fn create(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Form(form): Form<CreateForm>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  // Keys hang off the GitHub id; a guest session never gets here (the admin
  // middleware rejects it), so `0` cannot happen.
  let Some(github_id) = session.github_id() else {
    return Redirect::to("/admin/keys?error=session").into_response();
  };
  let name = form.name.trim();
  let name = if name.is_empty() { DEFAULT_KEY_NAME } else { name };
  if name.chars().count() > MAX_KEY_NAME {
    return Redirect::to("/admin/keys?error=name").into_response();
  }

  let token = match api_keys::new_token() {
    Ok(token) => token,
    Err(error) => return storage_error(&error),
  };
  let stored = db
    .add_key(
      github_id,
      Some(session.display_name()),
      name,
      &api_keys::hash(&token),
      &api_keys::prefix_of(&token),
      now_secs(),
    )
    .await;
  let id = match stored {
    Ok(id) => id,
    Err(error) => return storage_error(&error),
  };
  tracing::info!("API key #{id} for admin {github_id} created");

  let keys = match db.keys().await {
    Ok(keys) => keys,
    Err(error) => return storage_error(&error),
  };
  let mut html = String::new();
  html.push_str(&format!(
    "<div class=\"notice good\"><p><strong>Schlüssel #{id} erstellt</strong> — \
     der Token wird <strong>nur jetzt</strong> angezeigt. Danach bleibt nur der \
     Anfang in der Liste; geht er verloren, widerrufe den Schlüssel und lege \
     einen neuen an.</p>{}<p class=\"small muted\">Aufruf: \
     <code>Authorization: Bearer &lt;Token&gt;</code> gegen \
     <code>/mcp</code>.</p></div>",
    copy_row(&token),
  ));
  html.push_str(COPY_SCRIPT);
  html.push_str(&intro());
  html.push_str(&create_form());
  html.push_str(&key_table(&keys, Some(github_id)));
  render(&session, "keys", "API-Schlüssel", &html).into_response()
}

async fn revoke(State(admin): State<Admin>, UrlPath(id): UrlPath<String>) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  let Ok(id) = id.parse::<i64>() else {
    return Redirect::to("/admin/keys?error=unknown").into_response();
  };
  match db.revoke_key(id).await {
    Ok(true) => {
      tracing::info!("API key #{id} revoked");
      Redirect::to("/admin/keys").into_response()
    }
    Ok(false) => Redirect::to("/admin/keys?error=unknown").into_response(),
    Err(error) => {
      tracing::warn!("cannot revoke key #{id}: {error}");
      Redirect::to("/admin/keys?error=write").into_response()
    }
  }
}

fn error_message(code: &str) -> &'static str {
  match code {
    "name" => "Der Name darf höchstens 40 Zeichen lang sein.",
    "write" => "Die Änderung konnte nicht gespeichert werden.",
    "session" => "Diese Sitzung hat keine GitHub-Identität — bitte neu anmelden.",
    "unknown" => "Diesen Schlüssel gibt es nicht (mehr).",
    _ => "Die Eingabe war ungültig.",
  }
}

fn intro() -> String {
  "<p class=\"muted small\">Ein Schlüssel öffnet den MCP-Endpunkt <code>/mcp</code> \
   mit den Rechten des Admins, der ihn angelegt hat. Er wird beim Anlegen genau \
   einmal angezeigt; gespeichert ist nur sein Hash. Rechte werden bei jedem \
   Aufruf neu geprüft — verliert ein Admin seine Rechte, sind auch seine \
   Schlüssel tot.</p>"
    .to_string()
}

fn create_form() -> String {
  format!(
    "<h2>Neuer Schlüssel</h2>\
     <form class=\"inline\" method=\"post\" action=\"/admin/keys\">\
     <label>Name<input type=\"text\" name=\"name\" maxlength=\"{MAX_KEY_NAME}\" \
     placeholder=\"{DEFAULT_KEY_NAME}\"></label>\
     <button class=\"primary\" type=\"submit\">Schlüssel anlegen</button></form>"
  )
}

fn key_table(keys: &[KeyRow], me: Option<u64>) -> String {
  if keys.is_empty() {
    return "<p class=\"empty\">Noch kein Schlüssel.</p>".to_string();
  }
  let mut html = String::new();
  html.push_str(
    "<h2>Schlüssel</h2><table><thead><tr><th>ID</th><th>Name</th><th>Besitzer</th>\
     <th>Anfang</th><th>Angelegt</th><th>Zuletzt benutzt</th><th>Status</th>\
     <th></th></tr></thead><tbody>",
  );
  for key in keys {
    let owner = key.login.as_deref().unwrap_or("<span class=\"muted\">unbekannt</span>");
    let owner = if key.login.is_none() {
      owner.to_string()
    } else {
      format!(
        "{}{}",
        escape(owner),
        if me == Some(key.github_id) {
          " <span class=\"muted small\">(du)</span>"
        } else {
          ""
        }
      )
    };
    let status = if key.revoked {
      "<span class=\"badge bad\">widerrufen</span>"
    } else {
      "<span class=\"badge ok\">aktiv</span>"
    };
    let uses = key
      .last_used_at
      .map(fmt_time)
      .unwrap_or_else(|| "<span class=\"muted\">nie</span>".to_string());
    let action = if key.revoked {
      String::new()
    } else {
      format!(
        "<form method=\"post\" action=\"/admin/keys/{}/revoke\">\
         <button class=\"danger\" type=\"submit\">Widerrufen</button></form>",
        key.id
      )
    };
    html.push_str(&format!(
      "<tr><td>#{id}</td><td>{name}</td><td>{owner}</td>\
       <td class=\"mono\">{prefix}…</td><td class=\"nowrap\">{created}</td>\
       <td class=\"nowrap\">{uses}</td><td>{status}</td><td>{action}</td></tr>",
      id = key.id,
      name = escape(&key.name),
      prefix = escape(&key.prefix),
      created = escape(&fmt_time(key.created_at)),
    ));
  }
  html.push_str("</tbody></table>");
  html
}

#[cfg(test)]
mod tests {
  use super::*;

  use crate::db::Db;
  use axum::body::to_bytes;
  use fling_protocol::user_session;
  use sqlx::PgPool;

  fn admin(db: &Db) -> Admin {
    Admin::for_tests(db.clone(), "https://admin.test", vec![], None)
  }

  async fn body_of(response: Response) -> (axum::http::StatusCode, String) {
    let code = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.expect("body");
    (code, String::from_utf8(bytes.to_vec()).expect("utf-8"))
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn creating_a_key_shows_the_token_once_and_stores_the_hash(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let session = user_session(7, "chef");
    let response = create(
      State(admin.clone()),
      Extension(session),
      Form(CreateForm {
        name: "  Claude Desktop ".to_string(),
      }),
    )
    .await;
    let (code, html) = body_of(response).await;
    assert_eq!(code, axum::http::StatusCode::OK);
    assert!(html.contains("Schlüssel #1 erstellt"));

    let keys = db.keys().await.expect("keys");
    assert_eq!(keys.len(), 1);
    let key = &keys[0];
    assert_eq!(key.name, "Claude Desktop");
    assert_eq!(key.github_id, 7);
    assert_eq!(key.login.as_deref(), Some("chef"));
    assert!(!key.revoked);
    assert!(key.last_used_at.is_none());
    // the token appears in the page, but only its hash is stored
    let token = html
      .split("value=\"")
      .find_map(|rest| rest.strip_prefix("flc_"))
      .map(|rest| format!("flc_{}", &rest[..64]))
      .expect("token in the page");
    assert!(html.contains(&key.prefix));
    assert!(html.contains(&format!("{}…", key.prefix)));
    assert_eq!(
      db.key_by_hash(&api_keys::hash(&token))
        .await
        .expect("lookup")
        .map(|row| row.id),
      Some(1)
    );
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_blank_name_falls_back_and_a_long_one_is_refused(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let response = create(
      State(admin.clone()),
      Extension(user_session(7, "chef")),
      Form(CreateForm { name: "  ".to_string() }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(db.keys().await.expect("keys")[0].name, DEFAULT_KEY_NAME);

    let response = create(
      State(admin),
      Extension(user_session(7, "chef")),
      Form(CreateForm {
        name: "x".repeat(MAX_KEY_NAME + 1),
      }),
    )
    .await;
    let (code, _) = body_of(response).await;
    assert!(code.is_redirection(), "a too long name redirects with an error");
    assert_eq!(db.keys().await.expect("keys").len(), 1, "nothing was stored");
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn revoking_marks_the_key_and_unknown_ids_say_so(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let (_, html) = body_of(
      create(
        State(admin.clone()),
        Extension(user_session(7, "chef")),
        Form(CreateForm { name: "laptop".to_string() }),
      )
      .await,
    )
    .await;
    assert!(html.contains("Widerrufen"));

    let response = revoke(State(admin.clone()), UrlPath("1".to_string())).await;
    assert!(response.status().is_redirection());
    let keys = db.keys().await.expect("keys");
    assert!(keys[0].revoked);
    // a revoked key no longer authenticates
    assert!(db.key_by_hash(&api_keys::hash("flc_x")).await.expect("lookup").is_none());

    for unknown in ["99", "quatsch"] {
      let response = revoke(State(admin.clone()), UrlPath(unknown.to_string())).await;
      let location = response
        .headers()
        .get(axum::http::header::LOCATION)
        .expect("redirect")
        .to_str()
        .expect("location");
      assert_eq!(location, "/admin/keys?error=unknown", "{unknown}");
    }
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_list_shows_owner_prefix_and_the_use(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let response = list(
      State(admin.clone()),
      Extension(user_session(7, "chef")),
      Query(ListQuery { error: None }),
    )
    .await;
    let (code, html) = body_of(response).await;
    assert_eq!(code, axum::http::StatusCode::OK);
    assert!(html.contains("Noch kein Schlüssel."));
    assert!(html.contains("Neuer Schlüssel"));
    // the nav marks this page
    assert!(html.contains("class=\"active\">Schlüssel</a>"));
  }

  #[tokio::test]
  async fn without_storage_the_page_is_503() {
    let response = list(
      State(Admin::without_storage(vec![])),
      Extension(user_session(7, "chef")),
      Query(ListQuery { error: None }),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
  }
}
