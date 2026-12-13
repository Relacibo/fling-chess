//! Measurement uploads: invite links, limits and the link base.
//!
//! Shared by the upload route, the `mint-measure-invite` command and the admin
//! backend, so a link looks the same no matter where it was created. The
//! uploads themselves live in PostgreSQL (see [`crate::db`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fling_protocol::{now_secs, MeasureInvite};

use crate::env;

/// Default base of the invite links (the deployed frontend, root base).
pub const DEFAULT_LINK_BASE: &str = "https://fling-chess.rcbnet.work";
/// Uploads per invite id (`count(*)` of the measurements of an invite).
pub const MAX_UPLOADS: usize = 20;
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

/// A fresh `MeasureInvite`; the label is cut to the 40 chars the token holds.
pub fn new_invite(label: &str, days: u64) -> MeasureInvite {
  MeasureInvite {
    n: label.chars().take(40).collect(),
    i: random_hex(8),
    e: now_secs() + days.saturating_mul(24 * 60 * 60),
  }
}

pub fn link_base() -> String {
  env::non_empty("MEASURE_LINK_BASE")
    .unwrap_or_else(|| DEFAULT_LINK_BASE.to_string())
    .trim_end_matches('/')
    .to_string()
}

/// The link the test person opens.
pub fn link(base: &str, token: &str) -> String {
  format!("{base}/measure/?invite={token}")
}
