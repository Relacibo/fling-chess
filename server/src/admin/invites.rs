//! "Einladungen": list, mint and revoke measurement invites.
//!
//! The token itself lives only in the link — the database keeps id and the
//! optional name, and the token is re-signed from those when the list is
//! rendered. Revoking therefore only sets `revoked_at`, which the upload route
//! reads inside its transaction. An invite has no expiry: it is good until an
//! admin revokes it (legacy rows may still carry a date, which stays valid).

use std::collections::HashMap;

use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use fling_protocol::{now_secs, MeasureInvite};
use serde::Deserialize;

use super::{copy_row, fmt_time, not_configured, render_measure, storage_error, Admin, Config, COPY_SCRIPT};
use crate::auth::Session;
use crate::db::InviteRecord;
use crate::html::escape;
use crate::measure::{self, MAX_INVITE_NAME};

pub fn router() -> Router<Admin> {
  Router::new()
    .route("/admin/invites", get(list).post(create))
    .route("/admin/invites/{id}/revoke", post(revoke))
}

#[derive(Deserialize)]
struct ListQuery {
  /// Id of the invite that was just created (from the redirect).
  created: Option<String>,
  error: Option<String>,
}

#[derive(Deserialize)]
struct CreateForm {
  /// Name of the invited person; optional, empty = no name.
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
  let records = match db.invites().await {
    Ok(records) => records,
    Err(error) => return storage_error(&error),
  };
  // the "Uploads" column: one count per invite, missing ids are zero
  let uploads = match db.upload_counts().await {
    Ok(counts) => counts,
    Err(error) => {
      tracing::warn!("cannot count measurements: {error}");
      HashMap::new()
    }
  };
  let logins = admin.login_map().await;
  list_page(
    admin.config(),
    &session,
    &records,
    &logins,
    &uploads,
    query.error.as_deref(),
    query.created.as_deref(),
  )
}

async fn create(
  State(admin): State<Admin>,
  Extension(session): Extension<Session>,
  Form(form): Form<CreateForm>,
) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  let config = admin.config();
  let name = form.name.trim();
  if name.chars().count() > MAX_INVITE_NAME {
    return Redirect::to("/admin/invites?error=name").into_response();
  }
  // without the secret no token can be signed (and the list could not link it)
  if config.invite_key.is_none() {
    return Redirect::to("/admin/invites?error=measure").into_response();
  }
  let invite: MeasureInvite = measure::new_invite(Some(name));
  let record = InviteRecord {
    id: invite.i.clone(),
    name: invite.n.clone(),
    created_by: session.github_id().unwrap_or(0),
    created_at: now_secs(),
    expires_at: None,
    revoked: false,
  };
  if let Err(error) = db.add_invite(record).await {
    tracing::warn!("cannot store invite: {error}");
    return Redirect::to("/admin/invites?error=write").into_response();
  }
  // the link is signed from the stored record when the list is rendered
  Redirect::to(&format!("/admin/invites?created={}", invite.i)).into_response()
}

async fn revoke(State(admin): State<Admin>, UrlPath(id): UrlPath<String>) -> Response {
  let Some(db) = admin.storage() else {
    return not_configured();
  };
  match db.revoke_invite(&id).await {
    Ok(true) => {
      tracing::info!("invite {id} revoked");
      Redirect::to("/admin/invites").into_response()
    }
    Ok(false) => Redirect::to("/admin/invites?error=unknown").into_response(),
    Err(error) => {
      tracing::warn!("cannot revoke invite {id}: {error}");
      Redirect::to("/admin/invites?error=write").into_response()
    }
  }
}

fn error_message(code: &str) -> &'static str {
  match code {
    "name" => "Der Name darf höchstens 40 Zeichen lang sein.",
    "measure" => "Ohne INVITE_SECRET lassen sich keine Einladungen erzeugen.",
    "write" => "Die Änderung konnte nicht gespeichert werden.",
    "unknown" => "Diese Einladung gibt es nicht (mehr).",
    _ => "Die Eingabe war ungültig.",
  }
}

/// The token of a record, re-signed with the `"invite"` key of
/// `INVITE_SECRET`. A legacy expiry is not part of the token any more, only the
/// list still shows it.
fn token_of(config: &Config, record: &InviteRecord) -> Option<String> {
  measure::signed_token(
    config.invite_key.as_deref(),
    &MeasureInvite {
      i: record.id.clone(),
      n: record.name.clone(),
    },
  )
}

/// A legacy invite whose date has passed; new invites have no date at all.
fn is_expired(record: &InviteRecord, now: u64) -> bool {
  record.expires_at.is_some_and(|expires_at| expires_at <= now)
}

fn list_page(
  config: &Config,
  session: &Session,
  records: &[InviteRecord],
  logins: &HashMap<u64, String>,
  uploads: &HashMap<String, i64>,
  error: Option<&str>,
  created: Option<&str>,
) -> Response {
  let now = now_secs();

  let mut html = String::new();
  if let Some(message) = error.map(error_message) {
    html.push_str(&format!("<div class=\"notice bad\">{}</div>", escape(message)));
  }

  if let Some(record) = created.and_then(|id| records.iter().find(|record| record.id == id)) {
    let for_name = match record.name.as_deref() {
      Some(name) => format!(" für <strong>{}</strong>", escape(name)),
      None => String::new(),
    };
    html.push_str(&format!(
      "<div class=\"notice good\"><p><strong>Einladung #{id} erstellt</strong>{for_name}. \
       Der Link gilt, bis du die Einladung widerrufst; die Checkbox <strong>Blind</strong> \
       oben stellt ihn auf den Blindtest um.</p>{}</div>",
      link_block(config, record),
      id = escape(&record.id),
    ));
  }

  html.push_str(&format!(
    "<h2>Neue Einladung</h2>\
     <form class=\"inline\" method=\"post\" action=\"/admin/invites\">\
     <label>Name (optional)<input type=\"text\" name=\"name\" maxlength=\"{max}\" \
     placeholder=\"z. B. Anna\"></label>\
     <button class=\"primary\" type=\"submit\">Einladung erzeugen</button></form>\
     <p class=\"muted small\">Der Name ist nur eine Notiz für dich und füllt das Namensfeld \
     der Messseite vor. Ohne Namen zählt allein die id. Ein Link gilt für beide Tests: \
     die Checkbox <strong>Blind</strong> über der Liste stellt alle Links auf den \
     Blindtest um (<code>&amp;test=blind</code>, kein Flug, keine Rückmeldung). Welcher \
     Test gelaufen ist, sagt das Protokoll des Ergebnisses \
     (<code>guided-v3</code>/<code>blind-v1</code>).</p>",
    max = MAX_INVITE_NAME,
  ));

  html.push_str("<h2>Einladungen</h2>");
  if records.is_empty() {
    html.push_str("<p class=\"empty\">Noch keine Einladung.</p>");
    return render_measure(session, "invites", "Einladungen", &html).into_response();
  }

  html.push_str(
    "<div class=\"table-tools\"><label class=\"inline\">\
     <input type=\"checkbox\" data-blind-all> Blind</label>\
     <span class=\"muted small\">Links mit <code>&amp;test=blind</code> — kein Flug, \
     keine Rückmeldung</span></div>",
  );
  html.push_str(
    "<table><thead><tr><th>Einladung</th><th>Name</th><th>Erstellt von</th>\
     <th>Erstellt am</th><th class=\"num\">Uploads</th><th>Status</th>\
     <th>Link</th><th></th></tr></thead><tbody>",
  );
  for record in records {
    let id = escape(&record.id);
    let count = uploads.get(&record.id).copied().unwrap_or(0);
    let expired = is_expired(record, now);
    let (status, state) = if record.revoked {
      ("Widerrufen", "bad")
    } else if expired {
      ("Abgelaufen", "warn")
    } else {
      ("Aktiv", "ok")
    };
    let created_by = if record.created_by == 0 {
      "Kommandozeile".to_string()
    } else {
      match logins.get(&record.created_by) {
        Some(login) => escape(login),
        None => format!("#{}", record.created_by),
      }
    };
    let name = match record.name.as_deref() {
      Some(name) => escape(name),
      None => "<span class=\"muted\">—</span>".to_string(),
    };
    let link = if record.revoked || expired {
      "<span class=\"muted\">–</span>".to_string()
    } else {
      link_block(config, record)
    };
    let revoke = if record.revoked {
      String::new()
    } else {
      format!(
        "<form method=\"post\" action=\"/admin/invites/{id}/revoke\" \
         onsubmit=\"return confirm('Einladung wirklich widerrufen?');\">\
         <button class=\"danger\" type=\"submit\">Widerrufen</button></form>",
      )
    };
    html.push_str(&format!(
      "<tr><td><span class=\"mono\">#{id}</span></td><td>{name}</td>\
       <td class=\"nowrap\">{created_by}</td>\
       <td class=\"nowrap\">{created}</td>\
       <td class=\"num\"><a href=\"/admin/measurements?invite={id}\">{count}</a></td>\
       <td><span class=\"badge {state}\">{status}</span></td>\
       <td>{link}</td><td>{revoke}</td></tr>",
      created = escape(&fmt_time(record.created_at)),
    ));
  }
  html.push_str("</tbody></table>");
  html.push_str(COPY_SCRIPT);
  render_measure(session, "invites", "Einladungen", &html).into_response()
}

/// The link of an invite with a copy button.
///
/// The field carries both values: `data-guided` is the guided test, `data-blind`
/// the same token with `&test=blind` (no flight, no feedback). The checkbox above
/// the list switches every field between them; the invite itself stores no test
/// mode, and which test ran says the protocol of the upload.
fn link_block(config: &Config, record: &InviteRecord) -> String {
  let Some(token) = token_of(config, record) else {
    return "<span class=\"muted\">INVITE_SECRET fehlt</span>".to_string();
  };
  let guided = measure::link(&config.link_base, &token);
  let blind = measure::link_for(&config.link_base, &token, true);
  format!(
    "<div class=\"copyrow\" data-guided=\"{guided}\" data-blind=\"{blind}\">\
     <input type=\"text\" readonly value=\"{guided}\" onclick=\"this.select()\">\
     <button type=\"button\" data-copy=\"{guided}\">Kopieren</button></div>",
    guided = escape(&guided),
    blind = escape(&blind),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  use crate::auth;
  use crate::db::Db;
  use axum::body::Body;
  use axum::http::{header::COOKIE, Request as HttpRequest, StatusCode};
  use sqlx::PgPool;
  use tower::ServiceExt;

  fn admin(db: &Db) -> Admin {
    Admin::for_tests(db.clone(), "https://admin.test", vec![7], None)
  }

  fn cookie(admin: &Admin) -> String {
    let session = fling_protocol::user_session(7, "chef");
    let value = admin.auth.signed_session(&session).expect("signed");
    format!("{}={value}", auth::SESSION_COOKIE)
  }

  async fn page(app: axum::Router, cookie: &str, uri: &str) -> (StatusCode, String) {
    let response = app
      .oneshot(
        HttpRequest::builder()
          .uri(uri)
          .header(COOKIE, cookie)
          .body(Body::empty())
          .unwrap(),
      )
      .await
      .expect("response");
    let code = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    (code, String::from_utf8(bytes.to_vec()).expect("utf-8"))
  }

  /// Creates one invite through the handler, as the form does.
  async fn create_invite(admin: &Admin, name: &str) -> String {
    let session = fling_protocol::user_session(7, "chef");
    let response = create(
      State(admin.clone()),
      Extension(session),
      Form(CreateForm {
        name: name.to_string(),
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"].to_str().expect("location");
    location
      .strip_prefix("/admin/invites?created=")
      .expect("redirect with the new id")
      .to_string()
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn creating_an_invite_stores_the_name_and_no_expiry(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let id = create_invite(&admin, "  Anna  ").await;
    assert_eq!(id.len(), 8);
    let records = db.invites().await.expect("list");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, id);
    assert_eq!(records[0].name.as_deref(), Some("Anna"));
    assert_eq!(records[0].expires_at, None);
    assert_eq!(records[0].created_by, 7);

    // a second one without a name
    create_invite(&admin, "   ").await;
    let records = db.invites().await.expect("list");
    assert_eq!(records.len(), 2);
    assert!(records.iter().any(|record| record.name.is_none()));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_name_longer_than_40_chars_is_refused(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let session = fling_protocol::user_session(7, "chef");
    let response = create(
      State(admin.clone()),
      Extension(session),
      Form(CreateForm {
        name: "x".repeat(MAX_INVITE_NAME + 1),
      }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/admin/invites?error=name");
    assert!(db.invites().await.expect("list").is_empty());
  }

  /// One checkbox above the list switches every link to the blind test: the
  /// same token, only `&test=blind` differs, and nothing is stored.
  #[sqlx::test(migrations = "./migrations")]
  async fn the_switch_above_the_list_turns_the_links_blind(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let first = create_invite(&admin, "Anna").await;
    create_invite(&admin, "Bert").await;

    let (_, html) = page(crate::admin::router(admin.clone()), &cookie(&admin), "/admin/invites").await;
    // one switch for the table, two link fields (the attribute, not the script)
    assert_eq!(html.matches("data-blind-all>").count(), 1);
    assert_eq!(html.matches("data-guided=").count(), 2);
    assert_eq!(html.matches("data-blind=").count(), 2);
    assert_eq!(html.matches("Kopieren").count(), 2);

    // each field carries the guided link as its value and the blind one behind it
    for row in html.split("class=\"copyrow\"").skip(1) {
      let guided = row.split("data-guided=\"").nth(1).and_then(|r| r.split('"').next()).expect("guided");
      let blind = row.split("data-blind=\"").nth(1).and_then(|r| r.split('"').next()).expect("blind");
      assert!(guided.contains("/measure/?invite="), "{guided}");
      assert!(!guided.contains("test=blind"), "{guided}");
      assert_eq!(blind, &format!("{guided}&amp;test=blind"));
      assert!(row.contains(&format!("value=\"{guided}\"")));
    }

    // the created notice shows its link too (the switch then flips both)
    let (_, html) = page(
      crate::admin::router(admin.clone()),
      &cookie(&admin),
      &format!("/admin/invites?created={first}"),
    )
    .await;
    assert!(html.contains(&format!("Einladung #{first} erstellt")));
    assert_eq!(html.matches("data-guided=").count(), 3, "notice and two rows");
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_list_shows_id_name_login_uploads_and_status(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    db.add_admin(crate::db::AdminEntry {
      github_id: Some(7),
      login: Some("chef".to_string()),
      added_by: 1,
      added_at: now_secs(),
      ..crate::db::AdminEntry::default()
    })
    .await
    .expect("admin");
    let id = create_invite(&admin, "Anna").await;
    let cookie = cookie(&admin);
    let app = crate::admin::router(admin.clone());
    let (code, html) = page(app, &cookie, "/admin/invites").await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains(&format!("#{id}")), "the id is visible");
    assert!(html.contains("Anna"));
    assert!(html.contains("chef"), "the GitHub login, not the id");
    assert!(html.contains(&format!("/admin/measurements?invite={id}")));
    assert!(html.contains("Aktiv"));
    assert!(html.contains("Kopieren"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_created_invite_is_announced_with_its_link(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let id = create_invite(&admin, "Anna").await;
    let cookie = cookie(&admin);
    let app = crate::admin::router(admin);
    let (code, html) = page(app, &cookie, &format!("/admin/invites?created={id}")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains(&format!("Einladung #{id} erstellt")), "{html}");
    assert!(html.contains("für <strong>Anna</strong>"));
    assert!(html.contains("/measure/?invite="));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn revoked_and_unknown_ids(pool: PgPool) {
    let db = Db::from_pool(pool);
    let admin = admin(&db);
    let id = create_invite(&admin, "Anna").await;
    let response = revoke(State(admin.clone()), UrlPath(id.clone())).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(db.is_revoked(&id).await.expect("revoked"));
    let (_, html) = page(crate::admin::router(admin.clone()), &cookie(&admin), "/admin/invites").await;
    assert!(html.contains("Widerrufen"));
    assert!(!html.contains("Kopieren"), "no link for a revoked invite");

    let response = revoke(State(admin), UrlPath("ffffffff".to_string())).await;
    assert_eq!(response.headers()["location"], "/admin/invites?error=unknown");
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_creator_falls_back_to_the_id_and_to_the_command_line(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_invite(InviteRecord {
      id: "aaaaaaaa".to_string(),
      name: None,
      created_by: 4242,
      created_at: now_secs(),
      expires_at: None,
      revoked: false,
    })
    .await
    .expect("invite");
    db.add_invite(InviteRecord {
      id: "bbbbbbbb".to_string(),
      name: Some("<i>X</i>".to_string()),
      created_by: 0,
      created_at: now_secs(),
      expires_at: None,
      revoked: false,
    })
    .await
    .expect("invite");
    let (_, html) = page(crate::admin::router(admin(&db)), &cookie(&admin(&db)), "/admin/invites").await;
    assert!(html.contains("#4242"), "no login known: numeric fallback");
    assert!(html.contains("Kommandozeile"));
    assert!(html.contains("&lt;i&gt;X&lt;/i&gt;"), "the name is escaped");
    assert!(!html.contains("<i>X</i>"));
    assert!(html.contains(">—<"), "no name shows a dash");
  }

  /// A legacy row with a past `expires_at` still says "Abgelaufen" and has no
  /// link any more.
  #[sqlx::test(migrations = "./migrations")]
  async fn a_legacy_expired_invite_says_so(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_invite(InviteRecord {
      id: "aaaaaaaa".to_string(),
      name: None,
      created_by: 0,
      created_at: 1,
      expires_at: Some(now_secs() - 1),
      revoked: false,
    })
    .await
    .expect("invite");
    let (_, html) = page(crate::admin::router(admin(&db)), &cookie(&admin(&db)), "/admin/invites").await;
    assert!(html.contains("Abgelaufen"));
    assert!(!html.contains("Kopieren"));
  }
}
