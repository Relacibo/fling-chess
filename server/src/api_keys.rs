//! Admin API keys: minting, hashing and reading them out of a request.
//!
//! A key is a long random token (`flc_` + 64 hex characters) with the rights of
//! the admin who created it. The database keeps only its SHA-256 and a short
//! prefix (see migration `0003_admin_keys`), so a stolen database dump contains
//! no usable key and the list can still show which key is which.
//!
//! No password hashing: the token is 256 bits of OS randomness, there is
//! nothing to brute-force — a fast hash is enough and keeps the auth path cheap.

use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use sha2::{Digest, Sha256};

/// Every key starts with this, so a leaked one is easy to grep for.
pub const TOKEN_PREFIX: &str = "flc_";
/// Random bytes behind a key: 32 bytes = 64 hex characters.
const TOKEN_BYTES: usize = 32;
/// Characters of the token that are stored for the list (`flc_0a1b2c3d`).
const SHOWN_CHARS: usize = 12;

/// A fresh key from the OS random source.
///
/// `getrandom` reads `/dev/urandom` (or the platform equivalent) and is a
/// dependency of the database driver anyway — no `rand` for a single token.
/// Without OS randomness there is nothing safe to hand out, so the caller
/// answers 503 instead of inventing a weak key.
pub fn new_token() -> Result<String, String> {
  let mut bytes = [0u8; TOKEN_BYTES];
  getrandom::getrandom(&mut bytes).map_err(|error| format!("no OS randomness: {error}"))?;
  let mut token = String::with_capacity(TOKEN_PREFIX.len() + TOKEN_BYTES * 2);
  token.push_str(TOKEN_PREFIX);
  for byte in bytes {
    token.push_str(&format!("{byte:02x}"));
  }
  Ok(token)
}

/// The stored form of a token: SHA-256 as lowercase hex.
pub fn hash(token: &str) -> String {
  let digest = Sha256::digest(token.trim().as_bytes());
  let mut out = String::with_capacity(digest.len() * 2);
  for byte in digest {
    out.push_str(&format!("{byte:02x}"));
  }
  out
}

/// The first characters of a token, as the list shows them.
pub fn prefix_of(token: &str) -> String {
  token.chars().take(SHOWN_CHARS).collect()
}

/// The token of an `Authorization: Bearer …` header, if the header looks right.
/// `None` for anything else — the caller answers 401 either way.
pub fn from_headers(headers: &HeaderMap) -> Option<String> {
  let value = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
  let (scheme, token) = value.split_once(' ')?;
  if !scheme.eq_ignore_ascii_case("bearer") {
    return None;
  }
  let token = token.trim();
  (token.starts_with(TOKEN_PREFIX) && token.len() > TOKEN_PREFIX.len()).then(|| token.to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_token_is_prefixed_hex_and_unique() {
    let first = new_token().expect("token");
    let second = new_token().expect("token");
    assert!(first.starts_with(TOKEN_PREFIX));
    assert_eq!(first.len(), TOKEN_PREFIX.len() + TOKEN_BYTES * 2);
    assert!(first[TOKEN_PREFIX.len()..].chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first, second);
  }

  #[test]
  fn the_hash_is_stable_and_the_prefix_short() {
    let token = new_token().expect("token");
    assert_eq!(hash(&token), hash(&format!("  {token} ")));
    assert_eq!(hash(&token).len(), 64);
    assert_ne!(hash(&token), hash("flc_00000000"));
    // the hash never contains the token itself
    assert!(!hash(&token).contains(&token));
    assert!(prefix_of(&token).starts_with("flc_"));
    assert_eq!(prefix_of(&token).len(), SHOWN_CHARS);
  }

  #[test]
  fn only_a_bearer_header_with_a_key_counts() {
    let token = new_token().expect("token");
    let mut headers = HeaderMap::new();
    assert!(from_headers(&headers).is_none());

    headers.insert(AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
    assert_eq!(from_headers(&headers).as_deref(), Some(token.as_str()));
    headers.insert(AUTHORIZATION, format!("bearer   {token}  ").parse().unwrap());
    assert_eq!(from_headers(&headers).as_deref(), Some(token.as_str()));

    for wrong in [
      format!("Basic {token}"),
      "Bearer".to_string(),
      "Bearer abc".to_string(),
      "Bearer flc_".to_string(),
      String::new(),
    ] {
      headers.insert(AUTHORIZATION, wrong.parse().unwrap());
      assert!(from_headers(&headers).is_none(), "{wrong}");
    }
  }
}
