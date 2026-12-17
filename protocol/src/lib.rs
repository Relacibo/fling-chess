//! Signed tokens shared by the matchmaker and the game server.
//!
//! Everything here uses one envelope — `base64url(payload)` + `.` +
//! `base64url(hmac(secret, payload))` — but separate payload types, separate
//! keys and separate `sign_*`/`verify_*` functions, so a token can never be
//! replayed as another kind:
//!
//! * [`Session`] — who a browser is. Guests (`k: "guest"`) get one from
//!   `POST /api/guest`, logged-in people (`k: "user"`) from the GitHub or
//!   Lichess login.
//!   Rights never live in the token: the game server maps the `sub` to a seat,
//!   the admin backend checks the GitHub id behind `sub`.
//! * [`Invite`] — permission for one thing: uploading measurements
//!   (`k: "measure"`) or joining a game with a seat (`k: "room"`).
//!
//! Two secrets are used, each split into purpose-bound keys with
//! [`derive_key`]: `SESSION_SECRET` for `"session"`, `"oauth-state"` and
//! `"internal"`, `INVITE_SECRET` for `"invite"`.

mod keys;

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub use self::keys::{local_development, Keys};

/// Seat of a game as it travels between the matchmaker and the game server
/// (`"w"` / `"b"`). The colour a seat plays is the game's business: a rematch
/// swaps the colours but keeps the seats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Seat {
  W,
  B,
}

impl Seat {
  pub fn as_str(self) -> &'static str {
    match self {
      Seat::W => "w",
      Seat::B => "b",
    }
  }

  pub fn parse(value: &str) -> Option<Seat> {
    match value {
      "w" => Some(Seat::W),
      "b" => Some(Seat::B),
      _ => None,
    }
  }
}

pub fn now_secs() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_secs())
    .unwrap_or(0)
}

fn mac(secret: &[u8], payload: &[u8]) -> Hmac<Sha256> {
  let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac accepts any key length");
  mac.update(payload);
  mac
}

/* ------------------------------------------------------------------ *
 * key derivation
 * ------------------------------------------------------------------ */

/// `HMAC-SHA256(secret, purpose)`.
///
/// One `SESSION_SECRET` keeps several jobs (session tokens, OAuth state, the
/// internal matchmaker header) without a token from one job being usable in
/// another — a session token signed with the `"session"` key does not verify
/// with the `"invite"` key, even if somebody mixed the secrets up.
pub fn derive_key(secret: &[u8], purpose: &str) -> Vec<u8> {
  mac(secret, purpose.as_bytes()).finalize().into_bytes().to_vec()
}

/// Compares two byte strings without stopping at the first difference.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut difference = 0u8;
  for (left, right) in a.iter().zip(b.iter()) {
    difference |= left ^ right;
  }
  difference == 0
}

/// The `x-internal-secret` value for the matchmaker → game server calls.
pub fn internal_header_value(secret: &[u8]) -> String {
  URL_SAFE_NO_PAD.encode(derive_key(secret, "internal"))
}

/* ------------------------------------------------------------------ *
 * envelope
 * ------------------------------------------------------------------ */

/// Checks the envelope (`payload.signature`) and the signature, then parses the
/// payload. Expiry and kind are up to the caller.
fn verify_signed<T: serde::de::DeserializeOwned>(secret: &[u8], value: &str) -> Option<T> {
  let (payload, signature) = value.split_once('.')?;
  let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
  mac(secret, payload.as_bytes())
    .verify_slice(&signature)
    .ok()?;
  serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

/// `base64url(payload).base64url(hmac)` for any serialisable payload.
fn sign_payload<T: Serialize>(secret: &[u8], payload: &T) -> String {
  let json = serde_json::to_vec(payload).expect("payload serialises");
  let payload = URL_SAFE_NO_PAD.encode(json);
  let signature = mac(secret, payload.as_bytes()).finalize().into_bytes();
  format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// The same envelope for a payload type that lives outside this crate (the
/// OAuth state). Use a key of its own — [`derive_key`] with `"oauth-state"` —
/// so it can never be mistaken for a session or an invitation.
pub fn sign_typed<T: Serialize>(secret: &[u8], payload: &T) -> String {
  sign_payload(secret, payload)
}

/// Verifies signature and envelope only; expiry is up to the caller.
pub fn verify_typed<T: serde::de::DeserializeOwned>(secret: &[u8], value: &str) -> Option<T> {
  verify_signed(secret, value)
}/* ------------------------------------------------------------------ *
 * session
 * ------------------------------------------------------------------ */

/// Who somebody is. Guests and logged-in people differ in `k`, `sub` and
/// `login`; everything about *rights* hangs off `sub`.
///
/// * guest: `sub = "g:" + 22 base64url chars`, no `login`, 90 days;
/// * user: `sub = "gh:<numeric GitHub id>"` or `"li:<Lichess id>"`, `login`
///   for display, 7 days.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
  /// Kind: `"guest"` or `"user"`.
  pub k: String,
  /// Subject: `g:…` for a guest, `gh:<github id>` for a login.
  pub sub: String,
  /// GitHub login, only for display; `None` for guests.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub login: Option<String>,
  /// Expiry, unix seconds.
  pub e: u64,
}

/// The values [`Session::k`] may have.
pub const SESSION_KINDS: &[&str] = &[GUEST_KIND, USER_KIND];

/// Kind of a browser that never signed up.
pub const GUEST_KIND: &str = "guest";
/// Kind of a GitHub login.
pub const USER_KIND: &str = "user";

/// Guests keep their token for 90 days; the client renews well before.
pub const GUEST_TTL_SECS: u64 = 90 * 24 * 60 * 60;
/// A login session lasts a week, like the cookie did.
pub const USER_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Prefix of the subject forms, also what the parsers below check.
const GUEST_PREFIX: &str = "g:";
const GITHUB_PREFIX: &str = "gh:";
const LICHESS_PREFIX: &str = "li:";
const ACCOUNT_PREFIX: &str = "u:";

/// Provider behind a `user` session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
  GitHub,
  Lichess,
}

impl Provider {
  pub fn as_str(self) -> &'static str {
    match self {
      Provider::GitHub => "github",
      Provider::Lichess => "lichess",
    }
  }
}

/// Lichess ids are short ASCII names; keep them boring because the `sub`
/// ends up in tokens, logs and in-memory maps.
pub fn valid_lichess_id(id: &str) -> bool {
  !id.is_empty()
    && id.len() <= 40
    && id
      .chars()
      .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

/// Random guest subject: `g:` plus 22 base64url chars (16 random bytes).
///
/// The `sub` is the only thing that identifies a player, so it must not be
/// guessable: 128 bits from the operating system, not a clock/xorshift mix.
pub fn new_guest_sub() -> Result<String, getrandom::Error> {
  let mut bytes = [0u8; 16];
  getrandom::fill(&mut bytes)?;
  Ok(format!("{GUEST_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
}

/// A brand new guest session, valid for [`GUEST_TTL_SECS`].
pub fn new_guest_session() -> Result<Session, getrandom::Error> {
  Ok(Session {
    k: GUEST_KIND.to_string(),
    sub: new_guest_sub()?,
    login: None,
    e: now_secs() + GUEST_TTL_SECS,
  })
}

/// The session of a finished GitHub login.
pub fn user_session(github_id: u64, login: &str) -> Session {
  Session {
    k: USER_KIND.to_string(),
    sub: format!("{GITHUB_PREFIX}{github_id}"),
    login: Some(login.to_string()),
    e: now_secs() + USER_TTL_SECS,
  }
}

/// The session of a finished Lichess login (`id` is the stable Lichess user
/// id, `login` the username shown in the UI).
pub fn lichess_session(id: &str, login: &str) -> Session {
  Session {
    k: USER_KIND.to_string(),
    sub: format!("{LICHESS_PREFIX}{id}"),
    login: Some(login.to_string()),
    e: now_secs() + USER_TTL_SECS,
  }
}

/// The session of a persistent player account: one account id survives linking
/// and unlinking providers, so seats and the account area see the same `sub`.
pub fn account_session(account_id: u64, login: &str) -> Session {
  Session {
    k: USER_KIND.to_string(),
    sub: format!("{ACCOUNT_PREFIX}{account_id}"),
    login: Some(login.to_string()),
    e: now_secs() + USER_TTL_SECS,
  }
}

impl Session {
  /// The same subject with a fresh expiry: what `POST /api/guest` answers when
  /// the caller presents a valid token.
  pub fn renewed(&self) -> Session {
    let ttl = if self.k == USER_KIND {
      USER_TTL_SECS
    } else {
      GUEST_TTL_SECS
    };
    Session {
      e: now_secs() + ttl,
      ..self.clone()
    }
  }

  pub fn is_guest(&self) -> bool {
    self.k == GUEST_KIND
  }

  /// The numeric GitHub id behind a login session; `None` for every guest and
  /// for a Lichess login.
  pub fn github_id(&self) -> Option<u64> {
    if self.k != USER_KIND {
      return None;
    }
    self.sub.strip_prefix(GITHUB_PREFIX)?.parse().ok()
  }

  /// The Lichess user id behind a login session; `None` for every other
  /// session.
  pub fn lichess_id(&self) -> Option<&str> {
    if self.k != USER_KIND {
      return None;
    }
    self
      .sub
      .strip_prefix(LICHESS_PREFIX)
      .filter(|id| valid_lichess_id(id))
  }

  /// The persistent account id behind a user session (`u:<id>`); `None` for
  /// guests and for the legacy provider sessions (`gh:`/`li:`).
  pub fn account_id(&self) -> Option<u64> {
    if self.k != USER_KIND {
      return None;
    }
    let id = self.sub.strip_prefix(ACCOUNT_PREFIX)?.parse::<u64>().ok()?;
    (id > 0).then_some(id)
  }

  /// Which login produced this session; `None` for guests and accounts.
  pub fn provider(&self) -> Option<Provider> {
    if self.github_id().is_some() {
      Some(Provider::GitHub)
    } else if self.lichess_id().is_some() {
      Some(Provider::Lichess)
    } else {
      None
    }
  }

  /// Name for a UI: the GitHub login, or the subject for a guest.
  pub fn display_name(&self) -> &str {
    self.login.as_deref().unwrap_or(&self.sub)
  }
}

pub fn sign_session(secret: &[u8], session: &Session) -> String {
  sign_payload(secret, session)
}

/// Verifies signature, kind and expiry, and that `k`, `sub` and `login` fit
/// together. Returns `None` for anything malformed.
pub fn verify_session(secret: &[u8], value: &str) -> Option<Session> {
  let session: Session = verify_signed(secret, value)?;
  if !SESSION_KINDS.contains(&session.k.as_str()) || session.e < now_secs() {
    return None;
  }
  let sub_ok = match session.k.as_str() {
    GUEST_KIND => session.sub.starts_with(GUEST_PREFIX) && session.sub.len() > GUEST_PREFIX.len(),
    USER_KIND => {
      session.github_id().is_some()
        || session.lichess_id().is_some()
        || session.account_id().is_some()
    }
    _ => false,
  };
  if !sub_ok {
    return None;
  }
  // a login name is only meaningful for a user, and there it is required
  match session.k.as_str() {
    USER_KIND => session.login.as_deref().is_some_and(|login| !login.is_empty()),
    _ => session.login.is_none(),
  }
  .then_some(session)
}

/* ------------------------------------------------------------------ *
 * invites
 * ------------------------------------------------------------------ */

/// What a seat invitation grants: one of the two seats, or watching only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomRole {
  #[serde(rename = "W")]
  W,
  #[serde(rename = "B")]
  B,
  #[serde(rename = "spectator")]
  Spectator,
}

impl RoomRole {
  /// The seat the invitation grants; `None` for a spectator invitation.
  pub fn seat(self) -> Option<Seat> {
    match self {
      RoomRole::W => Some(Seat::W),
      RoomRole::B => Some(Seat::B),
      RoomRole::Spectator => None,
    }
  }
}

/// Permission to upload measurement data (`/measure/?invite=<token>`).
///
/// A measurement invite has **no expiry**: it is good until an admin revokes it
/// (the upload route checks `measure_invites.revoked_at`). The token only names
/// the invite and, optionally, the person it was created for.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeasureInvite {
  /// Random id, 8 hex chars; the invite is identified by it everywhere.
  pub i: String,
  /// Optional name of the invited person, max 40 chars. Set by the admin and
  /// fixed: the measure page shows it read-only and the upload route stores it
  /// instead of whatever name the body carries.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub n: Option<String>,
}

/// Permission to join one game: the seat `r` or only watch.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomInvite {
  /// Game id.
  pub g: String,
  /// Seat the invitation is for.
  pub r: RoomRole,
  /// Expiry, unix seconds.
  pub e: u64,
}

/// How long a room invitation is good for: one evening, not a season.
pub const ROOM_INVITE_TTL_SECS: u64 = 24 * 60 * 60;

/// A signed invitation. One envelope, the kind is the `k` field:
/// `{"k":"measure","i":…,"n":…}` or
/// `{"k":"room","g":…,"r":"W"|"B"|"spectator","e":…}`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "lowercase")]
pub enum Invite {
  Measure(MeasureInvite),
  Room(RoomInvite),
}

pub fn sign_invite(secret: &[u8], invite: &Invite) -> String {
  sign_payload(secret, invite)
}

/// Verifies signature and — for room invitations — the expiry; the caller then
/// names the kind it expects (via [`Invite::measure`] / [`Invite::room`], or the
/// two functions below).
///
/// Measurement invitations carry no expiry: they stay valid until an admin
/// revokes them, which only the database can tell.
pub fn verify_invite(secret: &[u8], value: &str) -> Option<Invite> {
  let invite: Invite = verify_signed(secret, value)?;
  match &invite {
    Invite::Measure(_) => Some(invite),
    Invite::Room(room) => (room.e >= now_secs()).then_some(invite),
  }
}

impl Invite {
  /// The payload, if this is a measurement invitation.
  pub fn measure(self) -> Option<MeasureInvite> {
    match self {
      Invite::Measure(invite) => Some(invite),
      Invite::Room(_) => None,
    }
  }

  /// The payload, if this is a room invitation for `game`.
  pub fn room(self, game: &str) -> Option<RoomInvite> {
    match self {
      Invite::Room(invite) if invite.g == game => Some(invite),
      _ => None,
    }
  }
}

/// Verifies signature, expiry **and kind**: a room invitation can never pass as
/// a measurement invitation.
pub fn verify_measure_invite(secret: &[u8], value: &str) -> Option<MeasureInvite> {
  verify_invite(secret, value)?.measure()
}

/// Verifies signature, expiry, kind and game id: anything else is `None`.
pub fn verify_room_invite(secret: &[u8], value: &str, game: &str) -> Option<RoomInvite> {
  verify_invite(secret, value)?.room(game)
}

#[cfg(test)]
mod tests {
  use super::*;

  const SECRET: &[u8] = b"secret";

  /* ---------------------------------------------------------------- *
   * derived keys
   * ---------------------------------------------------------------- */

  #[test]
  fn purposes_give_different_keys() {
    let session = derive_key(SECRET, "session");
    let state = derive_key(SECRET, "oauth-state");
    let internal = derive_key(SECRET, "internal");
    assert_eq!(session.len(), 32, "HMAC-SHA256");
    assert_ne!(session, state);
    assert_ne!(session, internal);
    assert_ne!(state, internal);
    assert_ne!(derive_key(b"other", "session"), session);
    // stable, so two processes with the same secret agree
    assert_eq!(derive_key(SECRET, "session"), session);
  }

  #[test]
  fn a_token_of_one_purpose_does_not_verify_with_another() {
    let value = sign_session(&derive_key(SECRET, "session"), &guest());
    assert!(verify_session(&derive_key(SECRET, "session"), &value).is_some());
    assert!(verify_session(&derive_key(SECRET, "invite"), &value).is_none());
    assert!(verify_session(&derive_key(SECRET, "internal"), &value).is_none());

    let invite = sign_invite(&derive_key(SECRET, "invite"), &measure());
    assert!(verify_invite(&derive_key(SECRET, "invite"), &invite).is_some());
    assert!(verify_invite(&derive_key(SECRET, "session"), &invite).is_none());
  }

  #[test]
  fn the_internal_header_is_a_derived_key() {
    let header = internal_header_value(SECRET);
    assert_eq!(header, internal_header_value(SECRET));
    assert_ne!(header, internal_header_value(b"other"));
    assert_eq!(
      header,
      URL_SAFE_NO_PAD.encode(derive_key(SECRET, "internal"))
    );
  }

  #[test]
  fn constant_time_comparison() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd"));
    assert!(!constant_time_eq(b"abc", b"ab"));
    assert!(constant_time_eq(b"", b""));
  }

  /* ---------------------------------------------------------------- *
   * session
   * ---------------------------------------------------------------- */

  fn guest() -> Session {
    Session {
      k: GUEST_KIND.to_string(),
      sub: "g:0123456789abcdefghijkl".to_string(),
      login: None,
      e: now_secs() + 60,
    }
  }

  fn user() -> Session {
    Session {
      k: USER_KIND.to_string(),
      sub: "gh:4711".to_string(),
      login: Some("octocat".to_string()),
      e: now_secs() + 60,
    }
  }

  #[test]
  fn guest_session_roundtrip() {
    let value = sign_session(SECRET, &guest());
    let parsed = verify_session(SECRET, &value).expect("valid session");
    assert_eq!(parsed.k, GUEST_KIND);
    assert_eq!(parsed.sub, "g:0123456789abcdefghijkl");
    assert_eq!(parsed.login, None);
    assert!(parsed.is_guest());
    assert_eq!(parsed.github_id(), None);
  }

  #[test]
  fn user_session_roundtrip() {
    let value = sign_session(SECRET, &user());
    let parsed = verify_session(SECRET, &value).expect("valid session");
    assert_eq!(parsed.k, USER_KIND);
    assert_eq!(parsed.sub, "gh:4711");
    assert_eq!(parsed.login.as_deref(), Some("octocat"));
    assert_eq!(parsed.github_id(), Some(4711));
    assert_eq!(parsed.lichess_id(), None);
    assert_eq!(parsed.provider(), Some(Provider::GitHub));
    assert!(!parsed.is_guest());
    assert_eq!(parsed.display_name(), "octocat");
  }

  #[test]
  fn lichess_session_roundtrip() {
    let value = sign_session(SECRET, &lichess_session("player_1", "Player One"));
    let parsed = verify_session(SECRET, &value).expect("valid session");
    assert_eq!(parsed.k, USER_KIND);
    assert_eq!(parsed.sub, "li:player_1");
    assert_eq!(parsed.login.as_deref(), Some("Player One"));
    assert_eq!(parsed.github_id(), None);
    assert_eq!(parsed.lichess_id(), Some("player_1"));
    assert_eq!(parsed.provider(), Some(Provider::Lichess));
    assert!(!parsed.is_guest());
    assert_eq!(parsed.display_name(), "Player One");
  }

  #[test]
  fn account_session_roundtrip() {
    let value = sign_session(SECRET, &account_session(42, "Player One"));
    let parsed = verify_session(SECRET, &value).expect("valid session");
    assert_eq!(parsed.k, USER_KIND);
    assert_eq!(parsed.sub, "u:42");
    assert_eq!(parsed.login.as_deref(), Some("Player One"));
    assert_eq!(parsed.account_id(), Some(42));
    assert_eq!(parsed.github_id(), None);
    assert_eq!(parsed.lichess_id(), None);
    assert_eq!(parsed.provider(), None);
    assert_eq!(parsed.display_name(), "Player One");
  }

  #[test]
  fn session_with_another_secret_is_rejected() {
    let value = sign_session(b"one", &user());
    assert!(verify_session(b"two", &value).is_none());
  }

  #[test]
  fn tampered_session_is_rejected() {
    let value = sign_session(SECRET, &user());
    let (payload, signature) = value.split_once('.').expect("envelope");
    let forged = Session {
      sub: "gh:1".to_string(),
      ..user()
    };
    let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
    assert!(verify_session(SECRET, &format!("{forged_payload}.{signature}")).is_none());
    assert!(verify_session(SECRET, &format!("{payload}.x{signature}")).is_none());
    assert!(verify_session(SECRET, payload).is_none(), "no signature at all");
  }

  #[test]
  fn expired_session_is_rejected() {
    let value = sign_session(
      SECRET,
      &Session {
        e: now_secs() - 1,
        ..user()
      },
    );
    assert!(verify_session(SECRET, &value).is_none());
  }

  #[test]
  fn an_unknown_session_kind_is_rejected() {
    for kind in ["admin", "", "ticket", "Guest"] {
      let value = sign_session(
        SECRET,
        &Session {
          k: kind.to_string(),
          ..user()
        },
      );
      assert!(verify_session(SECRET, &value).is_none(), "kind {kind:?}");
    }
  }

  #[test]
  fn kind_subject_and_login_have_to_fit_together() {
    // a user without a numeric id, or without a login
    for broken in [
      Session {
        sub: "gh:chef".to_string(),
        ..user()
      },
      Session {
        sub: "li:".to_string(),
        ..user()
      },
      Session {
        sub: "li:mit leerzeichen".to_string(),
        ..user()
      },
      Session {
        sub: "u:0".to_string(),
        ..user()
      },
      Session {
        sub: "u:abc".to_string(),
        ..user()
      },
      Session {
        sub: "g:abc".to_string(),
        ..user()
      },
      Session {
        login: None,
        ..user()
      },
      Session {
        login: Some(String::new()),
        ..user()
      },
    ] {
      let value = sign_session(SECRET, &broken);
      assert!(verify_session(SECRET, &value).is_none(), "{broken:?}");
    }
    // a guest with a GitHub id or a login is not a guest any more
    for broken in [
      Session {
        sub: "gh:1".to_string(),
        ..guest()
      },
      Session {
        login: Some("chef".to_string()),
        ..guest()
      },
    ] {
      let value = sign_session(SECRET, &broken);
      assert!(verify_session(SECRET, &value).is_none(), "{broken:?}");
    }
  }

  #[test]
  fn a_guest_sub_is_random_and_short() {
    let subs: Vec<String> = (0..32).map(|_| new_guest_sub().expect("random")).collect();
    for sub in &subs {
      assert!(sub.starts_with("g:"), "{sub}");
      assert_eq!(sub.len(), 2 + 22, "{sub}");
      assert!(
        sub[2..]
          .chars()
          .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "{sub}"
      );
    }
    let unique: std::collections::HashSet<&String> = subs.iter().collect();
    assert_eq!(unique.len(), subs.len(), "subs must not repeat");
  }

  #[test]
  fn the_two_kinds_last_ninety_and_seven_days() {
    let guest = new_guest_session().expect("random");
    assert_eq!(guest.k, GUEST_KIND);
    assert!(guest.e >= now_secs() + GUEST_TTL_SECS - 5);
    assert!(guest.e <= now_secs() + GUEST_TTL_SECS + 5);

    let user = user_session(7, "chef");
    assert!(user.e >= now_secs() + USER_TTL_SECS - 5);
    assert!(user.e <= now_secs() + USER_TTL_SECS + 5);

    let lichess = lichess_session("player_1", "Player One");
    assert!(lichess.e >= now_secs() + USER_TTL_SECS - 5);
    assert!(lichess.e <= now_secs() + USER_TTL_SECS + 5);
  }

  #[test]
  fn renewal_keeps_the_subject_and_extends_the_expiry() {
    let old = Session {
      e: now_secs() + 3600,
      ..guest()
    };
    let renewed = old.renewed();
    assert_eq!(renewed.sub, old.sub);
    assert_eq!(renewed.k, old.k);
    assert!(renewed.e >= now_secs() + GUEST_TTL_SECS - 5);

    let user = Session {
      e: now_secs() + 60,
      ..user()
    };
    assert!(user.renewed().e >= now_secs() + USER_TTL_SECS - 5);
    assert_eq!(user.renewed().login, user.login);
  }

  /* ---------------------------------------------------------------- *
   * invites
   * ---------------------------------------------------------------- */

  fn measure() -> Invite {
    Invite::Measure(MeasureInvite {
      i: "0a1b2c3d".to_string(),
      n: Some("Wurf-Test".to_string()),
    })
  }

  fn room() -> Invite {
    Invite::Room(RoomInvite {
      g: "abcd1234".to_string(),
      r: RoomRole::B,
      e: now_secs() + 60,
    })
  }

  #[test]
  fn measure_invite_roundtrip() {
    let value = sign_invite(SECRET, &measure());
    let parsed = verify_measure_invite(SECRET, &value).expect("valid invite");
    assert_eq!(parsed.n.as_deref(), Some("Wurf-Test"));
    assert_eq!(parsed.i, "0a1b2c3d");
    assert!(verify_room_invite(SECRET, &value, "abcd1234").is_none());
  }

  /// A measurement invite has no expiry (`e`): it is good until an admin
  /// revokes it, so the signature alone decides.
  #[test]
  fn a_measure_invite_needs_no_expiry_and_has_none() {
    let value = sign_invite(SECRET, &measure());
    let payload = URL_SAFE_NO_PAD
      .decode(value.split_once('.').unwrap().0)
      .expect("payload");
    let payload = String::from_utf8(payload).expect("utf-8");
    assert!(!payload.contains("\"e\""), "{payload}");
    assert!(verify_measure_invite(SECRET, &value).is_some());
    assert!(verify_invite(SECRET, &value).is_some());

    // the name is optional and stays out of the payload when it is missing
    let anonymous = sign_invite(
      SECRET,
      &Invite::Measure(MeasureInvite {
        i: "0a1b2c3d".to_string(),
        n: None,
      }),
    );
    let payload = URL_SAFE_NO_PAD
      .decode(anonymous.split_once('.').unwrap().0)
      .expect("payload");
    let payload = String::from_utf8(payload).expect("utf-8");
    assert!(!payload.contains("\"n\""), "{payload}");
    let parsed = verify_measure_invite(SECRET, &anonymous).expect("valid invite");
    assert_eq!(parsed.i, "0a1b2c3d");
    assert!(parsed.n.is_none());
  }

  /// Tokens minted before the change still carry `e`; they keep working, the
  /// field is simply ignored.
  #[test]
  fn an_old_measure_invite_with_an_expiry_still_verifies() {
    let payload = serde_json::json!({
      "k": "measure", "n": "Wurf-Test", "i": "0a1b2c3d", "e": now_secs() - 1
    });
    let value = sign_payload(SECRET, &payload);
    let parsed = verify_measure_invite(SECRET, &value).expect("no expiry any more");
    assert_eq!(parsed.i, "0a1b2c3d");
  }

  #[test]
  fn room_invite_roundtrip() {
    for (role, text) in [
      (RoomRole::W, "\"W\""),
      (RoomRole::B, "\"B\""),
      (RoomRole::Spectator, "\"spectator\""),
    ] {
      let invite = Invite::Room(RoomInvite {
        r: role,
        ..match room() {
          Invite::Room(invite) => invite,
          Invite::Measure(_) => unreachable!(),
        }
      });
      let value = sign_invite(SECRET, &invite);
      let payload = URL_SAFE_NO_PAD
        .decode(value.split_once('.').unwrap().0)
        .expect("payload");
      let payload = String::from_utf8(payload).expect("utf-8");
      assert!(payload.contains(text), "{payload}");
      assert!(payload.contains("\"k\":\"room\""), "{payload}");
      let parsed = verify_room_invite(SECRET, &value, "abcd1234").expect("valid room invite");
      assert_eq!(parsed.r, role);
      assert_eq!(parsed.r.seat(), role.seat());
    }
  }

  #[test]
  fn a_room_invite_names_its_game() {
    let value = sign_invite(SECRET, &room());
    assert!(verify_room_invite(SECRET, &value, "abcd1234").is_some());
    assert!(verify_room_invite(SECRET, &value, "othergame").is_none());
  }

  #[test]
  fn an_expired_room_invite_is_rejected() {
    let value = sign_invite(
      SECRET,
      &Invite::Room(RoomInvite {
        e: now_secs() - 1,
        ..match room() {
          Invite::Room(invite) => invite,
          Invite::Measure(_) => unreachable!(),
        }
      }),
    );
    assert!(verify_invite(SECRET, &value).is_none());
    assert!(verify_room_invite(SECRET, &value, "abcd1234").is_none());
  }

  #[test]
  fn invite_with_foreign_signature_is_rejected() {
    for invite in [measure(), room()] {
      let value = sign_invite(b"one", &invite);
      assert!(verify_invite(b"two", &value).is_none());
      let tampered = format!("{}x", value.split_once('.').unwrap().0);
      assert!(verify_invite(b"one", &tampered).is_none());
    }
  }

  #[test]
  fn one_invite_kind_never_passes_as_the_other() {
    let measure_token = sign_invite(SECRET, &measure());
    assert!(verify_room_invite(SECRET, &measure_token, "abcd1234").is_none());
    let room_token = sign_invite(SECRET, &room());
    assert!(verify_measure_invite(SECRET, &room_token).is_none());
    // and neither of them is a session, nor the other way round
    let session_token = sign_session(SECRET, &guest());
    assert!(verify_invite(SECRET, &session_token).is_none());
    assert!(verify_session(SECRET, &room_token).is_none());
    assert!(verify_session(SECRET, &measure_token).is_none());
  }

  #[test]
  fn an_unknown_invite_kind_is_rejected() {
    for payload in [
      serde_json::json!({ "k": "ticket", "g": "abcd1234", "r": "W", "e": now_secs() + 60 }),
      serde_json::json!({ "k": "session", "sub": "g:x", "e": now_secs() + 60 }),
      serde_json::json!({ "n": "ohne Art", "i": "0a1b2c3d", "e": now_secs() + 60 }),
    ] {
      let value = sign_payload(SECRET, &payload);
      assert!(verify_invite(SECRET, &value).is_none(), "{payload}");
    }
  }

  #[test]
  fn a_room_invite_has_no_measurement_fields() {
    // swapping the field names must not turn one kind into the other
    let payload = serde_json::json!({
      "k": "room", "n": "Wurf-Test", "i": "0a1b2c3d", "e": now_secs() + 60
    });
    let value = sign_payload(SECRET, &payload);
    assert!(verify_invite(SECRET, &value).is_none());
  }
}
