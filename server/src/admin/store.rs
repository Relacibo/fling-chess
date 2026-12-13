//! JSON files under `ADMIN_DATA`: `admins.json` and `invites.json`.
//!
//! Small enough to keep in plain files: read, change, write. Every write goes
//! through a temporary file plus rename, and one mutex serialises the
//! read-modify-write cycles, so two concurrent requests cannot lose each
//! other's change. Times are unix seconds.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::env;

pub const ADMINS_FILE: &str = "admins.json";
pub const INVITES_FILE: &str = "invites.json";

/// One admin. Either a GitHub id (resolved from a username or bound on the
/// first e-mail login) or a plain e-mail entry that is still waiting for that
/// binding — both fields may be present.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminEntry {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub github_id: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub login: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub email: Option<String>,
  /// GitHub id of the admin who added it, 0 = `mint-measure-invite`.
  #[serde(default)]
  pub added_by: u64,
  #[serde(default)]
  pub added_at: u64,
}

impl AdminEntry {
  /// Stable key for the remove form: `github:<id>` or `email:<address>`.
  pub fn key(&self) -> String {
    match (self.github_id, self.email.as_deref()) {
      (Some(id), _) => format!("github:{id}"),
      (None, Some(email)) => format!("email:{}", email.to_ascii_lowercase()),
      (None, None) => String::new(),
    }
  }
}

/// One invite as the admin backend knows it. The token itself is not stored:
/// it is re-signed from `id`, `label` and `expires_at`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InviteRecord {
  /// 8 lowercase hex chars, also part of the uploaded file names.
  pub id: String,
  pub label: String,
  pub created_by: u64,
  pub created_at: u64,
  pub expires_at: u64,
  #[serde(default)]
  pub revoked: bool,
}

/// `ADMIN_DATA`, default: next to `MEASURE_DIR` (`/data/measurements` ->
/// `/data/admin`), otherwise `./admin-data`.
pub fn dir_from_env() -> PathBuf {
  if let Some(dir) = env::path("ADMIN_DATA") {
    return dir;
  }
  match env::path("MEASURE_DIR").and_then(|dir| dir.parent().map(Path::to_path_buf)) {
    Some(parent) if !parent.as_os_str().is_empty() => parent.join("admin"),
    _ => PathBuf::from("./admin-data"),
  }
}

#[derive(Clone)]
pub struct Store {
  dir: PathBuf,
  /// The read-modify-write lock. Reads do not take it: a rename is atomic, so a
  /// reader sees either the old or the new file.
  lock: Arc<Mutex<()>>,
}

impl Store {
  pub fn new(dir: PathBuf) -> Store {
    Store {
      dir,
      lock: Arc::new(Mutex::new(())),
    }
  }

  pub fn dir(&self) -> &Path {
    &self.dir
  }

  async fn read<T: DeserializeOwned>(&self, file: &str) -> Vec<T> {
    let path = self.dir.join(file);
    let Ok(bytes) = tokio::fs::read(&path).await else {
      return Vec::new(); // not created yet
    };
    match serde_json::from_slice::<Vec<T>>(&bytes) {
      Ok(entries) => entries,
      Err(error) => {
        // a broken file must not take the whole backend down
        tracing::warn!("{}: {error}", path.display());
        Vec::new()
      }
    }
  }

  async fn write<T: Serialize>(&self, file: &str, entries: &[T]) -> Result<(), String> {
    if let Err(error) = tokio::fs::create_dir_all(&self.dir).await {
      return Err(format!("{}: {error}", self.dir.display()));
    }
    let json = match serde_json::to_vec_pretty(entries) {
      Ok(json) => json,
      Err(error) => return Err(format!("{file}: {error}")),
    };
    let temp = self.dir.join(format!(".{file}.tmp"));
    let target = self.dir.join(file);
    if let Err(error) = tokio::fs::write(&temp, &json).await {
      return Err(format!("{}: {error}", temp.display()));
    }
    if let Err(error) = tokio::fs::rename(&temp, &target).await {
      return Err(format!("{}: {error}", target.display()));
    }
    Ok(())
  }

  /* ---------------------------------------------------------------- *
   * admins.json
   * ---------------------------------------------------------------- */

  pub async fn admins(&self) -> Vec<AdminEntry> {
    self.read(ADMINS_FILE).await
  }

  /// Adds an entry unless the same GitHub id or the same e-mail is already
  /// there. `Ok(false)` = duplicate.
  pub async fn add_admin(&self, entry: AdminEntry) -> Result<bool, String> {
    let _guard = self.lock.lock().await;
    let mut entries: Vec<AdminEntry> = self.read(ADMINS_FILE).await;
    let email = entry.email.as_deref().map(str::to_ascii_lowercase);
    let duplicate = entries.iter().any(|existing| {
      entry.github_id.is_some() && existing.github_id == entry.github_id
        || email.is_some() && existing.email.as_deref().map(str::to_ascii_lowercase) == email
    });
    if duplicate {
      return Ok(false);
    }
    entries.push(entry);
    self.write(ADMINS_FILE, &entries).await?;
    Ok(true)
  }

  pub async fn remove_admin(&self, key: &str) -> Result<bool, String> {
    let _guard = self.lock.lock().await;
    let mut entries: Vec<AdminEntry> = self.read(ADMINS_FILE).await;
    let before = entries.len();
    entries.retain(|entry| entry.key() != key);
    if entries.len() == before {
      return Ok(false);
    }
    self.write(ADMINS_FILE, &entries).await?;
    Ok(true)
  }

  /// First login through a verified e-mail: puts the GitHub id onto the entry
  /// that carries one of `emails`. Entries that are already bound are left
  /// alone, so an address can never be taken over by a second account.
  pub async fn bind_email(
    &self,
    emails: &[String],
    github_id: u64,
    login: &str,
  ) -> Result<bool, String> {
    let _guard = self.lock.lock().await;
    let mut entries: Vec<AdminEntry> = self.read(ADMINS_FILE).await;
    let mut bound = false;
    for entry in entries.iter_mut() {
      if entry.github_id.is_some() {
        continue;
      }
      let Some(mail) = entry.email.as_deref() else {
        continue;
      };
      if emails.iter().any(|email| email.eq_ignore_ascii_case(mail)) {
        entry.github_id = Some(github_id);
        entry.login = Some(login.to_string());
        bound = true;
        break;
      }
    }
    if bound {
      self.write(ADMINS_FILE, &entries).await?;
    }
    Ok(bound)
  }

  /* ---------------------------------------------------------------- *
   * invites.json
   * ---------------------------------------------------------------- */

  pub async fn invites(&self) -> Vec<InviteRecord> {
    self.read(INVITES_FILE).await
  }

  pub async fn add_invite(&self, record: InviteRecord) -> Result<(), String> {
    let _guard = self.lock.lock().await;
    let mut entries: Vec<InviteRecord> = self.read(INVITES_FILE).await;
    entries.retain(|existing| existing.id != record.id);
    entries.push(record);
    self.write(INVITES_FILE, &entries).await
  }

  pub async fn revoke_invite(&self, id: &str) -> Result<bool, String> {
    let _guard = self.lock.lock().await;
    let mut entries: Vec<InviteRecord> = self.read(INVITES_FILE).await;
    let mut found = false;
    for entry in entries.iter_mut() {
      if entry.id == id {
        entry.revoked = true;
        found = true;
      }
    }
    if !found {
      return Ok(false);
    }
    self.write(INVITES_FILE, &entries).await?;
    Ok(true)
  }

  /// `true` when the invite is listed as revoked. Unknown ids (links minted by
  /// an older binary, or without an admin data directory) are not revoked.
  pub async fn is_revoked(&self, id: &str) -> bool {
    self
      .invites()
      .await
      .iter()
      .any(|entry| entry.id == id && entry.revoked)
  }
}

/// The login asks the store to bind verified addresses: `admins.json` is the
/// rights list, and an e-mail entry becomes usable once its address shows up
/// verified at a login.
impl crate::auth::Accounts for Store {
  fn bind_emails(
    &self,
    id: u64,
    login: String,
    emails: Vec<String>,
  ) -> crate::auth::Answer<bool> {
    let store = self.clone();
    Box::pin(async move {
      store
        .bind_email(&emails, id, &login)
        .await
        .map_err(|error| error.to_string())
    })
  }
}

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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn dates_are_formatted_in_utc() {
    assert_eq!(fmt_time(0), "1970-01-01 00:00");
    assert_eq!(fmt_time(1_767_225_600), "2026-01-01 00:00");
    assert_eq!(fmt_time(1_767_225_600 + 3661), "2026-01-01 01:01");
    // leap day
    assert_eq!(fmt_time(1_709_164_800), "2024-02-29 00:00");
  }

  #[test]
  fn entry_keys_are_stable() {
    let by_id = AdminEntry {
      github_id: Some(4711),
      login: Some("ok".to_string()),
      ..AdminEntry::default()
    };
    assert_eq!(by_id.key(), "github:4711");
    let by_mail = AdminEntry {
      email: Some("Chef@Example.org".to_string()),
      ..AdminEntry::default()
    };
    assert_eq!(by_mail.key(), "email:chef@example.org");
  }
}
