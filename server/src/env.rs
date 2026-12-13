//! Environment helpers.
//!
//! An empty value counts as unset: deployment files tend to have
//! `SESSION_SECRET=` in them, and an empty secret must never become a valid one.

use std::path::PathBuf;

pub fn non_empty(name: &str) -> Option<String> {
  std::env::var(name)
    .ok()
    .filter(|value| !value.trim().is_empty())
}

pub fn path(name: &str) -> Option<PathBuf> {
  non_empty(name).map(PathBuf::from)
}
