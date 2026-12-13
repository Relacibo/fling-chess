//! The two secrets of this installation and the keys derived from them.
//!
//! * `SESSION_SECRET` → [`derive_key`] with `"session"`, `"oauth-state"` and
//!   `"internal"`. Both services need it: the matchmaker signs guest sessions
//!   and the internal header, the game server verifies both and signs the
//!   admin cookie.
//! * `INVITE_SECRET` → `"invite"`: measurement invites and room invites.
//!
//! Outside local development a missing secret is an error the caller reports
//! before serving anything — never a silently guessable key. Locally a
//! development key keeps `cargo run` simple, exactly like the old ticket secret
//! did. Measurement uploads are the exception: they need a real
//! `INVITE_SECRET`, in development too.

use crate::{derive_key, internal_header_value};

/// Derived keys plus the `x-internal-secret` value to send along.
pub struct Keys {
  session: Vec<u8>,
  oauth_state: Vec<u8>,
  internal: String,
  invite: Vec<u8>,
  /// `false` when `INVITE_SECRET` was missing (development fallback): then
  /// measurement uploads and invites are off, room invites still work locally.
  invite_configured: bool,
}

impl Keys {
  /// Keys from the two secrets as they are.
  pub fn from_secrets(session: &[u8], invite: Option<&[u8]>) -> Keys {
    Keys {
      session: derive_key(session, "session"),
      oauth_state: derive_key(session, "oauth-state"),
      internal: internal_header_value(session),
      invite: derive_key(invite.unwrap_or(b"dev-invite-secret"), "invite"),
      invite_configured: invite.is_some(),
    }
  }

  /// Reads `SESSION_SECRET` and `INVITE_SECRET`.
  ///
  /// Missing values fall back to development keys only when `local` is true;
  /// the returned messages say which fallback is in use. Otherwise the `Err`
  /// names the missing variable and the caller must not start.
  pub fn from_env(local: bool) -> Result<(Keys, Vec<String>), String> {
    let mut warnings = Vec::new();
    let session = match non_empty("SESSION_SECRET") {
      Some(secret) => secret.into_bytes(),
      None if local => {
        warnings.push(
          "SESSION_SECRET is unset — using the development secret (local only)".to_string(),
        );
        b"dev-session-secret".to_vec()
      }
      None => {
        return Err(
          "SESSION_SECRET is missing (and PUBLIC_BASE_URL is not local)".to_string(),
        )
      }
    };
    let invite = match non_empty("INVITE_SECRET") {
      Some(secret) => Some(secret.into_bytes()),
      None if local => {
        warnings.push(
          "INVITE_SECRET is unset — room invites use the development secret, \
           measurements stay off"
            .to_string(),
        );
        None
      }
      None => {
        return Err("INVITE_SECRET is missing (and PUBLIC_BASE_URL is not local)".to_string())
      }
    };
    Ok((Keys::from_secrets(&session, invite.as_deref()), warnings))
  }

  /// Key for guest and user sessions (`fc_session` and the websocket token).
  pub fn session(&self) -> &[u8] {
    &self.session
  }

  /// Key for the OAuth state cookie.
  pub fn oauth_state(&self) -> &[u8] {
    &self.oauth_state
  }

  /// The value the matchmaker sends as `x-internal-secret`.
  pub fn internal_header(&self) -> &str {
    &self.internal
  }

  /// Key for room invites — present in development too (from a dev secret).
  pub fn invite(&self) -> &[u8] {
    &self.invite
  }

  /// Key for measurement invites/uploads: only with a real `INVITE_SECRET`.
  pub fn measurement_invite(&self) -> Option<&[u8]> {
    self.invite_configured.then_some(self.invite.as_slice())
  }
}

/// `PUBLIC_BASE_URL` unset or pointing at this machine: the deployment is a
/// developer's laptop, where a development key is acceptable.
pub fn local_development() -> bool {
  match non_empty("PUBLIC_BASE_URL") {
    None => true,
    Some(url) => {
      let url = url.trim().to_ascii_lowercase();
      url.starts_with("http://localhost")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://[::1]")
    }
  }
}

/// An empty `NAME=` counts as unset: deployment files tend to carry those, and
/// an empty secret must never become a valid one.
fn non_empty(name: &str) -> Option<String> {
  std::env::var(name)
    .ok()
    .filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_keys_differ_per_purpose() {
    let keys = Keys::from_secrets(b"secret", Some(b"invite-secret"));
    assert_ne!(keys.session(), keys.oauth_state());
    assert_ne!(keys.session(), keys.invite());
    assert_ne!(keys.oauth_state(), keys.invite());
    assert_eq!(keys.session(), derive_key(b"secret", "session"));
    assert_eq!(keys.invite(), derive_key(b"invite-secret", "invite"));
    assert_eq!(keys.internal_header(), internal_header_value(b"secret"));
  }

  #[test]
  fn measurement_keys_need_a_real_invite_secret() {
    let without = Keys::from_secrets(b"secret", None);
    assert!(without.measurement_invite().is_none());
    assert_eq!(without.invite(), derive_key(b"dev-invite-secret", "invite"));
    let with = Keys::from_secrets(b"secret", Some(b"invite-secret"));
    assert_eq!(with.measurement_invite(), Some(derive_key(b"invite-secret", "invite").as_slice()));
  }
}
