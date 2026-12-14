//! "Ergebnisse": the uploaded JSON documents in the database.
//!
//! The list reads metadata only — the bodies stay in `jsonb` until somebody
//! downloads one; the download hands out `body::text` unchanged. The route
//! takes the numeric id, so there is nothing to sanitise in a path any more.
//! `?invite=<8 hex>` narrows the list to one invite. Every row links to the
//! replay page (`/measure/replay/?id=<n>`), which loads the body through the
//! download below with the same admin session.

use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;

use super::{fmt_time, not_configured, render_measure, storage_error, Admin};
use crate::auth::Session;
use crate::db::MeasurementRow;
use crate::html::escape;

pub fn router() -> Router<Admin> {
  Router::new()
    .route("/admin/measurements", get(list))
    .route("/admin/measurements/{id}", get(download))
}

#[derive(Deserialize)]
struct ListQuery {
  /// Optional filter: the id of one invite (8 hex chars).
  invite: Option<String>,
}

/// `^[0-9a-fA-F]{8}$` — anything else is ignored rather than an error.
fn filter_of(value: Option<&str>) -> Option<String> {
  let value = value?.trim();
  (value.len() == 8 && value.chars().all(|c| c.is_ascii_hexdigit()))
    .then(|| value.to_ascii_lowercase())
}

async fn list(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Query(query): Query<ListQuery>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  let filter = filter_of(query.invite.as_deref());
  let rows = match db.measurements(filter.as_deref()).await {
    Ok(rows) => rows,
    Err(error) => return storage_error(&error),
  };

  let mut html = String::new();
  if let Some(id) = filter.as_deref() {
    html.push_str(&format!(
      "<p class=\"muted small\">gefiltert nach #{id} — \
       <a href=\"/admin/measurements\">alle anzeigen</a></p>",
      id = escape(id),
    ));
  }
  if rows.is_empty() {
    if filter.is_some() {
      html.push_str("<p class=\"empty\">Keine Messung für diese Einladung.</p>");
    } else {
      html.push_str("<p class=\"empty\">Noch keine Messung hochgeladen.</p>");
    }
  } else {
    html.push_str(&format!(
      "<p class=\"muted small\">{} Messung(en).</p>",
      rows.len()
    ));
    html.push_str(
      "<table><thead><tr><th>ID</th><th>Einladung</th><th>Protokoll</th><th>Name</th>\
       <th class=\"num\">Größe</th><th>Datum</th><th></th></tr></thead><tbody>",
    );
    for row in &rows {
      html.push_str(&row_html(row));
    }
    html.push_str("</tbody></table>");
  }
  render_measure(&session, "measurements", "Ergebnisse", &html).into_response()
}

fn row_html(row: &MeasurementRow) -> String {
  let muted = || "<span class=\"muted\">–</span>".to_string();
  let invite_name = match row.invite_name.as_deref() {
    Some(name) if !name.is_empty() => {
      format!("<div class=\"muted small\">{}</div>", escape(name))
    }
    _ => String::new(),
  };
  format!(
    "<tr><td><a href=\"/admin/measurements/{id}\">#{id}</a></td>\
     <td><a href=\"/admin/measurements?invite={invite_id}\" class=\"mono\">#{invite_id}</a>\
     {invite_name}</td>\
     <td>{protocol}</td><td>{name}</td>\
     <td class=\"num nowrap\">{size}</td><td class=\"nowrap\">{created}</td>\
     <td><a href=\"/measure/replay/?id={id}\">Replay</a></td></tr>",
    id = row.id,
    invite_id = escape(&row.invite_id),
    protocol = row
      .protocol
      .as_deref()
      .map(escape)
      .unwrap_or_else(muted),
    name = row.name.as_deref().map(escape).unwrap_or_else(muted),
    size = human_size(row.size_bytes.max(0) as u64),
    created = escape(&fmt_time(row.created_at)),
  )
}

fn human_size(bytes: u64) -> String {
  if bytes >= 1024 * 1024 {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
  } else if bytes >= 1024 {
    format!("{:.0} kB", bytes as f64 / 1024.0)
  } else {
    format!("{bytes} B")
  }
}

fn not_found() -> Response {
  (
    StatusCode::NOT_FOUND,
    Html(crate::html::bare_page(
      "Nicht gefunden",
      "<p>Diese Messung gibt es nicht.</p><p><a href=\"/admin/measurements\">Zur Liste</a></p>",
    )),
  )
    .into_response()
}

async fn download(State(admin): State<Admin>, UrlPath(id): UrlPath<String>) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  // the id is a number, everything else cannot exist
  let Ok(id) = id.parse::<i64>() else {
    return not_found();
  };
  let body = match db.measurement_body(id).await {
    Ok(Some(body)) => body,
    Ok(None) => return not_found(),
    Err(error) => return storage_error(&error),
  };
  (
    StatusCode::OK,
    [
      (CONTENT_TYPE, "application/json; charset=utf-8".to_string()),
      (
        CONTENT_DISPOSITION,
        format!("attachment; filename=\"measurement-{id}.json\""),
      ),
    ],
    body,
  )
    .into_response()
}

#[cfg(test)]
mod tests {
  use super::*;

  use crate::db::{Db, InviteRecord, NewMeasurement};
  use axum::extract::State;
  use fling_protocol::now_secs;
  use sqlx::PgPool;

  /// A store with one invite and one upload whose name is HTML.
  async fn stored(db: &Db) -> i64 {
    db.add_invite(InviteRecord {
      id: "0a1b2c3d".to_string(),
      name: Some("<i>Wurf-Test</i>".to_string()),
      created_by: 0,
      created_at: now_secs(),
      expires_at: None,
      revoked: false,
    })
    .await
    .expect("invite");
    db.insert_measurement(NewMeasurement {
      invite_id: "0a1b2c3d".to_string(),
      created_at: now_secs(),
      protocol: Some("guided-v1".to_string()),
      name: Some("<b>Tester</b>".to_string()),
      size_bytes: 2048,
      body: serde_json::json!({ "version": 1, "name": "<b>Tester</b>" }),
    })
    .await
    .expect("upload")
  }

  fn admin(db: &Db) -> Admin {
    Admin::for_tests(db.clone(), "https://admin.test", vec![], None)
  }

  async fn list_html(admin: Admin, invite: Option<&str>) -> (StatusCode, String) {
    let session = fling_protocol::user_session(7, "tester");
    let response = list(
      State(admin),
      Extension(session),
      Query(ListQuery {
        invite: invite.map(str::to_string),
      }),
    )
    .await;
    let code = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    (code, String::from_utf8(bytes.to_vec()).expect("utf-8"))
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn an_unknown_id_is_404(pool: PgPool) {
    let db = Db::from_pool(pool);
    let _ = stored(&db).await;
    for id in ["999", "0", "quatsch", "../x", "1.json"] {
      let response = download(State(admin(&db)), UrlPath(id.to_string())).await;
      assert_eq!(response.status(), StatusCode::NOT_FOUND, "{id}");
    }
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_stored_measurement_is_downloaded(pool: PgPool) {
    let db = Db::from_pool(pool);
    let id = stored(&db).await;
    let response = download(State(admin(&db)), UrlPath(id.to_string())).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
      response.headers()[CONTENT_DISPOSITION],
      format!("attachment; filename=\"measurement-{id}.json\"")
    );
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json; charset=utf-8");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    let text = String::from_utf8(bytes.to_vec()).expect("utf-8");
    assert!(text.contains("Tester"), "{text}");
  }

  /// The list shows invite id and name, protocol, name and size, and escapes
  /// whatever the JSON says.
  #[sqlx::test(migrations = "./migrations")]
  async fn the_list_shows_invite_protocol_name_and_size(pool: PgPool) {
    let db = Db::from_pool(pool);
    let id = stored(&db).await;
    let (code, html) = list_html(admin(&db), None).await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains(&format!("href=\"/admin/measurements/{id}\"")));
    assert!(html.contains("#0a1b2c3d"));
    assert!(html.contains("&lt;i&gt;Wurf-Test&lt;/i&gt;"), "the name is escaped");
    assert!(!html.contains("<i>Wurf-Test</i>"));
    assert!(html.contains("guided-v1"));
    assert!(html.contains("&lt;b&gt;Tester&lt;/b&gt;"));
    assert!(!html.contains("<b>Tester</b>"), "escaped only");
    assert!(html.contains("2 kB"));
    assert!(html.contains(&format!("href=\"/measure/replay/?id={id}\"")), "replay link");
    // the tabs are there, "Ergebnisse" is the active one
    assert!(html.contains("nav class=\"tabs\""));
    assert!(html.contains("class=\"active\">Ergebnisse</a>"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_list_can_be_filtered_by_invite(pool: PgPool) {
    let db = Db::from_pool(pool);
    let id = stored(&db).await;
    let (_, html) = list_html(admin(&db), Some("0A1B2C3D")).await;
    assert!(html.contains("gefiltert nach #0a1b2c3d"));
    assert!(html.contains("alle anzeigen"));
    assert!(html.contains(&format!("href=\"/admin/measurements/{id}\"")));

    // a filter that matches nothing says so
    let (_, html) = list_html(admin(&db), Some("ffffffff")).await;
    assert!(html.contains("gefiltert nach #ffffffff"));
    assert!(html.contains("Keine Messung für diese Einladung."));

    // an invalid filter is ignored, the list shows everything
    for invalid in ["abc", "zzzzzzzz", "0a1b2c3d4", "../x"] {
      let (_, html) = list_html(admin(&db), Some(invalid)).await;
      assert!(!html.contains("gefiltert nach"), "{invalid}");
      assert!(html.contains(&format!("href=\"/admin/measurements/{id}\"")), "{invalid}");
    }
  }

  /// Without `DATABASE_URL` there is no storage: the list says so.
  #[tokio::test]
  async fn the_list_without_storage_is_503() {
    let admin = Admin::without_storage(vec![]);
    let session = fling_protocol::user_session(7, "tester");
    let response = list(
      State(admin),
      Extension(session),
      Query(ListQuery { invite: None }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
  }
}
