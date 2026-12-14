//! Measurement uploads: invite links, limits and the link base.
//!
//! Shared by the upload route, the `mint-measure-invite` command and the admin
//! backend, so a link looks the same no matter where it was created. The
//! uploads themselves live in PostgreSQL (see [`crate::db`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fling_protocol::MeasureInvite;

use crate::env;

/// Default base of the invite links (the deployed frontend, root base).
pub const DEFAULT_LINK_BASE: &str = "https://fling-chess.rcbnet.work";
/// Uploads per invite id (`count(*)` of the measurements of an invite).
pub const MAX_UPLOADS: usize = 20;
/// Longest name an invite may carry (the admin form says the same).
pub const MAX_INVITE_NAME: usize = 40;
/// Body limit of one upload: a finished guided test is well below 1 MB.
pub const MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
/// A guided test has 91 throws; the frontend may grow, this is the hard cap.
pub const MAX_THROWS: usize = 2000;

static SEQ: AtomicU64 = AtomicU64::new(1);

/// Random lowercase hex, `len` chars. No extra dependency: a xorshift seeded
/// from the clock, a counter and the pid.
pub fn random_hex(len: usize) -> String {
  let nanos = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_nanos() as u64)
    .unwrap_or(0);
  let mut state = nanos
    ^ (SEQ.fetch_add(1, Ordering::Relaxed) << 32)
    ^ (std::process::id() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
  let mut out = String::with_capacity(len + 8);
  while out.len() < len {
    // xorshift64
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    out.push_str(&format!("{:08x}", (state & 0xffff_ffff) as u32));
  }
  out.truncate(len);
  out
}

/// A fresh `MeasureInvite`; the optional name is trimmed and cut to the 40
/// chars the token holds. An empty name is the same as none.
pub fn new_invite(name: Option<&str>) -> MeasureInvite {
  let name = name
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(|name| name.chars().take(MAX_INVITE_NAME).collect());
  MeasureInvite {
    i: random_hex(8),
    n: name,
  }
}

pub fn link_base() -> String {
  env::non_empty("MEASURE_LINK_BASE")
    .unwrap_or_else(|| DEFAULT_LINK_BASE.to_string())
    .trim_end_matches('/')
    .to_string()
}

/// The token of an invite: signed with the `"invite"` key, so the upload route
/// accepts it without a lookup. `None` without a real `INVITE_SECRET` — then no
/// invite can be created either.
pub fn signed_token(secret: Option<&[u8]>, invite: &MeasureInvite) -> Option<String> {
  let secret = secret?;
  Some(fling_protocol::sign_invite(
    secret,
    &fling_protocol::Invite::Measure(invite.clone()),
  ))
}

/// Both links of an invite: the guided test and the blind test.
///
/// The token is the same for both — the parameter only picks the variant, so
/// nothing about the test mode is stored with the invite. `None` like
/// [`signed_token`] (no `INVITE_SECRET`, no link).
pub fn invite_links(
  secret: Option<&[u8]>,
  base: &str,
  invite: &MeasureInvite,
) -> Option<(String, String)> {
  let token = signed_token(secret, invite)?;
  Some((link(base, &token), link_for(base, &token, true)))
}

/// The link the test person opens.
pub fn link(base: &str, token: &str) -> String {
  format!("{base}/measure/?invite={token}")
}

/// The same link, pointed at the blind test (`&test=blind`): the page then
/// shows no flight and no feedback, see `src/measure/main.ts`.
pub fn link_for(base: &str, token: &str, blind: bool) -> String {
  match blind {
    true => format!("{}&test=blind", link(base, token)),
    false => link(base, token),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_blind_invite_link_carries_the_test_parameter() {
    let base = "https://example.test/fling-chess";
    assert_eq!(
      link_for(base, "abc12345", false),
      "https://example.test/fling-chess/measure/?invite=abc12345"
    );
    assert_eq!(
      link_for(base, "abc12345", true),
      "https://example.test/fling-chess/measure/?invite=abc12345&test=blind"
    );
  }

  #[test]
  fn a_new_invite_has_an_id_and_an_optional_trimmed_name() {
    let anonymous = new_invite(None);
    assert_eq!(anonymous.i.len(), 8);
    assert!(anonymous.i.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(anonymous.n.is_none());
    // a blank name is no name
    assert!(new_invite(Some("   ")).n.is_none());

    let named = new_invite(Some("  Wurf-Test Köln  "));
    assert_eq!(named.n.as_deref(), Some("Wurf-Test Köln"));

    let long = new_invite(Some(&"x".repeat(100)));
    assert_eq!(long.n.as_deref().map(str::len), Some(MAX_INVITE_NAME));
  }
}
