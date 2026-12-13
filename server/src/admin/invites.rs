//! "Einladungen": list, mint and revoke measurement invites.
//!
//! The token itself lives only in the link — the database keeps id, label and
//! expiry, and the token is re-signed from those three values when the list is
//! rendered. Revoking therefore only sets `revoked_at`, which the upload route
//! reads inside its transaction.

use std::collections::HashMap;

use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use fling_protocol::{now_secs, sign_invite, Invite, MeasureInvite};
use serde::Deserialize;

use super::{fmt_time, not_configured, render, storage_error, Admin, Config};
use crate::auth::Session;
use crate::db::InviteRecord;
use crate::html::escape;
use crate::measure;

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
  #[serde(default)]
  label: String,
  /// Days until the link expires; empty = 30.
  #[serde(default)]
  days: String,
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
  let label = form.label.trim();
  if label.is_empty() || label.chars().count() > 40 {
    return Redirect::to("/admin/invites?error=label").into_response();
  }
  let days = match form.days.trim() {
    "" => 30,
    text => match text.parse::<u64>() {
      Ok(days) if (1..=365).contains(&days) => days,
      _ => return Redirect::to("/admin/invites?error=days").into_response(),
    },
  };
  // without the secret no token can be signed (and the list could not link it)
  if config.invite_key.is_none() {
    return Redirect::to("/admin/invites?error=measure").into_response();
  }
  let invite: MeasureInvite = measure::new_invite(label, days);
  let record = InviteRecord {
    id: invite.i.clone(),
    label: invite.n.clone(),
    created_by: session.github_id().unwrap_or(0),
    created_at: now_secs(),
    expires_at: invite.e,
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
    "label" => "Die Bezeichnung muss zwischen 1 und 40 Zeichen lang sein.",
    "days" => "Die Gültigkeit muss zwischen 1 und 365 Tagen liegen.",
    "measure" => "Ohne INVITE_SECRET lassen sich keine Einladungen erzeugen.",
    "write" => "Die Änderung konnte nicht gespeichert werden.",
    "unknown" => "Diese Einladung gibt es nicht (mehr).",
    _ => "Die Eingabe war ungültig.",
  }
}

/// The token of a record, re-signed with the `"invite"` key of
/// `INVITE_SECRET`. Expired dates are re-signed too: the token does not change,
/// only its expiry matters.
fn token_of(config: &Config, record: &InviteRecord) -> Option<String> {
  let secret = config.invite_key.as_deref()?;
  Some(sign_invite(
    secret,
    &Invite::Measure(MeasureInvite {
      n: record.label.clone(),
      i: record.id.clone(),
      e: record.expires_at,
    }),
  ))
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

  if let Some(id) = created.filter(|id| records.iter().any(|record| record.id == *id)) {
    let record = records.iter().find(|record| record.id == id).expect("checked");
    html.push_str(&format!(
      "<div class=\"notice good\"><p><strong>Einladung „{label}“ erstellt.</strong> \
       Der Link lässt sich hier kopieren – er gilt bis {until}.</p>{}</div>",
      link_block(config, record),
      label = escape(&record.label),
      until = escape(&fmt_time(record.expires_at)),
    ));
  }

  html.push_str(
    "<h2>Neue Einladung</h2>\
     <form class=\"inline\" method=\"post\" action=\"/admin/invites\">\
     <label>Bezeichnung<input type=\"text\" name=\"label\" maxlength=\"40\" required \
     placeholder=\"z. B. Wurf-Test Köln\"></label>\
     <label>Gültig (Tage)<input type=\"number\" name=\"days\" value=\"30\" min=\"1\" max=\"365\"></label>\
     <button class=\"primary\" type=\"submit\">Einladung erzeugen</button></form>",
  );

  html.push_str("<h2>Einladungen</h2>");
  if records.is_empty() {
    html.push_str("<p class=\"empty\">Noch keine Einladung.</p>");
    return render(session, "invites", "Einladungen", &html).into_response();
  }

  html.push_str(
    "<table><thead><tr><th>Bezeichnung</th><th>Erstellt</th><th>Läuft ab</th>\
     <th class=\"num\">Uploads</th><th>Status</th><th>Link</th></tr></thead><tbody>",
  );
  for record in records {
    let count = uploads.get(&record.id).copied().unwrap_or(0);
    let (status, state) = if record.revoked {
      ("Zurückgezogen", "bad")
    } else if record.expires_at <= now {
      ("Abgelaufen", "warn")
    } else {
      ("Aktiv", "ok")
    };
    let created_by = if record.created_by == 0 {
      "Kommandozeile".to_string()
    } else {
      match logins.get(&record.created_by) {
        Some(login) => format!("{} (#{})", escape(login), record.created_by),
        None => format!("#{}", record.created_by),
      }
    };
    let link = if record.revoked || record.expires_at <= now {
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
        id = escape(&record.id),
      )
    };
    html.push_str(&format!(
      "<tr><td><strong>{label}</strong><div class=\"muted mono small\">#{id}</div>{revoke}</td>\
       <td class=\"nowrap\">{created_by}<div class=\"muted small\">{created}</div></td>\
       <td class=\"nowrap\">{expires}</td>\
       <td class=\"num\">{count}</td>\
       <td><span class=\"badge {state}\">{status}</span></td>\
       <td>{link}</td></tr>",
      label = escape(&record.label),
      id = escape(&record.id),
      created = escape(&fmt_time(record.created_at)),
      expires = escape(&fmt_time(record.expires_at)),
      revoke = revoke,
      count = count,
      state = state,
      status = status,
      link = link,
    ));
  }
  html.push_str("</tbody></table>");
  html.push_str(COPY_SCRIPT);
  render(session, "invites", "Einladungen", &html).into_response()
}

/// Read-only link field plus a copy button (the only JavaScript on the page).
fn link_block(config: &Config, record: &InviteRecord) -> String {
  let Some(token) = token_of(config, record) else {
    return "<span class=\"muted\">INVITE_SECRET fehlt</span>".to_string();
  };
  let link = measure::link(&config.link_base, &token);
  format!(
    "<div class=\"copyrow\"><input type=\"text\" readonly value=\"{link}\" \
     onclick=\"this.select()\"><button type=\"button\" data-copy=\"{link}\">Kopieren</button></div>",
    link = escape(&link),
  )
}

const COPY_SCRIPT: &str = "<script>\
document.querySelectorAll('[data-copy]').forEach(function (button) {\
button.addEventListener('click', function () {\
var text = button.getAttribute('data-copy');\
navigator.clipboard.writeText(text).then(function () {\
var label = button.textContent;\
button.textContent = 'Kopiert';\
setTimeout(function () { button.textContent = label; }, 1500);\
});});});\
</script>";
