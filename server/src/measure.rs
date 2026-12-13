//! Measurement uploads: invite links, file names, the directory they live in.
//!
//! Shared by the upload route, the `mint-measure-invite` command and the admin
//! backend, so a link looks the same no matter where it was created.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fling_protocol::{now_secs, MeasureInvite, MEASURE_INVITE_KIND};

use crate::env;

/// Default base of the invite links (GitHub Pages build).
pub const DEFAULT_LINK_BASE: &str = "https://relacibo.github.io/fling-chess";
/// Uploads per invite id (files whose name contains `-<id>-`).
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
    k: MEASURE_INVITE_KIND.to_string(),
    n: label.chars().take(40).collect(),
    i: random_hex(8),
    e: now_secs() + days.saturating_mul(24 * 60 * 60),
  }
}

pub fn dir_from_env() -> PathBuf {
  env::path("MEASURE_DIR").unwrap_or_else(|| PathBuf::from("./measurements"))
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

/// Uploads per invite id: finished files are named `<secs>-<id>-<hex>.json`.
pub fn uploads_for(dir: &Path, id: &str) -> usize {
  let Ok(entries) = std::fs::read_dir(dir) else {
    return 0;
  };
  let needle = format!("-{id}-");
  entries
    .filter_map(Result::ok)
    .filter(|entry| {
      let name = entry.file_name();
      let name = name.to_string_lossy();
      !name.starts_with('.') && name.contains(&needle)
    })
    .count()
}

/// Writes `dir/file` through a temporary file plus rename, so a half-written
/// upload never looks like a finished one.
pub fn write_atomically(dir: &Path, file: &str, bytes: &[u8]) -> io::Result<()> {
  let temp = dir.join(format!(".{file}.tmp"));
  std::fs::write(&temp, bytes)?;
  std::fs::rename(&temp, dir.join(file))
}
