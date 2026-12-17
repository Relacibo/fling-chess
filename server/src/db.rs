//! PostgreSQL storage: admins, measurement invites and measurements.
//!
//! Nothing else lives in a database. Sessions and room invitations are signed
//! tokens (`fling-protocol`) and the games themselves are in memory, so the
//! server also runs without one — then `DATABASE_URL` is unset, no [`Db`] is
//! built and the admin backend plus the upload route answer 503 (see
//! `main`).
//!
//! Deliberately no `query!`/`query_as!` macros: they need a reachable database
//! (or a checked-in `.sqlx` cache) at compile time, and the Docker image is
//! built without one. Everything below is `sqlx::query` with `.bind()`, the
//! schema comes from `migrations/`.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::types::Json;

use crate::auth::{
  AccountView, Accounts, Answer, ConnectionView, DeleteOutcome, LinkOutcome, LoginAccount,
  UnlinkOutcome,
};
use crate::measure::MAX_UPLOADS;
use fling_protocol::Provider;

/// Connections in the pool: one server, a handful of admin pages.
const MAX_CONNECTIONS: u32 = 5;
/// Do not queue requests forever when the database is gone.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// Short result type: these errors are logged, never shown to a client.
type Result<T> = std::result::Result<T, String>;

/// `(github_id, login, email, added_by, added_at)` as the columns come back.
type AdminColumns = (Option<i64>, Option<String>, Option<String>, String, i64);
/// `(id, invite_id, invite name, created_at, protocol, name, size_bytes)` of a
/// measurement joined with its invite.
type MeasurementColumns = (i64, String, Option<String>, i64, Option<String>, Option<String>, i32);
/// `(id, github_id, login, name, prefix, created_at, last_used_at, revoked)` of
/// an API key.
type KeyColumns = (i64, i64, Option<String>, String, String, i64, Option<i64>, bool);
/// `(id, name, created_by, created_at, expires_at, revoked)` of an invite.
type InviteColumns = (String, Option<String>, String, i64, Option<i64>, bool);
/// `(id, provider, provider_id, login, created_at)` of an OAuth connection.
type ConnectionColumns = (i64, String, String, String, i64);

/// The connection pool plus every query the server makes.
#[derive(Clone)]
pub struct Db {
  pool: PgPool,
}

/* ------------------------------------------------------------------ *
 * rows
 * ------------------------------------------------------------------ */

/// One admin. Either a GitHub id (resolved from a username or bound on the
/// first e-mail login) or a plain e-mail entry that is still waiting for that
/// binding — both fields may be present.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdminEntry {
  pub github_id: Option<u64>,
  pub login: Option<String>,
  pub email: Option<String>,
  /// GitHub id of the admin who added it, 0 = `mint-measure-invite`.
  pub added_by: u64,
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
/// it is re-signed from `id` and the optional name.
#[derive(Clone, Debug)]
pub struct InviteRecord {
  /// 8 lowercase hex chars, also the id inside the token.
  pub id: String,
  /// Optional name of the invited person; `None` for legacy rows.
  pub name: Option<String>,
  pub created_by: u64,
  pub created_at: u64,
  /// Only legacy rows still carry an expiry. New invites have none and are
  /// good until somebody revokes them.
  pub expires_at: Option<u64>,
  pub revoked: bool,
}

/// One measurement as the list needs it — without the body.
#[derive(Clone, Debug)]
pub struct MeasurementRow {
  pub id: i64,
  pub invite_id: String,
  /// Name of the invite, for the "Einladung" column.
  pub invite_name: Option<String>,
  pub created_at: u64,
  pub protocol: Option<String>,
  pub name: Option<String>,
  pub size_bytes: i64,
}

/// What an upload brings along. Everything is already validated by the route.
pub struct NewMeasurement {
  pub invite_id: String,
  pub created_at: u64,
  pub protocol: Option<String>,
  pub name: Option<String>,
  /// Bytes as uploaded; `jsonb` re-formats the text, so this is the original.
  pub size_bytes: i64,
  pub body: Value,
}

/// One API key as the admin pages and the MCP endpoint need it — never the
/// token itself, only the hash (not selected here) and the shown prefix.
#[derive(Clone, Debug)]
pub struct KeyRow {
  pub id: i64,
  pub github_id: u64,
  /// Login at creation time; `None` for bootstrap admins without a stored row.
  pub login: Option<String>,
  /// Free text the admin typed ("Claude Desktop"), not unique.
  pub name: String,
  /// First characters of the token (`flc_0a1b2c3d`).
  pub prefix: String,
  pub created_at: u64,
  pub last_used_at: Option<u64>,
  pub revoked: bool,
}

/// Why an upload did not happen. Anything that is not the client's fault is
/// [`UploadError::Storage`] and stays in the log.
#[derive(Debug)]
pub enum UploadError {
  /// The invite is unknown, revoked or expired.
  Forbidden,
  /// The invite has reached [`MAX_UPLOADS`].
  TooMany,
  /// `jsonb` refused the body, e.g. a `\u0000` inside a string.
  InvalidBody,
  Storage(String),
}

/* ------------------------------------------------------------------ *
 * connection
 * ------------------------------------------------------------------ */

impl Db {
  /// Connects and brings the schema up to date. A failure here is fatal for
  /// the caller: the server does not start with a broken database.
  pub async fn connect(url: &str) -> Result<Db> {
    let pool = PgPoolOptions::new()
      .max_connections(MAX_CONNECTIONS)
      .acquire_timeout(ACQUIRE_TIMEOUT)
      .connect(url)
      .await
      .map_err(|error| format!("connect: {error}"))?;
    sqlx::migrate!("./migrations")
      .run(&pool)
      .await
      .map_err(|error| format!("migrate: {error}"))?;
    Ok(Db { pool })
  }

  /// For tests: `#[sqlx::test]` hands out a migrated pool for a throwaway
  /// database.
  #[cfg(test)]
  pub fn from_pool(pool: PgPool) -> Db {
    Db { pool }
  }

  /* ---------------------------------------------------------------- *
   * admins
   * ---------------------------------------------------------------- */

  pub async fn admins(&self) -> Result<Vec<AdminEntry>> {
    // `added_by` is text (a future value may be a login name); today it holds
    // the numeric id, or "0" for the command line.
    let rows: Vec<AdminColumns> = sqlx::query_as(
      "SELECT github_id, login, email, added_by, added_at FROM admins ORDER BY added_at, id",
    )
    .fetch_all(&self.pool)
    .await
    .map_err(failed)?;
    Ok(
      rows
        .into_iter()
        .map(|(github_id, login, email, added_by, added_at)| AdminEntry {
          github_id: github_id.and_then(|id| u64::try_from(id).ok()),
          login,
          email,
          added_by: text_id(&added_by),
          added_at: unsecs(added_at),
        })
        .collect(),
    )
  }

  /// `true` when the id is on the list.
  pub async fn is_admin(&self, github_id: u64) -> Result<bool> {
    let found: bool =
      sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM admins WHERE github_id = $1)")
        .bind(secs(github_id))
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
    Ok(found)
  }

  /// Adds an entry unless the same GitHub id or the same e-mail is already
  /// there. `Ok(false)` = duplicate.
  pub async fn add_admin(&self, entry: AdminEntry) -> Result<bool> {
    let email = entry.email.map(|email| email.to_ascii_lowercase());
    let inserted = sqlx::query(
      "INSERT INTO admins (github_id, login, email, added_by, added_at) \
       VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
    )
    .bind(entry.github_id.map(secs))
    .bind(entry.login)
    .bind(email)
    .bind(id_text(entry.added_by))
    .bind(secs(entry.added_at))
    .execute(&self.pool)
    .await
    .map_err(failed)?
    .rows_affected();
    Ok(inserted > 0)
  }

  /// Removes the entry behind an [`AdminEntry::key`]. `Ok(false)` = unknown.
  pub async fn remove_admin(&self, key: &str) -> Result<bool> {
    let removed = if let Some(id) = key.strip_prefix("github:") {
      let Ok(id) = id.parse::<u64>() else {
        return Ok(false);
      };
      sqlx::query("DELETE FROM admins WHERE github_id = $1")
        .bind(secs(id))
        .execute(&self.pool)
        .await
        .map_err(failed)?
        .rows_affected()
    } else if let Some(email) = key.strip_prefix("email:") {
      sqlx::query("DELETE FROM admins WHERE github_id IS NULL AND email = $1")
        .bind(email.to_ascii_lowercase())
        .execute(&self.pool)
        .await
        .map_err(failed)?
        .rows_affected()
    } else {
      0
    };
    Ok(removed > 0)
  }

  /// First login through a verified e-mail: puts the GitHub id onto the entry
  /// that carries one of `emails`. Entries that are already bound are left
  /// alone, so an address can never be taken over by a second account.
  pub async fn bind_email(&self, emails: &[String], github_id: u64, login: &str) -> Result<bool> {
    let emails: Vec<String> = emails
      .iter()
      .map(|email| email.to_ascii_lowercase())
      .collect();
    if emails.is_empty() {
      return Ok(false);
    }
    let bound = sqlx::query(
      "UPDATE admins SET github_id = $1, login = $2 \
       WHERE id = (SELECT id FROM admins WHERE github_id IS NULL AND email = ANY($3) \
                   ORDER BY id LIMIT 1)",
    )
    .bind(secs(github_id))
    .bind(login)
    .bind(&emails[..])
    .execute(&self.pool)
    .await
    .map_err(failed)?
    .rows_affected();
    Ok(bound > 0)
  }

  /* ---------------------------------------------------------------- *
   * player accounts and their OAuth connections
   * ---------------------------------------------------------------- */

  /// Finds the account behind a provider identity or creates a new one, and
  /// refreshes the display login.
  pub async fn find_or_create_account(
    &self,
    provider: Provider,
    provider_id: &str,
    login: &str,
  ) -> Result<LoginAccount> {
    let mut tx = self.pool.begin().await.map_err(failed)?;
    let provider = provider.as_str();
    let existing: Option<(i64, i64, Option<i64>)> = sqlx::query_as(
      "SELECT c.id, c.user_id, u.deleted_at FROM user_connections c \
       JOIN users u ON u.id = c.user_id \
       WHERE c.provider = $1 AND c.provider_id = $2 FOR UPDATE OF c",
    )
    .bind(provider)
    .bind(provider_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(failed)?;
    if let Some((connection_id, user_id, deleted_at)) = existing {
      if deleted_at.is_some() {
        return Err("account is deleted".to_string());
      }
      sqlx::query("UPDATE user_connections SET login = $1 WHERE id = $2")
        .bind(login)
        .bind(connection_id)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
      sqlx::query("UPDATE users SET login = $1 WHERE id = $2")
        .bind(login)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
      tx.commit().await.map_err(failed)?;
      return Ok(LoginAccount {
        id: unsecs(user_id),
        login: login.to_string(),
      });
    }
    let now = now_secs();
    let user_id: i64 = sqlx::query_scalar(
      "INSERT INTO users (login, created_at) VALUES ($1, $2) RETURNING id",
    )
    .bind(login)
    .bind(now)
    .fetch_one(&mut *tx)
    .await
    .map_err(failed)?;
    sqlx::query(
      "INSERT INTO user_connections (user_id, provider, provider_id, login, created_at) \
       VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user_id)
    .bind(provider)
    .bind(provider_id)
    .bind(login)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(LoginAccount {
      id: unsecs(user_id),
      login: login.to_string(),
    })
  }

  /// The active account with all its connections, or `None` when deleted or
  /// unknown.
  pub async fn load_account(&self, account_id: u64) -> Result<Option<AccountView>> {
    let row: Option<(i64, String, i64)> = sqlx::query_as(
      "SELECT id, login, created_at FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(secs(account_id))
    .fetch_optional(&self.pool)
    .await
    .map_err(failed)?;
    let Some((id, login, created_at)) = row else {
      return Ok(None);
    };
    let connections: Vec<ConnectionColumns> = sqlx::query_as(
      "SELECT id, provider, provider_id, login, created_at \
       FROM user_connections WHERE user_id = $1 ORDER BY created_at, id",
    )
    .bind(id)
    .fetch_all(&self.pool)
    .await
    .map_err(failed)?;
    Ok(Some(AccountView {
      id: unsecs(id),
      login,
      created_at: unsecs(created_at),
      connections: connections.into_iter().map(connection_view).collect(),
    }))
  }

  /// Links a provider identity to an existing account. One provider per
  /// account, one account per provider identity.
  pub async fn link_account_connection(
    &self,
    account_id: u64,
    provider: Provider,
    provider_id: &str,
    login: &str,
  ) -> Result<LinkOutcome> {
    let mut tx = self.pool.begin().await.map_err(failed)?;
    let active: Option<String> = sqlx::query_scalar(
      "SELECT login FROM users WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(secs(account_id))
    .fetch_optional(&mut *tx)
    .await
    .map_err(failed)?;
    if active.is_none() {
      return Ok(LinkOutcome::AccountNotFound);
    }
    let provider_text = provider.as_str();
    let existing: Option<(i64, i64)> = sqlx::query_as(
      "SELECT id, user_id FROM user_connections \
       WHERE provider = $1 AND provider_id = $2 FOR UPDATE",
    )
    .bind(provider_text)
    .bind(provider_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(failed)?;
    if let Some((connection_id, owner_id)) = existing {
      if unsecs(owner_id) == account_id {
        sqlx::query("UPDATE user_connections SET login = $1 WHERE id = $2")
          .bind(login)
          .bind(connection_id)
          .execute(&mut *tx)
          .await
          .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        return Ok(LinkOutcome::AlreadyLinkedHere);
      }
      return Ok(LinkOutcome::LinkedToOtherAccount);
    }
    let provider_taken: bool = sqlx::query_scalar(
      "SELECT EXISTS (SELECT 1 FROM user_connections WHERE user_id = $1 AND provider = $2)",
    )
    .bind(secs(account_id))
    .bind(provider_text)
    .fetch_one(&mut *tx)
    .await
    .map_err(failed)?;
    if provider_taken {
      return Ok(LinkOutcome::ProviderInUse);
    }
    sqlx::query(
      "INSERT INTO user_connections (user_id, provider, provider_id, login, created_at) \
       VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(secs(account_id))
    .bind(provider_text)
    .bind(provider_id)
    .bind(login)
    .bind(now_secs())
    .execute(&mut *tx)
    .await
    .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(LinkOutcome::Linked)
  }

  /// Removes one connection, unless it is the account's last one.
  pub async fn remove_account_connection(
    &self,
    account_id: u64,
    connection_id: i64,
  ) -> Result<UnlinkOutcome> {
    let mut tx = self.pool.begin().await.map_err(failed)?;
    let user_login: Option<String> = sqlx::query_scalar(
      "SELECT login FROM users WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(secs(account_id))
    .fetch_optional(&mut *tx)
    .await
    .map_err(failed)?;
    let Some(user_login) = user_login else {
      return Ok(UnlinkOutcome::NotFound);
    };
    let connections: Vec<(i64, String)> = sqlx::query_as(
      "SELECT id, login FROM user_connections WHERE user_id = $1 ORDER BY created_at, id",
    )
    .bind(secs(account_id))
    .fetch_all(&mut *tx)
    .await
    .map_err(failed)?;
    let Some((_, removed_login)) = connections
      .iter()
      .find(|(id, _)| *id == connection_id)
      .cloned()
    else {
      return Ok(UnlinkOutcome::NotFound);
    };
    if connections.len() <= 1 {
      return Ok(UnlinkOutcome::LastConnection);
    }
    sqlx::query("DELETE FROM user_connections WHERE id = $1 AND user_id = $2")
      .bind(connection_id)
      .bind(secs(account_id))
      .execute(&mut *tx)
      .await
      .map_err(failed)?;
    let remaining: Vec<String> = connections
      .into_iter()
      .filter(|(id, _)| *id != connection_id)
      .map(|(_, login)| login)
      .collect();
    // keep the display name on a remaining connection
    if user_login == removed_login || !remaining.iter().any(|login| login == &user_login) {
      sqlx::query("UPDATE users SET login = $1 WHERE id = $2")
        .bind(&remaining[0])
        .bind(secs(account_id))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
    }
    tx.commit().await.map_err(failed)?;
    match self.load_account(account_id).await? {
      Some(account) => Ok(UnlinkOutcome::Done(account)),
      None => Ok(UnlinkOutcome::NotFound),
    }
  }

  /// Soft-deletes the account and physically removes every connection, so no
  /// provider can log back into it.
  pub async fn soft_delete_account(&self, account_id: u64) -> Result<DeleteOutcome> {
    let mut tx = self.pool.begin().await.map_err(failed)?;
    let changed = sqlx::query(
      "UPDATE users SET deleted_at = $2 WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(secs(account_id))
    .bind(now_secs())
    .execute(&mut *tx)
    .await
    .map_err(failed)?
    .rows_affected();
    if changed == 0 {
      return Ok(DeleteOutcome::NotFound);
    }
    sqlx::query("DELETE FROM user_connections WHERE user_id = $1")
      .bind(secs(account_id))
      .execute(&mut *tx)
      .await
      .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(DeleteOutcome::Deleted)
  }

  /// The GitHub id linked to an active account, if it has a GitHub connection.
  pub async fn github_id_of_account(&self, account_id: u64) -> Result<Option<u64>> {
    let id: Option<String> = sqlx::query_scalar(
      "SELECT c.provider_id FROM user_connections c \
       JOIN users u ON u.id = c.user_id \
       WHERE u.id = $1 AND u.deleted_at IS NULL AND c.provider = 'github' LIMIT 1",
    )
    .bind(secs(account_id))
    .fetch_optional(&self.pool)
    .await
    .map_err(failed)?;
    Ok(id.and_then(|id| id.trim().parse::<u64>().ok()))
  }

  /* ---------------------------------------------------------------- *
   * measurement invites
   * ---------------------------------------------------------------- */

  /// Newest first, like the list renders them.
  pub async fn invites(&self) -> Result<Vec<InviteRecord>> {
    let rows: Vec<InviteColumns> = sqlx::query_as(
      "SELECT id, name, created_by, created_at, expires_at, revoked_at IS NOT NULL \
       FROM measure_invites ORDER BY created_at DESC, id",
    )
    .fetch_all(&self.pool)
    .await
    .map_err(failed)?;
    Ok(
      rows
        .into_iter()
        .map(
          |(id, name, created_by, created_at, expires_at, revoked)| InviteRecord {
            id,
            name,
            created_by: text_id(&created_by),
            created_at: unsecs(created_at),
            expires_at: expires_at.map(unsecs),
            revoked,
          },
        )
        .collect(),
    )
  }

  /// Stores the invite, or updates it when the id is already known. `expires_at`
  /// is `None` for new invites; only legacy rows (and tests) carry one.
  pub async fn add_invite(&self, record: InviteRecord) -> Result<()> {
    sqlx::query(
      "INSERT INTO measure_invites (id, name, created_by, created_at, expires_at) \
       VALUES ($1, $2, $3, $4, $5) \
       ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, \
         created_by = EXCLUDED.created_by, created_at = EXCLUDED.created_at, \
         expires_at = EXCLUDED.expires_at",
    )
    .bind(&record.id)
    .bind(&record.name)
    .bind(id_text(record.created_by))
    .bind(secs(record.created_at))
    .bind(record.expires_at.map(secs))
    .execute(&self.pool)
    .await
    .map_err(failed)?;
    Ok(())
  }

  /// Marks the invite as revoked. `Ok(false)` = unknown id.
  pub async fn revoke_invite(&self, id: &str) -> Result<bool> {
    let changed = sqlx::query(
      "UPDATE measure_invites SET revoked_at = COALESCE(revoked_at, $2) WHERE id = $1",
    )
    .bind(id)
    .bind(now_secs())
    .execute(&self.pool)
    .await
    .map_err(failed)?
    .rows_affected();
    Ok(changed > 0)
  }

  /// `true` when an admin revoked this invite. Unknown ids are not revoked.
  pub async fn is_revoked(&self, id: &str) -> Result<bool> {
    let revoked: Option<bool> =
      sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM measure_invites WHERE id = $1")
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
    Ok(revoked.unwrap_or(false))
  }

  /* ---------------------------------------------------------------- *
   * measurements
   * ---------------------------------------------------------------- */

  /// `invite_id -> uploads`, for the "Uploads" column of the invite list.
  pub async fn upload_counts(&self) -> Result<HashMap<String, i64>> {
    let rows: Vec<(String, i64)> =
      sqlx::query_as("SELECT invite_id, count(*) FROM measurements GROUP BY invite_id")
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
    Ok(rows.into_iter().collect())
  }

  /// The list of the admin page: metadata only, the bodies stay in the
  /// database until somebody downloads one. `invite_id` limits the list to one
  /// invite (`None` = all).
  pub async fn measurements(&self, invite_id: Option<&str>) -> Result<Vec<MeasurementRow>> {
    let rows: Vec<MeasurementColumns> = sqlx::query_as(
        "SELECT m.id, m.invite_id, i.name, m.created_at, m.protocol, m.name, m.size_bytes \
         FROM measurements m JOIN measure_invites i ON i.id = m.invite_id \
         WHERE $1::text IS NULL OR m.invite_id = $1 \
         ORDER BY m.created_at DESC, m.id DESC",
      )
      .bind(invite_id)
      .fetch_all(&self.pool)
      .await
      .map_err(failed)?;
    Ok(
      rows
        .into_iter()
        .map(
          |(id, invite_id, invite_name, created_at, protocol, name, size_bytes)| MeasurementRow {
            id,
            invite_id,
            invite_name,
            created_at: unsecs(created_at),
            protocol,
            name,
            size_bytes: i64::from(size_bytes),
          },
        )
        .collect(),
    )
  }

  /// The stored document as `jsonb` text, exactly what `jsonb::text` prints.
  pub async fn measurement_body(&self, id: i64) -> Result<Option<String>> {
    let body: Option<String> = sqlx::query_scalar("SELECT body::text FROM measurements WHERE id = $1")
      .bind(id)
      .fetch_optional(&self.pool)
      .await
      .map_err(failed)?;
    Ok(body)
  }

  /// Stores one upload — invite check, upload limit and insert in **one**
  /// transaction, so two uploads of the same invite cannot both slip past the
  /// limit.
  pub async fn insert_measurement(&self, new: NewMeasurement) -> std::result::Result<i64, UploadError> {
    let mut tx = self.pool.begin().await.map_err(storage)?;
    let invite: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
      "SELECT expires_at, revoked_at FROM measure_invites WHERE id = $1 FOR UPDATE",
    )
    .bind(&new.invite_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    // unknown invites count as invalid: nothing is accepted that no admin (and
    // no `mint-measure-invite`) ever stored. An invite without an expiry is
    // good until it is revoked.
    let Some((expires_at, revoked_at)) = invite else {
      return Err(UploadError::Forbidden);
    };
    if revoked_at.is_some() || expires_at.is_some_and(|expires_at| expires_at <= now_secs()) {
      return Err(UploadError::Forbidden);
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM measurements WHERE invite_id = $1")
      .bind(&new.invite_id)
      .fetch_one(&mut *tx)
      .await
      .map_err(storage)?;
    if count >= MAX_UPLOADS as i64 {
      return Err(UploadError::TooMany);
    }
    let id: i64 = sqlx::query_scalar(
      "INSERT INTO measurements (invite_id, created_at, protocol, name, size_bytes, body) \
       VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(&new.invite_id)
    .bind(secs(new.created_at))
    .bind(new.protocol)
    .bind(new.name)
    .bind(i32::try_from(new.size_bytes).unwrap_or(i32::MAX))
    .bind(Json(new.body))
    .fetch_one(&mut *tx)
    .await
    // A `Database` error here is about the value, not the connection: `jsonb`
    // rejects `\u0000` inside a string, and that is the client's fault (400).
    .map_err(|error| match error {
      sqlx::Error::Database(_) => UploadError::InvalidBody,
      other => storage(other),
    })?;
    tx.commit().await.map_err(storage)?;
    Ok(id)
  }

  /* ---------------------------------------------------------------- *
   * API keys
   * ---------------------------------------------------------------- */

  /// Every key, newest first, for the admin page. The hashes stay behind.
  pub async fn keys(&self) -> Result<Vec<KeyRow>> {
    let rows: Vec<KeyColumns> = sqlx::query_as(
      "SELECT id, github_id, login, name, prefix, created_at, last_used_at, \
         revoked_at IS NOT NULL \
       FROM admin_keys ORDER BY created_at DESC, id DESC",
    )
    .fetch_all(&self.pool)
    .await
    .map_err(failed)?;
    Ok(rows.into_iter().map(key_row).collect())
  }

  /// Stores a key and returns its id. Only the hash is written.
  pub async fn add_key(
    &self,
    github_id: u64,
    login: Option<&str>,
    name: &str,
    hash: &str,
    prefix: &str,
    created_at: u64,
  ) -> Result<i64> {
    sqlx::query_scalar(
      "INSERT INTO admin_keys (github_id, login, name, key_hash, prefix, created_at) \
       VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(secs(github_id))
    .bind(login)
    .bind(name)
    .bind(hash)
    .bind(prefix)
    .bind(secs(created_at))
    .fetch_one(&self.pool)
    .await
    .map_err(failed)
  }

  /// Marks the key as revoked. `Ok(false)` = unknown id, already revoked counts
  /// as done (`Ok(true)`), so a double click is not an error.
  pub async fn revoke_key(&self, id: i64) -> Result<bool> {
    let changed = sqlx::query(
      "UPDATE admin_keys SET revoked_at = COALESCE(revoked_at, $2) WHERE id = $1",
    )
    .bind(id)
    .bind(now_secs())
    .execute(&self.pool)
    .await
    .map_err(failed)?
    .rows_affected();
    Ok(changed > 0)
  }

  /// The live key behind a hash: `None` for unknown or revoked keys. The
  /// rights of the owner are checked separately on every call — a key of an
  /// admin who lost the rights is dead without touching this row.
  pub async fn key_by_hash(&self, hash: &str) -> Result<Option<KeyRow>> {
    let row: Option<KeyColumns> = sqlx::query_as(
      "SELECT id, github_id, login, name, prefix, created_at, last_used_at, \
         revoked_at IS NOT NULL \
       FROM admin_keys WHERE key_hash = $1 AND revoked_at IS NULL",
    )
    .bind(hash)
    .fetch_optional(&self.pool)
    .await
    .map_err(failed)?;
    Ok(row.map(key_row))
  }

  /// Remembers that a key was used. Best effort: a failed write must not fail
  /// the request that is already authorized.
  pub async fn touch_key(&self, id: i64) {
    let _ = sqlx::query("UPDATE admin_keys SET last_used_at = $2 WHERE id = $1")
      .bind(id)
      .bind(now_secs())
      .execute(&self.pool)
      .await
      .map_err(|error| tracing::warn!("cannot note the key use: {error}"));
  }
}

/// The login binds verified e-mail addresses to an admin entry, and player
/// accounts/connections live in the same database.
impl Accounts for Db {
  fn bind_emails(&self, id: u64, login: String, emails: Vec<String>) -> Answer<bool> {
    let db = self.clone();
    Box::pin(async move { db.bind_email(&emails, id, &login).await })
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
    let db = self.clone();
    Box::pin(async move {
      db.find_or_create_account(provider, &provider_id, &login).await
    })
  }

  fn link_connection(
    &self,
    account_id: u64,
    provider: Provider,
    provider_id: String,
    login: String,
  ) -> Answer<LinkOutcome> {
    let db = self.clone();
    Box::pin(async move {
      db.link_account_connection(account_id, provider, &provider_id, &login)
        .await
    })
  }

  fn account(&self, account_id: u64) -> Answer<Option<AccountView>> {
    let db = self.clone();
    Box::pin(async move { db.load_account(account_id).await })
  }

  fn unlink_connection(&self, account_id: u64, connection_id: i64) -> Answer<UnlinkOutcome> {
    let db = self.clone();
    Box::pin(async move {
      db.remove_account_connection(account_id, connection_id).await
    })
  }

  fn delete_account(&self, account_id: u64) -> Answer<DeleteOutcome> {
    let db = self.clone();
    Box::pin(async move { db.soft_delete_account(account_id).await })
  }
}

/* ------------------------------------------------------------------ *
 * helpers
 * ------------------------------------------------------------------ */

fn failed(error: sqlx::Error) -> String {
  error.to_string()
}

fn storage(error: sqlx::Error) -> UploadError {
  UploadError::Storage(error.to_string())
}

fn now_secs() -> i64 {
  secs(fling_protocol::now_secs())
}

/// Unix seconds to the `bigint` column.
fn secs(value: u64) -> i64 {
  i64::try_from(value).unwrap_or(i64::MAX)
}

/// `bigint` back to unix seconds; negative values are nonsense and become 0.
fn unsecs(value: i64) -> u64 {
  u64::try_from(value).unwrap_or(0)
}

/// The numeric id as the text the columns hold.
fn id_text(id: u64) -> String {
  id.to_string()
}

/// Text column back to a number; `0` for anything unexpected ("command line").
fn text_id(value: &str) -> u64 {
  value.trim().parse().unwrap_or(0)
}

/// One connection row as the account API wants it.
fn connection_view(row: ConnectionColumns) -> ConnectionView {
  let (id, provider, provider_id, login, created_at) = row;
  ConnectionView {
    id,
    provider: match provider.as_str() {
      "github" => Provider::GitHub,
      _ => Provider::Lichess,
    },
    provider_id,
    login,
    created_at: unsecs(created_at),
  }
}

/// The column tuple of a key as the pages want it.
fn key_row(row: KeyColumns) -> KeyRow {
  let (id, github_id, login, name, prefix, created_at, last_used_at, revoked) = row;
  KeyRow {
    id,
    github_id: u64::try_from(github_id).unwrap_or(0),
    login,
    name,
    prefix,
    created_at: unsecs(created_at),
    last_used_at: last_used_at.map(unsecs),
    revoked,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn entry(github_id: u64) -> AdminEntry {
    AdminEntry {
      github_id: Some(github_id),
      login: Some(format!("user{github_id}")),
      added_by: 1,
      added_at: 1,
      ..AdminEntry::default()
    }
  }

  /// A new-style invite: optional name, no expiry.
  fn invite(id: &str, name: Option<&str>, created_at: u64) -> InviteRecord {
    InviteRecord {
      id: id.to_string(),
      name: name.map(str::to_string),
      created_by: 7,
      created_at,
      expires_at: None,
      revoked: false,
    }
  }

  #[test]
  fn entry_keys_are_stable() {
    assert_eq!(entry(4711).key(), "github:4711");
    let by_mail = AdminEntry {
      email: Some("Chef@Example.org".to_string()),
      ..AdminEntry::default()
    };
    assert_eq!(by_mail.key(), "email:chef@example.org");
  }

  #[test]
  fn times_survive_the_column_type() {
    assert_eq!(unsecs(secs(1_767_225_600)), 1_767_225_600);
    assert_eq!(unsecs(-5), 0);
    assert_eq!(text_id("0"), 0);
    assert_eq!(text_id(" 4711 "), 4711);
    assert_eq!(text_id("quatsch"), 0);
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn an_email_entry_binds_once_and_never_twice(pool: PgPool) {
    let db = Db::from_pool(pool);
    assert!(db
      .add_admin(AdminEntry {
        email: Some("Chef@Example.org".to_string()),
        added_by: 1,
        added_at: 1,
        ..AdminEntry::default()
      })
      .await
      .expect("entry"));
    // stored lowercase, and a second entry with the same address is a duplicate
    let stored = db.admins().await.expect("list");
    assert_eq!(stored[0].email.as_deref(), Some("chef@example.org"));
    assert!(!db
      .add_admin(AdminEntry {
        email: Some("chef@example.org".to_string()),
        added_by: 1,
        added_at: 2,
        ..AdminEntry::default()
      })
      .await
      .expect("no duplicate"));

    assert!(db
      .bind_email(&["CHEF@example.org".to_string()], 99, "chef")
      .await
      .expect("bound"));
    assert!(db.is_admin(99).await.expect("admin"));
    assert_eq!(db.admins().await.expect("list")[0].github_id, Some(99));

    // a second account cannot take the address over
    assert!(!db
      .bind_email(&["chef@example.org".to_string()], 100, "fremd")
      .await
      .expect("no bind"));
    assert!(!db.is_admin(100).await.expect("not an admin"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn admins_are_added_and_removed_by_id(pool: PgPool) {
    let db = Db::from_pool(pool);
    assert!(db.add_admin(entry(4711)).await.expect("add"));
    assert!(!db.add_admin(entry(4711)).await.expect("duplicate"));
    assert!(db.is_admin(4711).await.expect("listed"));
    assert!(db.remove_admin("github:4711").await.expect("removed"));
    assert!(!db.is_admin(4711).await.expect("gone"));
    assert!(!db.remove_admin("github:4711").await.expect("unknown"));
    assert!(!db.remove_admin("quatsch").await.expect("bad key"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn invites_are_listed_and_revoked(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_invite(invite("aaaaaaaa", Some("Anna"), 1)).await.expect("first");
    db.add_invite(invite("bbbbbbbb", None, 2)).await.expect("second");
    let listed = db.invites().await.expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, "bbbbbbbb", "newest first");
    assert_eq!(listed[0].created_by, 7);
    assert_eq!(listed[0].name, None, "no name, no expiry");
    assert_eq!(listed[0].expires_at, None);
    assert_eq!(listed[1].name.as_deref(), Some("Anna"));

    assert!(!db.is_revoked("aaaaaaaa").await.expect("open"));
    assert!(!db.is_revoked("ffffffff").await.expect("unknown"));
    assert!(db.revoke_invite("aaaaaaaa").await.expect("revoked"));
    assert!(db.is_revoked("aaaaaaaa").await.expect("revoked"));
    assert!(db.invites().await.expect("list")[1].revoked);
    assert!(!db.revoke_invite("ffffffff").await.expect("unknown"));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn the_upload_limit_is_per_invite(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_invite(invite("aaaaaaaa", Some("Test"), 1))
      .await
      .expect("invite");
    let body = serde_json::json!({ "version": 1, "throws": [{ "id": "t1" }] });
    for _ in 0..MAX_UPLOADS {
      let id = db
        .insert_measurement(NewMeasurement {
          invite_id: "aaaaaaaa".to_string(),
          created_at: fling_protocol::now_secs(),
          protocol: Some("guided-v1".to_string()),
          name: Some("Testperson".to_string()),
          size_bytes: 42,
          body: body.clone(),
        })
        .await
        .expect("upload");
      assert!(id > 0);
    }
    let too_many = db
      .insert_measurement(NewMeasurement {
        invite_id: "aaaaaaaa".to_string(),
        created_at: fling_protocol::now_secs(),
        protocol: None,
        name: None,
        size_bytes: 42,
        body: body.clone(),
      })
      .await;
    assert!(matches!(too_many, Err(UploadError::TooMany)));
    assert_eq!(db.upload_counts().await.expect("counts")["aaaaaaaa"], 20);

    // another invite is unaffected
    db.add_invite(invite("bbbbbbbb", Some("Andere"), 1))
      .await
      .expect("invite");
    assert!(db
      .insert_measurement(NewMeasurement {
        invite_id: "bbbbbbbb".to_string(),
        created_at: fling_protocol::now_secs(),
        protocol: None,
        name: None,
        size_bytes: 1,
        body: body.clone(),
      })
      .await
      .is_ok());
  }

  /// An invite without `expires_at` never runs out; only a legacy row whose
  /// date has passed is refused (on top of unknown and revoked ones).
  #[sqlx::test(migrations = "./migrations")]
  async fn unknown_revoked_and_expired_invites_are_forbidden(pool: PgPool) {
    let db = Db::from_pool(pool);
    let body = serde_json::json!({ "version": 1 });
    let upload = |invite_id: &str| NewMeasurement {
      invite_id: invite_id.to_string(),
      created_at: 1,
      protocol: None,
      name: None,
      size_bytes: 1,
      body: body.clone(),
    };
    assert!(matches!(
      db.insert_measurement(upload("ffffffff")).await,
      Err(UploadError::Forbidden)
    ));

    // a legacy invite whose deadline has passed
    db.add_invite(InviteRecord {
      expires_at: Some(fling_protocol::now_secs() - 1),
      ..invite("aaaaaaaa", Some("Alt"), 1)
    })
    .await
    .expect("invite");
    assert!(matches!(
      db.insert_measurement(upload("aaaaaaaa")).await,
      Err(UploadError::Forbidden)
    ));

    // a new invite is good until it is revoked
    db.add_invite(invite("bbbbbbbb", None, 1))
      .await
      .expect("invite");
    assert!(db.insert_measurement(upload("bbbbbbbb")).await.is_ok());
    db.revoke_invite("bbbbbbbb").await.expect("revoked");
    assert!(matches!(
      db.insert_measurement(upload("bbbbbbbb")).await,
      Err(UploadError::Forbidden)
    ));
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn a_body_that_jsonb_rejects_is_the_clients_fault(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_invite(invite("aaaaaaaa", Some("Test"), 1))
      .await
      .expect("invite");
    // PostgreSQL's jsonb cannot store a NUL character
    let body: Value = serde_json::from_str("{\"name\":\"a\\u0000b\"}").expect("json");
    let result = db
      .insert_measurement(NewMeasurement {
        invite_id: "aaaaaaaa".to_string(),
        created_at: 1,
        protocol: None,
        name: None,
        size_bytes: 1,
        body,
      })
      .await;
    assert!(matches!(result, Err(UploadError::InvalidBody)), "{result:?}");
    // nothing was stored
    assert!(db.measurements(None).await.expect("list").is_empty());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn measurements_are_listed_without_their_body(pool: PgPool) {
    let db = Db::from_pool(pool);
    db.add_invite(invite("aaaaaaaa", Some("Wurf-Test"), 1))
      .await
      .expect("invite");
    let id = db
      .insert_measurement(NewMeasurement {
        invite_id: "aaaaaaaa".to_string(),
        created_at: 100,
        protocol: Some("guided-v1".to_string()),
        name: Some("Testperson".to_string()),
        size_bytes: 1234,
        body: serde_json::json!({ "version": 1, "name": "Testperson" }),
      })
      .await
      .expect("upload");
    let listed = db.measurements(None).await.expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert_eq!(listed[0].invite_name.as_deref(), Some("Wurf-Test"));
    assert_eq!(listed[0].protocol.as_deref(), Some("guided-v1"));
    assert_eq!(listed[0].name.as_deref(), Some("Testperson"));
    assert_eq!(listed[0].size_bytes, 1234);
    // the filter narrows the list to one invite
    assert_eq!(db.measurements(Some("aaaaaaaa")).await.expect("list").len(), 1);
    assert!(db.measurements(Some("ffffffff")).await.expect("list").is_empty());
    // the download gets the document back as text
    let body = db.measurement_body(id).await.expect("body").expect("stored");
    assert!(body.contains("Testperson"), "{body}");
    assert!(db.measurement_body(id + 1).await.expect("miss").is_none());
  }

  #[sqlx::test(migrations = "./migrations")]
  async fn accounts_link_unlink_and_soft_delete(pool: PgPool) {
    let db = Db::from_pool(pool);
    let account = db
      .find_or_create_account(Provider::GitHub, "7", "chef")
      .await
      .expect("account");
    assert_eq!(account.login, "chef");
    // the same provider identity logs into the same account
    let again = db
      .find_or_create_account(Provider::GitHub, "7", "chef")
      .await
      .expect("again");
    assert_eq!(again.id, account.id);
    assert_eq!(db.github_id_of_account(account.id).await.expect("github id"), Some(7));

    assert_eq!(
      db.link_account_connection(account.id, Provider::Lichess, "li1", "LiChef")
        .await
        .expect("link"),
      LinkOutcome::Linked
    );
    assert_eq!(
      db.link_account_connection(account.id, Provider::Lichess, "li1", "LiChef")
        .await
        .expect("already"),
      LinkOutcome::AlreadyLinkedHere
    );
    // another provider account on the same account is refused
    assert_eq!(
      db.link_account_connection(account.id, Provider::GitHub, "8", "other")
        .await
        .expect("same provider"),
      LinkOutcome::ProviderInUse
    );

    let other = db
      .find_or_create_account(Provider::Lichess, "li2", "Other")
      .await
      .expect("other");
    assert_eq!(
      db.link_account_connection(other.id, Provider::GitHub, "7", "chef")
        .await
        .expect("identity taken"),
      LinkOutcome::LinkedToOtherAccount
    );

    let loaded = db.load_account(account.id).await.expect("load").expect("active");
    assert_eq!(loaded.connections.len(), 2);
    let github = loaded
      .connections
      .iter()
      .find(|connection| connection.provider == Provider::GitHub)
      .expect("github connection")
      .id;
    let lichess = loaded
      .connections
      .iter()
      .find(|connection| connection.provider == Provider::Lichess)
      .expect("lichess connection")
      .id;
    match db
      .remove_account_connection(account.id, github)
      .await
      .expect("unlink")
    {
      UnlinkOutcome::Done(remaining) => {
        assert_eq!(remaining.connections.len(), 1);
        assert_eq!(remaining.login, "LiChef");
      }
      other => panic!("unexpected unlink result: {other:?}"),
    }
    assert_eq!(
      db.remove_account_connection(account.id, lichess)
        .await
        .expect("last"),
      UnlinkOutcome::LastConnection
    );

    // deleting soft-deletes the user, removes connections and frees the login
    assert_eq!(
      db.soft_delete_account(account.id).await.expect("delete"),
      DeleteOutcome::Deleted
    );
    assert!(db.load_account(account.id).await.expect("load").is_none());
    assert_eq!(
      db.github_id_of_account(account.id).await.expect("gone"),
      None
    );
    let revived = db
      .find_or_create_account(Provider::Lichess, "li1", "LiChef")
      .await
      .expect("new account");
    assert_ne!(revived.id, account.id);
    let deleted_at: Option<i64> =
      sqlx::query_scalar("SELECT deleted_at FROM users WHERE id = $1")
        .bind(secs(account.id))
        .fetch_one(&db.pool)
        .await
        .expect("deleted_at");
    assert!(deleted_at.is_some_and(|value| value > 0));
    // connections of the deleted account are gone
    let connections: i64 =
      sqlx::query_scalar("SELECT count(*) FROM user_connections WHERE user_id = $1")
        .bind(secs(account.id))
        .fetch_one(&db.pool)
        .await
        .expect("count");
    assert_eq!(connections, 0);
  }
}
