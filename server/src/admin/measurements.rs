//! "Messungen": the uploaded JSON files in `MEASURE_DIR`.
//!
//! The list reads every file once (they are small) for the name and the throw
//! count; the download hands out the file unchanged. File names are checked
//! strictly against the format the upload writes, so nothing outside
//! `MEASURE_DIR` can be reached.

use std::collections::HashMap;

use axum::extract::{Extension, Path as UrlPath, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::Value;

use super::{fmt_time, render, Admin};
use crate::auth::Session;
use crate::html::escape;

pub fn router() -> Router<Admin> {
  Router::new()
    .route("/admin/measurements", get(list))
    .route("/admin/measurements/{file}", get(download))
}

/// `<unix seconds>-<invite id>-<random>.json`, exactly what the upload route
/// writes: lowercase only, no `/`, no `..`, nothing else.
pub fn valid_file_name(name: &str) -> bool {
  let Some(stem) = name.strip_suffix(".json") else {
    return false;
  };
  let mut parts = stem.split('-');
  let (Some(seconds), Some(invite), Some(random), None) =
    (parts.next(), parts.next(), parts.next(), parts.next())
  else {
    return false;
  };
  let hex8 = |part: &str| {
    part.len() == 8 && part.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
  };
  !seconds.is_empty()
    && seconds.len() <= 12
    && seconds.bytes().all(|byte| byte.is_ascii_digit())
    && hex8(invite)
    && hex8(random)
}

async fn list(State(admin): State<Admin>, Extension(session): Extension<Session>) -> Response {
  let config = admin.config();

  let mut files: Vec<String> = match std::fs::read_dir(&config.measure_dir) {
    Ok(entries) => entries
      .filter_map(Result::ok)
      .filter(|entry| entry.file_type().map(|kind| kind.is_file()).unwrap_or(false))
      .filter_map(|entry| entry.file_name().into_string().ok())
      .filter(|name| valid_file_name(name))
      .collect(),
    Err(_) => Vec::new(),
  };
  // newest first: the name starts with the unix timestamp
  files.sort_by(|a, b| b.cmp(a));

  // label of every invite, for the ones that are no longer in the file
  let labels: HashMap<String, String> = admin
    .store()
    .invites()
    .await
    .into_iter()
    .map(|record| (record.id, record.label))
    .collect();

  let mut rows = String::new();
  for file in &files {
    let invite_id = file.split('-').nth(1).unwrap_or("").to_string();
    let received = file
      .split('-')
      .next()
      .and_then(|seconds| seconds.parse::<u64>().ok())
      .unwrap_or(0);
    let path = config.measure_dir.join(file);
    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    let (name, label, throws) = match std::fs::read(&path) {
      Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => {
          let name = value
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
          let throws = value
            .get("throws")
            .and_then(Value::as_array)
            .map(Vec::len);
          let upload = value.get("upload");
          let label = upload
            .and_then(|upload| upload.get("label"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| labels.get(&invite_id).cloned());
          (name, label, throws)
        }
        Err(_) => (String::new(), None, None),
      },
      Err(_) => (String::new(), None, None),
    };
    let label = label.unwrap_or_else(|| labels.get(&invite_id).cloned().unwrap_or_default());
    rows.push_str(&format!(
      "<tr><td><a href=\"/admin/measurements/{file}\">{file}</a>\
       <div class=\"muted mono small\">{invite_id}</div></td>\
       <td>{label}</td><td>{name}</td>\
       <td class=\"num\">{throws}</td><td class=\"num nowrap\">{size}</td>\
       <td class=\"nowrap\">{received}</td></tr>",
      file = escape(file),
      invite_id = escape(&invite_id),
      label = if label.is_empty() {
        "<span class=\"muted\">–</span>".to_string()
      } else {
        escape(&label)
      },
      name = if name.is_empty() {
        "<span class=\"muted\">–</span>".to_string()
      } else {
        escape(&name)
      },
      throws = throws.map(|count| count.to_string()).unwrap_or_else(|| "–".to_string()),
      size = human_size(size),
      received = escape(&fmt_time(received)),
    ));
  }

  let mut html = String::new();
  if files.is_empty() {
    html.push_str(&format!(
      "<p class=\"empty\">Noch keine Messung in <code>{}</code>.</p>",
      escape(&config.measure_dir.display().to_string())
    ));
  } else {
    html.push_str(&format!(
      "<p class=\"muted small\">{} Datei(en) in <code>{}</code>.</p>",
      files.len(),
      escape(&config.measure_dir.display().to_string())
    ));
    html.push_str(
      "<table><thead><tr><th>Datei</th><th>Einladung</th><th>Name</th>\
       <th class=\"num\">Würfe</th><th class=\"num\">Größe</th><th>Datum</th></tr></thead><tbody>",
    );
    html.push_str(&rows);
    html.push_str("</tbody></table>");
  }
  render(&session, "measurements", "Messungen", &html).into_response()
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
      "<p>Diese Datei gibt es nicht.</p><p><a href=\"/admin/measurements\">Zur Liste</a></p>",
    )),
  )
    .into_response()
}

async fn download(State(admin): State<Admin>, UrlPath(file): UrlPath<String>) -> Response {
  let config = admin.config();
  if !valid_file_name(&file) {
    return not_found();
  }
  let Ok(bytes) = tokio::fs::read(config.measure_dir.join(&file)).await else {
    return not_found();
  };
  (
    StatusCode::OK,
    [
      (CONTENT_TYPE, "application/json; charset=utf-8".to_string()),
      (
        CONTENT_DISPOSITION,
        format!("attachment; filename=\"{file}\""),
      ),
    ],
    bytes,
  )
    .into_response()
}

#[cfg(test)]
mod tests {
  use super::*;

  use crate::admin::{Admin, Store};
  use crate::measure;

  const NAME: &str = "1767225600-0a1b2c3d-89abcdef.json";

  #[test]
  fn the_server_format_is_accepted() {
    assert!(valid_file_name(NAME));
    assert!(valid_file_name("1-00000000-ffffffff.json"));
  }

  #[test]
  fn anything_else_is_rejected() {
    for name in [
      "../../etc/passwd",
      "../x",
      "a/b.json",
      "a-0a1b2c3d-89abcdef.json/../x",
      NAME.trim_end_matches(".json"),
      "1767225600-0A1B2C3D-89abcdef.json",
      "1767225600-0a1b2c3d.json",
      "1767225600-0a1b2c3d-89abcdef-11.json",
      "-0a1b2c3d-89abcdef.json",
      ".json",
      "",
    ] {
      assert!(!valid_file_name(name), "must be rejected: {name:?}");
    }
  }

  #[tokio::test]
  async fn a_traversing_download_is_404() {
    let dir = std::env::temp_dir().join(format!("fc-admin-dl-{}", measure::random_hex(10)));
    std::fs::create_dir_all(&dir).expect("dir");
    let admin = Admin::for_tests(Store::new(dir.clone()), "https://admin.test", vec![], None);
    for file in ["../x", "a/b.json", "..%2fx", "1767225600-0a1b2c3d-89abcdef.json"] {
      let response = download(State(admin.clone()), UrlPath(file.to_string())).await;
      assert_eq!(response.status(), StatusCode::NOT_FOUND, "{file}");
    }
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn an_existing_file_is_downloaded() {
    let dir = std::env::temp_dir().join(format!("fc-admin-dl-{}", measure::random_hex(10)));
    let measure_dir = dir.join("measurements");
    std::fs::create_dir_all(&measure_dir).expect("dir");
    std::fs::write(measure_dir.join(NAME), b"{\"version\":1}").expect("file");
    let admin = Admin::for_tests(Store::new(dir.clone()), "https://admin.test", vec![], None);
    let response = download(State(admin), UrlPath(NAME.to_string())).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
      response.headers()[CONTENT_DISPOSITION],
      format!("attachment; filename=\"{NAME}\"")
    );
    std::fs::remove_dir_all(&dir).ok();
  }

  /// The list renders file, invite label, name and throw count, and escapes
  /// whatever the JSON says.
  #[tokio::test]
  async fn the_list_shows_name_and_throws() {
    let dir = std::env::temp_dir().join(format!("fc-admin-list-{}", measure::random_hex(10)));
    let measure_dir = dir.join("measurements");
    std::fs::create_dir_all(&measure_dir).expect("dir");
    let body = serde_json::json!({
      "version": 1,
      "name": "<b>Tester</b>",
      "throws": [{ "id": "t1" }, { "id": "t2" }],
      "upload": { "invite": "0a1b2c3d", "label": "Wurf-Test" },
    });
    std::fs::write(measure_dir.join(NAME), serde_json::to_vec(&body).unwrap()).expect("file");

    let admin = Admin::for_tests(Store::new(dir.clone()), "https://admin.test", vec![], None);
    let session = crate::admin::Session {
      id: 7,
      login: "tester".to_string(),
      exp: fling_protocol::now_secs() + 60,
    };
    let response = list(State(admin.clone()), Extension(session)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
      .await
      .expect("body");
    let html = String::from_utf8(bytes.to_vec()).expect("utf-8");
    assert!(html.contains(NAME));
    assert!(html.contains("&lt;b&gt;Tester&lt;/b&gt;"));
    assert!(html.contains("Wurf-Test"));
    assert!(html.contains(&format!("href=\"/admin/measurements/{NAME}\"")));
    std::fs::remove_dir_all(&dir).ok();
  }
}
