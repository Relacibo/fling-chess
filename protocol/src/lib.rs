//! Seat tickets shared by the matchmaker and the game server.
//!
//! The matchmaker signs a ticket per seat; the game server only verifies it.
//! The ticket is a seat pass, not a one-time token: reloading the page with the
//! same ticket reconnects to the same seat.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticket {
  /// Game id.
  pub g: String,
  /// Seat.
  pub s: Seat,
  /// Expiry, unix seconds.
  pub e: u64,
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

/// `base64url(payload).base64url(hmac)`.
pub fn sign(secret: &[u8], ticket: &Ticket) -> String {
  let json = serde_json::to_vec(ticket).expect("ticket serialises");
  let payload = URL_SAFE_NO_PAD.encode(json);
  let signature = mac(secret, payload.as_bytes()).finalize().into_bytes();
  format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// Verifies signature and expiry. Returns `None` for anything malformed.
pub fn verify(secret: &[u8], value: &str) -> Option<Ticket> {
  let ticket: Ticket = verify_signed(secret, value)?;
  if ticket.e < now_secs() {
    return None;
  }
  Some(ticket)
}

/// Invitation to upload measurement data (`/measure/?invite=<token>`).
///
/// Same envelope as a [`Ticket`] — `base64url(payload).base64url(hmac)` — but a
/// separate payload type and separate functions, so one token can never be
/// replayed as the other.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeasureInvite {
  /// Token kind, always `"measure"`.
  pub k: String,
  /// Label of the campaign, max 40 chars.
  pub n: String,
  /// Random id, 8 hex chars; also used for the file names on the server.
  pub i: String,
  /// Expiry, unix seconds.
  pub e: u64,
}

/// The one value `MeasureInvite::k` may have.
pub const MEASURE_INVITE_KIND: &str = "measure";

pub fn sign_invite(secret: &[u8], invite: &MeasureInvite) -> String {
  let json = serde_json::to_vec(invite).expect("invite serialises");
  let payload = URL_SAFE_NO_PAD.encode(json);
  let signature = mac(secret, payload.as_bytes()).finalize().into_bytes();
  format!("{payload}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// Verifies signature, kind and expiry. Returns `None` for anything malformed.
pub fn verify_invite(secret: &[u8], value: &str) -> Option<MeasureInvite> {
  let invite: MeasureInvite = verify_signed(secret, value)?;
  if invite.k != MEASURE_INVITE_KIND || invite.e < now_secs() {
    return None;
  }
  Some(invite)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ticket() -> Ticket {
    Ticket {
      g: "abcd1234".to_string(),
      s: Seat::B,
      e: now_secs() + 60,
    }
  }

  #[test]
  fn roundtrip() {
    let secret = b"secret";
    let value = sign(secret, &ticket());
    let parsed = verify(secret, &value).expect("valid ticket");
    assert_eq!(parsed.g, "abcd1234");
    assert_eq!(parsed.s, Seat::B);
  }

  #[test]
  fn other_secret_is_rejected() {
    let value = sign(b"one", &ticket());
    assert!(verify(b"two", &value).is_none());
  }

  #[test]
  fn tampered_payload_is_rejected() {
    let value = sign(b"secret", &ticket());
    let mut parts = value.split('.');
    let payload = parts.next().unwrap();
    let signature = parts.next().unwrap();
    let forged = Ticket {
      s: Seat::W,
      ..ticket()
    };
    let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).unwrap());
    assert!(verify(b"secret", &format!("{forged_payload}.{signature}")).is_none());
    assert!(verify(b"secret", &format!("{payload}.x{signature}")).is_none());
  }

  #[test]
  fn expired_ticket_is_rejected() {
    let secret = b"secret";
    let value = sign(
      secret,
      &Ticket {
        e: now_secs() - 1,
        ..ticket()
      },
    );
    assert!(verify(secret, &value).is_none());
  }

  fn invite() -> MeasureInvite {
    MeasureInvite {
      k: MEASURE_INVITE_KIND.to_string(),
      n: "Wurf-Test".to_string(),
      i: "0a1b2c3d".to_string(),
      e: now_secs() + 60,
    }
  }

  #[test]
  fn invite_roundtrip() {
    let secret = b"secret";
    let value = sign_invite(secret, &invite());
    let parsed = verify_invite(secret, &value).expect("valid invite");
    assert_eq!(parsed.k, MEASURE_INVITE_KIND);
    assert_eq!(parsed.n, "Wurf-Test");
    assert_eq!(parsed.i, "0a1b2c3d");
  }

  #[test]
  fn expired_invite_is_rejected() {
    let secret = b"secret";
    let value = sign_invite(
      secret,
      &MeasureInvite {
        e: now_secs() - 1,
        ..invite()
      },
    );
    assert!(verify_invite(secret, &value).is_none());
  }

  #[test]
  fn invite_with_foreign_signature_is_rejected() {
    let value = sign_invite(b"one", &invite());
    assert!(verify_invite(b"two", &value).is_none());
    let tampered = format!("{}x", value.split_once('.').unwrap().0);
    assert!(verify_invite(b"one", &tampered).is_none());
  }

  #[test]
  fn wrong_invite_kind_is_rejected() {
    let secret = b"secret";
    let value = sign_invite(
      secret,
      &MeasureInvite {
        k: "ticket".to_string(),
        ..invite()
      },
    );
    assert!(verify_invite(secret, &value).is_none());
  }

  #[test]
  fn a_ticket_is_not_an_invite() {
    let secret = b"secret";
    let value = sign(secret, &ticket());
    assert!(verify_invite(secret, &value).is_none());
    // and the other way round
    let invite_token = sign_invite(secret, &invite());
    assert!(verify(secret, &invite_token).is_none());
  }
}
